//! PDF電子書籍ドキュメントバックエンド（lopdf による XObject 画像抽出方式 A）

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock};

use image::{DynamicImage, GenericImageView, ImageFormat};
use lopdf::LoadOptions;

use crate::error::{CoreError, CoreResult};
use crate::naming::natural_compare;
use super::pdf_common::{
    apply_smask_and_rotation, build_indexed_color_space, decode_raw_pdf_pixels_common,
    decompress_flate_checked, standard_color_space_channels, FlatePredictParms, PdfColorSpace,
};
#[cfg(test)]
use super::pdf_common::{decode_png_predictor, resolve_indexed_indices};
use super::{
    ArchiveImageEntry, MAX_ENTRY_UNCOMPRESSED_SIZE, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS,
};

/// PDF内の単一ページの埋め込み画像オブジェクト情報
#[derive(Debug, Clone)]
pub struct PdfPageImageInfo {
    /// `lopdf` 上の画像 XObject オブジェクト ID
    pub object_id: lopdf::ObjectId,
    /// 画像の幅（ピクセル）
    pub width: u32,
    /// 画像の高さ（ピクセル）
    pub height: u32,
    /// ストリームの未圧縮または生データサイズ概算（バイト）
    pub raw_size: u64,
    /// DCTDecode（JPEG）ストリームかどうか
    pub is_jpeg: bool,
    /// ページ辞書の `/Rotate` 属性（0 / 90 / 180 / 270 度）
    pub rotation: u16,
    /// 透過用の `/SMask`（ソフトマスク）を持つかどうか
    pub has_smask: bool,
}

/// PDFバイト列を読み込み、空パスワード（権限保護のみ）で自動復号する。
/// ユーザーパスワードが必要な場合や復号に失敗した場合は `CoreError::EncryptedPdf` を返す。
/// PDF ロード時の単一ストリーム（オブジェクト/xref ストリーム）最大展開サイズ（64MB）
pub(super) const PDF_LOAD_MAX_DECOMPRESSED_SIZE: usize = 64 * 1024 * 1024;
/// サムネイル抽出時に 2 パス省メモリロードへ切り替えるファイルサイズ閾値（16MB）
const PDF_TWO_PASS_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;

/// Pass 2 ロード時の対象 ID 集合（`lopdf` は `rayon` 並列パースで別スレッドから
/// `filter_func` を呼ぶため、`thread_local!` ではなくプロセス共有 `RwLock` で保持する）。
static PDF_KEEP_IMAGE_IDS: OnceLock<RwLock<HashSet<lopdf::ObjectId>>> = OnceLock::new();
/// 複数ワーカースレッドが同時に Pass 2 を実行して対象 ID を上書きしないよう直列化するロック
static PDF_PASS2_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn keep_image_ids_lock() -> &'static RwLock<HashSet<lopdf::ObjectId>> {
    PDF_KEEP_IMAGE_IDS.get_or_init(|| RwLock::new(HashSet::new()))
}

struct KeepImageIdsGuard {
    _serial_guard: MutexGuard<'static, ()>,
}

impl KeepImageIdsGuard {
    fn set(ids: HashSet<lopdf::ObjectId>) -> Self {
        let serial_guard = PDF_PASS2_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Ok(mut set) = keep_image_ids_lock().write() {
            *set = ids;
        }
        Self {
            _serial_guard: serial_guard,
        }
    }
}

impl Drop for KeepImageIdsGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = keep_image_ids_lock().write() {
            set.clear();
        }
    }
}

fn is_image_stream(stream: &lopdf::Stream) -> bool {
    matches!(
        stream.dict.get(b"Subtype"),
        Ok(lopdf::Object::Name(n)) if n == b"Image"
    )
}

/// Pass 1 用フィルタ: 全画像ストリームの本体を空にして辞書のみ保持する。
///
/// NOTE: `lopdf 0.46` の `load_objects_raw` は通常オブジェクトでは `filter_func` の戻り値を破棄し
/// `&mut obj` のインプレース変更を採用する一方、`ObjStm` 内オブジェクトでは戻り値を採用する。
/// PDF 仕様上 `ObjStm` にストリームは格納されないため、`Object::Stream` はインプレース変更のみ行い
/// 非ストリームのみ `obj.clone()` を返すことで無駄なコピーを避ける。
fn strip_all_image_streams_filter(
    id: (u32, u16),
    obj: &mut lopdf::Object,
) -> Option<((u32, u16), lopdf::Object)> {
    if let lopdf::Object::Stream(ref mut stream) = obj {
        if is_image_stream(stream) {
            stream.content = Vec::new();
            stream.start_position = None;
        }
        return Some((id, lopdf::Object::Null));
    }
    Some((id, obj.clone()))
}

/// Pass 2 用フィルタ: `PDF_KEEP_IMAGE_IDS` に含まれる画像ストリームのみ本体を保持する
fn keep_target_image_streams_filter(
    id: (u32, u16),
    obj: &mut lopdf::Object,
) -> Option<((u32, u16), lopdf::Object)> {
    if let lopdf::Object::Stream(ref mut stream) = obj {
        if is_image_stream(stream) {
            let keep = keep_image_ids_lock()
                .read()
                .map(|set| set.contains(&id))
                .unwrap_or(false);
            if !keep {
                stream.content = Vec::new();
                stream.start_position = None;
            }
        }
        return Some((id, lopdf::Object::Null));
    }
    Some((id, obj.clone()))
}

fn load_pdf_with_options(
    bytes: &[u8],
    path: &Path,
    filter: Option<lopdf::FilterFunc>,
) -> CoreResult<lopdf::Document> {
    let options = LoadOptions {
        filter,
        max_decompressed_size: Some(PDF_LOAD_MAX_DECOMPRESSED_SIZE),
        ..Default::default()
    };
    let mut doc = match lopdf::Document::load_mem_with_options(bytes, options) {
        Ok(d) => d,
        Err(lopdf::Error::Decryption(_)) => return Err(CoreError::EncryptedPdf(path.to_path_buf())),
        Err(e) => return Err(e.into()),
    };
    if is_pdf_encrypted(&doc) && doc.decrypt("").is_err() {
        return Err(CoreError::EncryptedPdf(path.to_path_buf()));
    }
    Ok(doc)
}

fn load_and_decrypt_pdf(bytes: &[u8], path: &Path) -> CoreResult<lopdf::Document> {
    load_pdf_with_options(bytes, path, None)
}

fn collect_keep_ids_for_first_page(
    doc: &lopdf::Document,
    first: &PdfPageImageInfo,
) -> HashSet<lopdf::ObjectId> {
    let mut keep_ids = HashSet::new();
    keep_ids.insert(first.object_id);
    if let Ok(lopdf::Object::Stream(stream)) = doc.get_object(first.object_id) {
        if let Ok(lopdf::Object::Reference(smask_id)) = stream.dict.get(b"SMask") {
            keep_ids.insert(*smask_id);
        }
    }
    keep_ids
}

/// サムネイル抽出用に先頭ページ画像と総画像ページ数をロードする。
/// 大容量の非暗号化 PDF では 2 パスフィルタロードを用いてピークメモリを大幅に削減する。
fn load_first_page_doc_for_thumbnail(
    bytes: &[u8],
    path: &Path,
    use_two_pass: bool,
) -> CoreResult<(lopdf::Document, PdfPageImageInfo, u32)> {
    if !use_two_pass {
        let doc = load_and_decrypt_pdf(bytes, path)?;
        let pages = collect_pdf_page_images(&doc);
        let total = pages.len() as u32;
        let first = pages
            .into_iter()
            .next()
            .ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))?;
        return Ok((doc, first, total));
    }

    // Pass 1: 全画像ストリーム本体を空にして辞書とページ構造のみ低メモリで取得
    let meta_doc = load_pdf_with_options(bytes, path, Some(strip_all_image_streams_filter))?;
    let pages = collect_pdf_page_images(&meta_doc);
    let total = pages.len() as u32;
    let first = pages
        .into_iter()
        .next()
        .ok_or_else(|| CoreError::NoValidImages(path.to_path_buf()))?;

    // 暗号化 PDF では lopdf が filter_func を無視して全読込済みのため、そのまま再利用する
    if meta_doc.was_encrypted() {
        return Ok((meta_doc, first, total));
    }

    // Pass 2: 先頭画像（+ SMask）のみストリーム本体を保持して再ロード
    let keep_ids = collect_keep_ids_for_first_page(&meta_doc, &first);
    drop(meta_doc);
    let _guard = KeepImageIdsGuard::set(keep_ids);
    let doc = load_pdf_with_options(bytes, path, Some(keep_target_image_streams_filter))?;
    Ok((doc, first, total))
}

/// PDFファイルを開き、各ページの埋め込み画像エントリを収集する
pub fn open_pdf_archive(
    path: PathBuf,
    bytes: &[u8],
) -> CoreResult<(lopdf::Document, Vec<PdfPageImageInfo>, Vec<ArchiveImageEntry>)> {
    let mut doc = load_and_decrypt_pdf(bytes, &path)?;
    let pages = collect_pdf_page_images(&doc);
    if pages.is_empty() {
        return Err(CoreError::NoValidImages(path));
    }
    strip_pdf_image_subtypes(&mut doc, &pages);

    let entries = pages
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let ext = if p.is_jpeg && p.rotation == 0 && !p.has_smask { "jpg" } else { "png" };
            ArchiveImageEntry {
                name: format!("page_{:04}.{}", idx + 1, ext),
                zip_index: idx,
                uncompressed_size: p.raw_size,
            }
        })
        .collect();

    Ok((doc, pages, entries))
}

/// PDFドキュメントが現在も暗号化（未復号）状態か判定する
pub fn is_pdf_encrypted(doc: &lopdf::Document) -> bool {
    doc.is_encrypted() || (doc.trailer.get(b"Encrypt").is_ok() && !doc.was_encrypted())
}

/// PDFの間接参照オブジェクトを最大8階層まで安全に解決する
pub fn resolve_pdf_obj<'a>(
    doc: &'a lopdf::Document,
    obj: &'a lopdf::Object,
) -> Option<&'a lopdf::Object> {
    let mut current = obj;
    for _ in 0..8 {
        match current {
            lopdf::Object::Reference(id) => {
                current = doc.get_object(*id).ok()?;
            }
            other => return Some(other),
        }
    }
    None
}

/// PDF辞書から整数値を取得するヘルパー（間接参照対応）
pub fn get_pdf_dict_u32(
    doc: &lopdf::Document,
    dict: &lopdf::Dictionary,
    key: &[u8],
) -> Option<u32> {
    let val = dict.get(key).ok()?;
    match resolve_pdf_obj(doc, val)? {
        lopdf::Object::Integer(n) if *n > 0 => u32::try_from(*n).ok(),
        lopdf::Object::Real(f) if *f > 0.0 => Some(*f as u32),
        _ => None,
    }
}

/// PDFストリーム辞書からフィルタ名一覧（例: ["DCTDecode"]）を取得する
pub fn get_pdf_stream_filters(doc: &lopdf::Document, dict: &lopdf::Dictionary) -> Vec<String> {
    let Ok(filter_obj) = dict.get(b"Filter") else {
        return Vec::new();
    };
    let Some(resolved) = resolve_pdf_obj(doc, filter_obj) else {
        return Vec::new();
    };
    match resolved {
        lopdf::Object::Name(name) => vec![String::from_utf8_lossy(name).into_owned()],
        lopdf::Object::Array(arr) => arr
            .iter()
            .filter_map(|item| match resolve_pdf_obj(doc, item)? {
                lopdf::Object::Name(n) => Some(String::from_utf8_lossy(n).into_owned()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// PDFページの `/Rotate` 属性を取得し、0/90/180/270 に正規化する（親ノード `/Parent` からの継承に対応）
pub fn find_pdf_page_rotate(doc: &lopdf::Document, page_id: lopdf::ObjectId) -> u16 {
    let mut current_id = page_id;
    for _ in 0..8 {
        let Ok(obj) = doc.get_object(current_id) else {
            break;
        };
        let Ok(dict) = obj.as_dict() else {
            break;
        };
        if let Ok(rot_obj) = dict.get(b"Rotate") {
            if let Some(lopdf::Object::Integer(deg)) = resolve_pdf_obj(doc, rot_obj) {
                let normalized = deg.rem_euclid(360);
                return match normalized {
                    90 | 180 | 270 => normalized as u16,
                    _ => 0,
                };
            }
        }
        if let Ok(lopdf::Object::Reference(pid)) = dict.get(b"Parent") {
            current_id = *pid;
            continue;
        }
        break;
    }
    0
}

/// PDFページの `/Resources` 辞書を取得する（親ノード `/Parent` からの継承に対応）
pub fn find_pdf_page_resources(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Option<&lopdf::Dictionary> {
    let mut current_id = page_id;
    for _ in 0..8 {
        let obj = doc.get_object(current_id).ok()?;
        let dict = obj.as_dict().ok()?;
        if let Ok(res_obj) = dict.get(b"Resources") {
            if let Some(lopdf::Object::Dictionary(res_dict)) = resolve_pdf_obj(doc, res_obj) {
                return Some(res_dict);
            }
        }
        if let Ok(lopdf::Object::Reference(pid)) = dict.get(b"Parent") {
            current_id = *pid;
            continue;
        }
        break;
    }
    None
}

/// `/Resources` 辞書内の `/XObject` から `/Subtype /Image` ストリームを再帰的に収集する（Form XObject 内部にも対応）
pub fn collect_images_from_resources(
    doc: &lopdf::Document,
    resources: &lopdf::Dictionary,
    depth: u8,
    out: &mut Vec<PdfPageImageInfo>,
) {
    if depth > 3 {
        return;
    }
    let Ok(xobj_entry) = resources.get(b"XObject") else {
        return;
    };
    let Some(lopdf::Object::Dictionary(xobj_dict)) = resolve_pdf_obj(doc, xobj_entry) else {
        return;
    };

    // PDFのXObjectキー名（/Im0, /Im1等）で自然順ソートして走査順序を安定化
    let mut keys: Vec<&Vec<u8>> = xobj_dict.iter().map(|(k, _)| k).collect();
    keys.sort_by(|a, b| {
        let sa = String::from_utf8_lossy(a);
        let sb = String::from_utf8_lossy(b);
        natural_compare(&sa, &sb)
    });

    for key in keys {
        let Ok(val) = xobj_dict.get(key) else {
            continue;
        };
        let lopdf::Object::Reference(obj_id) = val else {
            continue;
        };
        let Ok(lopdf::Object::Stream(stream)) = doc.get_object(*obj_id) else {
            continue;
        };
        let Ok(subtype_obj) = stream.dict.get(b"Subtype") else {
            continue;
        };
        let Some(lopdf::Object::Name(subtype)) = resolve_pdf_obj(doc, subtype_obj) else {
            continue;
        };

        if subtype.eq_ignore_ascii_case(b"Image") {
            let Some(width) = get_pdf_dict_u32(doc, &stream.dict, b"Width") else {
                continue;
            };
            let Some(height) = get_pdf_dict_u32(doc, &stream.dict, b"Height") else {
                continue;
            };
            if width == 0
                || height == 0
                || width > MAX_IMAGE_DIMENSION
                || height > MAX_IMAGE_DIMENSION
                || (width as u64) * (height as u64) > MAX_IMAGE_PIXELS
            {
                continue;
            }
            let filters = get_pdf_stream_filters(doc, &stream.dict);
            let is_jpeg = filters
                .last()
                .map(|f| f.eq_ignore_ascii_case("DCTDecode") || f.eq_ignore_ascii_case("DCT"))
                .unwrap_or(false)
                || stream.content.starts_with(&[0xFF, 0xD8, 0xFF]);
            out.push(PdfPageImageInfo {
                object_id: *obj_id,
                width,
                height,
                raw_size: stream.content.len() as u64,
                is_jpeg,
                rotation: 0,
                has_smask: stream.dict.has(b"SMask"),
            });
        } else if subtype.eq_ignore_ascii_case(b"Form") {
            if let Ok(sub_res_obj) = stream.dict.get(b"Resources") {
                if let Some(lopdf::Object::Dictionary(sub_res)) = resolve_pdf_obj(doc, sub_res_obj) {
                    collect_images_from_resources(doc, sub_res, depth + 1, out);
                }
            }
        }
    }
}

/// PDFドキュメントの全ページを走査し、各ページのメイン埋め込み画像情報を収集する
pub fn collect_pdf_page_images(doc: &lopdf::Document) -> Vec<PdfPageImageInfo> {
    let pages = doc.get_pages();
    let mut results = Vec::with_capacity(pages.len());

    for (_page_num, page_id) in pages {
        let Some(resources) = find_pdf_page_resources(doc, page_id) else {
            continue;
        };
        let mut page_candidates = Vec::new();
        collect_images_from_resources(doc, resources, 0, &mut page_candidates);
        if page_candidates.is_empty() {
            continue;
        }
        // 1ページ内に複数の画像XObject（本文＋微小なロゴ等）がある場合は面積最大のメイン画像を採用
        if let Some(mut best) = page_candidates
            .into_iter()
            .max_by_key(|info| (info.width as u64) * (info.height as u64))
        {
            best.rotation = find_pdf_page_rotate(doc, page_id);
            results.push(best);
        }
    }

    results
}

/// `lopdf::Stream::decompressed_content()` が `/Subtype /Image` に対して `Error::Type` を返す制限を回避するため、
/// 収集済みの対象画像ストリーム辞書から `/Subtype` を事前に除去し、展開時のストリームクローンを不要にする
pub fn strip_pdf_image_subtypes(doc: &mut lopdf::Document, pages: &[PdfPageImageInfo]) {
    for p in pages {
        if let Ok(lopdf::Object::Stream(ref mut stream)) = doc.get_object_mut(p.object_id) {
            stream.dict.remove(b"Subtype");
        }
    }
}

/// PDFの1bitモノクロ画像における `/Decode [1 0]` 反転指定の有無を判定する
pub fn is_pdf_1bit_decode_inverted(doc: &lopdf::Document, dict: &lopdf::Dictionary) -> bool {
    let Ok(decode_obj) = dict.get(b"Decode") else {
        return false;
    };
    let Some(lopdf::Object::Array(arr)) = resolve_pdf_obj(doc, decode_obj) else {
        return false;
    };
    if arr.len() < 2 {
        return false;
    }
    let to_f32 = |o: &lopdf::Object| -> Option<f32> {
        match resolve_pdf_obj(doc, o)? {
            lopdf::Object::Integer(n) => Some(*n as f32),
            lopdf::Object::Real(f) => Some(*f as f32),
            _ => None,
        }
    };
    match (to_f32(&arr[0]), to_f32(&arr[1])) {
        (Some(d0), Some(d1)) => d0 > d1,
        _ => false,
    }
}

/// PDFストリームを展開する（全フィルタ段で上限付きストリーミング展開を行い、`lopdf` の無制限展開を回避して OOM を防止）
#[cfg(test)]
fn decompress_pdf_stream_with_limit(
    stream: &lopdf::Stream,
    filters: &[String],
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    decompress_pdf_stream_with_limit_and_doc(None, stream, filters, entry_name, max_limit)
}

fn resolve_opt_obj<'a>(
    doc: Option<&'a lopdf::Document>,
    obj: &'a lopdf::Object,
) -> Option<&'a lopdf::Object> {
    match doc {
        Some(d) => resolve_pdf_obj(d, obj),
        None => Some(obj),
    }
}

fn decompress_pdf_stream_with_limit_and_doc(
    doc: Option<&lopdf::Document>,
    stream: &lopdf::Stream,
    filters: &[String],
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    const MAX_PDF_FILTER_CHAIN: usize = 8;

    if stream.content.len() as u64 > max_limit {
        return Err(CoreError::ZipBombDetected {
            entry_name: entry_name.to_string(),
            max_size: max_limit,
        });
    }
    if filters.is_empty() {
        return Ok(stream.content.clone());
    }
    if filters.len() > MAX_PDF_FILTER_CHAIN {
        return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
    }

    let parms_for_stage = |idx: usize| -> Option<&lopdf::Dictionary> {
        let raw_parms_obj = stream.dict.get(b"DecodeParms").ok()?;
        let parms_obj = resolve_opt_obj(doc, raw_parms_obj)?;
        match parms_obj {
            lopdf::Object::Dictionary(d) => (idx == 0).then_some(d),
            lopdf::Object::Array(arr) => arr
                .get(idx)
                .and_then(|o| resolve_opt_obj(doc, o))
                .and_then(|o| o.as_dict().ok()),
            _ => None,
        }
    };

    let mut buffer = stream.content.clone();
    for (idx, filter) in filters.iter().enumerate() {
        if filter.eq_ignore_ascii_case("FlateDecode") || filter.eq_ignore_ascii_case("Fl") {
            buffer =
                decode_flate_with_limit(doc, &buffer, parms_for_stage(idx), entry_name, max_limit)?;
        } else if filter.eq_ignore_ascii_case("ASCIIHexDecode")
            || filter.eq_ignore_ascii_case("AHx")
        {
            buffer = decode_ascii_hex_with_limit(&buffer, entry_name, max_limit)?;
        } else if filter.eq_ignore_ascii_case("ASCII85Decode")
            || filter.eq_ignore_ascii_case("A85")
        {
            buffer = decode_ascii85_with_limit(&buffer, entry_name, max_limit)?;
        } else if filter.eq_ignore_ascii_case("RunLengthDecode")
            || filter.eq_ignore_ascii_case("RL")
        {
            buffer = decode_run_length_with_limit(&buffer, entry_name, max_limit)?;
        } else if (filter.eq_ignore_ascii_case("DCTDecode")
            || filter.eq_ignore_ascii_case("DCT")
            || filter.eq_ignore_ascii_case("JPXDecode"))
            && idx + 1 == filters.len()
        {
            // 末尾の DCTDecode / JPXDecode は呼び出し元の埋め込み画像デコーダへそのまま渡す
            break;
        } else {
            // 上限付きデコーダ未対応のフィルタ（LZWDecode 等）は無制限の `decompressed_content()` に委ねず拒否する
            return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
        }

        if buffer.len() as u64 > max_limit {
            return Err(CoreError::ZipBombDetected {
                entry_name: entry_name.to_string(),
                max_size: max_limit,
            });
        }
    }

    Ok(buffer)
}

fn decode_flate_with_limit(
    doc: Option<&lopdf::Document>,
    input: &[u8],
    parms: Option<&lopdf::Dictionary>,
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    let parsed_parms = parms.map(|parms| {
        let get_i64 = |key: &[u8]| -> Option<i64> {
            let obj = parms.get(key).ok()?;
            resolve_opt_obj(doc, obj)?.as_i64().ok()
        };
        FlatePredictParms {
            predictor: get_i64(b"Predictor").unwrap_or(1),
            colors: get_i64(b"Colors").unwrap_or(1).max(1) as usize,
            bpc: get_i64(b"BitsPerComponent").unwrap_or(8).max(1) as usize,
            columns: get_i64(b"Columns").unwrap_or(1).max(1) as usize,
        }
    });
    decompress_flate_checked(input, parsed_parms, entry_name, max_limit)
}

fn decode_ascii_hex_with_limit(
    input: &[u8],
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() / 2).min(4 * 1024 * 1024));
    let mut pending_hi: Option<u8> = None;
    for &b in input {
        if b == b'>' {
            break;
        }
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0x00) {
            continue;
        }
        let nibble = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return Err(CoreError::NoValidImages(PathBuf::from(entry_name))),
        };
        if let Some(hi) = pending_hi.take() {
            if out.len() as u64 >= max_limit {
                return Err(CoreError::ZipBombDetected {
                    entry_name: entry_name.to_string(),
                    max_size: max_limit,
                });
            }
            out.push((hi << 4) | nibble);
        } else {
            pending_hi = Some(nibble);
        }
    }
    if let Some(hi) = pending_hi {
        if out.len() as u64 >= max_limit {
            return Err(CoreError::ZipBombDetected {
                entry_name: entry_name.to_string(),
                max_size: max_limit,
            });
        }
        out.push(hi << 4);
    }
    Ok(out)
}

fn decode_ascii85_with_limit(
    input: &[u8],
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len().min(4 * 1024 * 1024));
    let mut group = [0u8; 5];
    let mut count = 0usize;
    let mut i = 0usize;

    while i < input.len() {
        let b = input[i];
        i += 1;
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0x00) {
            continue;
        }
        if b == b'~' {
            if input.get(i) == Some(&b'>') {
                break;
            }
            return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
        }
        if b == b'z' {
            if count != 0 {
                return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
            }
            if (out.len() as u64).saturating_add(4) > max_limit {
                return Err(CoreError::ZipBombDetected {
                    entry_name: entry_name.to_string(),
                    max_size: max_limit,
                });
            }
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
        }
        group[count] = b - b'!';
        count += 1;
        if count == 5 {
            let mut val = 0u32;
            for &d in &group {
                val = val
                    .checked_mul(85)
                    .and_then(|v| v.checked_add(d as u32))
                    .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            }
            if (out.len() as u64).saturating_add(4) > max_limit {
                return Err(CoreError::ZipBombDetected {
                    entry_name: entry_name.to_string(),
                    max_size: max_limit,
                });
            }
            out.extend_from_slice(&val.to_be_bytes());
            count = 0;
        }
    }

    if count == 1 {
        return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
    }
    if count > 1 {
        for slot in &mut group[count..] {
            *slot = 84;
        }
        let mut val = 0u32;
        for &d in &group {
            val = val
                .checked_mul(85)
                .and_then(|v| v.checked_add(d as u32))
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
        }
        let bytes = val.to_be_bytes();
        let emit = count - 1;
        if (out.len() as u64).saturating_add(emit as u64) > max_limit {
            return Err(CoreError::ZipBombDetected {
                entry_name: entry_name.to_string(),
                max_size: max_limit,
            });
        }
        out.extend_from_slice(&bytes[..emit]);
    }
    Ok(out)
}

fn decode_run_length_with_limit(
    input: &[u8],
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len().min(4 * 1024 * 1024));
    let mut i = 0usize;
    while i < input.len() {
        let len_byte = input[i];
        i += 1;
        if len_byte == 128 {
            break;
        } else if len_byte < 128 {
            let count = len_byte as usize + 1;
            if i + count > input.len() {
                return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
            }
            if (out.len() as u64).saturating_add(count as u64) > max_limit {
                return Err(CoreError::ZipBombDetected {
                    entry_name: entry_name.to_string(),
                    max_size: max_limit,
                });
            }
            out.extend_from_slice(&input[i..i + count]);
            i += count;
        } else {
            let count = 257usize - len_byte as usize;
            let Some(&val) = input.get(i) else {
                return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
            };
            i += 1;
            if (out.len() as u64).saturating_add(count as u64) > max_limit {
                return Err(CoreError::ZipBombDetected {
                    entry_name: entry_name.to_string(),
                    max_size: max_limit,
                });
            }
            out.resize(out.len() + count, val);
        }
    }
    Ok(out)
}

/// PDFストリームを展開する（サイズ上限チェック付き・`/Subtype /Image` 回避対応）
fn decompress_pdf_stream(
    doc: &lopdf::Document,
    stream: &lopdf::Stream,
    filters: &[String],
    entry_name: &str,
) -> CoreResult<Vec<u8>> {
    decompress_pdf_stream_with_limit_and_doc(
        Some(doc),
        stream,
        filters,
        entry_name,
        MAX_ENTRY_UNCOMPRESSED_SIZE,
    )
}

/// 埋め込み JPEG/PNG バイト列の実ヘッダ寸法を検証した上でデコードする（画像爆弾 DoS 防止）
pub(super) fn decode_embedded_pdf_image_with_limits(bytes: &[u8]) -> CoreResult<DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(super::build_image_decode_limits());
    let (w, h) = reader.into_dimensions()?;
    super::MangaArchive::validate_image_dimensions(w, h)?;

    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(super::build_image_decode_limits());
    let img = reader.decode()?;
    let (dw, dh) = img.dimensions();
    super::MangaArchive::validate_image_dimensions(dw, dh)?;
    Ok(img)
}

/// PDF辞書から `/ColorSpace` を解析し、標準チャネル数および `/Indexed` パレットカラーに対応する
fn parse_pdf_color_space(doc: &lopdf::Document, dict: &lopdf::Dictionary) -> PdfColorSpace {
    let Ok(cs_obj) = dict.get(b"ColorSpace") else {
        return PdfColorSpace::Standard(None);
    };
    let Some(resolved) = resolve_pdf_obj(doc, cs_obj) else {
        return PdfColorSpace::Standard(None);
    };
    match resolved {
        lopdf::Object::Name(name) => PdfColorSpace::Standard(standard_color_space_channels(name)),
        lopdf::Object::Array(arr) if !arr.is_empty() => {
            let Some(lopdf::Object::Name(cs_name)) = resolve_pdf_obj(doc, &arr[0]) else {
                return PdfColorSpace::Standard(None);
            };
            if !cs_name.eq_ignore_ascii_case(b"Indexed") && !cs_name.eq_ignore_ascii_case(b"I") {
                return PdfColorSpace::Standard(standard_color_space_channels(cs_name));
            }
            if arr.len() < 4 {
                return PdfColorSpace::Standard(None);
            }
            let base_name = match resolve_pdf_obj(doc, &arr[1]) {
                Some(lopdf::Object::Name(n)) => n.as_slice(),
                Some(lopdf::Object::Array(base_arr)) => {
                    match base_arr.first().and_then(|o| resolve_pdf_obj(doc, o)) {
                        Some(lopdf::Object::Name(n)) => n.as_slice(),
                        _ => return PdfColorSpace::Standard(None),
                    }
                }
                _ => return PdfColorSpace::Standard(None),
            };
            let hival = match resolve_pdf_obj(doc, &arr[2]) {
                Some(lopdf::Object::Integer(n)) if (0..=255).contains(n) => *n as usize,
                _ => return PdfColorSpace::Standard(None),
            };
            let lookup_bytes: Vec<u8> = match resolve_pdf_obj(doc, &arr[3]) {
                Some(lopdf::Object::String(bytes, _)) => bytes.clone(),
                Some(lopdf::Object::Stream(stream)) => {
                    let filters = get_pdf_stream_filters(doc, &stream.dict);
                    match decompress_pdf_stream(doc, stream, &filters, "indexed_palette") {
                        Ok(b) => b,
                        Err(_) => return PdfColorSpace::Standard(None),
                    }
                }
                _ => return PdfColorSpace::Standard(None),
            };
            build_indexed_color_space(base_name, hival + 1, &lookup_bytes)
        }
        _ => PdfColorSpace::Standard(None),
    }
}

/// 生ピクセルバッファから `DynamicImage` を復元する（RGB8 / Gray8 / 1,2,4bit / CMYK8 / Indexed）
fn decode_raw_pdf_pixels(
    doc: &lopdf::Document,
    dict: &lopdf::Dictionary,
    decompressed: Vec<u8>,
    w: u32,
    h: u32,
    entry_name: &str,
) -> CoreResult<DynamicImage> {
    let bpc = get_pdf_dict_u32(doc, dict, b"BitsPerComponent").unwrap_or(8);
    let color_space = parse_pdf_color_space(doc, dict);
    let inverted = is_pdf_1bit_decode_inverted(doc, dict);
    decode_raw_pdf_pixels_common(&color_space, bpc, inverted, decompressed, w, h, entry_name)
}

/// `/SMask`（ソフトマスク）ストリームを抽出し、期待寸法と一致する場合に 8bit アルファ配列を返す
fn extract_smask_luma(
    doc: &lopdf::Document,
    dict: &lopdf::Dictionary,
    expected_w: u32,
    expected_h: u32,
    entry_name: &str,
) -> Option<Vec<u8>> {
    let smask_ref = dict.get(b"SMask").ok()?;
    let lopdf::Object::Stream(mask_stream) = resolve_pdf_obj(doc, smask_ref)? else {
        return None;
    };
    let mw = get_pdf_dict_u32(doc, &mask_stream.dict, b"Width")?;
    let mh = get_pdf_dict_u32(doc, &mask_stream.dict, b"Height")?;
    if mw != expected_w || mh != expected_h {
        return None;
    }
    let filters = get_pdf_stream_filters(doc, &mask_stream.dict);
    let data = decompress_pdf_stream(doc, mask_stream, &filters, entry_name).ok()?;
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) || data.starts_with(&[0x89, b'P', b'N', b'G']) {
        let img = decode_embedded_pdf_image_with_limits(&data).ok()?;
        if img.width() != expected_w || img.height() != expected_h {
            return None;
        }
        return Some(img.into_luma8().into_raw());
    }
    let img = decode_raw_pdf_pixels(doc, &mask_stream.dict, data, mw, mh, entry_name).ok()?;
    Some(img.into_luma8().into_raw())
}

/// PDFの指定された画像XObjectから画像バイナリ（JPEGまたはPNG）を抽出する（方式A）
pub fn extract_pdf_image_bytes(
    doc: &lopdf::Document,
    info: &PdfPageImageInfo,
    entry_name: &str,
) -> CoreResult<Vec<u8>> {
    match resolve_pdf_image_source(doc, info, entry_name)? {
        PdfImageSource::EncodedRef(bytes) => Ok(bytes.to_vec()),
        PdfImageSource::EncodedOwned(bytes) => Ok(bytes),
        PdfImageSource::Decoded(processed) => {
            let mut png_bytes = Vec::new();
            processed.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;
            Ok(png_bytes)
        }
    }
}

/// PDF サムネイル生成用の抽出画像（PNG 往復を避けるためデコード済み画像はそのまま返す）
pub enum PdfExtractedImage {
    /// 回転・SMask なしの素 JPEG / PNG バイト列
    EncodedBytes(Vec<u8>),
    /// デコードおよび SMask・回転適用済みの画像（直接リサイズ＋JPEG 化可能）
    Decoded(DynamicImage),
}

enum PdfImageSource<'a> {
    EncodedRef(&'a [u8]),
    EncodedOwned(Vec<u8>),
    Decoded(DynamicImage),
}

fn resolve_pdf_image_source<'a>(
    doc: &'a lopdf::Document,
    info: &PdfPageImageInfo,
    entry_name: &str,
) -> CoreResult<PdfImageSource<'a>> {
    let obj = doc.get_object(info.object_id)?;
    let stream = obj.as_stream()?;

    if stream.content.len() as u64 > MAX_ENTRY_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: entry_name.to_string(),
            max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
        });
    }

    let filters = get_pdf_stream_filters(doc, &stream.dict);
    let smask = extract_smask_luma(doc, &stream.dict, info.width, info.height, entry_name);

    let is_direct_jpeg = (filters.len() == 1
        && (filters[0].eq_ignore_ascii_case("DCTDecode") || filters[0].eq_ignore_ascii_case("DCT")))
        || (filters.is_empty() && stream.content.starts_with(&[0xFF, 0xD8, 0xFF]));

    if is_direct_jpeg {
        if info.rotation == 0 && smask.is_none() {
            return Ok(PdfImageSource::EncodedRef(&stream.content));
        }
        let img = decode_embedded_pdf_image_with_limits(&stream.content)?;
        let processed = apply_smask_and_rotation(img, smask, info.rotation);
        return Ok(PdfImageSource::Decoded(processed));
    }

    let decompressed = decompress_pdf_stream(doc, stream, &filters, entry_name)?;

    if decompressed.starts_with(&[0xFF, 0xD8, 0xFF])
        || decompressed.starts_with(&[0x89, b'P', b'N', b'G'])
    {
        if info.rotation == 0 && smask.is_none() {
            return Ok(PdfImageSource::EncodedOwned(decompressed));
        }
        let img = decode_embedded_pdf_image_with_limits(&decompressed)?;
        let processed = apply_smask_and_rotation(img, smask, info.rotation);
        return Ok(PdfImageSource::Decoded(processed));
    }

    let dyn_img = decode_raw_pdf_pixels(
        doc,
        &stream.dict,
        decompressed,
        info.width,
        info.height,
        entry_name,
    )?;
    let processed = apply_smask_and_rotation(dyn_img, smask, info.rotation);
    Ok(PdfImageSource::Decoded(processed))
}

/// PDFの指定された画像XObjectから `DynamicImage` を直接デコードする（PNG 往復と JPEG クローンを排除）
pub(crate) fn decode_pdf_page_image(
    doc: &lopdf::Document,
    info: &PdfPageImageInfo,
    entry_name: &str,
) -> CoreResult<DynamicImage> {
    match resolve_pdf_image_source(doc, info, entry_name)? {
        PdfImageSource::EncodedRef(bytes) => super::MangaArchive::decode_image_bytes_checked(bytes),
        PdfImageSource::EncodedOwned(bytes) => {
            super::MangaArchive::decode_image_bytes_checked(&bytes)
        }
        PdfImageSource::Decoded(processed) => {
            let (w, h) = processed.dimensions();
            super::MangaArchive::validate_image_dimensions(w, h)?;
            Ok(processed)
        }
    }
}

/// PDFの指定された画像XObjectからサムネイル生成用の画像を抽出する（PNG 往復を排除）
pub fn extract_pdf_image_for_thumbnail(
    doc: &lopdf::Document,
    info: &PdfPageImageInfo,
    entry_name: &str,
) -> CoreResult<PdfExtractedImage> {
    match resolve_pdf_image_source(doc, info, entry_name)? {
        PdfImageSource::EncodedRef(bytes) => Ok(PdfExtractedImage::EncodedBytes(bytes.to_vec())),
        PdfImageSource::EncodedOwned(bytes) => Ok(PdfExtractedImage::EncodedBytes(bytes)),
        PdfImageSource::Decoded(processed) => Ok(PdfExtractedImage::Decoded(processed)),
    }
}

/// PDFファイルから先頭ページのサムネイル用画像と総画像ページ数を抽出する（PNG 往復なし）
pub fn extract_pdf_first_image_and_count_for_thumbnail(
    path: &Path,
) -> CoreResult<(PdfExtractedImage, u32)> {
    const MAX_PDF_FILE_SIZE: u64 = 1024 * 1024 * 1024;
    let file = super::open_file_for_shared_read(path)?;
    let size = file.metadata()?.len();
    if size == 0 {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    }
    if size > MAX_PDF_FILE_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().to_string(),
            max_size: MAX_PDF_FILE_SIZE,
        });
    }
    let mmap = super::SharedArchiveData::from_file(path, file, size, super::MAX_NETWORK_ARCHIVE_BYTES)?;
    if let Some((first, page_count)) = super::pdf_lazy::try_open_lazy_pdf_first_page(&mmap) {
        match super::pdf_lazy::extract_lazy_pdf_image_for_thumbnail(&mmap, &first, "page_0001") {
            Ok(extracted) => return Ok((extracted, page_count)),
            Err(
                e @ (CoreError::ZipBombDetected { .. }
                | CoreError::ImageDimensionTooLarge { .. }
                | CoreError::ImagePixelsTooLarge { .. }),
            ) => return Err(e),
            Err(_) => {}
        }
    }
    let use_two_pass = size > PDF_TWO_PASS_THRESHOLD_BYTES;
    let (mut doc, first, page_count) =
        load_first_page_doc_for_thumbnail(&mmap, path, use_two_pass)?;
    drop(mmap);
    strip_pdf_image_subtypes(&mut doc, std::slice::from_ref(&first));
    let extracted = extract_pdf_image_for_thumbnail(&doc, &first, "page_0001")?;
    Ok((extracted, page_count))
}

/// PDFファイルから先頭ページの画像バイト列と総画像ページ数を抽出する
pub fn extract_pdf_first_image_and_count(path: &Path) -> CoreResult<(Vec<u8>, u32)> {
    const MAX_PDF_FILE_SIZE: u64 = 1024 * 1024 * 1024;
    let file = super::open_file_for_shared_read(path)?;
    let size = file.metadata()?.len();
    if size == 0 {
        return Err(CoreError::NoValidImages(path.to_path_buf()));
    }
    if size > MAX_PDF_FILE_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: path.to_string_lossy().to_string(),
            max_size: MAX_PDF_FILE_SIZE,
        });
    }
    let mmap = super::SharedArchiveData::from_file(path, file, size, super::MAX_NETWORK_ARCHIVE_BYTES)?;
    if let Some((first, page_count)) = super::pdf_lazy::try_open_lazy_pdf_first_page(&mmap) {
        match super::pdf_lazy::extract_lazy_pdf_image_bytes(&mmap, &first, "page_0001") {
            Ok(bytes) => return Ok((bytes, page_count)),
            Err(
                e @ (CoreError::ZipBombDetected { .. }
                | CoreError::ImageDimensionTooLarge { .. }
                | CoreError::ImagePixelsTooLarge { .. }),
            ) => return Err(e),
            Err(_) => {}
        }
    }
    let use_two_pass = size > PDF_TWO_PASS_THRESHOLD_BYTES;
    let (mut doc, first, page_count) =
        load_first_page_doc_for_thumbnail(&mmap, path, use_two_pass)?;
    drop(mmap);
    strip_pdf_image_subtypes(&mut doc, std::slice::from_ref(&first));
    let bytes = extract_pdf_image_bytes(&doc, &first, "page_0001")?;
    Ok((bytes, page_count))
}

#[cfg(test)]
#[path = "pdf_tests.rs"]
mod tests;
