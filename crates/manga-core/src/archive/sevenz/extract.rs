//! 7z ブロックからの単一エントリ・先頭プレフィックス抽出ヘルパー

use std::io::{Read, Seek};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use sevenz_rust2::{Archive, BlockDecoder, Password};

use crate::error::{CoreError, CoreResult};

use super::super::zip::read_entry_limited;
use super::solid::{drain_entry_cancellable, read_entry_limited_cancellable};
use super::{map_sevenz_error, CANCELLED_ERR_MSG, SEVENZ_MEMORY_LIMIT_KB};

/// 非キャンセル高速抽出経路でターゲット前に読み飛ばす非対象エントリ累積バイト数の上限（256 MB）
const SEVENZ_FAST_SKIP_MAX_BYTES: u64 = 256 * 1024 * 1024;

/// 指定ブロックから単一ファイルエントリをキャンセル＆物理上限付きで抽出する（対象読了後即 Early Exit）
pub(super) fn extract_single_entry_from_block_cancellable<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    target_file_index: usize,
    max_size: u64,
    path: &Path,
    cancel_flag: &AtomicBool,
) -> CoreResult<Vec<u8>> {
    let start_file_index = *archive
        .stream_map
        .block_first_file_index
        .get(block_index)
        .ok_or_else(|| {
            CoreError::SevenZ(format!("Missing block_first_file_index: {}", block_index))
        })?;

    let password = Password::empty();
    let decoder = BlockDecoder::new_with_memory_limit(
        1,
        SEVENZ_MEMORY_LIMIT_KB,
        block_index,
        archive,
        &password,
        source,
    );

    let mut local_idx: usize = 0;
    let mut extracted: Option<Vec<u8>> = None;
    let mut captured_err: Option<CoreError> = None;

    let decode_res = decoder.for_each_entries(&mut |entry, mut reader| {
        if cancel_flag.load(Ordering::Acquire) {
            captured_err = Some(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
            return Ok(false);
        }
        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if file_index == target_file_index {
            let declared_size = entry.size();
            if declared_size > max_size {
                captured_err = Some(CoreError::ZipBombDetected {
                    entry_name: entry.name().to_string(),
                    max_size,
                });
                return Ok(false);
            }
            match read_entry_limited_cancellable(
                &mut reader,
                entry.name(),
                declared_size,
                max_size,
                cancel_flag,
            ) {
                Ok(bytes) => extracted = Some(bytes),
                Err(e) => captured_err = Some(e),
            }
            return Ok(false);
        }

        if entry.has_stream() {
            if let Err(e) = drain_entry_cancellable(&mut reader, cancel_flag) {
                if cancel_flag.load(Ordering::Acquire) {
                    captured_err = Some(CoreError::Io(std::io::Error::other(CANCELLED_ERR_MSG)));
                } else {
                    captured_err = Some(CoreError::Io(e));
                }
                return Ok(false);
            }
        }

        Ok(true)
    });

    if let Some(err) = captured_err {
        return Err(err);
    }
    decode_res.map_err(|e| map_sevenz_error(e, path))?;

    extracted.ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))
}

/// 残りスキップ予算を消費しながら非対象エントリを読み飛ばす（時間ベース DoS 防止）
fn drain_entry_limited<R: Read + ?Sized>(
    reader: &mut R,
    entry_name: &str,
    remaining_skip_budget: &mut u64,
    max_skip_bytes: u64,
) -> CoreResult<()> {
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        let n_u64 = n as u64;
        if n_u64 > *remaining_skip_budget {
            return Err(CoreError::ZipBombDetected {
                entry_name: entry_name.to_string(),
                max_size: max_skip_bytes,
            });
        }
        *remaining_skip_budget -= n_u64;
    }
}

/// 指定ブロックから単一ファイルエントリを物理上限付きで抽出する（サムネイル・動画プレビュー用: 対象読了後即 Early Exit）
pub(super) fn extract_single_entry_from_block<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    target_file_index: usize,
    max_size: u64,
    path: &Path,
) -> CoreResult<Vec<u8>> {
    extract_single_entry_from_block_with_skip_limit(
        archive,
        source,
        block_index,
        target_file_index,
        max_size,
        SEVENZ_FAST_SKIP_MAX_BYTES,
        path,
    )
}

pub(super) fn extract_single_entry_from_block_with_skip_limit<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    target_file_index: usize,
    max_size: u64,
    max_skip_bytes: u64,
    path: &Path,
) -> CoreResult<Vec<u8>> {
    let start_file_index = *archive
        .stream_map
        .block_first_file_index
        .get(block_index)
        .ok_or_else(|| {
            CoreError::SevenZ(format!("Missing block_first_file_index: {}", block_index))
        })?;

    let password = Password::empty();
    let decoder = BlockDecoder::new_with_memory_limit(
        1,
        SEVENZ_MEMORY_LIMIT_KB,
        block_index,
        archive,
        &password,
        source,
    );

    let mut local_idx: usize = 0;
    let mut extracted: Option<Vec<u8>> = None;
    let mut captured_err: Option<CoreError> = None;
    let mut remaining_skip_budget = max_skip_bytes;

    let decode_res = decoder.for_each_entries(&mut |entry, mut reader| {
        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if file_index == target_file_index {
            let declared_size = entry.size();
            if declared_size > max_size {
                captured_err = Some(CoreError::ZipBombDetected {
                    entry_name: entry.name().to_string(),
                    max_size,
                });
                return Ok(false);
            }
            match read_entry_limited(&mut reader, entry.name(), declared_size, max_size) {
                Ok(bytes) => extracted = Some(bytes),
                Err(e) => captured_err = Some(e),
            }
            return Ok(false);
        }

        if let Err(e) = drain_entry_limited(
            &mut reader,
            entry.name(),
            &mut remaining_skip_budget,
            max_skip_bytes,
        ) {
            captured_err = Some(e);
            return Ok(false);
        }

        Ok(true)
    });

    if let Some(err) = captured_err {
        return Err(err);
    }
    decode_res.map_err(|e| map_sevenz_error(e, path))?;

    extracted.ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))
}

/// 指定ブロックから単一ファイルエントリの先頭 `prefix_len` バイトのみ抽出する（寸法取得用）
pub(super) fn extract_entry_prefix_from_block<R: Read + Seek>(
    archive: &Archive,
    source: &mut R,
    block_index: usize,
    target_file_index: usize,
    prefix_len: u64,
    path: &Path,
) -> CoreResult<Vec<u8>> {
    let start_file_index = *archive
        .stream_map
        .block_first_file_index
        .get(block_index)
        .ok_or_else(|| {
            CoreError::SevenZ(format!("Missing block_first_file_index: {}", block_index))
        })?;

    let password = Password::empty();
    let decoder = BlockDecoder::new_with_memory_limit(
        1,
        SEVENZ_MEMORY_LIMIT_KB,
        block_index,
        archive,
        &password,
        source,
    );

    let mut local_idx: usize = 0;
    let mut header_buf: Option<Vec<u8>> = None;
    let mut captured_err: Option<CoreError> = None;
    let mut remaining_skip_budget = SEVENZ_FAST_SKIP_MAX_BYTES;

    let decode_res = decoder.for_each_entries(&mut |entry, mut reader| {
        let file_index = start_file_index + local_idx;
        local_idx += 1;

        if file_index == target_file_index {
            let mut buf = Vec::with_capacity(prefix_len as usize);
            let _ = reader.take(prefix_len).read_to_end(&mut buf);
            header_buf = Some(buf);
            return Ok(false);
        }

        if let Err(e) = drain_entry_limited(
            &mut reader,
            entry.name(),
            &mut remaining_skip_budget,
            SEVENZ_FAST_SKIP_MAX_BYTES,
        ) {
            captured_err = Some(e);
            return Ok(false);
        }

        Ok(true)
    });

    if let Some(err) = captured_err {
        return Err(err);
    }
    decode_res.map_err(|e| map_sevenz_error(e, path))?;
    header_buf.ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))
}
