//! `redb` を用いた本棚フォルダ単位のサムネイル・メタデータ・書籍個別設定の永続化ストア。

mod pending_cache;
mod redb_store;
mod registry;

pub use pending_cache::{
    clear_all_pending_thumbnails, get_pending_book_meta, get_pending_thumbnail_bytes,
    insert_pending_book_meta, insert_pending_thumbnail_bytes, remove_pending_book_meta,
    remove_pending_thumbnail_bytes, store_registry_stats,
};
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use crate::layout::{FrontMatterSpec, ViewMode};
#[cfg(test)]
use pending_cache::FifoCache;
#[cfg(test)]
pub(crate) use pending_cache::PENDING_META_TEST_LOCK;
pub(crate) use redb_store::DHASH_SOLID_SENTINEL;
pub use redb_store::{
    BookSettings, CachedBookMeta, FolderRedbStore, ThumbnailBatchEntry, ThumbnailPutRecord,
};
pub use registry::{
    clear_cache_stores, get_existing_redb_store, get_or_create_redb_store,
    remove_keys_by_folder_hash, remove_keys_by_folder_hash_in_cache, remove_redb_file,
    remove_redb_store_if_empty, retain_active_store,
};
#[cfg(test)]
use registry::{StoreRegistry, MAX_OPEN_REDB_STORES, REDB_STORES};

#[cfg(test)]
#[path = "../store_tests.rs"]
mod tests;
