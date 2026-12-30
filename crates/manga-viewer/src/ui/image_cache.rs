use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::Arc;

use gpui::{RenderImage, Window};
use parking_lot::Mutex;

/// 1フレームの `drain(window)` で解放する最大テクスチャ枚数（直接ドロップせず段階的に `Window::drop_image` を呼ぶ）
const MAX_GC_DRAIN_PER_FRAME: usize = 128;

/// GPUI の DirectX 11 テクスチャアトラスから破棄済み `RenderImage` を確実に解放するための回収キュー。
/// `Window::drop_image` はメイン UI スレッドかつ `&mut Window` が必要であるため、退避画像をここへ積み
/// 毎フレーム `drain(window)` で `Window::drop_image` 経由で解放する。
#[derive(Clone, Default)]
pub struct TextureGcQueue {
    pending: Arc<Mutex<VecDeque<Arc<RenderImage>>>>,
}

impl TextureGcQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// 破棄予定の画像を回収キューへ積む（直接ドロップせず必ず `drain(window)` 経由で解放する）
    pub fn push(&self, img: Arc<RenderImage>) {
        let mut guard = self.pending.lock();
        guard.push_back(img);
        #[cfg(feature = "perf-log")]
        crate::platform::perf_log::set_gc_pending(guard.len());
    }

    /// 複数枚の画像をまとめて回収キューへ積む
    pub fn push_all<I: IntoIterator<Item = Arc<RenderImage>>>(&self, images: I) {
        let mut guard = self.pending.lock();
        guard.extend(images);
        #[cfg(feature = "perf-log")]
        crate::platform::perf_log::set_gc_pending(guard.len());
    }

    /// 溜まった画像を `Window::drop_image` 経由で GPU アトラスから段階解放する
    pub fn drain(&self, window: &mut Window) {
        let items: Vec<Arc<RenderImage>> = {
            let mut guard = self.pending.lock();
            if guard.is_empty() {
                return;
            }
            let count = guard.len().min(MAX_GC_DRAIN_PER_FRAME);
            let drained = guard.drain(0..count).collect();
            #[cfg(feature = "perf-log")]
            crate::platform::perf_log::set_gc_pending(guard.len());
            drained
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

/// 容量上限付きの O(1) LRU 画像キャッシュ。退避・削除・クリア時に必ず `TextureGcQueue` へ画像を渡す。
pub struct ManagedImageCache<K> {
    capacity: usize,
    map: HashMap<K, (Arc<RenderImage>, u64)>,
    order: VecDeque<(K, u64)>,
    next_gen: u64,
    gc: TextureGcQueue,
}

impl<K: Eq + Hash + Clone> ManagedImageCache<K> {
    pub fn new(capacity: usize, gc: TextureGcQueue) -> Self {
        Self {
            capacity: capacity.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
            next_gen: 0,
            gc,
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    #[cfg(feature = "perf-log")]
    pub fn diag_stats(&self) -> (usize, usize, usize) {
        (self.map.len(), self.map.capacity(), self.order.len())
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    pub fn get(&mut self, key: &K) -> Option<Arc<RenderImage>> {
        let gen = self.bump_gen();
        let entry = self.map.get_mut(key)?;
        entry.1 = gen;
        let val = Arc::clone(&entry.0);
        self.order.push_back((key.clone(), gen));
        self.compact_order_if_needed();
        Some(val)
    }

    pub fn peek(&self, key: &K) -> Option<&Arc<RenderImage>> {
        self.map.get(key).map(|(img, _)| img)
    }

    pub fn insert(&mut self, key: K, img: Arc<RenderImage>) {
        let gen = self.bump_gen();
        let new_ptr = Arc::as_ptr(&img);
        if let Some((old, _)) = self.map.insert(key.clone(), (img, gen)) {
            if !std::ptr::eq(Arc::as_ptr(&old), new_ptr) {
                self.gc.push(old);
            }
            self.order.push_back((key, gen));
            self.compact_order_if_needed();
            return;
        }
        self.order.push_back((key, gen));
        while self.map.len() > self.capacity {
            if let Some((evicted_key, evicted_gen)) = self.order.pop_front() {
                let is_current = self
                    .map
                    .get(&evicted_key)
                    .is_some_and(|(_, cur_gen)| *cur_gen == evicted_gen);
                if is_current {
                    if let Some((evicted_img, _)) = self.map.remove(&evicted_key) {
                        self.gc.push(evicted_img);
                    }
                }
            } else {
                break;
            }
        }
        self.compact_order_if_needed();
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
            if let Some((img, _)) = self.map.remove(&k) {
                self.gc.push(img);
            }
        }
        self.compact_order_if_needed();
    }

    pub fn clear(&mut self) {
        if self.map.is_empty() {
            return;
        }
        let images = self.map.drain().map(|(_, (v, _))| v);
        self.gc.push_all(images);
        self.order.clear();
    }

    pub fn remove(&mut self, key: &K) -> bool {
        if let Some((img, _)) = self.map.remove(key) {
            self.gc.push(img);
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
        let Some((img, _)) = self.map.remove(old_key) else {
            self.remove(&new_key);
            return;
        };
        let gen = self.bump_gen();
        if let Some((existing_new, _)) = self.map.insert(new_key.clone(), (img, gen)) {
            self.gc.push(existing_new);
        }
        self.order.push_back((new_key, gen));
        self.compact_order_if_needed();
    }

    /// 複数キーをスワップ・チェーン対応で一括付け替えする。
    /// 対象となる元キーの画像を先にすべて退避してから新キーへ挿入することで、
    /// スワップ時の中間上書きによる GC 破棄・取り違えを防ぐ。
    pub fn rename_keys_batch(&mut self, renames: &[(K, K)]) {
        if renames.is_empty() {
            return;
        }
        let mut moved = Vec::with_capacity(renames.len());
        let mut removed_targets = Vec::new();
        for (old_key, new_key) in renames {
            if old_key == new_key {
                continue;
            }
            if let Some((img, _)) = self.map.remove(old_key) {
                moved.push((new_key.clone(), img));
            } else {
                removed_targets.push(new_key.clone());
            }
        }
        let moved_keys: HashSet<&K> = moved.iter().map(|(k, _)| k).collect();
        for target in removed_targets {
            if !moved_keys.contains(&target) {
                self.remove(&target);
            }
        }
        for (new_key, img) in moved {
            let gen = self.bump_gen();
            if let Some((existing_new, _)) = self.map.insert(new_key.clone(), (img, gen)) {
                self.gc.push(existing_new);
            }
            self.order.push_back((new_key, gen));
        }
        self.compact_order_if_needed();
    }

    fn bump_gen(&mut self) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1);
        self.next_gen
    }

    fn compact_order_if_needed(&mut self) {
        let limit = self.capacity.saturating_mul(8).saturating_add(64);
        if self.order.len() > limit {
            self.order.retain(|(k, g)| {
                self.map
                    .get(k)
                    .is_some_and(|(_, cur_gen)| *cur_gen == *g)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_util::bgra_buffer_to_render_image;

    #[test]
    fn evicts_least_recently_used_and_removed_to_gc_queue() {
        let gc = TextureGcQueue::new();
        let mut cache = ManagedImageCache::new(2, gc.clone());
        let i1 = bgra_buffer_to_render_image(1, 1, vec![0, 0, 0, 255]).unwrap();
        let i2 = bgra_buffer_to_render_image(1, 1, vec![1, 1, 1, 255]).unwrap();
        let i3 = bgra_buffer_to_render_image(1, 1, vec![2, 2, 2, 255]).unwrap();

        cache.insert(1usize, i1);
        cache.insert(2usize, i2);
        assert_eq!(gc.pending_len(), 0);
        // 1 にアクセスして最新化し、LRU である 2 が追い出されることを確認する
        assert!(cache.get(&1).is_some());
        cache.insert(3usize, i3);
        assert_eq!(gc.pending_len(), 1);
        assert!(cache.peek(&1).is_some());
        assert!(cache.peek(&2).is_none());
        assert!(cache.peek(&3).is_some());

        // rename_key は GC 退避せず新キーへ移動すること
        cache.rename_key(&1, 10);
        assert!(cache.peek(&1).is_none());
        assert!(cache.peek(&10).is_some());
        assert_eq!(gc.pending_len(), 1);

        // remove で 1 件 GC 退避されること
        assert!(cache.remove(&10));
        assert_eq!(gc.pending_len(), 2);

        cache.clear();
        assert_eq!(gc.pending_len(), 3);
    }

    #[test]
    fn rename_keys_batch_handles_swap_and_chain_without_gc_loss() {
        let gc = TextureGcQueue::new();
        let mut cache = ManagedImageCache::new(4, gc.clone());
        let img_a = bgra_buffer_to_render_image(1, 1, vec![10, 0, 0, 255]).unwrap();
        let img_b = bgra_buffer_to_render_image(1, 1, vec![20, 0, 0, 255]).unwrap();
        let img_c = bgra_buffer_to_render_image(1, 1, vec![30, 0, 0, 255]).unwrap();

        cache.insert("a", img_a.clone());
        cache.insert("b", img_b.clone());
        cache.insert("c", img_c.clone());

        // スワップ (a <-> b) で上書き GC 破棄・取り違えが発生しないこと
        cache.rename_keys_batch(&[("a", "b"), ("b", "a")]);
        assert_eq!(gc.pending_len(), 0);
        assert!(Arc::ptr_eq(cache.peek(&"b").unwrap(), &img_a));
        assert!(Arc::ptr_eq(cache.peek(&"a").unwrap(), &img_b));
        assert!(Arc::ptr_eq(cache.peek(&"c").unwrap(), &img_c));

        // 3 要素サイクル (a -> b -> c -> a)
        cache.rename_keys_batch(&[("a", "b"), ("b", "c"), ("c", "a")]);
        assert_eq!(gc.pending_len(), 0);
        assert!(Arc::ptr_eq(cache.peek(&"b").unwrap(), &img_b));
        assert!(Arc::ptr_eq(cache.peek(&"c").unwrap(), &img_a));
        assert!(Arc::ptr_eq(cache.peek(&"a").unwrap(), &img_c));

        // 未キャッシュ元キーを含むチェーン (unseen -> b, b -> d) では元の b の画像が d へ移ること
        cache.rename_keys_batch(&[("unseen", "b"), ("b", "d")]);
        assert_eq!(gc.pending_len(), 0);
        assert!(cache.peek(&"b").is_none());
        assert!(Arc::ptr_eq(cache.peek(&"d").unwrap(), &img_b));

        // 未キャッシュ元キーが既存キーを上書きする場合のみ GC 退避されること
        cache.rename_keys_batch(&[("missing", "c")]);
        assert_eq!(gc.pending_len(), 1);
        assert!(cache.peek(&"c").is_none());
    }

    #[test]
    fn insert_same_arc_does_not_gc_live_texture() {
        let gc = TextureGcQueue::new();
        let mut cache = ManagedImageCache::new(4, gc.clone());
        let img = bgra_buffer_to_render_image(1, 1, vec![42, 0, 0, 255]).unwrap();

        cache.insert("k", img.clone());
        cache.insert("k", img.clone());
        assert_eq!(gc.pending_len(), 0);
        assert!(Arc::ptr_eq(cache.peek(&"k").unwrap(), &img));

        let other = bgra_buffer_to_render_image(1, 1, vec![99, 0, 0, 255]).unwrap();
        cache.insert("k", other.clone());
        assert_eq!(gc.pending_len(), 1);
        assert!(Arc::ptr_eq(cache.peek(&"k").unwrap(), &other));
    }
}
