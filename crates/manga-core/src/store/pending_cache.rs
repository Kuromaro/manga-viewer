//! 未コミットサムネイルおよび動画キャプチャ待ちメタデータの一時 FIFO キャッシュ

use std::collections::{HashMap, VecDeque};
use std::sync::{OnceLock, RwLock};

use super::registry::registry_store_counts;

/// 挿入順（FIFO）で上限管理する汎用オンメモリ一時キャッシュ
pub(super) struct FifoCache<V> {
    map: HashMap<String, V>,
    order: VecDeque<String>,
    capacity: usize,
}

impl<V: Clone> FifoCache<V> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }

    pub(super) fn insert(&mut self, key: String, value: V) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.map.entry(key.clone()) {
            e.insert(value);
            return;
        }
        while self.map.len() >= self.capacity {
            if let Some(oldest_key) = self.order.pop_front() {
                if self.map.remove(&oldest_key).is_some() {
                    break;
                }
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    pub(super) fn remove(&mut self, key: &str) {
        if self.map.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

/// 生成中バッチの未コミットサムネイル生バイト列を一時保持するオンメモリバッファ（トークン -> JPEGバイト列）
static PENDING_THUMBNAIL_BYTES: OnceLock<RwLock<FifoCache<Vec<u8>>>> = OnceLock::new();
/// ペンディングキャッシュの最大保持件数（チャンクコミット併用で溢れを防止）
const MAX_PENDING_THUMBNAILS: usize = 1024;

/// 動画キャプチャ待ち書籍の確定メタデータを一時保持するオンメモリバッファ（thumb_key -> (page_count, media_type)）
static PENDING_BOOK_META: OnceLock<RwLock<FifoCache<(u32, u8)>>> = OnceLock::new();

/// バッチコミット待ちのサムネイル JPEG バイト列をオンメモリバッファから取得する
pub fn get_pending_thumbnail_bytes(token: &str) -> Option<Vec<u8>> {
    let registry =
        PENDING_THUMBNAIL_BYTES.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    registry.read().ok()?.get(token).cloned()
}

/// バッチコミット待ちのサムネイル JPEG バイト列をオンメモリバッファへ登録する
pub fn insert_pending_thumbnail_bytes(token: String, bytes: Vec<u8>) {
    let registry =
        PENDING_THUMBNAIL_BYTES.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        cache.insert(token, bytes);
    }
}

/// コミット完了またはキャンセルされたトークン群をオンメモリバッファから削除する
pub fn remove_pending_thumbnail_bytes(tokens: &[String]) {
    let registry =
        PENDING_THUMBNAIL_BYTES.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        for t in tokens {
            cache.remove(t);
        }
    }
}

/// 動画キャプチャ待ち書籍の確定メタデータ `(page_count, media_type)` を取得する
pub fn get_pending_book_meta(thumb_key: &str) -> Option<(u32, u8)> {
    let registry =
        PENDING_BOOK_META.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    registry.read().ok()?.get(thumb_key).copied()
}

/// 動画キャプチャ待ち書籍の確定メタデータ `(page_count, media_type)` を一時登録する
pub fn insert_pending_book_meta(thumb_key: String, page_count: u32, media_type: u8) {
    let registry =
        PENDING_BOOK_META.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        cache.insert(thumb_key, (page_count, media_type));
    }
}

/// コミット完了した書籍の確定メタデータを一時バッファから削除する
pub fn remove_pending_book_meta(keys: &[&str]) {
    let registry =
        PENDING_BOOK_META.get_or_init(|| RwLock::new(FifoCache::new(MAX_PENDING_THUMBNAILS)));
    if let Ok(mut cache) = registry.write() {
        for k in keys {
            cache.remove(k);
        }
    }
}

/// 保留中のサムネイル一時バッファおよび未コミットメタデータを全クリアする（フォルダ遷移時のメモリ解放）
pub fn clear_all_pending_thumbnails() {
    if let Some(registry) = PENDING_THUMBNAIL_BYTES.get() {
        if let Ok(mut map) = registry.write() {
            map.clear();
        }
    }
    if let Some(registry) = PENDING_BOOK_META.get() {
        if let Ok(mut map) = registry.write() {
            map.clear();
        }
    }
}

/// 診断用: オンメモリ redb ストアレジストリおよびペンディングバッファの保持状況を返す。
/// 戻り値: `(strong_stores, alive_weak_stores, pending_thumb_count, pending_thumb_bytes, pending_thumb_map_cap)`
pub fn store_registry_stats() -> (usize, usize, usize, usize, usize) {
    let (strong_stores, alive_weak_stores) = registry_store_counts();
    let (pending_thumb_count, pending_thumb_bytes, pending_thumb_map_cap) = PENDING_THUMBNAIL_BYTES
        .get()
        .and_then(|r| {
            r.read().ok().map(|cache| {
                let bytes = cache.map.values().map(Vec::len).sum();
                (cache.map.len(), bytes, cache.map.capacity())
            })
        })
        .unwrap_or((0, 0, 0));
    (
        strong_stores,
        alive_weak_stores,
        pending_thumb_count,
        pending_thumb_bytes,
        pending_thumb_map_cap,
    )
}

#[cfg(test)]
pub(crate) static PENDING_META_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
