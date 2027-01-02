//! `FolderRedbStore` のグローバル LRU レジストリ・弱参照追跡・削除制御

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use crate::error::{CoreError, CoreResult};

use super::redb_store::FolderRedbStore;

/// オンメモリに強参照保持する FolderRedbStore の上限数
/// （1 ストアあたり最大 32MB の内部キャッシュを保持するため、多数フォルダ切替時の肥大化を防止）
pub(super) const MAX_OPEN_REDB_STORES: usize = 8;

/// 簡易 LRU で上限管理する `FolderRedbStore` レジストリ
pub(super) struct StoreRegistry {
    pub(super) map: HashMap<PathBuf, Arc<FolderRedbStore>>,
    order: VecDeque<PathBuf>,
    capacity: usize,
}

impl StoreRegistry {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    pub(super) fn get(&self, key: &Path) -> Option<Arc<FolderRedbStore>> {
        self.map.get(key).map(Arc::clone)
    }

    pub(super) fn touch(&mut self, key: &Path) {
        if !self.map.contains_key(key) {
            return;
        }
        if self.order.back().is_some_and(|back| back == key) {
            return;
        }
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_path_buf());
    }

    pub(super) fn insert(&mut self, key: PathBuf, store: Arc<FolderRedbStore>) {
        if self.map.insert(key.clone(), store).is_some() {
            self.order.retain(|k| k != &key);
            self.order.push_back(key);
            return;
        }
        self.order.push_back(key);
        while self.map.len() > self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
    }

    fn remove(&mut self, key: &Path) {
        if self.map.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }

    fn retain(&mut self, mut predicate: impl FnMut(&PathBuf, &mut Arc<FolderRedbStore>) -> bool) {
        self.map.retain(&mut predicate);
        self.order.retain(|k| self.map.contains_key(k));
    }

    fn find_by_file_name(&self, expected_file: &str) -> Vec<(PathBuf, Arc<FolderRedbStore>)> {
        self.map
            .iter()
            .filter(|(k, _)| k.file_name().and_then(|n| n.to_str()) == Some(expected_file))
            .map(|(k, s)| (k.clone(), Arc::clone(s)))
            .collect()
    }
}

/// プロセス全体で共有するオンメモリ・redbストアレジストリ（高頻度な読み出しを並列化するため RwLock を使用）
pub(super) static REDB_STORES: OnceLock<RwLock<StoreRegistry>> = OnceLock::new();
/// アンロード後も他スレッドが保持中の `Arc<FolderRedbStore>` を追跡し、二重オープン (`DatabaseAlreadyOpen`) を防ぐ
static REDB_WEAK_STORES: OnceLock<RwLock<HashMap<PathBuf, Weak<FolderRedbStore>>>> =
    OnceLock::new();

/// 同一 `.redb` ファイルの同時オープン競合のみを直列化するためのパス単位ロック
static REDB_OPEN_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> =
    OnceLock::new();

fn get_path_open_lock(key: &Path) -> Arc<Mutex<()>> {
    let locks = REDB_OPEN_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(weak) = map.get(key) {
        if let Some(arc) = weak.upgrade() {
            return arc;
        }
    }
    let arc = Arc::new(Mutex::new(()));
    map.insert(key.to_path_buf(), Arc::downgrade(&arc));
    if map.len() > 256 {
        map.retain(|_, w| w.strong_count() > 0);
    }
    arc
}

fn register_store(key: PathBuf, store: Arc<FolderRedbStore>) {
    let weak_reg = REDB_WEAK_STORES.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut wmap) = weak_reg.write() {
        wmap.insert(key.clone(), Arc::downgrade(&store));
        if wmap.len() > 256 {
            wmap.retain(|_, w| w.strong_count() > 0);
        }
    }
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    if let Ok(mut reg) = registry.write() {
        reg.insert(key, store);
    }
}

fn try_upgrade_weak_store(key: &Path) -> Option<Arc<FolderRedbStore>> {
    let weak_reg = REDB_WEAK_STORES.get_or_init(|| RwLock::new(HashMap::new()));
    let wmap = weak_reg.read().ok()?;
    wmap.get(key).and_then(|w| w.upgrade())
}

#[inline]
fn normalize_store_key(path: &Path) -> PathBuf {
    PathBuf::from(crate::normalize_folder_path(path))
}

/// 既にディスク上に .redb ファイルが存在する場合のみオープンする（存在しない場合は空ファイルを作らず None を返す）
pub fn get_existing_redb_store(db_path: &Path) -> Option<Arc<FolderRedbStore>> {
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    let key = normalize_store_key(db_path);

    // 1. 共有ロックでの高速キャッシュヒット確認
    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        if let Ok(mut reg) = registry.try_write() {
            reg.touch(&key);
        }
        return Some(store);
    }

    // 2. キャッシュミス時はパス単位ロックのみ取得し、グローバルロック外で FolderRedbStore::open を実行
    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().ok()?;

    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        return Some(store);
    }

    if !db_path.exists() {
        if let Ok(mut reg) = registry.write() {
            reg.remove(&key);
        }
        return None;
    }

    if let Some(alive) = try_upgrade_weak_store(&key) {
        if let Ok(mut reg) = registry.write() {
            reg.insert(key, Arc::clone(&alive));
        }
        return Some(alive);
    }

    let store = Arc::new(FolderRedbStore::open(db_path).ok()?);
    register_store(key, Arc::clone(&store));
    Some(store)
}

/// 実際にサムネイルを書き込む際にのみ .redb ファイルをオープン（未作成なら新規作成）する
pub fn get_or_create_redb_store(db_path: &Path) -> CoreResult<Arc<FolderRedbStore>> {
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    let key = normalize_store_key(db_path);

    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        if let Ok(mut reg) = registry.try_write() {
            reg.touch(&key);
        }
        return Ok(store);
    }

    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().map_err(|_| {
        CoreError::Io(std::io::Error::other("Failed to lock redb path open mutex"))
    })?;

    if let Some(store) = registry.read().ok().and_then(|reg| reg.get(&key)) {
        return Ok(store);
    }

    if let Some(alive) = try_upgrade_weak_store(&key) {
        let mut reg = registry.write().map_err(|_| {
            CoreError::Io(std::io::Error::other("Failed to lock redb store registry"))
        })?;
        reg.insert(key, Arc::clone(&alive));
        return Ok(alive);
    }

    let store = Arc::new(FolderRedbStore::open(db_path)?);
    register_store(key, Arc::clone(&store));
    Ok(store)
}

fn has_live_weak_store(key: &Path) -> bool {
    let Some(weak_reg) = REDB_WEAK_STORES.get() else {
        return false;
    };
    weak_reg
        .read()
        .ok()
        .and_then(|wmap| wmap.get(key).map(|w| w.strong_count() > 0))
        .unwrap_or(false)
}

fn remove_dead_weak_store(key: &Path) {
    if let Some(weak_reg) = REDB_WEAK_STORES.get() {
        if let Ok(mut wmap) = weak_reg.write() {
            if wmap.get(key).is_some_and(|w| w.strong_count() == 0) {
                wmap.remove(key);
            }
        }
    }
}

/// 呼び出し元が既に `path_open_lock` を保持した状態で、空判定・残存参照確認・レジストリ解除・削除を原子的に行う。
fn remove_redb_store_if_empty_locked(key: &Path, store: Arc<FolderRedbStore>) -> bool {
    let is_empty = {
        let _write_guard = store.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let empty = store.is_empty();
        if !empty {
            return false;
        }
        // `write_lock` 保持中に強参照レジストリから外すことで、書き込みと削除の TOCTOU 競合を防ぐ
        if let Some(registry) = REDB_STORES.get() {
            if let Ok(mut reg) = registry.write() {
                reg.remove(key);
            }
        }
        empty
    };
    let _ = is_empty;
    let real_path = store.db_path.clone();
    // 呼び出し元の `store` 以外に保持者がいる場合は `REDB_WEAK_STORES` を維持して `DatabaseAlreadyOpen` を防ぐ
    if Arc::strong_count(&store) > 1 {
        drop(store);
        return false;
    }
    drop(store);
    if has_live_weak_store(key) {
        return false;
    }
    if real_path.exists() && fs::remove_file(&real_path).is_err() {
        return false;
    }
    remove_dead_weak_store(key);
    true
}

/// ストアが空かつ他スレッドからの参照が残っていない場合のみ、レジストリ解除と DB ファイル削除を原子的に行う。
/// 他スレッドが `Arc<FolderRedbStore>` を保持している場合は `REDB_WEAK_STORES` を維持して二重オープンを防ぐ。
pub fn remove_redb_store_if_empty(db_path: &Path, store: Arc<FolderRedbStore>) -> bool {
    let key = normalize_store_key(db_path);
    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());
    remove_redb_store_if_empty_locked(&key, store)
}

/// 指定された .redb ファイルをオンメモリレジストリから解放し、ディスクからも削除する。
/// 他スレッドが `Arc<FolderRedbStore>` を保持中の場合は `REDB_WEAK_STORES` と DB ファイルを維持して `DatabaseAlreadyOpen` を防ぐ。
pub fn remove_redb_file(db_path: &Path) {
    let key = normalize_store_key(db_path);
    let path_lock = get_path_open_lock(&key);
    let _open_guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(registry) = REDB_STORES.get() {
        if let Ok(mut reg) = registry.write() {
            reg.remove(&key);
        }
    }
    if has_live_weak_store(&key) {
        return;
    }
    if db_path.exists() && fs::remove_file(db_path).is_err() {
        return;
    }
    remove_dead_weak_store(&key);
}

/// キャッシュディレクトリ内の全 redb ファイルをレジストリからアンロードする。
/// 他スレッドが保持中の `Weak<FolderRedbStore>` は残して二重オープン (`DatabaseAlreadyOpen`) を防ぐ。
pub fn clear_cache_stores(cache_dir: &Path) -> CoreResult<()> {
    let norm_cache = normalize_store_key(cache_dir);
    let registry = REDB_STORES.get_or_init(|| RwLock::new(StoreRegistry::new(MAX_OPEN_REDB_STORES)));
    let mut reg = registry.write().map_err(|_| {
        CoreError::Io(std::io::Error::other(
            "Failed to lock redb store registry for clear_cache",
        ))
    })?;
    reg.retain(|k, _| !k.starts_with(&norm_cache));
    drop(reg);
    if let Some(weak_reg) = REDB_WEAK_STORES.get() {
        if let Ok(mut wmap) = weak_reg.write() {
            wmap.retain(|k, w| !k.starts_with(&norm_cache) || w.strong_count() > 0);
        }
    }
    Ok(())
}

/// 指定した folder_hash に一致するストアをレジストリ（必要なら `cache_dir` 配下の未ロード `.redb` も開いて）から検索し、指定キー群を一括削除。空になった場合は実パスでファイルを削除する
pub fn remove_keys_by_folder_hash_in_cache(
    cache_dir: Option<&Path>,
    folder_hash: &str,
    keys: &[String],
) {
    if keys.is_empty() {
        return;
    }
    let expected_file = format!("{}.redb", folder_hash);
    let mut targets: Vec<(PathBuf, Arc<FolderRedbStore>)> = if let Some(registry) = REDB_STORES.get()
    {
        if let Ok(reg) = registry.read() {
            reg.find_by_file_name(&expected_file)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    if targets.is_empty() {
        if let Some(cd) = cache_dir {
            let db_path = cd.join(&expected_file);
            if let Some(store) = get_existing_redb_store(&db_path) {
                targets.push((normalize_store_key(&db_path), store));
            }
        }
    }

    for (p, store) in targets {
        let path_lock = get_path_open_lock(&p);
        let _guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = store.remove_many(keys);
        remove_redb_store_if_empty_locked(&p, store);
    }
}

/// 指定した folder_hash に一致するストアをオンメモリレジストリから検索し、指定キー群を一括削除。空になった場合はファイルを削除する
pub fn remove_keys_by_folder_hash(folder_hash: &str, keys: &[String]) {
    remove_keys_by_folder_hash_in_cache(None, folder_hash, keys);
}

/// 現在のアクティブな本棚 DB 以外の古い FolderRedbStore をオンメモリレジストリから解放する（フォルダ遷移時のメモリ解放）
pub fn retain_active_store(active_db_path: &Path) {
    if let Some(registry) = REDB_STORES.get() {
        if let Ok(mut reg) = registry.write() {
            let norm_active = normalize_store_key(active_db_path);
            reg.retain(|p, _| p == &norm_active);
        }
    }
}

/// レジストリの保持ストア数を返す（診断用）
pub(super) fn registry_store_counts() -> (usize, usize) {
    let strong_stores = REDB_STORES
        .get()
        .and_then(|r| r.read().ok().map(|reg| reg.map.len()))
        .unwrap_or(0);
    let alive_weak_stores = REDB_WEAK_STORES
        .get()
        .and_then(|r| {
            r.read()
                .ok()
                .map(|wmap| wmap.values().filter(|w| w.strong_count() > 0).count())
        })
        .unwrap_or(0);
    (strong_stores, alive_weak_stores)
}
