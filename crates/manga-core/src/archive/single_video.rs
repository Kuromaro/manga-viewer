//! 単体動画（WebM / MP4 / M4V）バックエンド

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::error::{CoreError, CoreResult};
use super::{
    resolve_byte_range, ArchiveImageEntry, ByteRangeSpec, FastInspectResult, MediaRangeResult,
    MediaType, VideoPreviewRangeResult, MAX_VIDEO_UNCOMPRESSED_SIZE,
};

/// 単体動画ファイルを開き、単一画像エントリ情報を生成する
pub fn open_single_video(path: &Path, file_size: u64) -> (Vec<ArchiveImageEntry>, PathBuf, u64) {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "video.webm".to_string());
    let entry = ArchiveImageEntry {
        name: file_name,
        zip_index: 0,
        uncompressed_size: file_size,
    };
    (vec![entry], path.to_path_buf(), file_size)
}

/// 単体動画ファイルから動画バイナリを展開上限付きで読み出す
pub fn extract_single_video_bytes(path: &Path, file_size: u64) -> CoreResult<Vec<u8>> {
    if file_size > MAX_VIDEO_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().to_string(),
            max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
        });
    }
    let file = File::open(path)?;
    let actual_size = file.metadata()?.len();
    if actual_size > MAX_VIDEO_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().to_string(),
            max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
        });
    }
    let mut buffer = Vec::with_capacity(actual_size as usize);
    let max_read = MAX_VIDEO_UNCOMPRESSED_SIZE.saturating_add(1);
    std::io::Read::take(file, max_read).read_to_end(&mut buffer)?;
    if buffer.len() as u64 > MAX_VIDEO_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().to_string(),
            max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
        });
    }
    Ok(buffer)
}

/// 単体動画の 1 回の HTTP Range 応答で返す最大チャンクサイズ（16MB）
const MAX_SINGLE_VIDEO_RANGE_CHUNK: u64 = 16 * 1024 * 1024;

/// 単体動画ファイルから指定バイト範囲のみを展開上限付きで読み出す（HTTP Range 最適化）
pub fn extract_single_video_range(
    path: &Path,
    _file_size: u64,
    range: Option<ByteRangeSpec>,
) -> CoreResult<MediaRangeResult> {
    let mut file = File::open(path)?;
    let actual_size = file.metadata()?.len();

    match range {
        Some(spec) => match resolve_byte_range(spec, actual_size) {
            Some((start, raw_end)) => {
                let end = raw_end.min(start.saturating_add(MAX_SINGLE_VIDEO_RANGE_CHUNK - 1));
                let len = end - start + 1;
                file.seek(SeekFrom::Start(start))?;
                let mut buffer = Vec::with_capacity(len as usize);
                std::io::Read::take(file, len).read_to_end(&mut buffer)?;
                if buffer.is_empty() {
                    return Ok(MediaRangeResult::unsatisfiable(actual_size));
                }
                let actual_end = start + buffer.len() as u64 - 1;
                Ok(MediaRangeResult::partial(buffer, actual_size, start, actual_end))
            }
            None => Ok(MediaRangeResult::unsatisfiable(actual_size)),
        },
        None => {
            if actual_size > MAX_VIDEO_UNCOMPRESSED_SIZE {
                let len = actual_size.min(MAX_SINGLE_VIDEO_RANGE_CHUNK);
                let mut buffer = Vec::with_capacity(len as usize);
                std::io::Read::take(file, len).read_to_end(&mut buffer)?;
                if buffer.is_empty() {
                    return Ok(MediaRangeResult::unsatisfiable(actual_size));
                }
                let actual_end = buffer.len() as u64 - 1;
                return Ok(MediaRangeResult::partial(buffer, actual_size, 0, actual_end));
            }
            let mut buffer = Vec::with_capacity(actual_size as usize);
            std::io::Read::take(file, MAX_VIDEO_UNCOMPRESSED_SIZE.saturating_add(1))
                .read_to_end(&mut buffer)?;
            if buffer.len() as u64 > MAX_VIDEO_UNCOMPRESSED_SIZE {
                return Err(CoreError::ZipBombDetected {
                    entry_name: path.to_string_lossy().to_string(),
                    max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
                });
            }
            Ok(MediaRangeResult::full(buffer))
        }
    }
}

/// 単体動画ファイル（.webm / .mp4 / .m4v）から高速に先頭フレームのサムネイルを抽出する
pub fn extract_single_video_thumbnail_fast(
    path: impl AsRef<Path>,
    max_width: u32,
    max_height: u32,
) -> CoreResult<FastInspectResult> {
    let path = path.as_ref();
    let file = File::open(path)?;
    let file_size = file.metadata()?.len();
    if file_size == 0 {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    }
    let head_limit: u64 = 16 * 1024 * 1024;
    let initial_read = file_size.min(head_limit) as usize;
    let mut buf = Vec::with_capacity(initial_read);
    let mut reader = std::io::Read::take(file, head_limit);
    reader.read_to_end(&mut buf)?;

    let mut thumbnail_bytes =
        crate::video::extract_video_thumbnail_bytes(&buf, max_width, max_height).ok();

    if thumbnail_bytes.is_none() && file_size > head_limit && file_size <= MAX_VIDEO_UNCOMPRESSED_SIZE {
        // 16MB〜200MB の場合のみ Mmap フォールバック（200MB超はフロントエンド video-preview へ委譲）
        drop(buf);
        if let Ok(shared_file) = super::open_file_for_shared_read(path) {
            if let Ok(data) = super::SharedArchiveData::from_file(
                path,
                shared_file,
                file_size,
                MAX_VIDEO_UNCOMPRESSED_SIZE,
            ) {
                thumbnail_bytes =
                    crate::video::extract_video_thumbnail_bytes(&data[..], max_width, max_height)
                        .ok();
            }
        }
    }

    let cover_dhash = thumbnail_bytes
        .as_deref()
        .and_then(super::MangaArchive::compute_dhash_from_image_bytes);

    Ok(FastInspectResult {
        thumbnail_bytes,
        page_count: 1,
        media_type: MediaType::Video,
        cover_dhash,
    })
}

/// 単体動画ファイル（.webm / .mp4 / .m4v）のバイト列を高速抽出する
pub fn extract_first_single_video_fast(path: impl AsRef<Path>) -> CoreResult<Option<Vec<u8>>> {
    let path = path.as_ref();
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    if size > MAX_VIDEO_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().to_string(),
            max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
        });
    }
    let mut buffer = Vec::with_capacity(size.min(MAX_VIDEO_UNCOMPRESSED_SIZE) as usize);
    std::io::Read::take(file, MAX_VIDEO_UNCOMPRESSED_SIZE.saturating_add(1))
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > MAX_VIDEO_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().to_string(),
            max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
        });
    }
    Ok(Some(buffer))
}

/// 単体動画ファイル（.webm / .mp4 / .m4v）から指定バイト範囲のみを高速抽出する（video-preview 用 Range 最適化）
pub fn extract_first_single_video_range(
    path: impl AsRef<Path>,
    range: Option<ByteRangeSpec>,
) -> CoreResult<Option<VideoPreviewRangeResult>> {
    let path = path.as_ref();
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut header = [0u8; 4];
    let mut header_read = 0usize;
    while header_read < header.len() {
        match file.read(&mut header[header_read..])? {
            0 => break,
            n => header_read += n,
        }
    }
    let is_webm = header_read >= 4 && header == [0x1A, 0x45, 0xDF, 0xA3];

    let range_result = match range {
        Some(spec) => match resolve_byte_range(spec, size) {
            Some((start, raw_end)) => {
                let end = raw_end.min(start.saturating_add(MAX_SINGLE_VIDEO_RANGE_CHUNK - 1));
                let len = end - start + 1;
                file.seek(SeekFrom::Start(start))?;
                let mut buffer = Vec::with_capacity(len as usize);
                std::io::Read::take(file, len).read_to_end(&mut buffer)?;
                if buffer.is_empty() {
                    MediaRangeResult::unsatisfiable(size)
                } else {
                    let actual_end = start + buffer.len() as u64 - 1;
                    MediaRangeResult::partial(buffer, size, start, actual_end)
                }
            }
            None => MediaRangeResult::unsatisfiable(size),
        },
        None => {
            file.seek(SeekFrom::Start(0))?;
            if size > MAX_VIDEO_UNCOMPRESSED_SIZE {
                let len = size.min(MAX_SINGLE_VIDEO_RANGE_CHUNK);
                let mut buffer = Vec::with_capacity(len as usize);
                std::io::Read::take(file, len).read_to_end(&mut buffer)?;
                if buffer.is_empty() {
                    MediaRangeResult::unsatisfiable(size)
                } else {
                    let actual_end = buffer.len() as u64 - 1;
                    MediaRangeResult::partial(buffer, size, 0, actual_end)
                }
            } else {
                let mut buffer = Vec::with_capacity(size as usize);
                std::io::Read::take(file, MAX_VIDEO_UNCOMPRESSED_SIZE.saturating_add(1))
                    .read_to_end(&mut buffer)?;
                if buffer.len() as u64 > MAX_VIDEO_UNCOMPRESSED_SIZE {
                    return Err(CoreError::ZipBombDetected {
                        entry_name: path.to_string_lossy().to_string(),
                        max_size: MAX_VIDEO_UNCOMPRESSED_SIZE,
                    });
                }
                MediaRangeResult::full(buffer)
            }
        }
    };

    Ok(Some(VideoPreviewRangeResult {
        range_result,
        is_webm,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    #[test]
    fn test_single_webm_thumbnail_max_size_guard() {
        let temp_dir = tempfile::tempdir().unwrap();
        let large_webm_path = temp_dir.path().join("huge_video.webm");
        let file = File::create(&large_webm_path).unwrap();
        // 201MB のスパースファイルを作成して上限オーバーをシミュレート
        file.set_len(MAX_VIDEO_UNCOMPRESSED_SIZE + 1024).unwrap();

        // MV-053: 200MB 超の単体動画でもサムネイル事前検査はブロックせず 1ページ動画として扱い、Range で 16MB チャンク配信できること
        let fast_res = extract_single_video_thumbnail_fast(&large_webm_path, 240, 340).unwrap();
        assert_eq!(fast_res.page_count, 1);
        assert_eq!(fast_res.media_type, crate::archive::MediaType::Video);
        assert!(fast_res.thumbnail_bytes.is_none());

        let range_res = extract_first_single_video_range(&large_webm_path, None)
            .unwrap()
            .expect("Range result expected");
        assert_eq!(
            range_res.range_result.range,
            Some((0, MAX_SINGLE_VIDEO_RANGE_CHUNK - 1))
        );
        assert_eq!(
            range_res.range_result.data.len() as u64,
            MAX_SINGLE_VIDEO_RANGE_CHUNK
        );

        // extract_single_video_bytes（一括読み込み）は 1 段目（申告サイズ超）・2 段目（実サイズ偽装）ともに ZipBombDetected を維持すること
        let err_declared =
            extract_single_video_bytes(&large_webm_path, MAX_VIDEO_UNCOMPRESSED_SIZE + 1024)
                .unwrap_err();
        match err_declared {
            CoreError::ZipBombDetected { max_size, .. } => {
                assert_eq!(max_size, MAX_VIDEO_UNCOMPRESSED_SIZE);
            }
            other => panic!("Expected ZipBombDetected (declared), got: {:?}", other),
        }

        let err_actual = extract_single_video_bytes(&large_webm_path, 1024).unwrap_err();
        match err_actual {
            CoreError::ZipBombDetected { max_size, .. } => {
                assert_eq!(max_size, MAX_VIDEO_UNCOMPRESSED_SIZE);
            }
            other => panic!("Expected ZipBombDetected (actual), got: {:?}", other),
        }
    }

    #[test]
    fn test_single_video_range_read_and_mime_sniff() {
        use std::io::Write;
        let temp_dir = tempfile::tempdir().unwrap();
        let webm_path = temp_dir.path().join("sample.webm");
        let mut payload = vec![0x1A, 0x45, 0xDF, 0xA3];
        payload.extend((0u8..100).collect::<Vec<u8>>());
        File::create(&webm_path).unwrap().write_all(&payload).unwrap();

        // 中間オフセットの Range 要求でも先頭 WebM マジック判定が維持され、要求範囲のみ返ること
        let res = extract_first_single_video_range(
            &webm_path,
            Some(ByteRangeSpec::FromTo {
                start: 10,
                end: Some(19),
            }),
        )
        .unwrap()
        .unwrap();
        assert!(res.is_webm);
        assert!(!res.range_result.unsatisfiable);
        assert_eq!(res.range_result.total_len, 104);
        assert_eq!(res.range_result.range, Some((10, 19)));
        assert_eq!(res.range_result.data, &payload[10..=19]);

        // Suffix 範囲要求
        let suffix_res = extract_single_video_range(
            &webm_path,
            104,
            Some(ByteRangeSpec::Suffix(8)),
        )
        .unwrap();
        assert_eq!(suffix_res.range, Some((96, 103)));
        assert_eq!(suffix_res.data, &payload[96..=103]);

        // end: None のオープンエンド要求
        let open_end = extract_single_video_range(
            &webm_path,
            104,
            Some(ByteRangeSpec::FromTo {
                start: 100,
                end: None,
            }),
        )
        .unwrap();
        assert_eq!(open_end.range, Some((100, 103)));
        assert_eq!(open_end.data, &payload[100..=103]);

        // MP4 マジックバイトの場合は is_webm == false
        let mp4_path = temp_dir.path().join("sample.mp4");
        let mp4_payload = [0x00, 0x00, 0x00, 0x20, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm'];
        File::create(&mp4_path).unwrap().write_all(&mp4_payload).unwrap();
        let mp4_res = extract_first_single_video_range(&mp4_path, None)
            .unwrap()
            .unwrap();
        assert!(!mp4_res.is_webm);
        assert_eq!(mp4_res.range_result.data, mp4_payload);

        // 範囲外要求は 416 unsatisfiable となること
        let oob = extract_single_video_range(
            &webm_path,
            104,
            Some(ByteRangeSpec::FromTo {
                start: 200,
                end: Some(250),
            }),
        )
        .unwrap();
        assert!(oob.unsatisfiable);
        assert!(oob.data.is_empty());
    }
}
