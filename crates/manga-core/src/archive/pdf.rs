//! PDF電子書籍ドキュメントバックエンド（lopdf による XObject 画像抽出方式 A）

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock};

use image::{DynamicImage, GenericImageView, ImageFormat};
use lopdf::LoadOptions;

use crate::error::{CoreError, CoreResult};
use crate::naming::natural_compare;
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

/// PNG Predictor (10..=15) の逆変換を行う（展開サイズ上限チェック付き）
pub(super) fn decode_png_predictor(
    data: &[u8],
    colors: usize,
    bpc: usize,
    columns: usize,
    max_limit: u64,
) -> Option<Vec<u8>> {
    let bits_per_pixel = colors.checked_mul(bpc)?;
    let bpp = bits_per_pixel.div_ceil(8).max(1);
    let row_bytes = columns.checked_mul(bits_per_pixel)?.div_ceil(8);
    if row_bytes == 0 {
        return Some(Vec::new());
    }
    let stride = row_bytes.checked_add(1)?;
    if !data.len().is_multiple_of(stride) {
        return None;
    }
    let rows = data.len() / stride;
    let out_len = row_bytes.checked_mul(rows)?;
    if out_len as u64 > max_limit {
        return None;
    }
    let mut out = Vec::with_capacity(out_len);
    for r in 0..rows {
        let filter = data[r * stride];
        let src = &data[r * stride + 1..(r + 1) * stride];
        let row_start = out.len();
        out.resize(row_start + row_bytes, 0);
        for i in 0..row_bytes {
            let raw = src[i];
            let left = if i >= bpp { out[row_start + i - bpp] } else { 0 };
            let up = if r > 0 { out[row_start - row_bytes + i] } else { 0 };
            let up_left = if r > 0 && i >= bpp {
                out[row_start - row_bytes + i - bpp]
            } else {
                0
            };
            let val = match filter {
                0 => raw,
                1 => raw.wrapping_add(left),
                2 => raw.wrapping_add(up),
                3 => raw.wrapping_add((((left as u16) + (up as u16)) / 2) as u8),
                4 => {
                    let p = (left as i32) + (up as i32) - (up_left as i32);
                    let pa = (p - left as i32).abs();
                    let pb = (p - up as i32).abs();
                    let pc = (p - up_left as i32).abs();
                    let pr = if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        up_left
                    };
                    raw.wrapping_add(pr)
                }
                _ => return None,
            };
            out[row_start + i] = val;
        }
    }
    Some(out)
}

/// TIFF Predictor 2 (Horizontal Differencing, 8bit) の逆変換を行う
pub(super) fn decode_tiff_predictor2(data: &mut [u8], colors: usize, bpc: usize, columns: usize) -> bool {
    if bpc != 8 || colors == 0 || columns == 0 {
        return false;
    }
    let row_bytes = match columns.checked_mul(colors) {
        Some(v) if v > 0 => v,
        _ => return false,
    };
    if !data.len().is_multiple_of(row_bytes) {
        return false;
    }
    for row in data.chunks_exact_mut(row_bytes) {
        for i in colors..row_bytes {
            row[i] = row[i].wrapping_add(row[i - colors]);
        }
    }
    true
}

/// PDFストリームを展開する（全フィルタ段で上限付きストリーミング展開を行い、`lopdf` の無制限展開を回避して OOM を防止）
fn decompress_pdf_stream_with_limit(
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
        let parms_obj = stream.dict.get(b"DecodeParms").ok()?;
        match parms_obj {
            lopdf::Object::Dictionary(d) => (idx == 0).then_some(d),
            lopdf::Object::Array(arr) => arr.get(idx).and_then(|o| o.as_dict().ok()),
            _ => None,
        }
    };

    let mut buffer = stream.content.clone();
    for (idx, filter) in filters.iter().enumerate() {
        if filter.eq_ignore_ascii_case("FlateDecode") || filter.eq_ignore_ascii_case("Fl") {
            buffer = decode_flate_with_limit(&buffer, parms_for_stage(idx), entry_name, max_limit)?;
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
    input: &[u8],
    parms: Option<&lopdf::Dictionary>,
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    use std::io::Read;
    let mut decoder = flate2::read::ZlibDecoder::new(Cursor::new(input));
    let mut buffer = Vec::with_capacity(input.len().min(4 * 1024 * 1024));
    (&mut decoder)
        .take(max_limit.saturating_add(1))
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > max_limit {
        return Err(CoreError::ZipBombDetected {
            entry_name: entry_name.to_string(),
            max_size: max_limit,
        });
    }

    if let Some(parms) = parms {
        let predictor = parms
            .get(b"Predictor")
            .and_then(|o| o.as_i64())
            .unwrap_or(1);
        let colors = parms
            .get(b"Colors")
            .and_then(|o| o.as_i64())
            .unwrap_or(1)
            .max(1) as usize;
        let bpc = parms
            .get(b"BitsPerComponent")
            .and_then(|o| o.as_i64())
            .unwrap_or(8)
            .max(1) as usize;
        let columns = parms
            .get(b"Columns")
            .and_then(|o| o.as_i64())
            .unwrap_or(1)
            .max(1) as usize;

        if (10..=15).contains(&predictor) {
            return decode_png_predictor(&buffer, colors, bpc, columns, max_limit)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)));
        } else if predictor == 2 {
            if !decode_tiff_predictor2(&mut buffer, colors, bpc, columns) {
                return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
            }
        } else if predictor != 1 {
            return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
        }
    }

    Ok(buffer)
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
    stream: &lopdf::Stream,
    filters: &[String],
    entry_name: &str,
) -> CoreResult<Vec<u8>> {
    decompress_pdf_stream_with_limit(stream, filters, entry_name, MAX_ENTRY_UNCOMPRESSED_SIZE)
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

/// PDFの `/Indexed` カラー空間のパレット情報（RGB8 3バイト単位）
enum PdfColorSpace {
    Standard,
    IndexedRgb(Vec<[u8; 3]>),
    IndexedGray(Vec<u8>),
}

/// CMYK 4バイトを RGB8 3バイトに変換する
#[inline]
pub(super) fn cmyk_to_rgb(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    let (c, m, y, k) = (c as u32, m as u32, y as u32, k as u32);
    [
        255u32.saturating_sub((c * (255 - k) / 255) + k) as u8,
        255u32.saturating_sub((m * (255 - k) / 255) + k) as u8,
        255u32.saturating_sub((y * (255 - k) / 255) + k) as u8,
    ]
}

/// PDF辞書から `/ColorSpace` を解析し、`/Indexed` パレットカラーに対応する
fn parse_pdf_color_space(doc: &lopdf::Document, dict: &lopdf::Dictionary) -> PdfColorSpace {
    let Ok(cs_obj) = dict.get(b"ColorSpace") else {
        return PdfColorSpace::Standard;
    };
    let Some(lopdf::Object::Array(arr)) = resolve_pdf_obj(doc, cs_obj) else {
        return PdfColorSpace::Standard;
    };
    if arr.len() < 4 {
        return PdfColorSpace::Standard;
    }
    let Some(lopdf::Object::Name(cs_name)) = resolve_pdf_obj(doc, &arr[0]) else {
        return PdfColorSpace::Standard;
    };
    if !cs_name.eq_ignore_ascii_case(b"Indexed") && !cs_name.eq_ignore_ascii_case(b"I") {
        return PdfColorSpace::Standard;
    }

    let base_name = match resolve_pdf_obj(doc, &arr[1]) {
        Some(lopdf::Object::Name(n)) => n.as_slice(),
        Some(lopdf::Object::Array(base_arr)) => match base_arr.first().and_then(|o| resolve_pdf_obj(doc, o)) {
            Some(lopdf::Object::Name(n)) => n.as_slice(),
            _ => return PdfColorSpace::Standard,
        },
        _ => return PdfColorSpace::Standard,
    };

    let hival = match resolve_pdf_obj(doc, &arr[2]) {
        Some(lopdf::Object::Integer(n)) if (0..=255).contains(n) => *n as usize,
        _ => return PdfColorSpace::Standard,
    };
    let entry_count = hival + 1;

    let lookup_bytes: Vec<u8> = match resolve_pdf_obj(doc, &arr[3]) {
        Some(lopdf::Object::String(bytes, _)) => bytes.clone(),
        Some(lopdf::Object::Stream(stream)) => {
            let filters = get_pdf_stream_filters(doc, &stream.dict);
            match decompress_pdf_stream(stream, &filters, "indexed_palette") {
                Ok(b) => b,
                Err(_) => return PdfColorSpace::Standard,
            }
        }
        _ => return PdfColorSpace::Standard,
    };

    if base_name.eq_ignore_ascii_case(b"DeviceRGB") || base_name.eq_ignore_ascii_case(b"RGB") {
        let mut palette = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let off = i * 3;
            if off + 2 < lookup_bytes.len() {
                palette.push([lookup_bytes[off], lookup_bytes[off + 1], lookup_bytes[off + 2]]);
            } else {
                palette.push([0, 0, 0]);
            }
        }
        PdfColorSpace::IndexedRgb(palette)
    } else if base_name.eq_ignore_ascii_case(b"DeviceGray") || base_name.eq_ignore_ascii_case(b"G") {
        let mut palette = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            palette.push(*lookup_bytes.get(i).unwrap_or(&0));
        }
        PdfColorSpace::IndexedGray(palette)
    } else if base_name.eq_ignore_ascii_case(b"DeviceCMYK") || base_name.eq_ignore_ascii_case(b"CMYK") {
        let mut palette = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let off = i * 4;
            if off + 3 < lookup_bytes.len() {
                palette.push(cmyk_to_rgb(
                    lookup_bytes[off],
                    lookup_bytes[off + 1],
                    lookup_bytes[off + 2],
                    lookup_bytes[off + 3],
                ));
            } else {
                palette.push([0, 0, 0]);
            }
        }
        PdfColorSpace::IndexedRgb(palette)
    } else {
        PdfColorSpace::Standard
    }
}

/// 1bit / 2bit / 4bit パック済みピクセルデータを行末バイト境界パディングを考慮して展開する
pub(super) fn unpack_sub_byte_samples(
    data: &[u8],
    width: usize,
    height: usize,
    bits_per_component: u32,
) -> Option<Vec<u8>> {
    if !matches!(bits_per_component, 1 | 2 | 4) {
        return None;
    }
    let bpc = bits_per_component as usize;
    let row_bytes = width.saturating_mul(bpc).div_ceil(8);
    if data.len() < row_bytes.saturating_mul(height) {
        return None;
    }
    let mask = ((1u16 << bpc) - 1) as u8;
    let samples_per_byte = 8 / bpc;
    let mut out = Vec::with_capacity(width.saturating_mul(height));
    for y in 0..height {
        let row_start = y * row_bytes;
        for x in 0..width {
            let byte = data[row_start + (x / samples_per_byte)];
            let shift = 8 - bpc - ((x % samples_per_byte) * bpc);
            out.push((byte >> shift) & mask);
        }
    }
    Some(out)
}

/// `/Indexed` カラー空間のインデックス配列を解決する（8bit または 1/2/4bit パック済み対応）
pub(super) fn resolve_indexed_indices<'a>(
    decompressed: &'a [u8],
    unpacked_buf: &'a mut Option<Vec<u8>>,
    w: u32,
    h: u32,
    bits_per_component: u32,
    pixel_count: usize,
) -> Option<&'a [u8]> {
    if bits_per_component == 8 && decompressed.len() >= pixel_count {
        Some(&decompressed[..pixel_count])
    } else {
        *unpacked_buf = unpack_sub_byte_samples(decompressed, w as usize, h as usize, bits_per_component);
        unpacked_buf.as_deref()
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
    let pixel_count = (w as usize).saturating_mul(h as usize);
    let bits_per_component = get_pdf_dict_u32(doc, dict, b"BitsPerComponent").unwrap_or(8);

    // 1. /Indexed パレットカラー（1/2/4/8bit）
    match parse_pdf_color_space(doc, dict) {
        PdfColorSpace::IndexedRgb(palette) if !palette.is_empty() => {
            let mut unpacked = None;
            let idxs = resolve_indexed_indices(
                &decompressed,
                &mut unpacked,
                w,
                h,
                bits_per_component,
                pixel_count,
            )
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            let mut rgb = Vec::with_capacity(pixel_count * 3);
            for &idx in idxs {
                let color = palette.get(idx as usize).copied().unwrap_or(palette[0]);
                rgb.extend_from_slice(&color);
            }
            let buf = image::RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            return Ok(DynamicImage::ImageRgb8(buf));
        }
        PdfColorSpace::IndexedGray(palette) if !palette.is_empty() => {
            let mut unpacked = None;
            let idxs = resolve_indexed_indices(
                &decompressed,
                &mut unpacked,
                w,
                h,
                bits_per_component,
                pixel_count,
            )
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            let gray: Vec<u8> = idxs
                .iter()
                .map(|&idx| palette.get(idx as usize).copied().unwrap_or(palette[0]))
                .collect();
            let buf = image::GrayImage::from_raw(w, h, gray)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
            return Ok(DynamicImage::ImageLuma8(buf));
        }
        _ => {}
    }

    // 2. 標準カラー空間（1,2,4bit Gray / RGB8 / Gray8 / CMYK8）
    let inverted = is_pdf_1bit_decode_inverted(doc, dict);
    if matches!(bits_per_component, 1 | 2 | 4) {
        let samples = unpack_sub_byte_samples(&decompressed, w as usize, h as usize, bits_per_component)
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
        let scale: u8 = match bits_per_component {
            1 => 255,
            2 => 85,
            4 => 17,
            _ => 1,
        };
        let gray: Vec<u8> = samples
            .into_iter()
            .map(|v| {
                let luma = v.saturating_mul(scale);
                if inverted { 255 - luma } else { luma }
            })
            .collect();
        let buf = image::GrayImage::from_raw(w, h, gray)
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
        Ok(DynamicImage::ImageLuma8(buf))
    } else {
        // /ColorSpace の明示指定を優先し、未指定時は CMYK(4) -> RGB(3) -> Gray(1) の順で判定する
        let explicit_channels = dict
            .get(b"ColorSpace")
            .ok()
            .and_then(|o| resolve_pdf_obj(doc, o))
            .and_then(|obj| match obj {
                lopdf::Object::Name(n) => Some(n.as_slice()),
                lopdf::Object::Array(arr) => arr
                    .first()
                    .and_then(|o| resolve_pdf_obj(doc, o))
                    .and_then(|o| match o {
                        lopdf::Object::Name(n) => Some(n.as_slice()),
                        _ => None,
                    }),
                _ => None,
            })
            .and_then(|name| {
                if name.eq_ignore_ascii_case(b"DeviceCMYK") || name.eq_ignore_ascii_case(b"CMYK") {
                    Some(4usize)
                } else if name.eq_ignore_ascii_case(b"DeviceRGB")
                    || name.eq_ignore_ascii_case(b"RGB")
                {
                    Some(3usize)
                } else if name.eq_ignore_ascii_case(b"DeviceGray")
                    || name.eq_ignore_ascii_case(b"G")
                {
                    Some(1usize)
                } else {
                    None
                }
            });

        let channels = explicit_channels.unwrap_or_else(|| {
            if decompressed.len() == pixel_count.saturating_mul(4) {
                4
            } else if decompressed.len() == pixel_count.saturating_mul(3) {
                3
            } else if decompressed.len() == pixel_count {
                1
            } else if decompressed.len() >= pixel_count.saturating_mul(4) {
                4
            } else if decompressed.len() >= pixel_count.saturating_mul(3) {
                3
            } else if decompressed.len() >= pixel_count {
                1
            } else {
                0
            }
        });

        match channels {
            4 if decompressed.len() >= pixel_count.saturating_mul(4) => {
                let mut rgb = Vec::with_capacity(pixel_count * 3);
                let cmyk_slice = &decompressed[..pixel_count.saturating_mul(4)];
                let (chunks, _) = cmyk_slice.as_chunks::<4>();
                for chunk in chunks {
                    let (c, m, y, k) = if inverted {
                        (255 - chunk[0], 255 - chunk[1], 255 - chunk[2], 255 - chunk[3])
                    } else {
                        (chunk[0], chunk[1], chunk[2], chunk[3])
                    };
                    rgb.extend_from_slice(&cmyk_to_rgb(c, m, y, k));
                }
                let buf = image::RgbImage::from_raw(w, h, rgb)
                    .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
                Ok(DynamicImage::ImageRgb8(buf))
            }
            3 if decompressed.len() >= pixel_count.saturating_mul(3) => {
                let mut rgb = decompressed;
                rgb.truncate(pixel_count.saturating_mul(3));
                let buf = image::RgbImage::from_raw(w, h, rgb)
                    .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
                Ok(DynamicImage::ImageRgb8(buf))
            }
            1 if decompressed.len() >= pixel_count => {
                let mut gray = decompressed;
                gray.truncate(pixel_count);
                if inverted {
                    for px in &mut gray {
                        *px = 255 - *px;
                    }
                }
                let buf = image::GrayImage::from_raw(w, h, gray)
                    .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
                Ok(DynamicImage::ImageLuma8(buf))
            }
            _ => Err(CoreError::NoValidImages(PathBuf::from(entry_name))),
        }
    }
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
    let data = decompress_pdf_stream(mask_stream, &filters, entry_name).ok()?;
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

/// `/SMask` のアルファ合成と `/Rotate` 回転を `DynamicImage` に適用する
pub(super) fn apply_smask_and_rotation(
    mut img: DynamicImage,
    smask: Option<Vec<u8>>,
    rotation: u16,
) -> DynamicImage {
    if let Some(alpha) = smask {
        let mut rgba = img.into_rgba8();
        for (px, a) in rgba.pixels_mut().zip(alpha) {
            px.0[3] = a;
        }
        img = DynamicImage::ImageRgba8(rgba);
    }
    match rotation {
        90 => img.rotate90(),
        180 => img.rotate180(),
        270 => img.rotate270(),
        _ => img,
    }
}

/// PDFの指定された画像XObjectから画像バイナリ（JPEGまたはPNG）を抽出する（方式A）
pub fn extract_pdf_image_bytes(
    doc: &lopdf::Document,
    info: &PdfPageImageInfo,
    entry_name: &str,
) -> CoreResult<Vec<u8>> {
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

    // 1. 単一 DCTDecode (JPEG) または生JPEGヘッダーの場合：
    //    回転なし かつ SMask なしなら再エンコードなしでそのまま返却
    let is_direct_jpeg = (filters.len() == 1
        && (filters[0].eq_ignore_ascii_case("DCTDecode") || filters[0].eq_ignore_ascii_case("DCT")))
        || (filters.is_empty() && stream.content.starts_with(&[0xFF, 0xD8, 0xFF]));

    if is_direct_jpeg {
        if info.rotation == 0 && smask.is_none() {
            return Ok(stream.content.clone());
        }
        let img = decode_embedded_pdf_image_with_limits(&stream.content)?;
        let processed = apply_smask_and_rotation(img, smask, info.rotation);
        let mut out = Vec::new();
        processed.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
        return Ok(out);
    }

    // 2. FlateDecode 等の圧縮ストリームを展開（サイズ上限チェック付き）
    let decompressed = decompress_pdf_stream(stream, &filters, entry_name)?;

    // 展開後データが既に JPEG または PNG バイナリである場合（[/FlateDecode /DCTDecode] 等）
    if decompressed.starts_with(&[0xFF, 0xD8, 0xFF])
        || decompressed.starts_with(&[0x89, b'P', b'N', b'G'])
    {
        if info.rotation == 0 && smask.is_none() {
            return Ok(decompressed);
        }
        let img = decode_embedded_pdf_image_with_limits(&decompressed)?;
        let processed = apply_smask_and_rotation(img, smask, info.rotation);
        let mut out = Vec::new();
        processed.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
        return Ok(out);
    }

    // 3. FlateDecode 等の生ピクセルバッファから復元し、SMask・回転を適用して PNG 出力
    let dyn_img = decode_raw_pdf_pixels(
        doc,
        &stream.dict,
        decompressed,
        info.width,
        info.height,
        entry_name,
    )?;
    let processed = apply_smask_and_rotation(dyn_img, smask, info.rotation);

    let mut png_bytes = Vec::new();
    processed.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;
    Ok(png_bytes)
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

    let decompressed = decompress_pdf_stream(stream, &filters, entry_name)?;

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
mod tests {
    use super::*;
    use flate2::{write::ZlibEncoder, Compression};
    use lopdf::dictionary;
    use std::io::Write;

    #[test]
    fn test_decompress_pdf_stream_with_limit_rejects_zip_bomb() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&vec![b'A'; 4096]).unwrap();
        let compressed = encoder.finish().unwrap();
        let stream = lopdf::Stream::new(lopdf::dictionary! {}, compressed);
        let filters = vec!["FlateDecode".to_string()];

        let ok = decompress_pdf_stream_with_limit(&stream, &filters, "bomb_obj", 4096).unwrap();
        assert_eq!(ok.len(), 4096);

        let err =
            decompress_pdf_stream_with_limit(&stream, &filters, "bomb_obj", 1024).unwrap_err();
        assert!(matches!(err, CoreError::ZipBombDetected { max_size: 1024, .. }));
    }

    #[test]
    fn test_decompress_pdf_stream_multifilter_and_unsupported_bounds() {
        // 多段 [/FlateDecode /FlateDecode] の各段で上限チェックが効くこと
        let mut inner = ZlibEncoder::new(Vec::new(), Compression::default());
        inner.write_all(&vec![b'B'; 4096]).unwrap();
        let inner_bytes = inner.finish().unwrap();
        let mut outer = ZlibEncoder::new(Vec::new(), Compression::default());
        outer.write_all(&inner_bytes).unwrap();
        let outer_bytes = outer.finish().unwrap();
        let double_stream = lopdf::Stream::new(lopdf::dictionary! {}, outer_bytes);
        let double_filters = vec!["FlateDecode".to_string(), "FlateDecode".to_string()];

        assert_eq!(
            decompress_pdf_stream_with_limit(&double_stream, &double_filters, "double", 4096)
                .unwrap()
                .len(),
            4096
        );
        let err = decompress_pdf_stream_with_limit(&double_stream, &double_filters, "double", 1024)
            .unwrap_err();
        assert!(matches!(err, CoreError::ZipBombDetected { max_size: 1024, .. }));

        // RunLengthDecode での上限超過を検出できること
        let mut rl_bytes = Vec::new();
        for _ in 0..20 {
            rl_bytes.push((257u16 - 100) as u8); // 100 bytes repeat
            rl_bytes.push(b'X');
        }
        rl_bytes.push(128);
        let rl_stream = lopdf::Stream::new(lopdf::dictionary! {}, rl_bytes);
        let rl_err = decompress_pdf_stream_with_limit(
            &rl_stream,
            &["RunLengthDecode".to_string()],
            "rl",
            1024,
        )
        .unwrap_err();
        assert!(matches!(rl_err, CoreError::ZipBombDetected { max_size: 1024, .. }));

        // ASCIIHexDecode / ASCII85Decode の基本デコード確認
        let hex_stream = lopdf::Stream::new(lopdf::dictionary! {}, b"48 65 6C 6C 6F>".to_vec());
        assert_eq!(
            decompress_pdf_stream_with_limit(
                &hex_stream,
                &["ASCIIHexDecode".to_string()],
                "hex",
                64
            )
            .unwrap(),
            b"Hello"
        );
        let a85_stream = lopdf::Stream::new(lopdf::dictionary! {}, b"87cURD]j7BEbo80~>".to_vec());
        assert_eq!(
            decompress_pdf_stream_with_limit(
                &a85_stream,
                &["ASCII85Decode".to_string()],
                "a85",
                64
            )
            .unwrap(),
            b"Hello world!"
        );

        // 上限付きデコーダ未対応フィルタ（LZWDecode 等）は安全に拒否されること
        let lzw_stream = lopdf::Stream::new(lopdf::dictionary! {}, vec![0x80, 0x0B, 0x60, 0x50]);
        let lzw_err = decompress_pdf_stream_with_limit(
            &lzw_stream,
            &["LZWDecode".to_string()],
            "lzw",
            1024,
        )
        .unwrap_err();
        assert!(matches!(lzw_err, CoreError::NoValidImages(_)));
    }

    #[test]
    fn test_image_stream_filters_strip_and_keep_targets() {
        let make_image_obj = |data: &[u8]| {
            lopdf::Object::Stream(lopdf::Stream::new(
                lopdf::dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => 10,
                    "Height" => 10,
                },
                data.to_vec(),
            ))
        };

        let mut obj_stripped = make_image_obj(b"payload-1");
        assert!(strip_all_image_streams_filter((1, 0), &mut obj_stripped).is_some());
        let kept_stream = obj_stripped.as_stream().unwrap();
        assert!(kept_stream.content.is_empty());
        assert_eq!(kept_stream.dict.get(b"Width").unwrap().as_i64().unwrap(), 10);

        let mut keep_ids = HashSet::new();
        keep_ids.insert((2, 0));
        let _guard = KeepImageIdsGuard::set(keep_ids);

        let mut target_obj = make_image_obj(b"keep-me");
        assert!(keep_target_image_streams_filter((2, 0), &mut target_obj).is_some());
        assert_eq!(target_obj.as_stream().unwrap().content, b"keep-me");

        let mut other_obj = make_image_obj(b"drop-me");
        assert!(keep_target_image_streams_filter((3, 0), &mut other_obj).is_some());
        assert!(other_obj.as_stream().unwrap().content.is_empty());

        // lopdf が rayon 等の別スレッドから filter_func を呼ぶケースでも対象 ID が保持されること
        let handle = std::thread::spawn(move || {
            let mut cross_thread_keep = make_image_obj(b"keep-cross-thread");
            assert!(keep_target_image_streams_filter((2, 0), &mut cross_thread_keep).is_some());
            assert_eq!(
                cross_thread_keep.as_stream().unwrap().content,
                b"keep-cross-thread"
            );

            let mut cross_thread_drop = make_image_obj(b"drop-cross-thread");
            assert!(keep_target_image_streams_filter((4, 0), &mut cross_thread_drop).is_some());
            assert!(cross_thread_drop.as_stream().unwrap().content.is_empty());
        });
        handle.join().unwrap();
    }

    #[test]
    fn test_two_pass_thumbnail_load_returns_first_page_and_count() {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();

        let make_img_id = |doc: &mut lopdf::Document, payload: &[u8]| {
            doc.add_object(lopdf::Stream::new(
                lopdf::dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => 1,
                    "Height" => 1,
                    "ColorSpace" => "DeviceRGB",
                    "BitsPerComponent" => 8,
                    "Filter" => "DCTDecode",
                },
                payload.to_vec(),
            ))
        };
        let img1_id = make_img_id(&mut doc, &[0xFF, 0xD8, 0xFF, 0xD9]);
        let img2_id = make_img_id(&mut doc, &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);

        let make_page_id = |doc: &mut lopdf::Document, img_id: lopdf::ObjectId| {
            let content_id = doc.add_object(lopdf::Stream::new(lopdf::dictionary! {}, vec![]));
            doc.add_object(lopdf::dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Contents" => content_id,
                "Resources" => lopdf::dictionary! {
                    "XObject" => lopdf::dictionary! {
                        "Im0" => img_id,
                    },
                },
            })
        };
        let page1_id = make_page_id(&mut doc, img1_id);
        let page2_id = make_page_id(&mut doc, img2_id);

        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(lopdf::dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page1_id.into(), page2_id.into()],
                "Count" => 2,
            }),
        );
        let catalog_id = doc.add_object(lopdf::dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);

        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();

        let (loaded_doc, first, total) =
            load_first_page_doc_for_thumbnail(&pdf_bytes, Path::new("sample.pdf"), true).unwrap();
        assert_eq!(total, 2);
        assert_eq!(first.object_id, img1_id);
        assert_eq!(
            loaded_doc.get_object(img1_id).unwrap().as_stream().unwrap().content,
            &[0xFF, 0xD8, 0xFF, 0xD9]
        );
        assert!(loaded_doc
            .get_object(img2_id)
            .unwrap()
            .as_stream()
            .unwrap()
            .content
            .is_empty());
    }

    #[test]
    fn test_decode_png_predictor_rejects_overflow() {
        assert!(decode_png_predictor(&[0], usize::MAX, 2, 1, u64::MAX).is_none());
        assert!(decode_png_predictor(&[0], 3, 8, usize::MAX / 8, u64::MAX).is_none());
    }

    #[test]
    fn test_extract_pdf_first_image_falls_back_when_lazy_decode_fails() {
        // Rotate=90 の DCTDecode に不正な JPEG バイト列を入れると、
        // pdf_lazy::try_open_lazy_pdf_first_page はヘッダ上 Some を返す一方、
        // extract_lazy_pdf_image_* はデコード失敗 (Err) となり lopdf フォールバック分岐へ到達する。
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let img_id = doc.add_object(lopdf::Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 2,
                "Height" => 2,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            b"not-a-valid-jpeg".to_vec(),
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Rotate" => 90,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img_id } },
        });
        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat_id);

        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();

        let (first, count) =
            super::super::pdf_lazy::try_open_lazy_pdf_first_page(&pdf_bytes).unwrap();
        assert_eq!(count, 1);
        assert_eq!(first.rotation, 90);
        let lazy_bytes_err =
            super::super::pdf_lazy::extract_lazy_pdf_image_bytes(&pdf_bytes, &first, "page_0001")
                .unwrap_err();
        assert!(!matches!(
            lazy_bytes_err,
            CoreError::ZipBombDetected { .. } | CoreError::ImageDimensionTooLarge { .. }
        ));
        let Err(lazy_thumb_err) = super::super::pdf_lazy::extract_lazy_pdf_image_for_thumbnail(
            &pdf_bytes,
            &first,
            "page_0001",
        ) else {
            panic!("expected lazy thumbnail decode error");
        };
        assert!(!matches!(
            lazy_thumb_err,
            CoreError::ZipBombDetected { .. } | CoreError::ImageDimensionTooLarge { .. }
        ));

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bad_rotated_jpeg.pdf");
        std::fs::write(&path, &pdf_bytes).unwrap();

        // pdf_lazy 失敗後に lopdf フォールバック経路を通ってもパニックせず安全に返る
        let res_bytes = extract_pdf_first_image_and_count(&path);
        assert!(res_bytes.is_err());
        let res_thumb = extract_pdf_first_image_and_count_for_thumbnail(&path);
        assert!(res_thumb.is_err());
    }

    #[test]
    fn test_resolve_indexed_indices_8bit_allows_trailing_padding() {
        let data = vec![1u8, 2, 3, 4, 0, 0];
        let mut unpacked = None;
        let indices = resolve_indexed_indices(&data, &mut unpacked, 2, 2, 8, 4).unwrap();
        assert_eq!(indices, &[1, 2, 3, 4]);
    }
}
