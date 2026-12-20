use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::Arc;

use gpui::{RenderImage, Window};
use parking_lot::Mutex;

/// ウィンドウ最小化等で `drain` が停止した際に無制限なメモリ蓄積を防ぐ上限
const MAX_PENDING_GC_IMAGES: usize = 128;

/// GPUI の DirectX 11 テクスチャアトラスから破棄済み `RenderImage` を確実に解放するための回収キュー。
/// `Window::drop_image` はメイン UI スレッドかつ `&mut Window` が必要であるため、退避画像をここへ積み
/// 毎フレーム `drain(window)` で一括解放する。
#[derive(Clone, Default)]
pub struct TextureGcQueue {
    pending: Arc<Mutex<VecDeque<Arc<RenderImage>>>>,
}

impl TextureGcQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// 破棄予定の画像を回収キューへ積む（上限超過時は古い要素から直接ドロップしメモリ枯渇を防止）
    pub fn push(&self, img: Arc<RenderImage>) {
        let mut guard = self.pending.lock();
        guard.push_back(img);
        if guard.len() > MAX_PENDING_GC_IMAGES {
            let excess = guard.len() - MAX_PENDING_GC_IMAGES;
            guard.drain(0..excess);
        }
    }

    /// 複数枚の画像をまとめて回収キューへ積む
    pub fn push_all<I: IntoIterator<Item = Arc<RenderImage>>>(&self, images: I) {
        let mut guard = self.pending.lock();
        guard.extend(images);
        if guard.len() > MAX_PENDING_GC_IMAGES {
            let excess = guard.len() - MAX_PENDING_GC_IMAGES;
            guard.drain(0..excess);
        }
    }

    /// 溜まった画像を `Window::drop_image` 経由で GPU アトラスから解放する
    pub fn drain(&self, window: &mut Window) {
        let items = {
            let mut guard = self.pending.lock();
            if guard.is_empty() {
                return;
            }
            std::mem::take(&mut *guard)
        };
        for img in items {
            let _ = window.drop_image(img);
        }
    }

    /// テスト用: キュー内の未回収枚数を返す
    #[cfg(test)]
    pub fn pending_len(&self) -> usize {
        self.pending.lock().len()
    }
}

/// 容量上限付きの LRU 画像キャッシュ。退避・削除・クリア時に必ず `TextureGcQueue` へ画像を渡す。
pub struct ManagedImageCache<K> {
    capacity: usize,
    map: HashMap<K, Arc<RenderImage>>,
    order: VecDeque<K>,
    gc: TextureGcQueue,
}

impl<K: Eq + Hash + Clone> ManagedImageCache<K> {
    pub fn new(capacity: usize, gc: TextureGcQueue) -> Self {
        Self {
            capacity: capacity.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
            gc,
        }
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    pub fn get(&mut self, key: &K) -> Option<Arc<RenderImage>> {
        let val = self.map.get(key).cloned()?;
        self.touch(key);
        Some(val)
    }

    pub fn peek(&self, key: &K) -> Option<&Arc<RenderImage>> {
        self.map.get(key)
    }

    pub fn insert(&mut self, key: K, img: Arc<RenderImage>) {
        if let Some(old) = self.map.insert(key.clone(), img) {
            self.gc.push(old);
            self.touch(&key);
            return;
        }
        self.order.push_back(key);
        while self.map.len() > self.capacity {
            if let Some(evicted_key) = self.order.pop_front() {
                if let Some(evicted_img) = self.map.remove(&evicted_key) {
                    self.gc.push(evicted_img);
                }
            } else {
                break;
            }
        }
    }

    /// アンカーから遠い順に間引きする（リーダー先読みキャッシュ用）
    pub fn retain_by_distance<F>(&mut self, max_keep: usize, mut dist_fn: F)
    where
        F: FnMut(&K) -> usize,
    {
        if self.map.len() <= max_keep {
            return;
        }
        let mut keys: Vec<K> = self.map.keys().cloned().collect();
        keys.sort_by_key(|k| dist_fn(k));
        for k in keys.into_iter().skip(max_keep) {
            if let Some(img) = self.map.remove(&k) {
                self.gc.push(img);
            }
            self.order.retain(|x| x != &k);
        }
    }

    pub fn clear(&mut self) {
        if self.map.is_empty() {
            return;
        }
        let images = self.map.drain().map(|(_, v)| v);
        self.gc.push_all(images);
        self.order.clear();
    }

    pub fn remove(&mut self, key: &K) -> bool {
        if let Some(img) = self.map.remove(key) {
            self.gc.push(img);
            self.order.retain(|k| k != key);
            true
        } else {
            false
        }
    }

    /// GPU テクスチャを破棄せずキャッシュキーを移し替える（リネーム時用）。
    /// 移動先に古いエントリがあれば回収キューへ積む。
    pub fn rename_key(&mut self, old_key: &K, new_key: K) {
        if old_key == &new_key {
            return;
        }
        let Some(img) = self.map.remove(old_key) else {
            self.remove(&new_key);
            return;
        };
        self.order.retain(|k| k != old_key);
        if let Some(existing_new) = self.map.insert(new_key.clone(), img) {
            self.gc.push(existing_new);
        }
        self.touch(&new_key);
    }

    fn touch(&mut self, key: &K) {
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_util::bgra_buffer_to_render_image;

    #[test]
    fn evicts_oldest_to_gc_queue() {
        let gc = TextureGcQueue::new();
        let mut cache = ManagedImageCache::new(2, gc.clone());
        let i1 = bgra_buffer_to_render_image(1, 1, vec![0, 0, 0, 255]).unwrap();
        let i2 = bgra_buffer_to_render_image(1, 1, vec![1, 1, 1, 255]).unwrap();
        let i3 = bgra_buffer_to_render_image(1, 1, vec![2, 2, 2, 255]).unwrap();

        cache.insert(1usize, i1);
        cache.insert(2usize, i2);
        assert_eq!(gc.pending_len(), 0);
        cache.insert(3usize, i3);
        assert_eq!(gc.pending_len(), 1);
        assert!(cache.peek(&1).is_none());
        cache.clear();
        assert_eq!(gc.pending_len(), 3);
    }
}
