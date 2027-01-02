//! 7z / CB7 の高速先頭画像・動画抽出およびサムネイル・目録検査

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use sevenz_rust2::{Archive, Password};

use crate::error::{CoreError, CoreResult};
use crate::naming::natural_compare;

use super::super::{
    is_macos_system_entry, is_valid_static_image_entry, is_video_entry, ByteRangeSpec,
    FastInspectResult, MangaArchive, MediaRangeResult, MediaType, VideoPreviewRangeResult,
    MAX_ENTRY_UNCOMPRESSED_SIZE, MAX_VIDEO_UNCOMPRESSED_SIZE,
};
use super::extract::extract_single_entry_from_block;
use super::{ensure_not_encrypted, is_ugoira_json_name, map_sevenz_error, SEVENZ_MEMORY_LIMIT_KB};

/// 7z / CB7 から最初に見つかった有効な静止画バイト列を高速抽出する（Early Exit）
pub(crate) fn extract_first_sevenz_image_fast(path: &Path) -> CoreResult<Vec<u8>> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let archive = Archive::read_with_memory_limit(
        &mut reader,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| map_sevenz_error(e, path))?;

    ensure_not_encrypted(&archive, path)?;

    let target = archive
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            !f.is_directory()
                && !f.is_anti_item()
                && f.has_stream()
                && f.size() > 0
                && !is_macos_system_entry(f.name())
                && is_valid_static_image_entry(f.name())
        })
        .min_by(|(_, a), (_, b)| natural_compare(a.name(), b.name()))
        .map(|(idx, f)| (idx, f.size()));

    let Some((file_index, size)) = target else {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    };

    if size > MAX_ENTRY_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: archive.files[file_index].name().to_string(),
            max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
        });
    }

    let Some(block_index) = archive
        .stream_map
        .file_block_index
        .get(file_index)
        .copied()
        .flatten()
    else {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    };

    extract_single_entry_from_block(
        &archive,
        &mut reader,
        block_index,
        file_index,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
        path,
    )
}

/// 7z / CB7 から最初に見つかった動画バイト列を抽出する
pub(crate) fn extract_first_sevenz_video_fast(path: &Path) -> CoreResult<Option<Vec<u8>>> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let archive = Archive::read_with_memory_limit(
        &mut reader,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| map_sevenz_error(e, path))?;

    ensure_not_encrypted(&archive, path)?;

    let target = archive
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.is_directory() && !f.is_anti_item() && is_video_entry(f.name()))
        .min_by(|(_, a), (_, b)| natural_compare(a.name(), b.name()))
        .map(|(idx, _)| idx);

    let Some(file_index) = target else {
        return Ok(None);
    };

    let Some(block_index) = archive
        .stream_map
        .file_block_index
        .get(file_index)
        .copied()
        .flatten()
    else {
        return Ok(None);
    };

    let bytes = extract_single_entry_from_block(
        &archive,
        &mut reader,
        block_index,
        file_index,
        MAX_VIDEO_UNCOMPRESSED_SIZE,
        path,
    )?;
    Ok(Some(bytes))
}

/// 7z / CB7 から最初に見つかった動画の指定バイト範囲を抽出する
pub(crate) fn extract_first_sevenz_video_range(
    path: &Path,
    range: Option<ByteRangeSpec>,
) -> CoreResult<Option<VideoPreviewRangeResult>> {
    let Some(buffer) = extract_first_sevenz_video_fast(path)? else {
        return Ok(None);
    };
    let is_webm = buffer.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]);
    let range_result = MediaRangeResult::from_full_bytes(buffer, range);
    Ok(Some(VideoPreviewRangeResult {
        range_result,
        is_webm,
    }))
}

/// 7z / CB7 を走査し、ページ数・メディア種別判定・先頭画像サムネイルおよび dHash を生成する
pub(crate) fn inspect_sevenz_and_generate_fast_thumbnail(
    path: &Path,
    max_width: u32,
    max_height: u32,
) -> CoreResult<FastInspectResult> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let archive = Archive::read_with_memory_limit(
        &mut reader,
        &Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| map_sevenz_error(e, path))?;

    ensure_not_encrypted(&archive, path)?;

    let mut static_image_count = 0u32;
    let mut video_count = 0u32;
    let mut min_static_image: Option<(usize, &str)> = None;
    let mut min_video_entry: Option<(usize, &str)> = None;
    let mut has_ugoira = false;

    for (idx, entry) in archive.files.iter().enumerate() {
        if entry.is_directory() || entry.is_anti_item() {
            continue;
        }
        let name = entry.name();
        if is_macos_system_entry(name) {
            continue;
        }
        if is_ugoira_json_name(name) {
            has_ugoira = true;
        }
        if is_video_entry(name) {
            video_count += 1;
            if min_video_entry.is_none_or(|(_, cur)| natural_compare(name, cur).is_lt()) {
                min_video_entry = Some((idx, name));
            }
        }
        if is_valid_static_image_entry(name) {
            static_image_count += 1;
            if min_static_image.is_none_or(|(_, cur)| natural_compare(name, cur).is_lt()) {
                min_static_image = Some((idx, name));
            }
        }
    }

    let total_page_count = static_image_count + video_count;
    let media_type = if has_ugoira {
        MediaType::Ugoira
    } else if video_count == 1 && static_image_count == 0 {
        MediaType::Video
    } else {
        MediaType::Image
    };

    if let Some((file_idx, _)) = min_static_image {
        if let Some(block_idx) = archive
            .stream_map
            .file_block_index
            .get(file_idx)
            .copied()
            .flatten()
        {
            match extract_single_entry_from_block(
                &archive,
                &mut reader,
                block_idx,
                file_idx,
                MAX_ENTRY_UNCOMPRESSED_SIZE,
                path,
            ) {
                Ok(raw_bytes) => {
                    if let Ok((thumb, cover_dhash)) =
                        MangaArchive::encode_raw_bytes_to_jpeg_with_dhash(
                            raw_bytes,
                            max_width,
                            max_height,
                        )
                    {
                        return Ok(FastInspectResult {
                            thumbnail_bytes: Some(thumb),
                            page_count: total_page_count,
                            media_type,
                            cover_dhash,
                        });
                    }
                }
                // ZipBombDetected を握り潰して動画フォールバックで同一ブロックを二重スキップさせない
                Err(e @ CoreError::ZipBombDetected { .. }) => return Err(e),
                Err(_) => {}
            }
        }
    }

    if let Some((file_idx, _)) = min_video_entry {
        if let Some(block_idx) = archive
            .stream_map
            .file_block_index
            .get(file_idx)
            .copied()
            .flatten()
        {
            match extract_single_entry_from_block(
                &archive,
                &mut reader,
                block_idx,
                file_idx,
                MAX_VIDEO_UNCOMPRESSED_SIZE,
                path,
            ) {
                Ok(raw_bytes) => {
                    if let Ok(thumb) = crate::video::extract_video_thumbnail_bytes(
                        &raw_bytes,
                        max_width,
                        max_height,
                    ) {
                        let cover_dhash = MangaArchive::compute_dhash_from_image_bytes(&thumb);
                        return Ok(FastInspectResult {
                            thumbnail_bytes: Some(thumb),
                            page_count: total_page_count,
                            media_type,
                            cover_dhash,
                        });
                    }
                }
                Err(e @ CoreError::ZipBombDetected { .. }) => return Err(e),
                Err(_) => {}
            }
        }
    }

    Ok(FastInspectResult {
        thumbnail_bytes: None,
        page_count: total_page_count,
        media_type,
        cover_dhash: None,
    })
}
