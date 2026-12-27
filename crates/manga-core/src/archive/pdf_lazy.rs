//! 非暗号化 PDF 向けのゼロコピー遅延 mmap インデックスパーサ。
//!
//! `lopdf::Document::load_mem_with_options` は `filter_func` 呼び出し前に全画像ストリームを
//! `Vec<u8>` へコピーするため、300MB 級 PDF ではオープン数秒・常駐 RAM 数百 MB を消費する。
//! 本モジュールは `xref` / `XRef` ストリームとページツリー・画像辞書のみを読み、
//! 各画像ストリームは `mmap` 上のバイト範囲 `(start, end)` として遅延参照する。
//! 暗号化 PDF・破損 PDF・未対応フィルタ等では `None` を返し、既存 `lopdf` 経路へフォールバックする。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

use image::{DynamicImage, GenericImageView, ImageFormat};

use super::pdf::{
    apply_smask_and_rotation, cmyk_to_rgb, decode_embedded_pdf_image_with_limits,
    decode_png_predictor, decode_tiff_predictor2, resolve_indexed_indices, unpack_sub_byte_samples,
    PdfExtractedImage, PDF_LOAD_MAX_DECOMPRESSED_SIZE,
};
use super::{
    ArchiveImageEntry, MAX_ENTRY_UNCOMPRESSED_SIZE, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS,
};
use crate::error::{CoreError, CoreResult};
use crate::naming::natural_compare;

const MAX_STARTXREF_TAIL_SCAN: usize = 64 * 1024;
const MAX_XREF_PREV_DEPTH: usize = 64;
const MAX_PARSE_DEPTH: usize = 32;
const MAX_PAGES_TREE_DEPTH: usize = 32;
const MAX_REF_DEPTH: usize = 8;
const MAX_OBJSTM_CACHE: usize = 16;
const MAX_OBJSTM_ENTRIES: usize = 100_000;
const MAX_LAZY_PDF_PAGES: usize = 100_000;

type ObjId = (u32, u16);
type PdfDict = Vec<(Vec<u8>, PdfVal)>;

#[derive(Debug, Clone)]
enum LazyPageSlot {
    Unresolved,
    Resolved(LazyPdfPageInfo),
    Missing,
}

#[derive(Debug, Clone)]
struct LazyPageRef {
    resources: PdfDict,
    rotation: u16,
}

#[derive(Debug, Clone)]
struct CachedPagesNode {
    kids: Vec<ObjId>,
    count: usize,
    is_flat: bool,
    kid_counts: Vec<Option<usize>>,
    /// ノード自身の未解決 `/Resources`（遅延解決して `resolved_resources` へキャッシュ）
    resources: Option<PdfVal>,
    /// `None` = 未解決, `Some(Some(dict))` = 有効辞書（空辞書含む）, `Some(None)` = 非辞書（親へ継続）
    resolved_resources: Option<Option<PdfDict>>,
    /// ノード自身の `/Rotate`（正規化済み 0/90/180/270）
    rotation: Option<u16>,
}

#[derive(Debug, Default)]
struct LazyPdfReaderState {
    xref: HashMap<u32, XrefEntry>,
    root_id: Option<ObjId>,
    objstm_cache: HashMap<u32, HashMap<u32, PdfVal>>,
    objstm_order: VecDeque<u32>,
    loading_objstms: HashSet<u32>,
    pages_nodes: HashMap<u32, CachedPagesNode>,
}

/// 遅延 PDF インデックス全体（`/Pages` ツリー降下・継承解決・画像 XObject 辞書はページ単位でオンデマンド解決）
#[derive(Debug)]
pub(super) struct LazyPdfIndex {
    root_pages_id: u32,
    pages: RwLock<Vec<LazyPageSlot>>,
    reader_state: Mutex<LazyPdfReaderState>,
    pub entries: Vec<ArchiveImageEntry>,
}

impl LazyPdfIndex {
    /// 指定ページの画像 XObject メタデータを取得する（未解決時のみ mmap を読み、以降はロック待ち最小でキャッシュ参照）。
    pub(super) fn resolve_page(&self, data: &[u8], page_index: usize) -> Option<LazyPdfPageInfo> {
        // 1 回目: ロック外でキャッシュ確認（解決済み / 欠損の負キャッシュを即返し）
        if let Ok(guard) = self.pages.read() {
            match guard.get(page_index)? {
                LazyPageSlot::Resolved(info) => return Some(info.clone()),
                LazyPageSlot::Missing => return None,
                LazyPageSlot::Unresolved => {}
            }
        }

        // ロック順序を reader_state -> 短時間の pages に統一（デッドロック防止）
        let mut state = self.reader_state.lock().ok()?;

        // 2 回目: 競合する先読み・寸法スキャン・フロントマター検出スレッドとの重複解決を防止
        if let Ok(guard) = self.pages.read() {
            match guard.get(page_index)? {
                LazyPageSlot::Resolved(info) => return Some(info.clone()),
                LazyPageSlot::Missing => return None,
                LazyPageSlot::Unresolved => {}
            }
        }

        let (resolved, invalidated_ranges) = {
            let mut reader = LazyPdfReader::new(data, &mut state);
            let res = reader.resolve_page_info(self.root_pages_id, page_index);
            (res, reader.invalidated_ranges)
        };

        if let Ok(mut guard) = self.pages.write() {
            for (start, end) in invalidated_ranges {
                let clamped_end = end.min(guard.len());
                if start < clamped_end {
                    for slot in &mut guard[start..clamped_end] {
                        *slot = LazyPageSlot::Unresolved;
                    }
                }
            }
            if let Some(slot) = guard.get_mut(page_index) {
                *slot = match &resolved {
                    Some(info) => LazyPageSlot::Resolved(info.clone()),
                    None => LazyPageSlot::Missing,
                };
            }
        }
        resolved
    }
}

/// 遅延参照される 1 ページ分のメイン画像メタデータ
#[derive(Debug, Clone)]
pub(super) struct LazyPdfPageInfo {
    pub width: u32,
    pub height: u32,
    pub raw_size: u64,
    pub is_jpeg: bool,
    pub rotation: u16,
    pub data_range: (usize, usize),
    pub meta: LazyStreamMeta,
    pub smask: Option<Box<LazySmaskInfo>>,
}

/// `/SMask` の遅延参照情報
#[derive(Debug, Clone)]
pub(super) struct LazySmaskInfo {
    pub width: u32,
    pub height: u32,
    pub data_range: (usize, usize),
    pub meta: LazyStreamMeta,
}

/// 画像ストリームのデコードに必要な辞書メタデータ
#[derive(Debug, Clone)]
pub(super) struct LazyStreamMeta {
    pub filter: LazyStreamFilter,
    pub flate_parms: Option<FlatePredictParms>,
    pub color_space: LazyColorSpace,
    pub bits_per_component: u32,
    pub decode_inverted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LazyStreamFilter {
    None,
    Dct,
    Flate,
    FlateThenDct,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FlatePredictParms {
    pub predictor: i64,
    pub colors: usize,
    pub bpc: usize,
    pub columns: usize,
}

#[derive(Debug, Clone)]
pub(super) enum LazyColorSpace {
    Standard(Option<usize>),
    IndexedRgb(Vec<[u8; 3]>),
    IndexedGray(Vec<u8>),
}

#[derive(Debug, Clone, Copy)]
enum XrefEntry {
    Free,
    InUse(usize),
    Compressed { objstm_num: u32 },
}

#[derive(Debug, Clone)]
enum PdfVal {
    Null,
    Bool,
    Int(i64),
    Real(f64),
    Name(Vec<u8>),
    Str(Vec<u8>),
    Array(Vec<PdfVal>),
    Dict(Vec<(Vec<u8>, PdfVal)>),
    Ref(ObjId),
}

impl PdfVal {
    fn as_dict(&self) -> Option<&[(Vec<u8>, PdfVal)]> {
        match self {
            Self::Dict(d) => Some(d),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[PdfVal]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    fn as_u32_pos(&self) -> Option<u32> {
        match self {
            Self::Int(v) if *v > 0 => u32::try_from(*v).ok(),
            Self::Real(f) if *f > 0.0 && f.is_finite() => Some(*f as u32),
            _ => None,
        }
    }

    fn as_name(&self) -> Option<&[u8]> {
        match self {
            Self::Name(n) => Some(n),
            _ => None,
        }
    }

    fn as_ref(&self) -> Option<ObjId> {
        match self {
            Self::Ref(id) => Some(*id),
            _ => None,
        }
    }
}

fn dict_get<'a>(dict: &'a [(Vec<u8>, PdfVal)], key: &[u8]) -> Option<&'a PdfVal> {
    dict.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\0' | 0x0c)
}

#[inline]
fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn skip_ws_and_comments(data: &[u8], pos: &mut usize) {
    while *pos < data.len() {
        let b = data[*pos];
        if is_ws(b) {
            *pos += 1;
        } else if b == b'%' {
            while *pos < data.len() && data[*pos] != b'\r' && data[*pos] != b'\n' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_name(data: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    if data.get(*pos) != Some(&b'/') {
        return None;
    }
    *pos += 1;
    let mut out = Vec::new();
    while *pos < data.len() {
        let b = data[*pos];
        if is_ws(b) || is_delim(b) {
            break;
        }
        if b == b'#' && *pos + 2 < data.len() {
            if let (Some(h), Some(l)) = (hex_nibble(data[*pos + 1]), hex_nibble(data[*pos + 2])) {
                out.push((h << 4) | l);
                *pos += 3;
                continue;
            }
        }
        out.push(b);
        *pos += 1;
    }
    Some(out)
}

fn parse_literal_string(data: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    if data.get(*pos) != Some(&b'(') {
        return None;
    }
    *pos += 1;
    let mut out = Vec::new();
    let mut depth = 1usize;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        match b {
            b'\\' => {
                if *pos >= data.len() {
                    return None;
                }
                let esc = data[*pos];
                *pos += 1;
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'\r' => {
                        if data.get(*pos) == Some(&b'\n') {
                            *pos += 1;
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut val = (esc - b'0') as u16;
                        for _ in 0..2 {
                            if let Some(&d) = data.get(*pos) {
                                if (b'0'..=b'7').contains(&d) {
                                    val = val * 8 + (d - b'0') as u16;
                                    *pos += 1;
                                    continue;
                                }
                            }
                            break;
                        }
                        out.push((val & 0xFF) as u8);
                    }
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b'(');
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(out);
                }
                out.push(b')');
            }
            other => out.push(other),
        }
    }
    None
}

fn parse_hex_string(data: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    if data.get(*pos) != Some(&b'<') {
        return None;
    }
    *pos += 1;
    let mut out = Vec::new();
    let mut pending: Option<u8> = None;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        if b == b'>' {
            if let Some(hi) = pending {
                out.push(hi << 4);
            }
            return Some(out);
        }
        if is_ws(b) {
            continue;
        }
        let n = hex_nibble(b)?;
        if let Some(hi) = pending.take() {
            out.push((hi << 4) | n);
        } else {
            pending = Some(n);
        }
    }
    None
}

fn read_token<'a>(data: &'a [u8], pos: &mut usize) -> &'a [u8] {
    let start = *pos;
    while *pos < data.len() && !is_ws(data[*pos]) && !is_delim(data[*pos]) {
        *pos += 1;
    }
    &data[start..*pos]
}

fn parse_number_or_ref(data: &[u8], pos: &mut usize) -> Option<PdfVal> {
    let start = *pos;
    let tok = read_token(data, pos);
    if tok.is_empty() {
        return None;
    }
    let s = std::str::from_utf8(tok).ok()?;
    if let Ok(i) = s.parse::<i64>() {
        // 非負整数なら "N G R" 間接参照の先読みを行う
        if i >= 0 {
            let save = *pos;
            skip_ws_and_comments(data, pos);
            let gen_tok = read_token(data, pos);
            if let Ok(gen_str) = std::str::from_utf8(gen_tok) {
                if let Ok(gen) = gen_str.parse::<u16>() {
                    skip_ws_and_comments(data, pos);
                    let r_tok = read_token(data, pos);
                    if r_tok == b"R" {
                        if let Ok(num) = u32::try_from(i) {
                            return Some(PdfVal::Ref((num, gen)));
                        }
                    }
                }
            }
            *pos = save;
        }
        return Some(PdfVal::Int(i));
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() {
            return Some(PdfVal::Real(f));
        }
    }
    *pos = start;
    None
}

fn parse_object_val(data: &[u8], pos: &mut usize, depth: usize) -> Option<PdfVal> {
    if depth > MAX_PARSE_DEPTH {
        return None;
    }
    skip_ws_and_comments(data, pos);
    let &b = data.get(*pos)?;
    match b {
        b'/' => Some(PdfVal::Name(parse_name(data, pos)?)),
        b'(' => Some(PdfVal::Str(parse_literal_string(data, pos)?)),
        b'<' => {
            if data.get(*pos + 1) == Some(&b'<') {
                *pos += 2;
                let mut entries = Vec::new();
                loop {
                    skip_ws_and_comments(data, pos);
                    if *pos + 1 >= data.len() {
                        return None;
                    }
                    if data[*pos] == b'>' && data[*pos + 1] == b'>' {
                        *pos += 2;
                        return Some(PdfVal::Dict(entries));
                    }
                    let key = parse_name(data, pos)?;
                    let val = parse_object_val(data, pos, depth + 1)?;
                    entries.push((key, val));
                }
            } else {
                Some(PdfVal::Str(parse_hex_string(data, pos)?))
            }
        }
        b'[' => {
            *pos += 1;
            let mut items = Vec::new();
            loop {
                skip_ws_and_comments(data, pos);
                if data.get(*pos)? == &b']' {
                    *pos += 1;
                    return Some(PdfVal::Array(items));
                }
                items.push(parse_object_val(data, pos, depth + 1)?);
            }
        }
        b'0'..=b'9' | b'+' | b'-' | b'.' => parse_number_or_ref(data, pos),
        _ => {
            let tok = read_token(data, pos);
            match tok {
                b"true" | b"false" => Some(PdfVal::Bool),
                b"null" => Some(PdfVal::Null),
                _ => None,
            }
        }
    }
}

fn find_last_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn parse_startxref(data: &[u8]) -> Option<usize> {
    let tail_start = data.len().saturating_sub(MAX_STARTXREF_TAIL_SCAN);
    let rel = find_last_subslice(&data[tail_start..], b"startxref")?;
    let mut pos = tail_start + rel + b"startxref".len();
    skip_ws_and_comments(data, &mut pos);
    let tok = read_token(data, &mut pos);
    let offset = std::str::from_utf8(tok).ok()?.parse::<usize>().ok()?;
    (offset < data.len()).then_some(offset)
}

fn skip_stream_keyword_and_eol(data: &[u8], pos: &mut usize) -> bool {
    skip_ws_and_comments(data, pos);
    if !data[*pos..].starts_with(b"stream") {
        return false;
    }
    *pos += b"stream".len();
    while *pos < data.len() && (data[*pos] == b' ' || data[*pos] == b'\t') {
        *pos += 1;
    }
    match data.get(*pos) {
        Some(b'\r') => {
            *pos += 1;
            if data.get(*pos) == Some(&b'\n') {
                *pos += 1;
            }
            true
        }
        Some(b'\n') => {
            *pos += 1;
            true
        }
        _ => false,
    }
}

fn parse_indirect_obj_header(data: &[u8], pos: &mut usize) -> Option<ObjId> {
    skip_ws_and_comments(data, pos);
    let num_tok = read_token(data, pos);
    let num = std::str::from_utf8(num_tok).ok()?.parse::<u32>().ok()?;
    skip_ws_and_comments(data, pos);
    let gen_tok = read_token(data, pos);
    let gen = std::str::from_utf8(gen_tok).ok()?.parse::<u16>().ok()?;
    skip_ws_and_comments(data, pos);
    if read_token(data, pos) != b"obj" {
        return None;
    }
    Some((num, gen))
}

fn read_be_u64(slice: &[u8]) -> u64 {
    let mut val = 0u64;
    for &b in slice {
        val = (val << 8) | b as u64;
    }
    val
}

fn parse_flate_parms(dict: &[(Vec<u8>, PdfVal)]) -> Option<FlatePredictParms> {
    let parms_val = dict_get(dict, b"DecodeParms")?;
    let parms_dict = match parms_val {
        PdfVal::Dict(d) => d.as_slice(),
        PdfVal::Array(arr) => arr.first()?.as_dict()?,
        _ => return None,
    };
    let predictor = dict_get(parms_dict, b"Predictor")
        .and_then(PdfVal::as_int)
        .unwrap_or(1);
    let colors = dict_get(parms_dict, b"Colors")
        .and_then(PdfVal::as_int)
        .unwrap_or(1)
        .max(1) as usize;
    let bpc = dict_get(parms_dict, b"BitsPerComponent")
        .and_then(PdfVal::as_int)
        .unwrap_or(8)
        .max(1) as usize;
    let columns = dict_get(parms_dict, b"Columns")
        .and_then(PdfVal::as_int)
        .unwrap_or(1)
        .max(1) as usize;
    Some(FlatePredictParms {
        predictor,
        colors,
        bpc,
        columns,
    })
}

fn decompress_flate_checked(
    compressed: &[u8],
    parms: Option<FlatePredictParms>,
    entry_name: &str,
    max_limit: u64,
) -> CoreResult<Vec<u8>> {
    let mut decoder = flate2::read::ZlibDecoder::new(Cursor::new(compressed));
    let mut buffer = Vec::with_capacity(compressed.len().min(4 * 1024 * 1024));
    (&mut decoder)
        .take(max_limit.saturating_add(1))
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > max_limit {
        return Err(CoreError::ZipBombDetected {
            entry_name: entry_name.to_string(),
            max_size: max_limit,
        });
    }
    if let Some(p) = parms {
        if (10..=15).contains(&p.predictor) {
            return decode_png_predictor(&buffer, p.colors, p.bpc, p.columns, max_limit)
                .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)));
        } else if p.predictor == 2 {
            if !decode_tiff_predictor2(&mut buffer, p.colors, p.bpc, p.columns) {
                return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
            }
        } else if p.predictor != 1 {
            return Err(CoreError::NoValidImages(PathBuf::from(entry_name)));
        }
    }
    Ok(buffer)
}

fn parse_stream_filter(dict: &[(Vec<u8>, PdfVal)]) -> Option<LazyStreamFilter> {
    let Some(filter_val) = dict_get(dict, b"Filter") else {
        return Some(LazyStreamFilter::None);
    };
    let is_flate = |n: &[u8]| n.eq_ignore_ascii_case(b"FlateDecode") || n.eq_ignore_ascii_case(b"Fl");
    let is_dct = |n: &[u8]| n.eq_ignore_ascii_case(b"DCTDecode") || n.eq_ignore_ascii_case(b"DCT");
    match filter_val {
        PdfVal::Name(n) if is_dct(n) => Some(LazyStreamFilter::Dct),
        PdfVal::Name(n) if is_flate(n) => Some(LazyStreamFilter::Flate),
        PdfVal::Array(arr) if arr.len() == 1 => {
            let n = arr[0].as_name()?;
            if is_dct(n) {
                Some(LazyStreamFilter::Dct)
            } else if is_flate(n) {
                Some(LazyStreamFilter::Flate)
            } else {
                None
            }
        }
        PdfVal::Array(arr) if arr.len() == 2 => {
            let f0 = arr[0].as_name()?;
            let f1 = arr[1].as_name()?;
            if is_flate(f0) && is_dct(f1) {
                Some(LazyStreamFilter::FlateThenDct)
            } else {
                None
            }
        }
        _ => None,
    }
}

struct LazyPdfReader<'a, 's> {
    data: &'a [u8],
    state: &'s mut LazyPdfReaderState,
    invalidated_ranges: Vec<(usize, usize)>,
}

impl<'a, 's> LazyPdfReader<'a, 's> {
    fn new(data: &'a [u8], state: &'s mut LazyPdfReaderState) -> Self {
        Self {
            data,
            state,
            invalidated_ranges: Vec::new(),
        }
    }

    fn from_bytes(data: &'a [u8], state: &'s mut LazyPdfReaderState) -> Option<Self> {
        let mut reader = Self::new(data, state);
        let mut next_xref = parse_startxref(data)?;
        let mut seen = HashSet::new();
        let mut finished = false;
        for _ in 0..MAX_XREF_PREV_DEPTH {
            if !seen.insert(next_xref) || next_xref >= data.len() {
                return None;
            }
            let prev = reader.parse_xref_at(next_xref)?;
            match prev {
                Some(p) => next_xref = p,
                None => {
                    finished = true;
                    break;
                }
            }
        }
        if !finished || reader.state.root_id.is_none() || reader.state.xref.is_empty() {
            return None;
        }
        Some(reader)
    }

    /// `xref` テーブルまたは `XRef` ストリームを解析し、`/Prev` オフセットを返す。
    /// `/Encrypt` / `/XRefStm` 検出時やパース失敗時は `None` を返して `lopdf` 経路へフォールバックする。
    fn parse_xref_at(&mut self, offset: usize) -> Option<Option<usize>> {
        let mut pos = offset;
        skip_ws_and_comments(self.data, &mut pos);
        if self.data[pos..].starts_with(b"xref")
            && self
                .data
                .get(pos + 4)
                .is_some_and(|&c| is_ws(c))
        {
            pos += 4;
            loop {
                skip_ws_and_comments(self.data, &mut pos);
                if self.data[pos..].starts_with(b"trailer") {
                    pos += b"trailer".len();
                    let trailer = parse_object_val(self.data, &mut pos, 0)?;
                    let dict = trailer.as_dict()?;
                    if dict_get(dict, b"Encrypt").is_some() || dict_get(dict, b"XRefStm").is_some() {
                        return None;
                    }
                    if self.state.root_id.is_none() {
                        self.state.root_id = dict_get(dict, b"Root").and_then(PdfVal::as_ref);
                    }
                    let prev = match dict_get(dict, b"Prev") {
                        Some(val) => Some(usize::try_from(val.as_int()?).ok()?),
                        None => None,
                    };
                    return Some(prev);
                }
                let start_tok = read_token(self.data, &mut pos);
                let start_num = std::str::from_utf8(start_tok).ok()?.parse::<u32>().ok()?;
                skip_ws_and_comments(self.data, &mut pos);
                let count_tok = read_token(self.data, &mut pos);
                let count = std::str::from_utf8(count_tok).ok()?.parse::<usize>().ok()?;
                for i in 0..count {
                    skip_ws_and_comments(self.data, &mut pos);
                    let off_tok = read_token(self.data, &mut pos);
                    let entry_off = std::str::from_utf8(off_tok).ok()?.parse::<usize>().ok()?;
                    skip_ws_and_comments(self.data, &mut pos);
                    let _gen_tok = read_token(self.data, &mut pos);
                    skip_ws_and_comments(self.data, &mut pos);
                    let flag_tok = read_token(self.data, &mut pos);
                    let obj_num = u32::try_from(i).ok()?.checked_add(start_num)?;
                    if flag_tok == b"n" {
                        if entry_off < self.data.len() {
                            self.state
                                .xref
                                .entry(obj_num)
                                .or_insert(XrefEntry::InUse(entry_off));
                        }
                    } else if flag_tok == b"f" {
                        self.state.xref.entry(obj_num).or_insert(XrefEntry::Free);
                    } else {
                        return None;
                    }
                }
            }
        } else {
            // PDF 1.5+ XRef ストリーム
            let _id = parse_indirect_obj_header(self.data, &mut pos)?;
            let val = parse_object_val(self.data, &mut pos, 0)?;
            let dict = val.as_dict()?;
            if dict_get(dict, b"Type").and_then(PdfVal::as_name) != Some(b"XRef") {
                return None;
            }
            if dict_get(dict, b"Encrypt").is_some() || dict_get(dict, b"XRefStm").is_some() {
                return None;
            }
            if self.state.root_id.is_none() {
                self.state.root_id = dict_get(dict, b"Root").and_then(PdfVal::as_ref);
            }
            let size = dict_get(dict, b"Size")
                .and_then(PdfVal::as_int)
                .and_then(|v| usize::try_from(v).ok())?;
            let w_arr = dict_get(dict, b"W")?.as_array()?;
            if w_arr.len() != 3 {
                return None;
            }
            let w0 = usize::try_from(w_arr[0].as_int()?).ok()?;
            let w1 = usize::try_from(w_arr[1].as_int()?).ok()?;
            let w2 = usize::try_from(w_arr[2].as_int()?).ok()?;
            let entry_len = w0.checked_add(w1)?.checked_add(w2)?;
            if entry_len == 0 || w0 > 8 || w1 > 8 || w2 > 8 {
                return None;
            }
            let length = dict_get(dict, b"Length")
                .and_then(PdfVal::as_int)
                .and_then(|v| usize::try_from(v).ok())?;
            if !skip_stream_keyword_and_eol(self.data, &mut pos) {
                return None;
            }
            let end = pos.checked_add(length)?;
            if end > self.data.len() {
                return None;
            }
            let raw_slice = &self.data[pos..end];
            let stream_bytes = match parse_stream_filter(dict)? {
                LazyStreamFilter::None => raw_slice.to_vec(),
                LazyStreamFilter::Flate => decompress_flate_checked(
                    raw_slice,
                    parse_flate_parms(dict),
                    "xref_stream",
                    PDF_LOAD_MAX_DECOMPRESSED_SIZE as u64,
                )
                .ok()?,
                _ => return None,
            };

            let ranges: Vec<(u32, usize)> = if let Some(idx_arr) = dict_get(dict, b"Index") {
                let arr = idx_arr.as_array()?;
                if !arr.len().is_multiple_of(2) {
                    return None;
                }
                let mut r = Vec::with_capacity(arr.len() / 2);
                for pair in arr.chunks_exact(2) {
                    let s = u32::try_from(pair[0].as_int()?).ok()?;
                    let c = usize::try_from(pair[1].as_int()?).ok()?;
                    r.push((s, c));
                }
                r
            } else {
                vec![(0, size)]
            };

            let mut cursor = 0usize;
            for (start_num, count) in ranges {
                for i in 0..count {
                    let row_end = cursor.checked_add(entry_len)?;
                    if row_end > stream_bytes.len() {
                        return None;
                    }
                    let row = &stream_bytes[cursor..row_end];
                    cursor = row_end;
                    let field_type = if w0 == 0 { 1 } else { read_be_u64(&row[..w0]) };
                    let field1 = read_be_u64(&row[w0..w0 + w1]);
                    let field2 = read_be_u64(&row[w0 + w1..entry_len]);
                    let obj_num = u32::try_from(i).ok()?.checked_add(start_num)?;
                    match field_type {
                        0 => {
                            self.state.xref.entry(obj_num).or_insert(XrefEntry::Free);
                        }
                        1 => {
                            let off = usize::try_from(field1).ok()?;
                            if off < self.data.len() {
                                self.state.xref.entry(obj_num).or_insert(XrefEntry::InUse(off));
                            }
                        }
                        2 => {
                            let objstm_num = u32::try_from(field1).ok()?;
                            let _index = usize::try_from(field2).ok()?;
                            self.state
                                .xref
                                .entry(obj_num)
                                .or_insert(XrefEntry::Compressed { objstm_num });
                        }
                        _ => {}
                    }
                }
            }

            let prev = match dict_get(dict, b"Prev") {
                Some(val) => Some(usize::try_from(val.as_int()?).ok()?),
                None => None,
            };
            Some(prev)
        }
    }

    fn load_objstm(&mut self, objstm_num: u32, depth: usize) -> Option<()> {
        if self.state.objstm_cache.contains_key(&objstm_num) {
            return Some(());
        }
        if depth > MAX_REF_DEPTH {
            return None;
        }
        if !self.state.loading_objstms.insert(objstm_num) {
            return None;
        }
        let res = self.load_objstm_inner(objstm_num, depth);
        self.state.loading_objstms.remove(&objstm_num);
        res
    }

    fn load_objstm_inner(&mut self, objstm_num: u32, depth: usize) -> Option<()> {
        let XrefEntry::InUse(offset) = *self.state.xref.get(&objstm_num)? else {
            return None;
        };
        let mut pos = offset;
        let _id = parse_indirect_obj_header(self.data, &mut pos)?;
        let val = parse_object_val(self.data, &mut pos, 0)?;
        let dict = val.as_dict()?;
        if dict_get(dict, b"Type").and_then(PdfVal::as_name) != Some(b"ObjStm") {
            return None;
        }
        let n = usize::try_from(dict_get(dict, b"N")?.as_int()?).ok()?;
        let first = usize::try_from(dict_get(dict, b"First")?.as_int()?).ok()?;
        if n > MAX_OBJSTM_ENTRIES || n > first / 3 {
            return None;
        }
        let length = self.resolve_length(dict, depth)?;
        if !skip_stream_keyword_and_eol(self.data, &mut pos) {
            return None;
        }
        let end = pos.checked_add(length)?;
        if end > self.data.len() {
            return None;
        }
        let raw_slice = &self.data[pos..end];
        let decomp = match parse_stream_filter(dict)? {
            LazyStreamFilter::None => raw_slice.to_vec(),
            LazyStreamFilter::Flate => decompress_flate_checked(
                raw_slice,
                parse_flate_parms(dict),
                "objstm",
                PDF_LOAD_MAX_DECOMPRESSED_SIZE as u64,
            )
            .ok()?,
            _ => return None,
        };
        if first > decomp.len() {
            return None;
        }
        let mut hdr_pos = 0usize;
        let mut entries = Vec::new();
        for _ in 0..n {
            skip_ws_and_comments(&decomp[..first], &mut hdr_pos);
            let num_tok = read_token(&decomp[..first], &mut hdr_pos);
            let num = std::str::from_utf8(num_tok).ok()?.parse::<u32>().ok()?;
            skip_ws_and_comments(&decomp[..first], &mut hdr_pos);
            let rel_tok = read_token(&decomp[..first], &mut hdr_pos);
            let rel = std::str::from_utf8(rel_tok).ok()?.parse::<usize>().ok()?;
            entries.push((num, rel));
        }
        let mut map = HashMap::with_capacity(entries.len());
        for (num, rel) in entries {
            let mut obj_pos = first.checked_add(rel)?;
            if obj_pos >= decomp.len() {
                continue;
            }
            if let Some(obj) = parse_object_val(&decomp, &mut obj_pos, 0) {
                map.insert(num, obj);
            }
        }
        if self.state.objstm_cache.len() >= MAX_OBJSTM_CACHE {
            if let Some(old) = self.state.objstm_order.pop_front() {
                self.state.objstm_cache.remove(&old);
            }
        }
        self.state.objstm_order.push_back(objstm_num);
        self.state.objstm_cache.insert(objstm_num, map);
        Some(())
    }

    fn get_object(&mut self, obj_num: u32) -> Option<PdfVal> {
        self.get_object_at(obj_num, 0)
    }

    fn get_object_at(&mut self, obj_num: u32, depth: usize) -> Option<PdfVal> {
        let entry = *self.state.xref.get(&obj_num)?;
        match entry {
            XrefEntry::Free => None,
            XrefEntry::InUse(offset) => {
                let mut pos = offset;
                let _id = parse_indirect_obj_header(self.data, &mut pos)?;
                parse_object_val(self.data, &mut pos, 0)
            }
            XrefEntry::Compressed { objstm_num } => {
                self.load_objstm(objstm_num, depth)?;
                self.state.objstm_cache.get(&objstm_num)?.get(&obj_num).cloned()
            }
        }
    }

    /// ストリームオブジェクトの `(辞書, mmap上の (start, end))` を取得する（本体はコピーしない）
    fn get_stream_header_and_range(
        &mut self,
        obj_num: u32,
    ) -> Option<(Vec<(Vec<u8>, PdfVal)>, (usize, usize))> {
        let XrefEntry::InUse(offset) = *self.state.xref.get(&obj_num)? else {
            return None;
        };
        let mut pos = offset;
        let _id = parse_indirect_obj_header(self.data, &mut pos)?;
        let val = parse_object_val(self.data, &mut pos, 0)?;
        let PdfVal::Dict(dict) = val else {
            return None;
        };
        if !skip_stream_keyword_and_eol(self.data, &mut pos) {
            return None;
        }
        let length = self.resolve_length(&dict, 0)?;
        let end = pos.checked_add(length)?;
        if end > self.data.len() {
            return None;
        }
        Some((dict, (pos, end)))
    }

    fn resolve_val(&mut self, val: PdfVal, depth: usize) -> Option<PdfVal> {
        if depth > MAX_REF_DEPTH {
            return None;
        }
        match val {
            PdfVal::Ref((num, _)) => {
                let target = self.get_object_at(num, depth + 1)?;
                self.resolve_val(target, depth + 1)
            }
            other => Some(other),
        }
    }

    fn resolve_length(&mut self, dict: &[(Vec<u8>, PdfVal)], depth: usize) -> Option<usize> {
        let len_val = dict_get(dict, b"Length")?.clone();
        let resolved = self.resolve_val(len_val, depth)?;
        let len_i64 = resolved.as_int()?;
        usize::try_from(len_i64).ok()
    }

    fn resolve_dict_u32(&mut self, dict: &[(Vec<u8>, PdfVal)], key: &[u8]) -> Option<u32> {
        let val = dict_get(dict, key)?.clone();
        self.resolve_val(val, 0)?.as_u32_pos()
    }

    fn is_decode_inverted(&mut self, dict: &[(Vec<u8>, PdfVal)]) -> bool {
        let Some(val) = dict_get(dict, b"Decode").cloned() else {
            return false;
        };
        let Some(PdfVal::Array(arr)) = self.resolve_val(val, 0) else {
            return false;
        };
        if arr.len() < 2 {
            return false;
        }
        let to_f32 = |r: &mut Self, v: PdfVal| match r.resolve_val(v, 0)? {
            PdfVal::Int(n) => Some(n as f32),
            PdfVal::Real(f) => Some(f as f32),
            _ => None,
        };
        match (to_f32(self, arr[0].clone()), to_f32(self, arr[1].clone())) {
            (Some(d0), Some(d1)) => d0 > d1,
            _ => false,
        }
    }

    fn parse_color_space(&mut self, dict: &[(Vec<u8>, PdfVal)]) -> Option<LazyColorSpace> {
        let Some(cs_val) = dict_get(dict, b"ColorSpace").cloned() else {
            return Some(LazyColorSpace::Standard(None));
        };
        let resolved = self.resolve_val(cs_val, 0)?;
        match resolved {
            PdfVal::Name(ref name) => {
                let ch = if name.eq_ignore_ascii_case(b"DeviceCMYK") || name.eq_ignore_ascii_case(b"CMYK") {
                    Some(4)
                } else if name.eq_ignore_ascii_case(b"DeviceRGB") || name.eq_ignore_ascii_case(b"RGB") {
                    Some(3)
                } else if name.eq_ignore_ascii_case(b"DeviceGray") || name.eq_ignore_ascii_case(b"G") {
                    Some(1)
                } else {
                    None
                };
                Some(LazyColorSpace::Standard(ch))
            }
            PdfVal::Array(arr) if !arr.is_empty() => {
                let first = self.resolve_val(arr[0].clone(), 0)?;
                let cs_name = first.as_name()?;
                if cs_name.eq_ignore_ascii_case(b"Indexed") || cs_name.eq_ignore_ascii_case(b"I") {
                    if arr.len() < 4 {
                        return Some(LazyColorSpace::Standard(None));
                    }
                    let base = self.resolve_val(arr[1].clone(), 0)?;
                    let base_name = match base {
                        PdfVal::Name(n) => n,
                        PdfVal::Array(ba) if !ba.is_empty() => {
                            self.resolve_val(ba[0].clone(), 0)?.as_name()?.to_vec()
                        }
                        _ => return Some(LazyColorSpace::Standard(None)),
                    };
                    let hival = self.resolve_val(arr[2].clone(), 0)?.as_int()?;
                    if !(0..=255).contains(&hival) {
                        return Some(LazyColorSpace::Standard(None));
                    }
                    let entry_count = (hival as usize) + 1;
                    let lookup_bytes = match arr[3].clone() {
                        PdfVal::Str(b) => b,
                        PdfVal::Ref((num, _)) => {
                            if let Some((sdict, (s, e))) = self.get_stream_header_and_range(num) {
                                let raw = &self.data[s..e];
                                match parse_stream_filter(&sdict)? {
                                    LazyStreamFilter::None => raw.to_vec(),
                                    LazyStreamFilter::Flate => decompress_flate_checked(
                                        raw,
                                        parse_flate_parms(&sdict),
                                        "indexed_palette",
                                        MAX_ENTRY_UNCOMPRESSED_SIZE,
                                    )
                                    .ok()?,
                                    _ => return None,
                                }
                            } else if let Some(PdfVal::Str(b)) = self.get_object(num) {
                                b
                            } else {
                                return None;
                            }
                        }
                        _ => return None,
                    };
                    if base_name.eq_ignore_ascii_case(b"DeviceRGB")
                        || base_name.eq_ignore_ascii_case(b"RGB")
                    {
                        let mut pal = Vec::with_capacity(entry_count);
                        for i in 0..entry_count {
                            let off = i * 3;
                            if off + 2 < lookup_bytes.len() {
                                pal.push([
                                    lookup_bytes[off],
                                    lookup_bytes[off + 1],
                                    lookup_bytes[off + 2],
                                ]);
                            } else {
                                pal.push([0, 0, 0]);
                            }
                        }
                        Some(LazyColorSpace::IndexedRgb(pal))
                    } else if base_name.eq_ignore_ascii_case(b"DeviceGray")
                        || base_name.eq_ignore_ascii_case(b"G")
                    {
                        let mut pal = Vec::with_capacity(entry_count);
                        for i in 0..entry_count {
                            pal.push(*lookup_bytes.get(i).unwrap_or(&0));
                        }
                        Some(LazyColorSpace::IndexedGray(pal))
                    } else if base_name.eq_ignore_ascii_case(b"DeviceCMYK")
                        || base_name.eq_ignore_ascii_case(b"CMYK")
                    {
                        let mut pal = Vec::with_capacity(entry_count);
                        for i in 0..entry_count {
                            let off = i * 4;
                            if off + 3 < lookup_bytes.len() {
                                pal.push(cmyk_to_rgb(
                                    lookup_bytes[off],
                                    lookup_bytes[off + 1],
                                    lookup_bytes[off + 2],
                                    lookup_bytes[off + 3],
                                ));
                            } else {
                                pal.push([0, 0, 0]);
                            }
                        }
                        Some(LazyColorSpace::IndexedRgb(pal))
                    } else {
                        Some(LazyColorSpace::Standard(None))
                    }
                } else {
                    let ch = if cs_name.eq_ignore_ascii_case(b"DeviceCMYK")
                        || cs_name.eq_ignore_ascii_case(b"CMYK")
                    {
                        Some(4)
                    } else if cs_name.eq_ignore_ascii_case(b"DeviceRGB")
                        || cs_name.eq_ignore_ascii_case(b"RGB")
                    {
                        Some(3)
                    } else if cs_name.eq_ignore_ascii_case(b"DeviceGray")
                        || cs_name.eq_ignore_ascii_case(b"G")
                    {
                        Some(1)
                    } else {
                        None
                    };
                    Some(LazyColorSpace::Standard(ch))
                }
            }
            _ => Some(LazyColorSpace::Standard(None)),
        }
    }

    fn build_stream_meta(&mut self, dict: &[(Vec<u8>, PdfVal)]) -> Option<LazyStreamMeta> {
        let filter = parse_stream_filter(dict)?;
        let flate_parms = if matches!(filter, LazyStreamFilter::Flate | LazyStreamFilter::FlateThenDct) {
            parse_flate_parms(dict)
        } else {
            None
        };
        let color_space = self.parse_color_space(dict)?;
        let bits_per_component = self
            .resolve_dict_u32(dict, b"BitsPerComponent")
            .unwrap_or(8);
        let decode_inverted = self.is_decode_inverted(dict);
        Some(LazyStreamMeta {
            filter,
            flate_parms,
            color_space,
            bits_per_component,
            decode_inverted,
        })
    }

    fn collect_images_from_resources(
        &mut self,
        resources: &[(Vec<u8>, PdfVal)],
        depth: u8,
        out: &mut Vec<LazyPdfPageInfo>,
    ) -> Option<()> {
        if depth > 3 {
            return Some(());
        }
        let Some(xobj_val) = dict_get(resources, b"XObject").cloned() else {
            return Some(());
        };
        let Some(PdfVal::Dict(xobj_dict)) = self.resolve_val(xobj_val, 0) else {
            return Some(());
        };

        let mut entries: Vec<(Vec<u8>, ObjId)> = xobj_dict
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_ref()?)))
            .collect();
        entries.sort_by(|a, b| {
            let sa = String::from_utf8_lossy(&a.0);
            let sb = String::from_utf8_lossy(&b.0);
            natural_compare(&sa, &sb)
        });

        for (_, (obj_num, _)) in entries {
            let Some((sdict, data_range)) = self.get_stream_header_and_range(obj_num) else {
                // XObject が解決できない場合（壊れた PDF 等）は既存経路へフォールバック
                return None;
            };
            let Some(subtype_val) = dict_get(&sdict, b"Subtype").cloned() else {
                continue;
            };
            let Some(subtype) = self.resolve_val(subtype_val, 0) else {
                continue;
            };
            let Some(sub_name) = subtype.as_name() else {
                continue;
            };
            if sub_name.eq_ignore_ascii_case(b"Image") {
                let Some(width) = self.resolve_dict_u32(&sdict, b"Width") else {
                    continue;
                };
                let Some(height) = self.resolve_dict_u32(&sdict, b"Height") else {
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
                let meta = self.build_stream_meta(&sdict)?;
                let raw_size = (data_range.1 - data_range.0) as u64;
                let is_jpeg = matches!(meta.filter, LazyStreamFilter::Dct | LazyStreamFilter::FlateThenDct)
                    || self.data[data_range.0..data_range.1].starts_with(&[0xFF, 0xD8, 0xFF]);

                let smask = dict_get(&sdict, b"SMask")
                    .and_then(PdfVal::as_ref)
                    .and_then(|sm_ref| {
                        let (sm_dict, sm_range) = self.get_stream_header_and_range(sm_ref.0)?;
                        let sm_w = self.resolve_dict_u32(&sm_dict, b"Width")?;
                        let sm_h = self.resolve_dict_u32(&sm_dict, b"Height")?;
                        let sm_meta = self.build_stream_meta(&sm_dict)?;
                        Some(Box::new(LazySmaskInfo {
                            width: sm_w,
                            height: sm_h,
                            data_range: sm_range,
                            meta: sm_meta,
                        }))
                    });

                out.push(LazyPdfPageInfo {
                    width,
                    height,
                    raw_size,
                    is_jpeg,
                    rotation: 0,
                    data_range,
                    meta,
                    smask,
                });
            } else if sub_name.eq_ignore_ascii_case(b"Form") {
                if let Some(sub_res_val) = dict_get(&sdict, b"Resources").cloned() {
                    if let Some(PdfVal::Dict(sub_res)) = self.resolve_val(sub_res_val, 0) {
                        self.collect_images_from_resources(&sub_res, depth + 1, out)?;
                    }
                }
            }
        }
        Some(())
    }

    fn load_pages_node(&mut self, node_num: u32, is_root: bool) -> Option<usize> {
        if let Some(cached) = self.state.pages_nodes.get(&node_num) {
            if is_root && (cached.count == 0 || cached.kids.is_empty()) {
                return None;
            }
            return Some(cached.count);
        }

        let node = self.get_object(node_num)?;
        let dict = node.as_dict()?;
        self.load_pages_node_from_dict(node_num, dict, is_root)
    }

    fn load_pages_node_from_dict(
        &mut self,
        node_num: u32,
        dict: &[(Vec<u8>, PdfVal)],
        is_root: bool,
    ) -> Option<usize> {
        if let Some(cached) = self.state.pages_nodes.get(&node_num) {
            if is_root && (cached.count == 0 || cached.kids.is_empty()) {
                return None;
            }
            return Some(cached.count);
        }

        let count_val = dict_get(dict, b"Count")?.clone();
        let count_i64 = self.resolve_val(count_val, 0)?.as_int()?;
        let count = usize::try_from(count_i64).ok()?;
        if count > MAX_LAZY_PDF_PAGES {
            return None;
        }

        let kids = match dict_get(dict, b"Kids").cloned() {
            Some(kids_val) => {
                let PdfVal::Array(arr) = self.resolve_val(kids_val, 0)? else {
                    return None;
                };
                let mut ids = Vec::with_capacity(arr.len());
                for kid in arr {
                    ids.push(kid.as_ref()?);
                }
                ids
            }
            None if !is_root && count == 0 => Vec::new(),
            None => return None,
        };

        // ルートの count == 0 / 空 kids、および非ルートの不整合 (count > 0 かつ空 kids) を拒否
        if (is_root && (count == 0 || kids.is_empty())) || (count > 0 && kids.is_empty()) {
            return None;
        }

        let is_flat = count == kids.len() && !kids.is_empty();
        let kid_counts = vec![None; kids.len()];
        // `/Resources` はオープン時の間接参照シークを避けるため未解決のまま保持する
        let resources = dict_get(dict, b"Resources").cloned();
        let rotation = if let Some(rot_val) = dict_get(dict, b"Rotate").cloned() {
            if let Some(PdfVal::Int(deg)) = self.resolve_val(rot_val, 0) {
                let norm = deg.rem_euclid(360);
                Some(match norm {
                    90 | 180 | 270 => norm as u16,
                    _ => 0,
                })
            } else {
                None
            }
        } else {
            None
        };

        self.state.pages_nodes.insert(
            node_num,
            CachedPagesNode {
                kids,
                count,
                is_flat,
                kid_counts,
                resources,
                resolved_resources: None,
                rotation,
            },
        );
        Some(count)
    }

    fn find_inherited_rotation(&self, ancestors: &[u32]) -> u16 {
        for &anc_id in ancestors.iter().rev() {
            if let Some(rot) = self.state.pages_nodes.get(&anc_id).and_then(|n| n.rotation) {
                return rot;
            }
        }
        0
    }

    fn resolve_page_resources(
        &mut self,
        page_dict: &[(Vec<u8>, PdfVal)],
        ancestors: &[u32],
    ) -> Option<Vec<(Vec<u8>, PdfVal)>> {
        // 1. リーフ自身の `/Resources`（空辞書でも継承停止、参照解決失敗なら None、非辞書のみ親へ継続）
        if let Some(res_val) = dict_get(page_dict, b"Resources").cloned() {
            if let PdfVal::Dict(d) = self.resolve_val(res_val, 0)? {
                return Some(d);
            }
        }

        // 2. 親 → 祖父 → … → ルートをボトムアップで走査し、結果をノードにキャッシュ
        for &anc_id in ancestors.iter().rev() {
            let cached = self
                .state
                .pages_nodes
                .get(&anc_id)
                .and_then(|n| n.resolved_resources.clone());
            match cached {
                Some(Some(d)) => return Some(d),
                Some(None) => continue,
                None => {}
            }

            let raw_res = self
                .state
                .pages_nodes
                .get(&anc_id)
                .and_then(|n| n.resources.clone());
            let resolved_entry = match raw_res {
                Some(res_val) => match self.resolve_val(res_val, 0)? {
                    PdfVal::Dict(d) => Some(d),
                    _ => None,
                },
                None => None,
            };
            if let Some(node) = self.state.pages_nodes.get_mut(&anc_id) {
                node.resolved_resources = Some(resolved_entry.clone());
            }
            if let Some(d) = resolved_entry {
                return Some(d);
            }
        }

        None
    }

    fn finalize_page_leaf(
        &mut self,
        page_dict: &[(Vec<u8>, PdfVal)],
        ancestors: &[u32],
    ) -> Option<LazyPageRef> {
        let resources = self.resolve_page_resources(page_dict, ancestors)?;
        dict_get(&resources, b"XObject")?;
        let rotation = if let Some(rot_val) = dict_get(page_dict, b"Rotate").cloned() {
            if let Some(PdfVal::Int(deg)) = self.resolve_val(rot_val, 0) {
                let norm = deg.rem_euclid(360);
                match norm {
                    90 | 180 | 270 => norm as u16,
                    _ => 0,
                }
            } else {
                self.find_inherited_rotation(ancestors)
            }
        } else {
            self.find_inherited_rotation(ancestors)
        };
        Some(LazyPageRef {
            resources,
            rotation,
        })
    }

    fn resolve_page_info(&mut self, root_pages_id: u32, page_index: usize) -> Option<LazyPdfPageInfo> {
        let mut ancestors = Vec::new();
        let page_ref = self.resolve_page_ref_at(root_pages_id, page_index, 0, &mut ancestors)?;
        let mut candidates = Vec::new();
        self.collect_images_from_resources(&page_ref.resources, 0, &mut candidates)?;
        let mut best = candidates
            .into_iter()
            .max_by_key(|info| (info.width as u64) * (info.height as u64))?;
        best.rotation = page_ref.rotation;
        Some(best)
    }

    fn resolve_page_ref_at(
        &mut self,
        node_num: u32,
        target_index: usize,
        node_base: usize,
        ancestors: &mut Vec<u32>,
    ) -> Option<LazyPageRef> {
        if ancestors.len() > MAX_PAGES_TREE_DEPTH || ancestors.contains(&node_num) {
            return None;
        }
        let is_root = ancestors.is_empty();
        let node_count = self.load_pages_node(node_num, is_root)?;
        if target_index >= node_count {
            return None;
        }

        ancestors.push(node_num);
        let result = self.resolve_page_ref_in_node(node_num, target_index, node_base, ancestors);
        ancestors.pop();
        result
    }

    fn demote_flat_node(&mut self, node_num: u32, node_base: usize, kid_idx: usize, child_count: usize) {
        if let Some(node) = self.state.pages_nodes.get_mut(&node_num) {
            node.is_flat = false;
            if let Some(slot) = node.kid_counts.get_mut(kid_idx) {
                *slot = Some(child_count);
            }
            // kid_idx より手前で連続して Page(1) と確認済みの先頭区間以外は、
            // 過去の楽観ジャンプによる誤キャッシュを含む可能性があるため無効化対象へ記録する
            let prefix_ok = node.kid_counts[..kid_idx]
                .iter()
                .take_while(|c| matches!(c, Some(1)))
                .count();
            let start = node_base.saturating_add(prefix_ok);
            let end = node_base.saturating_add(node.count);
            if start < end {
                self.invalidated_ranges.push((start, end));
            }
        }
    }

    fn resolve_page_ref_in_node(
        &mut self,
        node_num: u32,
        target_index: usize,
        node_base: usize,
        ancestors: &mut Vec<u32>,
    ) -> Option<LazyPageRef> {
        // 案 A（楽観的 O(1) ジャンプ）: 通常のフラット PDF を最速化する。
        // 注意: `Root: /Count 4 /Kids [Page0, Pages(Count=2), Page3, Pages(Count=0)]` のような
        // 混合病的ツリーで `resolve_page(0)` の直後に `resolve_page(2)` など非連続アクセスを行うと、
        // 先行サブツリーの `/Pages` に気づく前に `kids[2] = Page3` へ直接ジャンプして誤ページを返し得る。
        // いずれかのアクセスで `/Pages`（または `/Kids` 保有ノード）を検出した瞬間に
        // `is_flat = false` へ降格し、配下の未確定キャッシュを無効化して `kid_counts` ベースの順次走査へ移行する。
        let (is_flat, direct_kid) = {
            let node = self.state.pages_nodes.get(&node_num)?;
            (node.is_flat, node.kids.get(target_index).copied())
        };
        if is_flat {
            let kid_id = direct_kid?;
            if let Some(cached_count) = self.state.pages_nodes.get(&kid_id.0).map(|n| n.count) {
                if ancestors.contains(&kid_id.0) {
                    return None;
                }
                self.demote_flat_node(node_num, node_base, target_index, cached_count);
                if target_index == 0 && cached_count > 0 {
                    return self.resolve_page_ref_at(kid_id.0, 0, node_base, ancestors);
                }
            } else {
                let kid_obj = self.get_object(kid_id.0)?;
                let kid_dict = kid_obj.as_dict()?;
                let kid_type = dict_get(kid_dict, b"Type").and_then(PdfVal::as_name);
                if kid_type == Some(b"Pages") || dict_get(kid_dict, b"Kids").is_some() {
                    if ancestors.contains(&kid_id.0) {
                        return None;
                    }
                    let child_count = self.load_pages_node_from_dict(kid_id.0, kid_dict, false)?;
                    self.demote_flat_node(node_num, node_base, target_index, child_count);
                    if target_index == 0 && child_count > 0 {
                        return self.resolve_page_ref_at(kid_id.0, 0, node_base, ancestors);
                    }
                } else if kid_type == Some(b"Page") {
                    if let Some(node) = self.state.pages_nodes.get_mut(&node_num) {
                        if let Some(slot) = node.kid_counts.get_mut(target_index) {
                            *slot = Some(1);
                        }
                    }
                    return self.finalize_page_leaf(kid_dict, ancestors);
                } else {
                    return None;
                }
            }
        }

        let mut remaining = target_index;
        let mut child_base = node_base;
        let kids_len = self.state.pages_nodes.get(&node_num)?.kids.len();
        for i in 0..kids_len {
            let (kid_id, cached_count) = {
                let node = self.state.pages_nodes.get(&node_num)?;
                (node.kids[i], node.kid_counts[i])
            };
            if let Some(c) = cached_count {
                if remaining >= c {
                    remaining -= c;
                    child_base = child_base.saturating_add(c);
                    continue;
                }
                if self.state.pages_nodes.contains_key(&kid_id.0) {
                    return self.resolve_page_ref_at(kid_id.0, remaining, child_base, ancestors);
                }
                let kid_obj = self.get_object(kid_id.0)?;
                let kid_dict = kid_obj.as_dict()?;
                let kid_type = dict_get(kid_dict, b"Type").and_then(PdfVal::as_name);
                if kid_type == Some(b"Pages") || dict_get(kid_dict, b"Kids").is_some() {
                    return self.resolve_page_ref_at(kid_id.0, remaining, child_base, ancestors);
                } else if kid_type == Some(b"Page") && remaining == 0 {
                    return self.finalize_page_leaf(kid_dict, ancestors);
                } else {
                    return None;
                }
            }

            let kid_obj = self.get_object(kid_id.0)?;
            let kid_dict = kid_obj.as_dict()?;
            let kid_type = dict_get(kid_dict, b"Type").and_then(PdfVal::as_name);
            if kid_type == Some(b"Pages") || dict_get(kid_dict, b"Kids").is_some() {
                if ancestors.contains(&kid_id.0) {
                    return None;
                }
                let child_count = self.load_pages_node_from_dict(kid_id.0, kid_dict, false)?;
                if let Some(node) = self.state.pages_nodes.get_mut(&node_num) {
                    node.kid_counts[i] = Some(child_count);
                }
                if remaining >= child_count {
                    remaining -= child_count;
                    child_base = child_base.saturating_add(child_count);
                    continue;
                }
                return self.resolve_page_ref_at(kid_id.0, remaining, child_base, ancestors);
            } else if kid_type == Some(b"Page") {
                if let Some(node) = self.state.pages_nodes.get_mut(&node_num) {
                    node.kid_counts[i] = Some(1);
                }
                if remaining == 0 {
                    return self.finalize_page_leaf(kid_dict, ancestors);
                }
                remaining -= 1;
                child_base = child_base.saturating_add(1);
            } else {
                return None;
            }
        }
        None
    }
}

fn open_lazy_pdf_header_and_first(
    data: &[u8],
) -> Option<(u32, usize, LazyPdfReaderState, LazyPdfPageInfo)> {
    let mut state = LazyPdfReaderState::default();
    let (root_pages_id, page_count) = {
        let mut reader = LazyPdfReader::from_bytes(data, &mut state)?;
        let root_id = reader.state.root_id?;
        let catalog = reader.get_object(root_id.0)?;
        let cat_dict = catalog.as_dict()?;
        let pages_ref = dict_get(cat_dict, b"Pages")?.as_ref()?;
        let count = reader.load_pages_node(pages_ref.0, true)?;
        (pages_ref.0, count)
    };
    if page_count == 0 || page_count > MAX_LAZY_PDF_PAGES {
        return None;
    }

    // 0 ページ目のみ先行検証し、非対応フィルタ・破損 PDF は既存 lopdf 経路へ安全にフォールバック
    let first = {
        let mut reader = LazyPdfReader::new(data, &mut state);
        reader.resolve_page_info(root_pages_id, 0)?
    };
    Some((root_pages_id, page_count, state, first))
}

/// 非暗号化 PDF をゼロコピー遅延インデックスとして開く。
/// `open` 時は Catalog・ルート `/Pages` ノード（`/Count` と `/Kids` のみ）と 0 ページ目のみ解決し、
/// 残りの `/Pages` ツリー降下・継承解決・画像 XObject ヘッダ解決は `resolve_page` 呼び出し時にオンデマンド実行する。
/// `entries` の拡張子は 0 ページ目から推定したプレースホルダーであり、`uncompressed_size` は 0 ページ目のみ実サイズを格納する。
pub(super) fn try_open_lazy_pdf(data: &[u8]) -> Option<LazyPdfIndex> {
    let (root_pages_id, page_count, state, first) = open_lazy_pdf_header_and_first(data)?;
    let default_ext = if first.is_jpeg && first.rotation == 0 && first.smask.is_none() {
        "jpg"
    } else {
        "png"
    };
    let entries = (0..page_count)
        .map(|idx| ArchiveImageEntry {
            name: format!("page_{:04}.{default_ext}", idx + 1),
            zip_index: idx,
            uncompressed_size: if idx == 0 { first.raw_size } else { 0 },
        })
        .collect();
    let mut pages = vec![LazyPageSlot::Unresolved; page_count];
    pages[0] = LazyPageSlot::Resolved(first);

    Some(LazyPdfIndex {
        root_pages_id,
        pages: RwLock::new(pages),
        reader_state: Mutex::new(state),
        entries,
    })
}

/// サムネイル抽出用に、0 ページ目の画像メタデータと総ページ数のみを最小確保・最小シークで取得する。
pub(super) fn try_open_lazy_pdf_first_page(data: &[u8]) -> Option<(LazyPdfPageInfo, u32)> {
    let (_root_pages_id, page_count, _state, first) = open_lazy_pdf_header_and_first(data)?;
    let page_count = u32::try_from(page_count).ok()?;
    Some((first, page_count))
}

fn decode_raw_lazy_pixels(
    meta: &LazyStreamMeta,
    decompressed: Vec<u8>,
    w: u32,
    h: u32,
    entry_name: &str,
) -> CoreResult<DynamicImage> {
    let pixel_count = (w as usize).saturating_mul(h as usize);
    let bpc = meta.bits_per_component;

    match &meta.color_space {
        LazyColorSpace::IndexedRgb(palette) if !palette.is_empty() => {
            let mut unpacked = None;
            let idxs = resolve_indexed_indices(&decompressed, &mut unpacked, w, h, bpc, pixel_count)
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
        LazyColorSpace::IndexedGray(palette) if !palette.is_empty() => {
            let mut unpacked = None;
            let idxs = resolve_indexed_indices(&decompressed, &mut unpacked, w, h, bpc, pixel_count)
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

    let inverted = meta.decode_inverted;
    if matches!(bpc, 1 | 2 | 4) {
        let samples = unpack_sub_byte_samples(&decompressed, w as usize, h as usize, bpc)
            .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
        let scale: u8 = match bpc {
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
        return Ok(DynamicImage::ImageLuma8(buf));
    }

    let explicit_channels = match meta.color_space {
        LazyColorSpace::Standard(ch) => ch,
        _ => None,
    };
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

fn extract_lazy_smask_luma(
    mmap: &[u8],
    info: &LazyPdfPageInfo,
    entry_name: &str,
) -> Option<Vec<u8>> {
    let sm = info.smask.as_ref()?;
    if sm.width != info.width || sm.height != info.height {
        return None;
    }
    let slice = mmap.get(sm.data_range.0..sm.data_range.1)?;
    let data = match sm.meta.filter {
        LazyStreamFilter::None | LazyStreamFilter::Dct => {
            if slice.len() as u64 > MAX_ENTRY_UNCOMPRESSED_SIZE {
                return None;
            }
            slice.to_vec()
        }
        LazyStreamFilter::Flate | LazyStreamFilter::FlateThenDct => decompress_flate_checked(
            slice,
            sm.meta.flate_parms,
            entry_name,
            MAX_ENTRY_UNCOMPRESSED_SIZE,
        )
        .ok()?,
    };
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) || data.starts_with(&[0x89, b'P', b'N', b'G']) {
        let img = decode_embedded_pdf_image_with_limits(&data).ok()?;
        if img.width() != info.width || img.height() != info.height {
            return None;
        }
        return Some(img.into_luma8().into_raw());
    }
    let img = decode_raw_lazy_pixels(&sm.meta, data, sm.width, sm.height, entry_name).ok()?;
    Some(img.into_luma8().into_raw())
}

enum LazyImageSource<'a> {
    EncodedRef(&'a [u8]),
    EncodedOwned(Vec<u8>),
    Decoded(DynamicImage),
}

fn resolve_lazy_pdf_image_source<'a>(
    mmap: &'a [u8],
    info: &LazyPdfPageInfo,
    entry_name: &str,
) -> CoreResult<LazyImageSource<'a>> {
    let raw = mmap
        .get(info.data_range.0..info.data_range.1)
        .ok_or_else(|| CoreError::NoValidImages(PathBuf::from(entry_name)))?;
    if raw.len() as u64 > MAX_ENTRY_UNCOMPRESSED_SIZE {
        return Err(CoreError::ZipBombDetected {
            entry_name: entry_name.to_string(),
            max_size: MAX_ENTRY_UNCOMPRESSED_SIZE,
        });
    }

    let smask = extract_lazy_smask_luma(mmap, info, entry_name);
    let is_direct_jpeg = matches!(info.meta.filter, LazyStreamFilter::Dct)
        || (matches!(info.meta.filter, LazyStreamFilter::None)
            && raw.starts_with(&[0xFF, 0xD8, 0xFF]));

    if is_direct_jpeg {
        if info.rotation == 0 && smask.is_none() {
            return Ok(LazyImageSource::EncodedRef(raw));
        }
        let img = decode_embedded_pdf_image_with_limits(raw)?;
        let processed = apply_smask_and_rotation(img, smask, info.rotation);
        return Ok(LazyImageSource::Decoded(processed));
    }

    let decompressed = match info.meta.filter {
        LazyStreamFilter::None => raw.to_vec(),
        LazyStreamFilter::Flate | LazyStreamFilter::FlateThenDct => decompress_flate_checked(
            raw,
            info.meta.flate_parms,
            entry_name,
            MAX_ENTRY_UNCOMPRESSED_SIZE,
        )?,
        LazyStreamFilter::Dct => unreachable!(),
    };

    if decompressed.starts_with(&[0xFF, 0xD8, 0xFF])
        || decompressed.starts_with(&[0x89, b'P', b'N', b'G'])
    {
        if info.rotation == 0 && smask.is_none() {
            return Ok(LazyImageSource::EncodedOwned(decompressed));
        }
        let img = decode_embedded_pdf_image_with_limits(&decompressed)?;
        let processed = apply_smask_and_rotation(img, smask, info.rotation);
        return Ok(LazyImageSource::Decoded(processed));
    }

    let dyn_img = decode_raw_lazy_pixels(&info.meta, decompressed, info.width, info.height, entry_name)?;
    let processed = apply_smask_and_rotation(dyn_img, smask, info.rotation);
    Ok(LazyImageSource::Decoded(processed))
}

pub(super) fn decode_lazy_pdf_page(
    mmap: &[u8],
    info: &LazyPdfPageInfo,
    entry_name: &str,
) -> CoreResult<DynamicImage> {
    match resolve_lazy_pdf_image_source(mmap, info, entry_name)? {
        LazyImageSource::EncodedRef(bytes) => super::MangaArchive::decode_image_bytes_checked(bytes),
        LazyImageSource::EncodedOwned(bytes) => {
            super::MangaArchive::decode_image_bytes_checked(&bytes)
        }
        LazyImageSource::Decoded(processed) => {
            let (w, h) = processed.dimensions();
            super::MangaArchive::validate_image_dimensions(w, h)?;
            Ok(processed)
        }
    }
}

pub(super) fn extract_lazy_pdf_image_bytes(
    mmap: &[u8],
    info: &LazyPdfPageInfo,
    entry_name: &str,
) -> CoreResult<Vec<u8>> {
    match resolve_lazy_pdf_image_source(mmap, info, entry_name)? {
        LazyImageSource::EncodedRef(bytes) => Ok(bytes.to_vec()),
        LazyImageSource::EncodedOwned(bytes) => Ok(bytes),
        LazyImageSource::Decoded(processed) => {
            let mut out = Vec::new();
            processed.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
            Ok(out)
        }
    }
}

pub(super) fn extract_lazy_pdf_image_for_thumbnail(
    mmap: &[u8],
    info: &LazyPdfPageInfo,
    entry_name: &str,
) -> CoreResult<PdfExtractedImage> {
    match resolve_lazy_pdf_image_source(mmap, info, entry_name)? {
        LazyImageSource::EncodedRef(bytes) => Ok(PdfExtractedImage::EncodedBytes(bytes.to_vec())),
        LazyImageSource::EncodedOwned(bytes) => Ok(PdfExtractedImage::EncodedBytes(bytes)),
        LazyImageSource::Decoded(processed) => Ok(PdfExtractedImage::Decoded(processed)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::ZlibEncoder, Compression};
    use image::{ImageBuffer, Rgb};
    use lopdf::dictionary;
    use std::io::Write;

    fn make_jpeg_bytes(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        ImageBuffer::from_pixel(w, h, Rgb(color))
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
            .unwrap();
        out
    }

    fn build_sample_pdf(use_object_streams: bool) -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();

        let jpg1 = make_jpeg_bytes(8, 12, [220, 40, 40]);
        let img1_id = doc.add_object(lopdf::Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 8,
                "Height" => 12,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpg1,
        ));

        // 2 ページ目は FlateDecode + RGB8 + 90 度回転
        let raw_rgb = vec![10u8, 200, 30].repeat(4 * 6);
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw_rgb).unwrap();
        let compressed_rgb = enc.finish().unwrap();
        let img2_id = doc.add_object(lopdf::Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 4,
                "Height" => 6,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "FlateDecode",
            },
            compressed_rgb,
        ));

        let page1_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! {
                    "Im0" => img1_id,
                },
            },
        });
        let page2_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Rotate" => 90,
            "Resources" => dictionary! {
                "XObject" => dictionary! {
                    "Im0" => img2_id,
                },
            },
        });

        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page1_id.into(), page2_id.into()],
                "Count" => 2,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);

        let mut pdf_bytes = Vec::new();
        if use_object_streams {
            doc.save_modern(&mut pdf_bytes).unwrap();
        } else {
            doc.save_to(&mut pdf_bytes).unwrap();
        }
        pdf_bytes
    }

    #[test]
    fn test_lazy_pdf_classic_xref_matches_lopdf() {
        let pdf_bytes = build_sample_pdf(false);
        let index = try_open_lazy_pdf(&pdf_bytes).expect("lazy pdf should parse classic xref");
        assert_eq!(index.entries.len(), 2);
        // open 直後は 0 ページ目のみ解決済みで、1 ページ目は未解決（オンデマンド）であること
        {
            let guard = index.pages.read().unwrap();
            assert!(matches!(guard[0], LazyPageSlot::Resolved(_)));
            assert!(matches!(guard[1], LazyPageSlot::Unresolved));
        }

        let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
        let img0 = decode_lazy_pdf_page(&pdf_bytes, &p0, "page_0001").unwrap();
        assert_eq!(img0.dimensions(), (8, 12));

        let p1 = index.resolve_page(&pdf_bytes, 1).unwrap();
        let img1 = decode_lazy_pdf_page(&pdf_bytes, &p1, "page_0002").unwrap();
        // 90 度回転後は (6, 4)
        assert_eq!(img1.dimensions(), (6, 4));
        let px = img1.to_rgb8().get_pixel(0, 0).0;
        assert_eq!(px, [10, 200, 30]);
    }

    #[test]
    fn test_lazy_pdf_xref_stream_and_objstm() {
        let pdf_bytes = build_sample_pdf(true);
        let index = try_open_lazy_pdf(&pdf_bytes).expect("lazy pdf should parse XRef/ObjStm");
        assert_eq!(index.entries.len(), 2);

        let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
        let img0 = decode_lazy_pdf_page(&pdf_bytes, &p0, "page_0001").unwrap();
        assert_eq!(img0.dimensions(), (8, 12));
        let p1 = index.resolve_page(&pdf_bytes, 1).unwrap();
        let img1 = decode_lazy_pdf_page(&pdf_bytes, &p1, "page_0002").unwrap();
        assert_eq!(img1.dimensions(), (6, 4));
    }

    #[test]
    fn test_lazy_pdf_falls_back_on_encrypted_and_corrupt() {
        // 破損 PDF
        assert!(try_open_lazy_pdf(b"%PDF-1.4\nbroken data").is_none());

        // /Encrypt を持つ PDF
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![],
                "Count" => 0,
            }),
        );
        let cat_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        let enc_id = doc.add_object(dictionary! {
            "Filter" => "Standard",
        });
        doc.trailer.set("Root", cat_id);
        doc.trailer.set("Encrypt", enc_id);
        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();
        assert!(try_open_lazy_pdf(&pdf_bytes).is_none());
    }

    #[test]
    fn test_lazy_pdf_decompress_flate_enforces_limit() {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&vec![0u8; 4096]).unwrap();
        let compressed = enc.finish().unwrap();
        let err = decompress_flate_checked(&compressed, None, "bomb", 1024).unwrap_err();
        assert!(matches!(err, CoreError::ZipBombDetected { max_size: 1024, .. }));
    }

    fn add_jpeg_image_obj(doc: &mut lopdf::Document, w: u32, h: u32, color: [u8; 3]) -> lopdf::ObjectId {
        let jpg = make_jpeg_bytes(w, h, color);
        doc.add_object(lopdf::Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => w as i64,
                "Height" => h as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpg,
        ))
    }

    fn corrupt_object_header_in_pdf(pdf_bytes: &mut [u8], obj_num: u32) {
        let mut state = LazyPdfReaderState::default();
        let offset = {
            let reader = LazyPdfReader::from_bytes(pdf_bytes, &mut state).unwrap();
            match reader.state.xref.get(&obj_num).copied() {
                Some(XrefEntry::InUse(off)) => off,
                other => panic!("expected InUse xref entry for obj {obj_num}, got {other:?}"),
            }
        };
        let end = (offset + 12).min(pdf_bytes.len());
        pdf_bytes[offset..end].fill(b'X');
    }

    fn build_two_objstm_pdf(corrupt_second_objstm: bool) -> Vec<u8> {
        // ObjStm 10: Catalog(1), Root Pages(2), Page0(3)
        // ObjStm 11: Page1(4), Indirect Resources1(5)
        // Image0(6): JPEG stream, Image1(7): JPEG stream
        let jpg0 = make_jpeg_bytes(8, 10, [200, 10, 10]);
        let jpg1 = make_jpeg_bytes(6, 14, [10, 10, 200]);

        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n");

        let mut offsets: Vec<(u32, usize)> = Vec::new();

        // Object 6: image 0 stream
        offsets.push((6, out.len()));
        out.extend_from_slice(
            format!(
                "6 0 obj\n<< /Type /XObject /Subtype /Image /Width 8 /Height 10 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpg0.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&jpg0);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        // Object 7: image 1 stream
        offsets.push((7, out.len()));
        out.extend_from_slice(
            format!(
                "7 0 obj\n<< /Type /XObject /Subtype /Image /Width 6 /Height 14 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpg1.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&jpg1);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        let make_objstm = |objs: &[(u32, &str)]| -> (Vec<u8>, usize, usize) {
            let mut header = String::new();
            let mut body = String::new();
            for (num, content) in objs {
                header.push_str(&format!("{num} {} ", body.len()));
                body.push_str(content);
                body.push('\n');
            }
            let first = header.len();
            let mut full = header.into_bytes();
            full.extend_from_slice(body.as_bytes());
            (full, objs.len(), first)
        };

        let (stm10, n10, first10) = make_objstm(&[
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>"),
            (3, "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im0 6 0 R >> >> >>"),
        ]);
        offsets.push((10, out.len()));
        out.extend_from_slice(
            format!(
                "10 0 obj\n<< /Type /ObjStm /N {n10} /First {first10} /Length {} >>\nstream\n",
                stm10.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&stm10);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        let (mut stm11, n11, first11) = make_objstm(&[
            (4, "<< /Type /Page /Parent 2 0 R /Resources 5 0 R >>"),
            (5, "<< /XObject << /Im0 7 0 R >> >>"),
        ]);
        if corrupt_second_objstm {
            stm11.fill(b'!');
        }
        offsets.push((11, out.len()));
        out.extend_from_slice(
            format!(
                "11 0 obj\n<< /Type /ObjStm /N {n11} /First {first11} /Length {} >>\nstream\n",
                stm11.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&stm11);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        let xref_offset = out.len();
        // XRef stream (object 12), W = [1, 4, 1], entries 0..=12
        let mut xref_data = Vec::new();
        let push_entry = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
            buf.push(ty);
            buf.extend_from_slice(&f1.to_be_bytes());
            buf.push(f2);
        };
        let off_of = |id: u32| offsets.iter().find(|(k, _)| *k == id).unwrap().1 as u32;
        push_entry(&mut xref_data, 0, 0, 255); // 0
        push_entry(&mut xref_data, 2, 10, 0); // 1 -> objstm 10[0]
        push_entry(&mut xref_data, 2, 10, 1); // 2 -> objstm 10[1]
        push_entry(&mut xref_data, 2, 10, 2); // 3 -> objstm 10[2]
        push_entry(&mut xref_data, 2, 11, 0); // 4 -> objstm 11[0]
        push_entry(&mut xref_data, 2, 11, 1); // 5 -> objstm 11[1]
        push_entry(&mut xref_data, 1, off_of(6), 0); // 6
        push_entry(&mut xref_data, 1, off_of(7), 0); // 7
        push_entry(&mut xref_data, 0, 0, 0); // 8
        push_entry(&mut xref_data, 0, 0, 0); // 9
        push_entry(&mut xref_data, 1, off_of(10), 0); // 10
        push_entry(&mut xref_data, 1, off_of(11), 0); // 11
        push_entry(&mut xref_data, 1, xref_offset as u32, 0); // 12

        out.extend_from_slice(
            format!(
                "12 0 obj\n<< /Type /XRef /Size 13 /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
                xref_data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&xref_data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
        out
    }

    #[test]
    fn test_lazy_pdf_does_not_read_later_pages_or_indirect_resources_on_open() {
        // 古典 xref: 1 ページ目以降の Page と間接 Resources、さらにルート /Pages の間接 /Resources を破壊
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let img0 = add_jpeg_image_obj(&mut doc, 8, 12, [200, 0, 0]);
        let img1 = add_jpeg_image_obj(&mut doc, 6, 10, [0, 200, 0]);
        let root_res_id = doc.add_object(dictionary! {
            "XObject" => dictionary! { "ImRoot" => img1 },
        });
        let page1_res_id = doc.add_object(dictionary! {
            "XObject" => dictionary! { "Im1" => img1 },
        });
        let page0_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
        });
        let page1_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Resources" => page1_res_id,
        });
        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page0_id.into(), page1_id.into()],
                "Count" => 2,
                "Resources" => root_res_id,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat_id);

        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();
        corrupt_object_header_in_pdf(&mut pdf_bytes, root_res_id.0);
        corrupt_object_header_in_pdf(&mut pdf_bytes, page1_id.0);
        corrupt_object_header_in_pdf(&mut pdf_bytes, page1_res_id.0);

        let index = try_open_lazy_pdf(&pdf_bytes)
            .expect("open must not touch root indirect /Resources or page 1");
        assert_eq!(index.entries.len(), 2);
        let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
        assert_eq!((p0.width, p0.height), (8, 12));
        // 破壊された 1 ページ目は None かつ Missing として負キャッシュされる
        assert!(index.resolve_page(&pdf_bytes, 1).is_none());
        assert!(matches!(
            index.pages.read().unwrap()[1],
            LazyPageSlot::Missing
        ));

        // XRef/ObjStm: 2 つ目の ObjStm（Page1 と間接 Resources1）を破壊しても open と page 0 が成功
        let modern_valid = build_two_objstm_pdf(false);
        let idx_valid = try_open_lazy_pdf(&modern_valid).unwrap();
        assert_eq!(idx_valid.entries.len(), 2);
        assert_eq!(idx_valid.resolve_page(&modern_valid, 1).unwrap().width, 6);

        let modern_corrupt = build_two_objstm_pdf(true);
        let idx_corrupt = try_open_lazy_pdf(&modern_corrupt)
            .expect("open must not touch second ObjStm");
        assert_eq!(idx_corrupt.entries.len(), 2);
        let mp0 = idx_corrupt.resolve_page(&modern_corrupt, 0).unwrap();
        assert_eq!((mp0.width, mp0.height), (8, 10));
        assert!(idx_corrupt.resolve_page(&modern_corrupt, 1).is_none());
    }

    #[test]
    fn test_lazy_pdf_flat_tree_direct_jump_skips_corrupt_middle_page() {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut page_ids = Vec::new();
        for i in 0..5u32 {
            let img = add_jpeg_image_obj(&mut doc, 10 + i, 20 + i, [(i * 40) as u8, 100, 150]);
            let pid = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
            });
            page_ids.push(pid);
        }
        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => page_ids.iter().map(|&id| id.into()).collect::<Vec<_>>(),
                "Count" => 5,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat_id);

        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();
        corrupt_object_header_in_pdf(&mut pdf_bytes, page_ids[2].0);

        let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
        assert_eq!(index.entries.len(), 5);
        let p0 = index.resolve_page(&pdf_bytes, 0).unwrap();
        assert_eq!((p0.width, p0.height), (10, 20));
        let p4 = index.resolve_page(&pdf_bytes, 4).unwrap();
        assert_eq!((p4.width, p4.height), (14, 24));
        assert!(index.resolve_page(&pdf_bytes, 2).is_none());
        assert!(matches!(
            index.pages.read().unwrap()[2],
            LazyPageSlot::Missing
        ));
    }

    #[test]
    fn test_lazy_pdf_nested_pages_tree_and_inheritance() {
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let mid_a_id = doc.new_object_id();
        let mid_b_id = doc.new_object_id();
        let leaf_group_id = doc.new_object_id();

        let img0 = add_jpeg_image_obj(&mut doc, 8, 8, [255, 0, 0]);
        let img1 = add_jpeg_image_obj(&mut doc, 10, 12, [0, 255, 0]);
        let img_inherited = add_jpeg_image_obj(&mut doc, 12, 16, [0, 0, 255]);

        // Page 0: 親 mid_a から Rotate=90 を継承
        let p0 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mid_a_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
        });
        // Page 1: 親 mid_a の Rotate=90 を子 Rotate=0 で上書き
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mid_a_id,
            "Rotate" => 0,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
        });
        // Page 2: 祖父 mid_b に有効 /Resources、親 leaf_group に /Resources null、子に /Resources なし -> 祖父の /Resources を継承
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => leaf_group_id,
        });
        // Page 3: 子に空辞書 /Resources << >> -> 継承が停止し画像なし扱い
        let p3 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => leaf_group_id,
            "Resources" => dictionary! {},
        });

        doc.objects.insert(
            mid_a_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => root_id,
                "Rotate" => 90,
                "Kids" => vec![p0.into(), p1.into()],
                "Count" => 2,
            }),
        );
        doc.objects.insert(
            leaf_group_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => mid_b_id,
                "Resources" => lopdf::Object::Null,
                "Kids" => vec![p2.into(), p3.into()],
                "Count" => 2,
            }),
        );
        doc.objects.insert(
            mid_b_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => root_id,
                "Rotate" => 180,
                "Resources" => dictionary! { "XObject" => dictionary! { "ImInh" => img_inherited } },
                "Kids" => vec![leaf_group_id.into()],
                "Count" => 2,
            }),
        );
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![mid_a_id.into(), mid_b_id.into()],
                "Count" => 4,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat_id);

        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();

        let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
        assert_eq!(index.entries.len(), 4);

        let r0 = index.resolve_page(&pdf_bytes, 0).unwrap();
        assert_eq!((r0.width, r0.height, r0.rotation), (8, 8, 90));

        let r1 = index.resolve_page(&pdf_bytes, 1).unwrap();
        assert_eq!((r1.width, r1.height, r1.rotation), (10, 12, 0));

        let r2 = index.resolve_page(&pdf_bytes, 2).unwrap();
        assert_eq!((r2.width, r2.height, r2.rotation), (12, 16, 180));

        assert!(index.resolve_page(&pdf_bytes, 3).is_none());
        assert!(index.resolve_page(&pdf_bytes, 3).is_none());
        assert!(matches!(
            index.pages.read().unwrap()[3],
            LazyPageSlot::Missing
        ));
    }

    #[test]
    fn test_lazy_pdf_pathological_empty_and_mixed_trees() {
        // 1. Kids = [空の Pages (Count=0), 共有された空 Pages (Count=0), Pages (Count=2)]
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let empty_id = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Kids" => vec![],
            "Count" => 0,
        });
        let sub_id = doc.new_object_id();
        let img0 = add_jpeg_image_obj(&mut doc, 7, 9, [255, 0, 0]);
        let img1 = add_jpeg_image_obj(&mut doc, 11, 13, [0, 255, 0]);
        let p0 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => sub_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
        });
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => sub_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
        });
        doc.objects.insert(
            sub_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => root_id,
                "Kids" => vec![p0.into(), p1.into()],
                "Count" => 2,
            }),
        );
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![empty_id.into(), empty_id.into(), sub_id.into()],
                "Count" => 2,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat_id);
        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();

        let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
        assert_eq!(index.entries.len(), 2);
        let r0 = index.resolve_page(&pdf_bytes, 0).unwrap();
        assert_eq!((r0.width, r0.height), (7, 9));
        let r1 = index.resolve_page(&pdf_bytes, 1).unwrap();
        assert_eq!((r1.width, r1.height), (11, 13));

        // 2. 混合病的ツリー: Root: /Count 4 /Kids [Page0, Pages(Count=2), Page3, Pages(Count=0)]
        let mut mdoc = lopdf::Document::with_version("1.5");
        let mroot = mdoc.new_object_id();
        let msub = mdoc.new_object_id();
        let mempty = mdoc.add_object(dictionary! {
            "Type" => "Pages",
            "Parent" => mroot,
            "Kids" => vec![],
            "Count" => 0,
        });
        let mi0 = add_jpeg_image_obj(&mut mdoc, 10, 10, [10, 10, 10]);
        let mi1 = add_jpeg_image_obj(&mut mdoc, 11, 11, [20, 20, 20]);
        let mi2 = add_jpeg_image_obj(&mut mdoc, 12, 12, [30, 30, 30]);
        let mi3 = add_jpeg_image_obj(&mut mdoc, 13, 13, [40, 40, 40]);
        let mp0 = mdoc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mroot,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi0 } },
        });
        let mp1 = mdoc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => msub,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi1 } },
        });
        let mp2 = mdoc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => msub,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi2 } },
        });
        let mp3 = mdoc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mroot,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => mi3 } },
        });
        mdoc.objects.insert(
            msub,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => mroot,
                "Kids" => vec![mp1.into(), mp2.into()],
                "Count" => 2,
            }),
        );
        mdoc.objects.insert(
            mroot,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![mp0.into(), msub.into(), mp3.into(), mempty.into()],
                "Count" => 4,
            }),
        );
        let mcat = mdoc.add_object(dictionary! { "Type" => "Catalog", "Pages" => mroot });
        mdoc.trailer.set("Root", mcat);
        let mut mixed_bytes = Vec::new();
        mdoc.save_to(&mut mixed_bytes).unwrap();

        // 案 A（楽観 O(1) ジャンプ）: 0 -> 2 の非連続アクセスでは kids[2] = mp3 (width=13) を返す既知挙動
        let idx_opt = try_open_lazy_pdf(&mixed_bytes).unwrap();
        assert_eq!(idx_opt.resolve_page(&mixed_bytes, 0).unwrap().width, 10);
        assert_eq!(idx_opt.resolve_page(&mixed_bytes, 2).unwrap().width, 13);
        // kids[1] = Pages(Count=2) を検出して is_flat = true -> false 降格すると、
        // 誤って self.pages[2] にキャッシュされた mp3 (width=13) が無効化され、正しい mp2 (width=12) を返す
        assert_eq!(idx_opt.resolve_page(&mixed_bytes, 1).unwrap().width, 11);
        assert!(matches!(
            idx_opt.pages.read().unwrap()[2],
            LazyPageSlot::Unresolved
        ));
        assert_eq!(idx_opt.resolve_page(&mixed_bytes, 2).unwrap().width, 12);
        assert_eq!(idx_opt.resolve_page(&mixed_bytes, 3).unwrap().width, 13);

        // kids[3] = Pages(Count=0) による降格でも誤キャッシュされた self.pages[2] が無効化されること
        let idx_opt2 = try_open_lazy_pdf(&mixed_bytes).unwrap();
        assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 0).unwrap().width, 10);
        assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 2).unwrap().width, 13);
        assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 3).unwrap().width, 13);
        assert!(matches!(
            idx_opt2.pages.read().unwrap()[2],
            LazyPageSlot::Unresolved
        ));
        assert_eq!(idx_opt2.resolve_page(&mixed_bytes, 2).unwrap().width, 12);

        // 順次アクセスで kids[1] = Pages(Count=2) を踏んだ後は is_flat = false へ切り替わり正確に解決される
        let idx_seq = try_open_lazy_pdf(&mixed_bytes).unwrap();
        assert_eq!(idx_seq.resolve_page(&mixed_bytes, 0).unwrap().width, 10);
        assert_eq!(idx_seq.resolve_page(&mixed_bytes, 1).unwrap().width, 11);
        assert_eq!(idx_seq.resolve_page(&mixed_bytes, 2).unwrap().width, 12);
        assert_eq!(idx_seq.resolve_page(&mixed_bytes, 3).unwrap().width, 13);
    }

    #[test]
    fn test_lazy_pdf_limits_cycles_and_invalid_root_count() {
        let make_single_root = |count_obj: Option<lopdf::Object>| -> Vec<u8> {
            let mut doc = lopdf::Document::with_version("1.5");
            let root_id = doc.new_object_id();
            let img = add_jpeg_image_obj(&mut doc, 4, 4, [100, 100, 100]);
            let p0 = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => root_id,
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
            });
            let mut d = dictionary! {
                "Type" => "Pages",
                "Kids" => vec![p0.into()],
            };
            if let Some(c) = count_obj {
                d.set("Count", c);
            }
            doc.objects.insert(root_id, lopdf::Object::Dictionary(d));
            let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
            doc.trailer.set("Root", cat_id);
            let mut bytes = Vec::new();
            doc.save_to(&mut bytes).unwrap();
            bytes
        };

        // ルート /Count 欠落・0・負数・上限超過
        assert!(try_open_lazy_pdf(&make_single_root(None)).is_none());
        assert!(try_open_lazy_pdf(&make_single_root(Some(0.into()))).is_none());
        assert!(try_open_lazy_pdf(&make_single_root(Some((-1).into()))).is_none());
        assert!(try_open_lazy_pdf(&make_single_root(Some(
            ((MAX_LAZY_PDF_PAGES + 1) as i64).into()
        )))
        .is_none());

        // 循環 /Pages 参照（root -> child -> root）
        let mut cdoc = lopdf::Document::with_version("1.5");
        let root_id = cdoc.new_object_id();
        let child_id = cdoc.new_object_id();
        cdoc.objects.insert(
            child_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![root_id.into()],
                "Count" => 1,
            }),
        );
        cdoc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![child_id.into()],
                "Count" => 1,
            }),
        );
        let cat_id = cdoc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        cdoc.trailer.set("Root", cat_id);
        let mut cyclic_bytes = Vec::new();
        cdoc.save_to(&mut cyclic_bytes).unwrap();
        assert!(try_open_lazy_pdf(&cyclic_bytes).is_none());
    }

    #[test]
    fn test_lazy_pdf_blank_first_page_falls_back_to_lopdf() {
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let img1 = add_jpeg_image_obj(&mut doc, 9, 15, [50, 150, 250]);
        let p0_blank = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! {},
        });
        let p1_img = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
        });
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![p0_blank.into(), p1_img.into()],
                "Count" => 2,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat_id);
        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();

        // 0 ページ目が画像なし -> lazy は None を返す
        assert!(try_open_lazy_pdf(&pdf_bytes).is_none());

        // MangaArchive::open 経由では lopdf フォールバックで有効な 1 ページとして開ける
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("blank_first.pdf");
        std::fs::write(&path, &pdf_bytes).unwrap();
        let archive = super::super::MangaArchive::open(&path).unwrap();
        assert_eq!(archive.entries().len(), 1);
    }

    #[test]
    fn test_lazy_pdf_negative_cache_for_non_image_later_page() {
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let img0 = add_jpeg_image_obj(&mut doc, 8, 12, [10, 20, 30]);
        let p0 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
        });
        let p1_blank = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! {},
        });
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![p0.into(), p1_blank.into()],
                "Count" => 2,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat_id);
        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();

        let (first, count) = try_open_lazy_pdf_first_page(&pdf_bytes).unwrap();
        assert_eq!((first.width, first.height, count), (8, 12, 2));

        let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
        assert_eq!(index.entries.len(), 2);
        assert!(index.resolve_page(&pdf_bytes, 1).is_none());
        assert!(matches!(
            index.pages.read().unwrap()[1],
            LazyPageSlot::Missing
        ));
        assert!(index.resolve_page(&pdf_bytes, 1).is_none());
        assert!(matches!(
            index.pages.read().unwrap()[1],
            LazyPageSlot::Missing
        ));
    }

    #[test]
    fn test_lazy_pdf_concurrent_resolve_page() {
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let sub_id = doc.new_object_id();
        let img0 = add_jpeg_image_obj(&mut doc, 8, 8, [10, 10, 10]);
        let img1 = add_jpeg_image_obj(&mut doc, 9, 10, [20, 20, 20]);
        let img3 = add_jpeg_image_obj(&mut doc, 11, 12, [30, 30, 30]);
        let p0 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
        });
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => sub_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img1 } },
        });
        let p2_blank = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => sub_id,
            "Resources" => dictionary! {},
        });
        let p3_inherited = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => sub_id,
        });
        doc.objects.insert(
            sub_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => root_id,
                "Rotate" => 90,
                "Resources" => dictionary! { "XObject" => dictionary! { "ImSub" => img3 } },
                "Kids" => vec![p1.into(), p2_blank.into(), p3_inherited.into()],
                "Count" => 3,
            }),
        );
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![p0.into(), sub_id.into()],
                "Count" => 4,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat_id);
        let mut pdf_bytes = Vec::new();
        doc.save_to(&mut pdf_bytes).unwrap();

        let index = try_open_lazy_pdf(&pdf_bytes).unwrap();
        let barrier = std::sync::Barrier::new(3);
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..3)
                .map(|_| {
                    let idx_ref = &index;
                    let bytes_ref = &pdf_bytes;
                    let bar_ref = &barrier;
                    s.spawn(move || {
                        bar_ref.wait();
                        let r1 = idx_ref.resolve_page(bytes_ref, 1).unwrap();
                        let r2 = idx_ref.resolve_page(bytes_ref, 2);
                        let r3 = idx_ref.resolve_page(bytes_ref, 3).unwrap();
                        assert_eq!((r1.width, r1.height, r1.rotation), (9, 10, 90));
                        assert!(r2.is_none());
                        assert_eq!((r3.width, r3.height, r3.rotation), (11, 12, 90));
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
        });

        let guard = index.pages.read().unwrap();
        assert!(matches!(guard[0], LazyPageSlot::Resolved(_)));
        assert!(matches!(guard[1], LazyPageSlot::Resolved(_)));
        assert!(matches!(guard[2], LazyPageSlot::Missing));
        assert!(matches!(guard[3], LazyPageSlot::Resolved(_)));
    }

    #[test]
    fn test_lazy_pdf_broken_ancestor_resources_and_override_edge_cases() {
        // 1. 親の間接 /Resources が破損していても自前 /Resources の page 0 は成功し、継承する page 1/2 は Missing
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let img0 = add_jpeg_image_obj(&mut doc, 8, 9, [10, 20, 30]);
        let img1 = add_jpeg_image_obj(&mut doc, 10, 11, [40, 50, 60]);
        let broken_res_id = doc.add_object(dictionary! {
            "XObject" => dictionary! { "Im0" => img1 },
        });
        let p0 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img0 } },
        });
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
        });
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
        });
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Resources" => broken_res_id,
                "Kids" => vec![p0.into(), p1.into(), p2.into()],
                "Count" => 3,
            }),
        );
        let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat_id);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        corrupt_object_header_in_pdf(&mut bytes, broken_res_id.0);

        let idx = try_open_lazy_pdf(&bytes).unwrap();
        assert_eq!(idx.resolve_page(&bytes, 0).unwrap().width, 8);
        assert!(idx.resolve_page(&bytes, 1).is_none());
        assert!(idx.resolve_page(&bytes, 2).is_none());
        let guard = idx.pages.read().unwrap();
        assert!(matches!(guard[1], LazyPageSlot::Missing));
        assert!(matches!(guard[2], LazyPageSlot::Missing));

        // 2. 間接 /Count・間接 /Rotate・負の /Rotate(-90 -> 270)・360 上書き(0)・非整数 /Rotate フォールバック、
        //    親の間接 null /Resources（祖父へ継続）、親の空辞書 /Resources（継承停止）
        let mut doc2 = lopdf::Document::with_version("1.5");
        let r2 = doc2.new_object_id();
        let mid_null = doc2.new_object_id();
        let mid_empty = doc2.new_object_id();
        let count_ref = doc2.add_object(lopdf::Object::Integer(4));
        let rot90_ref = doc2.add_object(lopdf::Object::Integer(90));
        let rot_neg90_ref = doc2.add_object(lopdf::Object::Integer(-90));
        let null_res_ref = doc2.add_object(lopdf::Object::Null);
        let empty_res_ref = doc2.add_object(dictionary! {});
        let im_grand = add_jpeg_image_obj(&mut doc2, 12, 14, [1, 2, 3]);

        // p0: 親 mid_null の /Resources が間接 null -> 祖父 r2 の /Resources 継承、子 Rotate=-90(間接) -> 270
        let q0 = doc2.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mid_null,
            "Rotate" => rot_neg90_ref,
        });
        // p1: 子 Rotate=360 -> 0（祖父 Rotate=90 を上書き）
        let q1 = doc2.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mid_null,
            "Rotate" => 360,
        });
        // p2: 子 Rotate が非整数 -> 祖父 Rotate=90（間接）へフォールバック
        let q2 = doc2.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mid_null,
            "Rotate" => lopdf::Object::Name(b"invalid".to_vec()),
        });
        // p3: 親 mid_empty の /Resources が間接空辞書 -> 祖父 /Resources への継承が停止し Missing
        let q3 = doc2.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => mid_empty,
        });
        doc2.objects.insert(
            mid_null,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => r2,
                "Resources" => null_res_ref,
                "Kids" => vec![q0.into(), q1.into(), q2.into()],
                "Count" => 3,
            }),
        );
        doc2.objects.insert(
            mid_empty,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => r2,
                "Resources" => empty_res_ref,
                "Kids" => vec![q3.into()],
                "Count" => 1,
            }),
        );
        doc2.objects.insert(
            r2,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Rotate" => rot90_ref,
                "Resources" => dictionary! { "XObject" => dictionary! { "ImG" => im_grand } },
                "Kids" => vec![mid_null.into(), mid_empty.into()],
                "Count" => count_ref,
            }),
        );
        let cat2 = doc2.add_object(dictionary! { "Type" => "Catalog", "Pages" => r2 });
        doc2.trailer.set("Root", cat2);
        let mut bytes2 = Vec::new();
        doc2.save_to(&mut bytes2).unwrap();

        let idx2 = try_open_lazy_pdf(&bytes2).unwrap();
        assert_eq!(idx2.entries.len(), 4);
        let res0 = idx2.resolve_page(&bytes2, 0).unwrap();
        assert_eq!((res0.width, res0.height, res0.rotation), (12, 14, 270));
        let res1 = idx2.resolve_page(&bytes2, 1).unwrap();
        assert_eq!((res1.width, res1.height, res1.rotation), (12, 14, 0));
        let res2 = idx2.resolve_page(&bytes2, 2).unwrap();
        assert_eq!((res2.width, res2.height, res2.rotation), (12, 14, 90));
        assert!(idx2.resolve_page(&bytes2, 3).is_none());
        assert!(matches!(
            idx2.pages.read().unwrap()[3],
            LazyPageSlot::Missing
        ));
    }

    #[test]
    fn test_lazy_pdf_is_flat_fallback_and_non_root_invalid_nodes() {
        // 1. Root: /Count 3 /Kids [Page0, Pages(Count=2), Pages(Count=0)] -> 0 -> 2 ジャンプで空 Pages に当たり is_flat=false へ切替
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let sub_id = doc.new_object_id();
        // /Kids キー自体がない非ルート /Count 0 ノード
        let empty_no_kids = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Parent" => root_id,
            "Count" => 0,
        });
        let i0 = add_jpeg_image_obj(&mut doc, 10, 10, [10, 0, 0]);
        let i1 = add_jpeg_image_obj(&mut doc, 11, 11, [20, 0, 0]);
        let i2 = add_jpeg_image_obj(&mut doc, 12, 12, [30, 0, 0]);
        let p0 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => i0 } },
        });
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => sub_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => i1 } },
        });
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => sub_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => i2 } },
        });
        doc.objects.insert(
            sub_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => root_id,
                "Kids" => vec![p1.into(), p2.into()],
                "Count" => 2,
            }),
        );
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![p0.into(), sub_id.into(), empty_no_kids.into()],
                "Count" => 3,
            }),
        );
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let idx = try_open_lazy_pdf(&bytes).unwrap();
        assert_eq!(idx.resolve_page(&bytes, 0).unwrap().width, 10);
        assert_eq!(idx.resolve_page(&bytes, 2).unwrap().width, 12);
        assert_eq!(idx.resolve_page(&bytes, 1).unwrap().width, 11);

        // 2. 自己循環: [Root, Page0] -> open 失敗、[Page0, Root] -> page 1 が Missing
        let make_self_cycle = |root_first: bool| -> Vec<u8> {
            let mut d = lopdf::Document::with_version("1.5");
            let r = d.new_object_id();
            let im = add_jpeg_image_obj(&mut d, 6, 6, [1, 2, 3]);
            let pg = d.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => r,
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
            });
            let kids = if root_first {
                vec![r.into(), pg.into()]
            } else {
                vec![pg.into(), r.into()]
            };
            d.objects.insert(
                r,
                lopdf::Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => kids,
                    "Count" => 2,
                }),
            );
            let c = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => r });
            d.trailer.set("Root", c);
            let mut out = Vec::new();
            d.save_to(&mut out).unwrap();
            out
        };
        assert!(try_open_lazy_pdf(&make_self_cycle(true)).is_none());
        let sc2 = make_self_cycle(false);
        let idx_sc2 = try_open_lazy_pdf(&sc2).unwrap();
        assert!(idx_sc2.resolve_page(&sc2, 1).is_none());
        assert!(matches!(
            idx_sc2.pages.read().unwrap()[1],
            LazyPageSlot::Missing
        ));

        // 3. 混合ノードで is_flat 切替後のフォールスルーが壊れた中間子を踏み Missing になること
        let mut bdoc = lopdf::Document::with_version("1.5");
        let broot = bdoc.new_object_id();
        let bsub = bdoc.new_object_id();
        let bi0 = add_jpeg_image_obj(&mut bdoc, 5, 5, [5, 5, 5]);
        let bi2 = add_jpeg_image_obj(&mut bdoc, 7, 7, [7, 7, 7]);
        let bp0 = bdoc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => broot,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => bi0 } },
        });
        let bbroken = bdoc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => broot,
            "Resources" => dictionary! {},
        });
        let bp2 = bdoc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => bsub,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => bi2 } },
        });
        bdoc.objects.insert(
            bsub,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => broot,
                "Kids" => vec![bp2.into()],
                "Count" => 1,
            }),
        );
        bdoc.objects.insert(
            broot,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![bp0.into(), bbroken.into(), bsub.into()],
                "Count" => 3,
            }),
        );
        let bcat = bdoc.add_object(dictionary! { "Type" => "Catalog", "Pages" => broot });
        bdoc.trailer.set("Root", bcat);
        let mut bbytes = Vec::new();
        bdoc.save_to(&mut bbytes).unwrap();
        corrupt_object_header_in_pdf(&mut bbytes, bbroken.0);
        let idx_b = try_open_lazy_pdf(&bbytes).unwrap();
        assert_eq!(idx_b.resolve_page(&bbytes, 0).unwrap().width, 5);
        assert!(idx_b.resolve_page(&bbytes, 2).is_none());
        assert!(matches!(
            idx_b.pages.read().unwrap()[2],
            LazyPageSlot::Missing
        ));

        // 4. 非ルート /Pages の不正 /Count（欠落・負数・上限超過・count > 0 かつ空 kids）と /Kids なし空 /Pages
        let make_bad_child = |child_dict: lopdf::Dictionary| -> Vec<u8> {
            let mut d = lopdf::Document::with_version("1.5");
            let r = d.new_object_id();
            let im = add_jpeg_image_obj(&mut d, 6, 6, [1, 2, 3]);
            let p0 = d.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => r,
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
            });
            let mut cd = child_dict;
            cd.set("Parent", r);
            let bad = d.add_object(lopdf::Object::Dictionary(cd));
            d.objects.insert(
                r,
                lopdf::Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![p0.into(), bad.into()],
                    "Count" => 2,
                }),
            );
            let c = d.add_object(dictionary! { "Type" => "Catalog", "Pages" => r });
            d.trailer.set("Root", c);
            let mut out = Vec::new();
            d.save_to(&mut out).unwrap();
            out
        };
        for bad_dict in [
            dictionary! { "Type" => "Pages", "Kids" => vec![] },
            dictionary! { "Type" => "Pages", "Kids" => vec![], "Count" => -1 },
            dictionary! { "Type" => "Pages", "Kids" => vec![], "Count" => (MAX_LAZY_PDF_PAGES + 1) as i64 },
            dictionary! { "Type" => "Pages", "Kids" => vec![], "Count" => 1 },
        ] {
            let bad_bytes = make_bad_child(bad_dict);
            let idx_bad = try_open_lazy_pdf(&bad_bytes).unwrap();
            assert!(idx_bad.resolve_page(&bad_bytes, 1).is_none());
            assert!(matches!(
                idx_bad.pages.read().unwrap()[1],
                LazyPageSlot::Missing
            ));
        }

        // 5. ルートのみ /Kids なし・/Count 0 は拒否
        let mut empty_root = lopdf::Document::with_version("1.5");
        let er = empty_root.add_object(dictionary! {
            "Type" => "Pages",
            "Count" => 0,
        });
        let ec = empty_root.add_object(dictionary! { "Type" => "Catalog", "Pages" => er });
        empty_root.trailer.set("Root", ec);
        let mut er_bytes = Vec::new();
        empty_root.save_to(&mut er_bytes).unwrap();
        assert!(try_open_lazy_pdf(&er_bytes).is_none());
    }

    #[test]
    fn test_lazy_pdf_pages_tree_depth_boundary() {
        let build_deep = |max_depth: usize| -> Vec<u8> {
            let mut doc = lopdf::Document::with_version("1.5");
            let img = add_jpeg_image_obj(&mut doc, 4, 4, [100, 100, 100]);
            let mut child_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
            });
            // depth 0..=max_depth の合計 (max_depth + 1) 段の /Pages ノードを作成
            for _ in 0..=max_depth {
                let parent_id = doc.new_object_id();
                if let Ok(d) = doc.get_object_mut(child_id).and_then(|o| o.as_dict_mut()) {
                    d.set("Parent", parent_id);
                }
                doc.objects.insert(
                    parent_id,
                    lopdf::Object::Dictionary(dictionary! {
                        "Type" => "Pages",
                        "Kids" => vec![child_id.into()],
                        "Count" => 1,
                    }),
                );
                child_id = parent_id;
            }
            let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => child_id });
            doc.trailer.set("Root", cat);
            let mut out = Vec::new();
            doc.save_to(&mut out).unwrap();
            out
        };

        let ok_bytes = build_deep(MAX_PAGES_TREE_DEPTH);
        let ok_idx = try_open_lazy_pdf(&ok_bytes).unwrap();
        assert_eq!(ok_idx.resolve_page(&ok_bytes, 0).unwrap().width, 4);

        let too_deep_bytes = build_deep(MAX_PAGES_TREE_DEPTH + 1);
        assert!(try_open_lazy_pdf(&too_deep_bytes).is_none());
    }

    #[test]
    fn test_lazy_pdf_objstm_nested_tree_non_image_and_cycle() {
        let jpg0 = make_jpeg_bytes(8, 10, [200, 10, 10]);
        let jpg2 = make_jpeg_bytes(6, 12, [10, 200, 10]);

        let build_objstm_pdf = |objstm_objs: &[(u32, &str)], images: &[(u32, &[u8])]| -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(b"%PDF-1.5\n");
            let mut offsets: Vec<(u32, usize)> = Vec::new();

            for &(img_id, jpg) in images {
                offsets.push((img_id, out.len()));
                let (w, h) = if img_id == 6 { (8, 10) } else { (6, 12) };
                out.extend_from_slice(
                    format!(
                        "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                        jpg.len()
                    )
                    .as_bytes(),
                );
                out.extend_from_slice(jpg);
                out.extend_from_slice(b"\nendstream\nendobj\n");
            }

            let mut header = String::new();
            let mut body = String::new();
            for (num, content) in objstm_objs {
                header.push_str(&format!("{num} {} ", body.len()));
                body.push_str(content);
                body.push('\n');
            }
            let first = header.len();
            let mut stm = header.into_bytes();
            stm.extend_from_slice(body.as_bytes());
            offsets.push((20, out.len()));
            out.extend_from_slice(
                format!(
                    "20 0 obj\n<< /Type /ObjStm /N {} /First {first} /Length {} >>\nstream\n",
                    objstm_objs.len(),
                    stm.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&stm);
            out.extend_from_slice(b"\nendstream\nendobj\n");

            let xref_offset = out.len();
            let mut xref_data = Vec::new();
            let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
                buf.push(ty);
                buf.extend_from_slice(&f1.to_be_bytes());
                buf.push(f2);
            };
            push(&mut xref_data, 0, 0, 255); // 0
            for id in 1..=21u32 {
                if let Some(pos) = objstm_objs.iter().position(|(k, _)| *k == id) {
                    push(&mut xref_data, 2, 20, pos as u8);
                } else if id == 21 {
                    push(&mut xref_data, 1, xref_offset as u32, 0);
                } else if let Some(&(_, off)) = offsets.iter().find(|(k, _)| *k == id) {
                    push(&mut xref_data, 1, off as u32, 0);
                } else {
                    push(&mut xref_data, 0, 0, 0);
                }
            }
            out.extend_from_slice(
                format!(
                    "21 0 obj\n<< /Type /XRef /Size 22 /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
                    xref_data.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&xref_data);
            out.extend_from_slice(b"\nendstream\nendobj\n");
            out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
            out
        };

        // ネスト /Pages + /Rotate・/Resources 継承 + 非画像ページの負キャッシュ
        let nested_bytes = build_objstm_pdf(
            &[
                (1, "<< /Type /Catalog /Pages 2 0 R >>"),
                (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 3 >>"),
                (3, "<< /Type /Pages /Parent 2 0 R /Rotate 90 /Kids [5 0 R 8 0 R] /Count 2 >>"),
                (4, "<< /Type /Pages /Parent 2 0 R /Resources << /XObject << /Im2 7 0 R >> >> /Kids [9 0 R] /Count 1 >>"),
                (5, "<< /Type /Page /Parent 3 0 R /Resources << /XObject << /Im0 6 0 R >> >> >>"),
                (8, "<< /Type /Page /Parent 3 0 R /Resources << >> >>"),
                (9, "<< /Type /Page /Parent 4 0 R >>"),
            ],
            &[(6, &jpg0), (7, &jpg2)],
        );
        let idx = try_open_lazy_pdf(&nested_bytes).unwrap();
        assert_eq!(idx.entries.len(), 3);
        let r0 = idx.resolve_page(&nested_bytes, 0).unwrap();
        assert_eq!((r0.width, r0.height, r0.rotation), (8, 10, 90));
        assert!(idx.resolve_page(&nested_bytes, 1).is_none());
        assert!(matches!(idx.pages.read().unwrap()[1], LazyPageSlot::Missing));
        let r2 = idx.resolve_page(&nested_bytes, 2).unwrap();
        assert_eq!((r2.width, r2.height, r2.rotation), (6, 12, 0));

        // 循環 /Pages（ObjStm）
        let cycle_bytes = build_objstm_pdf(
            &[
                (1, "<< /Type /Catalog /Pages 2 0 R >>"),
                (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
                (3, "<< /Type /Pages /Parent 2 0 R /Kids [2 0 R] /Count 1 >>"),
            ],
            &[],
        );
        assert!(try_open_lazy_pdf(&cycle_bytes).is_none());
    }

    #[test]
    fn test_lazy_pdf_objstm_indirect_length_cycle_and_huge_n_rejected() {
        // 1. ObjStm 自身の内部オブジェクトを参照する /Length 循環でスタックオーバーフローせず None を返す
        let build_objstm_with_header = |n: &str, first: &str, length: &str, body: &[u8]| -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(b"%PDF-1.5\n");
            let objstm_off = out.len();
            out.extend_from_slice(
                format!(
                    "10 0 obj\n<< /Type /ObjStm /N {n} /First {first} /Length {length} >>\nstream\n"
                )
                .as_bytes(),
            );
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendstream\nendobj\n");

            let xref_off = out.len();
            let mut xref_data = Vec::new();
            let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
                buf.push(ty);
                buf.extend_from_slice(&f1.to_be_bytes());
                buf.push(f2);
            };
            push(&mut xref_data, 0, 0, 255); // 0
            push(&mut xref_data, 2, 10, 0); // 1 -> objstm 10
            for _ in 2..10 {
                push(&mut xref_data, 0, 0, 0);
            }
            push(&mut xref_data, 1, objstm_off as u32, 0); // 10
            push(&mut xref_data, 1, xref_off as u32, 0); // 11
            out.extend_from_slice(
                format!(
                    "11 0 obj\n<< /Type /XRef /Size 12 /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
                    xref_data.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&xref_data);
            out.extend_from_slice(b"\nendstream\nendobj\n");
            out.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());
            out
        };

        let cyclic_body = b"1 0 << /Type /Catalog >>";
        let cyclic_pdf =
            build_objstm_with_header("1", "4", "1 0 R", cyclic_body);
        assert!(try_open_lazy_pdf(&cyclic_pdf).is_none());

        // 2. /N が巨大値（capacity overflow / OOM DoS）または first/3 超過でもパニックせず None
        let huge_n = (MAX_OBJSTM_ENTRIES + 1).to_string();
        let huge_pdf = build_objstm_with_header(&huge_n, "10", "5", b"1 0  ");
        assert!(try_open_lazy_pdf(&huge_pdf).is_none());

        let too_many_for_first = build_objstm_with_header("10", "12", "12", b"1 0 2 0 3 0 ");
        assert!(try_open_lazy_pdf(&too_many_for_first).is_none());

        // 3. 空 ObjStm (/N 0 /First 0) はクラッシュせず正常に load_objstm を抜ける（Catalog 欠落のため open は None）
        let empty_objstm_pdf = build_objstm_with_header("0", "0", "0", b"");
        let mut state = LazyPdfReaderState::default();
        let mut reader = LazyPdfReader::from_bytes(&empty_objstm_pdf, &mut state).unwrap();
        assert_eq!(reader.load_objstm(10, 0), Some(()));
    }

    #[test]
    fn test_lazy_pdf_xref_prev_errors_xrefstm_and_free_override() {
        let jpg = make_jpeg_bytes(4, 4, [10, 20, 30]);
        let make_classic_with_trailer = |extra_trailer: &str| -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(b"%PDF-1.5\n");
            let o1 = out.len();
            out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
            let o2 = out.len();
            out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
            let o3 = out.len();
            out.extend_from_slice(
                b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im0 4 0 R >> >> >>\nendobj\n",
            );
            let o4 = out.len();
            out.extend_from_slice(
                format!(
                    "4 0 obj\n<< /Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                    jpg.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&jpg);
            out.extend_from_slice(b"\nendstream\nendobj\n");
            let xref_off = out.len();
            out.extend_from_slice(
                format!(
                    "xref\n0 5\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \n{o4:010} 00000 n \ntrailer\n<< /Size 5 /Root 1 0 R {extra_trailer} >>\nstartxref\n{xref_off}\n%%EOF\n"
                )
                .as_bytes(),
            );
            out
        };

        // /Prev が範囲外・非整数・/XRefStm 存在時はすべて None でフォールバック
        assert!(try_open_lazy_pdf(&make_classic_with_trailer("/Prev 9999999")).is_none());
        assert!(try_open_lazy_pdf(&make_classic_with_trailer("/Prev null")).is_none());
        assert!(try_open_lazy_pdf(&make_classic_with_trailer("/XRefStm 10")).is_none());

        // /Prev チェーンが MAX_XREF_PREV_DEPTH を超える場合も None
        let mut chain = make_classic_with_trailer("");
        let mut prev_off = {
            let s = String::from_utf8_lossy(&chain);
            s.rfind("startxref").and_then(|i| {
                s[i + 9..].split_whitespace().next()?.parse::<usize>().ok()
            }).unwrap()
        };
        for _ in 0..MAX_XREF_PREV_DEPTH {
            let new_xref_off = chain.len();
            chain.extend_from_slice(
                format!(
                    "xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 5 /Root 1 0 R /Prev {prev_off} >>\nstartxref\n{new_xref_off}\n%%EOF\n"
                )
                .as_bytes(),
            );
            prev_off = new_xref_off;
        }
        assert!(try_open_lazy_pdf(&chain).is_none());

        // 増分更新の古典 xref `f` が旧版 `n` を復活させないこと
        let mut inc_classic = make_classic_with_trailer("");
        let base_xref_off = {
            let s = String::from_utf8_lossy(&inc_classic);
            s.rfind("startxref").and_then(|i| {
                s[i + 9..].split_whitespace().next()?.parse::<usize>().ok()
            }).unwrap()
        };
        let new_xref_off = inc_classic.len();
        inc_classic.extend_from_slice(
            format!(
                "xref\n4 1\n0000000000 00001 f \ntrailer\n<< /Size 5 /Root 1 0 R /Prev {base_xref_off} >>\nstartxref\n{new_xref_off}\n%%EOF\n"
            )
            .as_bytes(),
        );
        let mut state_c = LazyPdfReaderState::default();
        let mut reader_c = LazyPdfReader::from_bytes(&inc_classic, &mut state_c).unwrap();
        assert!(reader_c.get_object(4).is_none());
        assert!(matches!(reader_c.state.xref.get(&4), Some(XrefEntry::Free)));

        // XRef ストリーム: /XRefStm 拒否、type 0 による旧版 type 1 の無効化
        let build_xref_stm_pdf = |extra_dict: &str, type4: u8, prev_opt: Option<usize>| -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(b"%PDF-1.5\n");
            let o1 = out.len();
            out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
            let o2 = out.len();
            out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
            let o3 = out.len();
            out.extend_from_slice(
                b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im0 4 0 R >> >> >>\nendobj\n",
            );
            let o4 = out.len();
            out.extend_from_slice(b"4 0 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n");
            let xref1 = out.len();
            let mut data1 = Vec::new();
            let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
                buf.push(ty);
                buf.extend_from_slice(&f1.to_be_bytes());
                buf.push(f2);
            };
            push(&mut data1, 0, 0, 255);
            push(&mut data1, 1, o1 as u32, 0);
            push(&mut data1, 1, o2 as u32, 0);
            push(&mut data1, 1, o3 as u32, 0);
            push(&mut data1, 1, o4 as u32, 0);
            push(&mut data1, 1, xref1 as u32, 0);
            out.extend_from_slice(
                format!(
                    "5 0 obj\n<< /Type /XRef /Size 6 /W [1 4 1] /Root 1 0 R {extra_dict} /Length {} >>\nstream\n",
                    data1.len()
                )
                .as_bytes(),
            );
            out.extend_from_slice(&data1);
            out.extend_from_slice(b"\nendstream\nendobj\n");
            let final_xref = if let Some(_p) = prev_opt {
                let xref2 = out.len();
                let mut data2 = Vec::new();
                push(&mut data2, type4, 0, 1);
                out.extend_from_slice(
                    format!(
                        "6 0 obj\n<< /Type /XRef /Size 7 /Index [4 1] /W [1 4 1] /Root 1 0 R /Prev {xref1} /Length {} >>\nstream\n",
                        data2.len()
                    )
                    .as_bytes(),
                );
                out.extend_from_slice(&data2);
                out.extend_from_slice(b"\nendstream\nendobj\n");
                xref2
            } else {
                xref1
            };
            out.extend_from_slice(format!("startxref\n{final_xref}\n%%EOF\n").as_bytes());
            out
        };

        let xrefstm_reject = build_xref_stm_pdf("/XRefStm 10", 0, None);
        assert!(try_open_lazy_pdf(&xrefstm_reject).is_none());

        let inc_xrefstm = build_xref_stm_pdf("", 0, Some(1));
        let mut state_x = LazyPdfReaderState::default();
        let mut reader_x = LazyPdfReader::from_bytes(&inc_xrefstm, &mut state_x).unwrap();
        assert!(reader_x.get_object(4).is_none());
        assert!(matches!(reader_x.state.xref.get(&4), Some(XrefEntry::Free)));
    }

    #[test]
    fn test_lazy_pdf_first_page_helper_and_xref_overflow_guard() {
        let pdf_bytes = build_sample_pdf(false);
        let (first, count) = try_open_lazy_pdf_first_page(&pdf_bytes).unwrap();
        assert_eq!((first.width, first.height, count), (8, 12, 2));

        // start_num + i が u32::MAX を超える場合はパニックせず None
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n");
        let xref_off = out.len();
        out.extend_from_slice(
            format!(
                "xref\n4294967295 2\n0000000000 65535 f \n0000000000 65535 f \ntrailer\n<< /Size 1 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n"
            )
            .as_bytes(),
        );
        assert!(try_open_lazy_pdf(&out).is_none());
    }

    #[test]
    fn test_lazy_pdf_cross_objstm_length_depth_limit() {
        // 異なる ObjStm を MAX_REF_DEPTH 超跨ぐ間接 /Length 連鎖でも無限再帰せず None を返す
        let chain_len = MAX_REF_DEPTH + 3;
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n");

        let mut objstm_offsets = Vec::with_capacity(chain_len);
        for i in 0..chain_len {
            let objstm_num = 100 + i as u32;
            let contained_num = 1 + i as u32;
            let body = if i + 1 < chain_len {
                let next_ref = contained_num + 1;
                format!("{contained_num} 0 << /Type /Catalog /Ref {next_ref} 0 R >>")
            } else {
                format!("{contained_num} 0 16")
            };
            let first = format!("{contained_num} 0 ").len();
            let length_str = if i + 1 < chain_len {
                format!("{} 0 R", contained_num + 1)
            } else {
                body.len().to_string()
            };
            objstm_offsets.push((objstm_num, out.len()));
            out.extend_from_slice(
                format!(
                    "{objstm_num} 0 obj\n<< /Type /ObjStm /N 1 /First {first} /Length {length_str} >>\nstream\n{body}\nendstream\nendobj\n"
                )
                .as_bytes(),
            );
        }

        let xref_num = 100 + chain_len as u32;
        let size = xref_num + 1;
        let xref_off = out.len();
        let mut xref_data = Vec::new();
        let push = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u8| {
            buf.push(ty);
            buf.extend_from_slice(&f1.to_be_bytes());
            buf.push(f2);
        };
        for obj in 0..size {
            if obj >= 1 && obj <= chain_len as u32 {
                let target_objstm = 100 + (obj - 1);
                push(&mut xref_data, 2, target_objstm, 0);
            } else if let Some(&(_, off)) = objstm_offsets.iter().find(|&&(n, _)| n == obj) {
                push(&mut xref_data, 1, off as u32, 0);
            } else if obj == xref_num {
                push(&mut xref_data, 1, xref_off as u32, 0);
            } else {
                push(&mut xref_data, 0, 0, 0);
            }
        }
        out.extend_from_slice(
            format!(
                "{xref_num} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 1] /Root 1 0 R /Length {} >>\nstream\n",
                xref_data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&xref_data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());

        let mut state = LazyPdfReaderState::default();
        let mut reader = LazyPdfReader::from_bytes(&out, &mut state).unwrap();
        assert!(reader.get_object(1).is_none());
        assert!(state.loading_objstms.is_empty());
    }

    #[test]
    fn test_lazy_pdf_non_root_subtree_is_flat_demotion() {
        // Root(Count=6) -> [p0(w=20), sub(Count=4), p5(w=25)]
        // sub(Count=4)  -> [sa(w=21), inner(Count=2: sb=22, sc=23), sd(w=24), empty(Count=0)]
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();
        let sub_id = doc.new_object_id();
        let inner_id = doc.new_object_id();
        let empty_id = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Parent" => sub_id,
            "Kids" => Vec::<lopdf::Object>::new(),
            "Count" => 0,
        });
        let mk_page = |doc: &mut lopdf::Document, parent: ObjId, w: i64| -> ObjId {
            let img = add_jpeg_image_obj(doc, w as u32, 4, [w as u8, 50, 50]);
            doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => parent,
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img } },
            })
        };
        let p0 = mk_page(&mut doc, root_id, 20);
        let sa = mk_page(&mut doc, sub_id, 21);
        let sb = mk_page(&mut doc, inner_id, 22);
        let sc = mk_page(&mut doc, inner_id, 23);
        let sd = mk_page(&mut doc, sub_id, 24);
        let p5 = mk_page(&mut doc, root_id, 25);
        doc.objects.insert(
            inner_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => sub_id,
                "Kids" => vec![sb.into(), sc.into()],
                "Count" => 2,
            }),
        );
        doc.objects.insert(
            sub_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Parent" => root_id,
                "Kids" => vec![sa.into(), inner_id.into(), sd.into(), empty_id.into()],
                "Count" => 4,
            }),
        );
        doc.objects.insert(
            root_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![p0.into(), sub_id.into(), p5.into()],
                "Count" => 6,
            }),
        );
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root_id });
        doc.trailer.set("Root", cat);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();

        let idx = try_open_lazy_pdf(&bytes).unwrap();
        assert_eq!(idx.resolve_page(&bytes, 0).unwrap().width, 20);
        assert_eq!(idx.resolve_page(&bytes, 1).unwrap().width, 21); // sub.kid_counts[0] = Some(1)
        assert_eq!(idx.resolve_page(&bytes, 5).unwrap().width, 25); // ルート外（p5）
        // sub がまだ is_flat=true の間に index 3 (sub 内 target=2) へ飛ぶと sd(24) が仮キャッシュされる
        assert_eq!(idx.resolve_page(&bytes, 3).unwrap().width, 24);
        // index 2 (sub 内 target=1 = inner) により sub のみ降格し、[2, 5) が無効化される
        assert_eq!(idx.resolve_page(&bytes, 2).unwrap().width, 22);
        {
            let guard = idx.pages.read().unwrap();
            assert!(matches!(guard[0], LazyPageSlot::Resolved(ref p) if p.width == 20));
            assert!(matches!(guard[1], LazyPageSlot::Resolved(ref p) if p.width == 21));
            assert!(matches!(guard[3], LazyPageSlot::Unresolved));
            assert!(matches!(guard[4], LazyPageSlot::Unresolved));
            assert!(matches!(guard[5], LazyPageSlot::Resolved(ref p) if p.width == 25));
        }
        assert_eq!(idx.resolve_page(&bytes, 3).unwrap().width, 23);
        assert_eq!(idx.resolve_page(&bytes, 4).unwrap().width, 24);
    }
}
