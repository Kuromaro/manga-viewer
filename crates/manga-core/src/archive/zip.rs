//! 標準 ZIP / CBZ アーカイブおよび pixiv うごイラバックエンド

use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;

use memmap2::Mmap;
use serde::Deserialize;
use zip::{CompressionMethod, ZipArchive};

use crate::error::{CoreError, CoreResult};
use crate::naming::natural_compare;
use super::{
    epub, is_macos_system_entry, is_valid_image_entry, is_valid_static_image_entry, is_video_entry,
    resolve_byte_range, ArchiveImageEntry, ByteRangeSpec, FastInspectResult, MediaRangeResult,
    MediaType, SharedArchiveData, SupportedFormat, UgoiraFrame, UgoiraMetadata,
    VideoPreviewRangeResult, MAX_ENTRY_UNCOMPRESSED_SIZE, MAX_METADATA_UNCOMPRESSED_SIZE,
    MAX_NETWORK_ARCHIVE_BYTES, MAX_VIDEO_UNCOMPRESSED_SIZE,
};

/// ZIP エントリの物理配置情報（Stored エントリのゼロコピー範囲切り出し用）
#[derive(Debug, Clone, Copy)]
pub struct ZipEntryLocation {
    /// Mmap 先頭からのペイロード開始オフセット
    pub data_start: u64,
    /// 非圧縮サイズ
    pub uncompressed_size: u64,
    /// 無圧縮（Stored）かどうか
    pub is_stored: bool,
    /// 期待される CRC32 チェックサム
    pub crc32: u32,
}

/// IEEE 802.3 CRC32 チェックサムを高速計算する（`crc32fast` SIMD アクセラレーション）
#[inline]
pub fn compute_crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

/// IEEE 802.3 CRC32 チェックサムを検証する
#[inline]
pub fn verify_crc32(data: &[u8], expected: u32) -> bool {
    compute_crc32(data) == expected
}

/// `ZipError` を適切な `CoreError`（暗号化 ZIP は `PasswordProtectedZip`）へ変換する
pub fn map_zip_error(err: ::zip::result::ZipError, path: &Path) -> CoreError {
    if let ::zip::result::ZipError::UnsupportedArchive(msg) = &err {
        let lower = msg.to_ascii_lowercase();
        if lower.contains("password") || lower.contains("encrypt") || lower.contains("aes") {
            return CoreError::PasswordProtectedZip(path.to_path_buf());
        }
    }
    CoreError::Zip(err)
}

/// Stored ZIP エントリのバイトスライスを Mmap から安全に参照する
#[inline]
pub fn stored_entry_slice(data: &[u8], loc: ZipEntryLocation) -> Option<&[u8]> {
    if !loc.is_stored {
        return None;
    }
    let start = usize::try_from(loc.data_start).ok()?;
    let len = usize::try_from(loc.uncompressed_size).ok()?;
    let end = start.checked_add(len)?;
    data.get(start..end)
}

/// ZIP エントリから物理展開上限（take(limit + 1)）付きで安全にバイト列を読み出す共通ヘルパー
pub fn read_entry_limited<R: Read>(
    reader: &mut R,
    entry_name: &str,
    capacity_hint: u64,
    max_size: u64,
) -> CoreResult<Vec<u8>> {
    // 初期確保サイズの上限（最大4MB）。ヘッダー上の展開後サイズ詐称による瞬間的な過大ヒープアロケーション（DoS）を防御
    let initial_cap = capacity_hint.min(max_size).min(4 * 1024 * 1024) as usize;
    let mut buffer = Vec::with_capacity(initial_cap);
    reader.take(max_size + 1).read_to_end(&mut buffer)?;

    if buffer.len() > max_size as usize {
        return Err(CoreError::ZipBombDetected {
            entry_name: entry_name.to_string(),
            max_size,
        });
    }

    Ok(buffer)
}

pub(crate) type OpenedZipArchive = (
    Vec<ArchiveImageEntry>,
    ZipArchive<Cursor<SharedArchiveData>>,
    Option<UgoiraMetadata>,
);

/// ZIP / CBZ / EPUB アーカイブをメモリマップ経由で開き、Central Directory のメモリ情報のみから画像エントリ一覧・再利用用 ZipArchive・うごイラメタデータを抽出する
/// （オープン時の全ページ Local File Header へのランダムシークを完全排除）
pub(crate) fn open_zip_archive_cached(
    path: &Path,
    data: &SharedArchiveData,
    is_epub: bool,
) -> CoreResult<OpenedZipArchive> {
    let cursor = Cursor::new(data.clone());
    let mut zip = ZipArchive::new(cursor)?;

    let mut entries = Vec::new();
    let mut ugoira_entry_name: Option<String> = None;

    // Central Directory のファイル名キャッシュのみを走査（ディスクシーク 0 回）
    for name in zip.file_names().flatten() {
        let name = name.as_ref();
        if is_macos_system_entry(name) {
            continue;
        }
        let name_lower = name.to_ascii_lowercase();
        let is_ugoira = name_lower == "animation.json"
            || name_lower.ends_with("/animation.json")
            || name_lower.ends_with("\\animation.json")
            || name_lower == "ugoira.json"
            || name_lower.ends_with("/ugoira.json")
            || name_lower.ends_with("\\ugoira.json");
        if is_ugoira {
            ugoira_entry_name = Some(name.to_string());
            continue;
        }
        if is_valid_image_entry(name) {
            entries.push(ArchiveImageEntry {
                name: name.to_string(),
                zip_index: 0,
                uncompressed_size: 0,
            });
        }
    }

    if entries.is_empty() {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    }

    // パスワード保護（暗号化）ZIP/CBZ/EPUB をオープン時に早期検出する
    if let Some(first_entry) = entries.first() {
        if let Err(err) = zip.by_name(&first_entry.name) {
            let mapped = map_zip_error(err, path);
            if matches!(mapped, CoreError::PasswordProtectedZip(_)) {
                return Err(mapped);
            }
        }
    }

    let ugoira_json_bytes: Option<Vec<u8>> = if let Some(ref json_name) = ugoira_entry_name {
        if let Ok(mut file_entry) = zip.by_name(json_name) {
            let mut bytes = Vec::new();
            let mut take = (&mut file_entry).take(MAX_METADATA_UNCOMPRESSED_SIZE + 1);
            if take.read_to_end(&mut bytes).is_ok()
                && bytes.len() <= MAX_METADATA_UNCOMPRESSED_SIZE as usize
            {
                Some(bytes)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    // EPUB の場合は OPF (<manifest> / <spine>) から論理ページ順を解決
    if is_epub {
        if let Some(epub_ordered) = epub::resolve_epub_ordered_entries(&mut zip, &entries) {
            entries = epub_ordered;
        } else {
            entries.sort_by(|a, b| natural_compare(&a.name, &b.name));
        }
    } else {
        // 通常の ZIP / CBZ はファイル名の自然順ソート
        entries.sort_by(|a, b| natural_compare(&a.name, &b.name));
    }

    for (idx, entry) in entries.iter_mut().enumerate() {
        entry.zip_index = idx;
    }

    // うごイラメタデータの解析
    let ugoira_metadata = if let Some(ref json_bytes) = ugoira_json_bytes {
        parse_ugoira_metadata(json_bytes, &entries)
    } else {
        None
    };

    Ok((entries, zip, ugoira_metadata))
}

/// ZIP / CBZ / EPUB アーカイブをメモリマップ経由で開き、画像エントリ一覧とうごイラメタデータを抽出する
pub fn open_zip_archive(
    path: &Path,
    mmap: &Mmap,
    is_epub: bool,
) -> CoreResult<(Vec<ArchiveImageEntry>, Option<UgoiraMetadata>)> {
    let cursor = Cursor::new(&mmap[..]);
    let mut zip = ZipArchive::new(cursor)?;

    let mut entries = Vec::new();
    let mut ugoira_entry_name: Option<String> = None;

    // Central Directory のファイル名キャッシュのみを走査（ディスクシーク 0 回）
    for name in zip.file_names().flatten() {
        let name = name.as_ref();
        if is_macos_system_entry(name) {
            continue;
        }
        let name_lower = name.to_ascii_lowercase();
        let is_ugoira = name_lower == "animation.json"
            || name_lower.ends_with("/animation.json")
            || name_lower.ends_with("\\animation.json")
            || name_lower == "ugoira.json"
            || name_lower.ends_with("/ugoira.json")
            || name_lower.ends_with("\\ugoira.json");
        if is_ugoira {
            ugoira_entry_name = Some(name.to_string());
            continue;
        }
        if is_valid_image_entry(name) {
            entries.push(ArchiveImageEntry {
                name: name.to_string(),
                zip_index: 0,
                uncompressed_size: 0,
            });
        }
    }

    if entries.is_empty() {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    }

    // パスワード保護（暗号化）ZIP/CBZ/EPUB をオープン時に早期検出する
    if let Some(first_entry) = entries.first() {
        if let Err(err) = zip.by_name(&first_entry.name) {
            let mapped = map_zip_error(err, path);
            if matches!(mapped, CoreError::PasswordProtectedZip(_)) {
                return Err(mapped);
            }
        }
    }

    let ugoira_json_bytes: Option<Vec<u8>> = if let Some(ref json_name) = ugoira_entry_name {
        if let Ok(mut file_entry) = zip.by_name(json_name) {
            let mut bytes = Vec::new();
            let mut take = (&mut file_entry).take(MAX_METADATA_UNCOMPRESSED_SIZE + 1);
            if take.read_to_end(&mut bytes).is_ok()
                && bytes.len() <= MAX_METADATA_UNCOMPRESSED_SIZE as usize
            {
                Some(bytes)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    if is_epub {
        if let Some(epub_ordered) = epub::resolve_epub_ordered_entries(&mut zip, &entries) {
            entries = epub_ordered;
        } else {
            entries.sort_by(|a, b| natural_compare(&a.name, &b.name));
        }
    } else {
        entries.sort_by(|a, b| natural_compare(&a.name, &b.name));
    }

    for (idx, entry) in entries.iter_mut().enumerate() {
        entry.zip_index = idx;
    }

    let ugoira_metadata = if let Some(ref json_bytes) = ugoira_json_bytes {
        parse_ugoira_metadata(json_bytes, &entries)
    } else {
        None
    };

    Ok((entries, ugoira_metadata))
}

/// うごイラ JSON バイト列からメタデータを解析・構築
pub fn parse_ugoira_metadata(
    json_bytes: &[u8],
    entries: &[ArchiveImageEntry],
) -> Option<UgoiraMetadata> {
    #[derive(Deserialize)]
    struct RawUgoiraFrame {
        file: String,
        delay: f64,
    }
    #[derive(Deserialize)]
    struct RawUgoiraData {
        frames: Vec<RawUgoiraFrame>,
    }

    let raw: RawUgoiraData = serde_json::from_slice(json_bytes).ok()?;
    let norm_path = |s: &str| s.replace('\\', "/").trim_start_matches("./").to_ascii_lowercase();
    let mut full_to_index: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(entries.len());
    let mut base_to_index: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(entries.len());
    for (i, e) in entries.iter().enumerate() {
        full_to_index.entry(norm_path(&e.name)).or_insert(i);
        let base_name = e
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&e.name)
            .to_ascii_lowercase();
        base_to_index.entry(base_name).or_insert(i);
    }

    let mut frames = Vec::new();
    for rf in raw.frames {
        let full_key = norm_path(&rf.file);
        let base_key = rf
            .file
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&rf.file)
            .to_ascii_lowercase();
        let resolved_idx = full_to_index
            .get(&full_key)
            .or_else(|| base_to_index.get(&base_key))
            .copied();
        if let Some(page_index) = resolved_idx {
            const MAX_UGOIRA_FRAME_DELAY_MS: u64 = 60_000;
            let delay = if rf.delay.is_finite() && rf.delay >= 0.0 {
                (rf.delay.round() as u64).min(MAX_UGOIRA_FRAME_DELAY_MS)
            } else {
                0
            };
            frames.push(UgoiraFrame {
                file: rf.file,
                delay,
                page_index,
            });
        }
    }

    if frames.is_empty() {
        None
    } else {
        Some(UgoiraMetadata { frames })
    }
}

/// メモリマップ上の ZIP アーカイブから指定エントリのページバイト列を展開
pub fn extract_zip_page_bytes(
    mmap: &Mmap,
    entry: &ArchiveImageEntry,
) -> CoreResult<Vec<u8>> {
    let cursor = Cursor::new(&mmap[..]);
    let mut zip = ZipArchive::new(cursor)?;
    let mut zip_file = zip
        .by_name(&entry.name)
        .map_err(|e| map_zip_error(e, Path::new(&entry.name)))?;
    let size = zip_file.size();

    read_entry_limited(
        &mut zip_file,
        &entry.name,
        size,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
    )
}

/// ZIP / EPUB から最初に見つかった有効な画像バイト列を BufReader で高速抽出（1シーク・Early Exit）
pub fn extract_first_zip_image_fast(path: &Path, is_epub: bool) -> CoreResult<Vec<u8>> {
    let file = File::open(path)?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut zip = ZipArchive::new(reader)?;

    let target_name = if is_epub {
        epub::resolve_epub_first_image_fast(&mut zip)
            .map(|(first_name, _)| first_name)
            .or_else(|| {
                zip.file_names()
                    .flatten()
                    .filter(|name| is_valid_static_image_entry(name.as_ref()))
                    .min_by(|a, b| natural_compare(a.as_ref(), b.as_ref()))
                    .map(|s| s.into_owned())
            })
    } else {
        zip.file_names()
            .flatten()
            .filter(|name| is_valid_static_image_entry(name.as_ref()))
            .min_by(|a, b| natural_compare(a.as_ref(), b.as_ref()))
            .map(|s| s.into_owned())
    };

    if let Some(name) = target_name {
        let mut file_entry = zip.by_name(&name).map_err(|e| map_zip_error(e, path))?;
        let size = file_entry.size();
        if size > MAX_ENTRY_UNCOMPRESSED_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: name,
                max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
            });
        }
        let buffer = read_entry_limited(
            &mut file_entry,
            &name,
            size,
            MAX_ENTRY_UNCOMPRESSED_SIZE,
        )?;
        return Ok(buffer);
    }

    Err(CoreError::NoValidImages(path.to_path_buf()))
}

/// ZIP アーカイブから最初に見つかった動画バイト列を BufReader で高速抽出
pub fn extract_first_zip_video_fast(path: &Path) -> CoreResult<Option<Vec<u8>>> {
    let file = File::open(path)?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut zip = ZipArchive::new(reader)?;

    let target_name = zip
        .file_names()
        .flatten()
        .filter(|name| is_video_entry(name.as_ref()))
        .min_by(|a, b| natural_compare(a.as_ref(), b.as_ref()))
        .map(|s| s.into_owned());

    if let Some(name) = target_name {
        let mut file_entry = zip.by_name(&name).map_err(|e| map_zip_error(e, path))?;
        let size = file_entry.size();
        if size > MAX_VIDEO_UNCOMPRESSED_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: name,
                max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
            });
        }
        let buffer = read_entry_limited(
            &mut file_entry,
            &name,
            size,
            MAX_VIDEO_UNCOMPRESSED_SIZE,
        )?;
        return Ok(Some(buffer));
    }

    Ok(None)
}

/// ZIP アーカイブから最初に見つかった動画の指定バイト範囲を高速抽出（Stored 時は Mmap 直接スライス）
pub fn extract_first_zip_video_range(
    path: &Path,
    range: Option<ByteRangeSpec>,
) -> CoreResult<Option<VideoPreviewRangeResult>> {
    let file = super::open_file_for_shared_read(path)?;
    let file_size = file.metadata()?.len();
    if file_size == 0 {
        return Ok(None);
    }
    let mmap =
        SharedArchiveData::from_file(path, file, file_size, MAX_NETWORK_ARCHIVE_BYTES)?;
    let mut zip = ZipArchive::new(Cursor::new(&mmap[..]))?;

    let target_name = zip
        .file_names()
        .flatten()
        .filter(|name| is_video_entry(name.as_ref()))
        .min_by(|a, b| natural_compare(a.as_ref(), b.as_ref()))
        .map(|s| s.into_owned());

    let Some(name) = target_name else {
        return Ok(None);
    };

    // Stored エントリであれば全量展開せず Mmap から要求範囲のみ直接切り出す
    let stored_info = {
        let raw_entry = zip.by_name(&name).map_err(|e| map_zip_error(e, path))?;
        let size = raw_entry.size();
        if size > MAX_VIDEO_UNCOMPRESSED_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: name,
                max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
            });
        }
        let data_start_opt = raw_entry.data_start();
        let is_stored = !raw_entry.encrypted()
            && raw_entry.compression() == CompressionMethod::Stored
            && raw_entry.compressed_size() == size;
        if is_stored {
            data_start_opt.map(|data_start| ZipEntryLocation {
                data_start,
                uncompressed_size: size,
                is_stored: true,
                crc32: raw_entry.crc32(),
            })
        } else {
            None
        }
    };

    if let Some(loc) = stored_info {
        if let Some(full_slice) = stored_entry_slice(&mmap, loc) {
            let is_webm = full_slice.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]);
            let range_result = match range {
                Some(spec) => match resolve_byte_range(spec, loc.uncompressed_size) {
                    Some((start, end)) => MediaRangeResult::partial(
                        full_slice[start as usize..=end as usize].to_vec(),
                        loc.uncompressed_size,
                        start,
                        end,
                    ),
                    None => MediaRangeResult::unsatisfiable(loc.uncompressed_size),
                },
                None => MediaRangeResult::full(full_slice.to_vec()),
            };
            return Ok(Some(VideoPreviewRangeResult {
                range_result,
                is_webm,
            }));
        }
    }

    // Deflate 等の圧縮エントリは展開上限付きで展開後に範囲切り出し
    let mut file_entry = zip.by_name(&name).map_err(|e| map_zip_error(e, path))?;
    let size = file_entry.size();
    let buffer = read_entry_limited(
        &mut file_entry,
        &name,
        size,
        MAX_VIDEO_UNCOMPRESSED_SIZE,
    )?;
    let is_webm = buffer.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]);
    let range_result = MediaRangeResult::from_full_bytes(buffer, range);
    Ok(Some(VideoPreviewRangeResult {
        range_result,
        is_webm,
    }))
}

/// パイプライン処理（逐次 I/O → 並列 CPU デコード）用の ZIP 生データ抽出結果
pub(crate) enum ZipPrefetchedCover {
    /// 静止画表紙の生バイト列
    StaticImage {
        raw_bytes: Vec<u8>,
        page_count: u32,
        media_type: MediaType,
    },
    /// 動画先頭エントリの生バイト列
    Video {
        raw_bytes: Vec<u8>,
        page_count: u32,
        media_type: MediaType,
    },
    /// サムネイル抽出不可だがメタデータは確定
    MetadataOnly {
        page_count: u32,
        media_type: MediaType,
    },
}

/// ZIP / EPUB から I/O フェーズのみ実行し、表紙生バイト列とメタデータを抽出する
pub(crate) fn prefetch_zip_cover_bytes(path: &Path) -> CoreResult<ZipPrefetchedCover> {
    let file = File::open(path)?;
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut zip = ZipArchive::new(reader)?;

    let is_epub = SupportedFormat::from_path(path) == Some(SupportedFormat::Epub);
    let epub_fast = if is_epub {
        epub::resolve_epub_first_image_fast(&mut zip)
    } else {
        None
    };

    let mut static_image_count = 0u32;
    let mut video_count = 0u32;
    let mut min_static_image: Option<String> = epub_fast.as_ref().map(|(f, _)| f.clone());
    let mut min_video_entry: Option<String> = None;
    let mut has_ugoira = false;

    for name in zip.file_names().flatten() {
        let name = name.as_ref();
        if is_macos_system_entry(name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if lower == "animation.json"
            || lower.ends_with("/animation.json")
            || lower.ends_with("\\animation.json")
            || lower == "ugoira.json"
            || lower.ends_with("/ugoira.json")
            || lower.ends_with("\\ugoira.json")
        {
            has_ugoira = true;
        }
        if is_video_entry(name) {
            video_count += 1;
            if let Some(ref current_min) = min_video_entry {
                if natural_compare(name, current_min).is_lt() {
                    min_video_entry = Some(name.to_string());
                }
            } else {
                min_video_entry = Some(name.to_string());
            }
        }
        if is_valid_static_image_entry(name) {
            static_image_count += 1;
            if epub_fast.is_none() {
                if let Some(ref current_min) = min_static_image {
                    if natural_compare(name, current_min).is_lt() {
                        min_static_image = Some(name.to_string());
                    }
                } else {
                    min_static_image = Some(name.to_string());
                }
            }
        }
    }

    if let Some((_, epub_spine_count)) = epub_fast {
        if epub_spine_count > 0 {
            static_image_count = epub_spine_count.min(static_image_count);
        }
    }

    let total_page_count = if epub_fast.is_some() {
        static_image_count
    } else {
        static_image_count + video_count
    };

    let media_type = if has_ugoira {
        MediaType::Ugoira
    } else if video_count == 1 && static_image_count == 0 {
        MediaType::Video
    } else {
        MediaType::Image
    };

    if let Some(target_name) = min_static_image {
        let mut file_entry = zip.by_name(&target_name).map_err(|e| map_zip_error(e, path))?;
        let size = file_entry.size();
        if size > MAX_ENTRY_UNCOMPRESSED_SIZE {
            return Err(CoreError::ZipBombDetected {
                entry_name: target_name,
                max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
            });
        }
        let buffer = read_entry_limited(
            &mut file_entry,
            &target_name,
            size,
            MAX_ENTRY_UNCOMPRESSED_SIZE,
        )?;
        return Ok(ZipPrefetchedCover::StaticImage {
            raw_bytes: buffer,
            page_count: total_page_count,
            media_type,
        });
    }

    if let Some(target_video) = min_video_entry {
        let mut file_entry = zip.by_name(&target_video).map_err(|e| map_zip_error(e, path))?;
        let size = file_entry.size();
        if size <= MAX_VIDEO_UNCOMPRESSED_SIZE {
            let buffer = read_entry_limited(
                &mut file_entry,
                &target_video,
                size,
                MAX_VIDEO_UNCOMPRESSED_SIZE,
            )?;
            return Ok(ZipPrefetchedCover::Video {
                raw_bytes: buffer,
                page_count: total_page_count,
                media_type,
            });
        }
    }

    if total_page_count == 0 {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    }

    Ok(ZipPrefetchedCover::MetadataOnly {
        page_count: total_page_count,
        media_type,
    })
}

/// 抽出済み ZIP 生データからサムネイル JPEG と dHash を生成する（CPU フェーズ・スレッド並列実行用）
pub(crate) fn decode_prefetched_zip_cover(
    prefetched: ZipPrefetchedCover,
    max_width: u32,
    max_height: u32,
) -> CoreResult<FastInspectResult> {
    match prefetched {
        ZipPrefetchedCover::StaticImage {
            raw_bytes,
            page_count,
            media_type,
        } => {
            let (jpeg, cover_dhash) = super::MangaArchive::encode_raw_bytes_to_jpeg_with_dhash(
                raw_bytes,
                max_width,
                max_height,
            )?;
            Ok(FastInspectResult {
                thumbnail_bytes: Some(jpeg),
                page_count,
                media_type,
                cover_dhash,
            })
        }
        ZipPrefetchedCover::Video {
            raw_bytes,
            page_count,
            media_type,
        } => {
            let thumbnail_bytes =
                crate::video::extract_video_thumbnail_bytes(&raw_bytes, max_width, max_height).ok();
            let cover_dhash = thumbnail_bytes
                .as_deref()
                .and_then(super::MangaArchive::compute_dhash_from_image_bytes);
            Ok(FastInspectResult {
                thumbnail_bytes,
                page_count,
                media_type,
                cover_dhash,
            })
        }
        ZipPrefetchedCover::MetadataOnly {
            page_count,
            media_type,
        } => Ok(FastInspectResult {
            thumbnail_bytes: None,
            page_count,
            media_type,
            cover_dhash: None,
        }),
    }
}

/// ZIP / EPUB アーカイブを走査し、ページ数・メディア種別判定・サムネイル抽出を行う
pub fn inspect_zip_and_generate_fast_thumbnail(
    path: &Path,
    max_width: u32,
    max_height: u32,
) -> CoreResult<FastInspectResult> {
    let prefetched = prefetch_zip_cover_bytes(path)?;
    decode_prefetched_zip_cover(prefetched, max_width, max_height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ugoira_metadata_clamps_extreme_delay() {
        let entries = vec![ArchiveImageEntry {
            name: "000000.jpg".to_string(),
            zip_index: 0,
            uncompressed_size: 100,
        }];
        let json = br#"{"frames":[{"file":"000000.jpg","delay":1e20}]}"#;
        let meta = parse_ugoira_metadata(json, &entries).unwrap();
        assert_eq!(meta.frames[0].delay, 60_000);
    }
}
