//! 非暗号化 PDF 向けのゼロコピー遅延 mmap インデックスパーサ。
//!
//! `lopdf::Document::load_mem_with_options` は `filter_func` 呼び出し前に全画像ストリームを
//! `Vec<u8>` へコピーするため、300MB 級 PDF ではオープン数秒・常駐 RAM 数百 MB を消費する。
//! 本モジュールは `xref` / `XRef` ストリームとページツリー・画像辞書のみを読み、
//! 各画像ストリームは `mmap` 上のバイト範囲 `(start, end)` として遅延参照する。
//! 暗号化 PDF・破損 PDF・未対応フィルタ等では `None` を返し、既存 `lopdf` 経路へフォールバックする。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

use image::{DynamicImage, GenericImageView, ImageFormat};

use super::pdf::{
    decode_embedded_pdf_image_with_limits, PdfExtractedImage, PDF_LOAD_MAX_DECOMPRESSED_SIZE,
};
use super::pdf_common::{
    apply_smask_and_rotation, build_indexed_color_space, decode_raw_pdf_pixels_common,
    decompress_flate_checked, standard_color_space_channels, FlatePredictParms, PdfColorSpace,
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
    pub color_space: PdfColorSpace,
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
                for pair in arr.as_chunks::<2>().0 {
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
    ) -> Option<(PdfDict, (usize, usize))> {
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

    fn parse_color_space(&mut self, dict: &[(Vec<u8>, PdfVal)]) -> Option<PdfColorSpace> {
        let Some(cs_val) = dict_get(dict, b"ColorSpace").cloned() else {
            return Some(PdfColorSpace::Standard(None));
        };
        let resolved = self.resolve_val(cs_val, 0)?;
        match resolved {
            PdfVal::Name(ref name) => Some(PdfColorSpace::Standard(standard_color_space_channels(name))),
            PdfVal::Array(arr) if !arr.is_empty() => {
                let first = self.resolve_val(arr[0].clone(), 0)?;
                let cs_name = first.as_name()?;
                if cs_name.eq_ignore_ascii_case(b"Indexed") || cs_name.eq_ignore_ascii_case(b"I") {
                    if arr.len() < 4 {
                        return Some(PdfColorSpace::Standard(None));
                    }
                    let base = self.resolve_val(arr[1].clone(), 0)?;
                    let base_name = match base {
                        PdfVal::Name(n) => n,
                        PdfVal::Array(ba) if !ba.is_empty() => {
                            self.resolve_val(ba[0].clone(), 0)?.as_name()?.to_vec()
                        }
                        _ => return Some(PdfColorSpace::Standard(None)),
                    };
                    let hival = self.resolve_val(arr[2].clone(), 0)?.as_int()?;
                    if !(0..=255).contains(&hival) {
                        return Some(PdfColorSpace::Standard(None));
                    }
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
                    Some(build_indexed_color_space(
                        &base_name,
                        (hival as usize) + 1,
                        &lookup_bytes,
                    ))
                } else {
                    Some(PdfColorSpace::Standard(standard_color_space_channels(cs_name)))
                }
            }
            _ => Some(PdfColorSpace::Standard(None)),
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
    decode_raw_pdf_pixels_common(
        &meta.color_space,
        meta.bits_per_component,
        meta.decode_inverted,
        decompressed,
        w,
        h,
        entry_name,
    )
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
#[path = "pdf_lazy_tests.rs"]
mod tests;
