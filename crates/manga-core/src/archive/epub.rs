//! EPUB電子書籍ドキュメントバックエンド（OPFマニフェストおよびSpine順序解析）

use std::collections::HashMap;
use std::io::Read;
use zip::ZipArchive;

use super::{
    read_entry_limited, ArchiveImageEntry, normalize_zip_entry_path, percent_decode_path,
};

/// 基準ファイルパス（例: "OEBPS/content.opf"）からの相対パス（例: "../images/001.jpg"）を解決し、ZIP内パスを返す
pub fn resolve_zip_relative_path(base_file_path: &str, relative_href: &str) -> String {
    let clean_href = relative_href
        .split('#')
        .next()
        .unwrap_or(relative_href)
        .split('?')
        .next()
        .unwrap_or(relative_href)
        .trim();
    let decoded_href = percent_decode_path(clean_href).replace('\\', "/");

    let base_norm = base_file_path.replace('\\', "/");
    let mut stack: Vec<&str> = Vec::new();
    if !decoded_href.starts_with('/') {
        if let Some(last_slash) = base_norm.rfind('/') {
            for seg in base_norm[..last_slash].split('/') {
                if !seg.is_empty() && seg != "." {
                    stack.push(seg);
                }
            }
        }
    }

    for seg in decoded_href.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        } else if seg == ".." {
            stack.pop();
        } else {
            stack.push(seg);
        }
    }

    stack.join("/")
}

/// XML実体参照（`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, 数値参照 `&#...;`）をアンエスケープする
pub fn unescape_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];
        if let Some(semi_idx) = after_amp.find(';') {
            let entity = &after_amp[..semi_idx];
            let decoded_char = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded_char {
                out.push(ch);
                rest = &after_amp[semi_idx + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

/// XMLタグ文字列（`<tag ...>` の内部）から指定属性の値を抽出する軽量ヘルパー（クォート内誤マッチ防止・XML実体参照デコード対応）
pub fn extract_xml_attr(tag_content: &str, attr_name: &str) -> Option<String> {
    let bytes = tag_content.as_bytes();
    let name_bytes = attr_name.as_bytes();
    let len = bytes.len();
    let name_len = name_bytes.len();
    if name_len == 0 || len < name_len + 3 {
        return None;
    }

    let mut i = 0;
    while i < len {
        // 他の属性値のクォート文字列内部はスキップして誤マッチを防止
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            while i < len && bytes[i] != q {
                i += 1;
            }
            i += 1;
            continue;
        }

        if i + name_len < len {
            // 属性名の直前は空白文字または先頭でなければならない（"id" が "idref" に誤マッチするのを防止）
            let valid_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
            if valid_boundary && bytes[i..i + name_len].eq_ignore_ascii_case(name_bytes) {
                let mut j = i + name_len;
                while j < len && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < len && bytes[j] == b'=' {
                    j += 1;
                    while j < len && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let quote = bytes[j];
                        let start = j + 1;
                        let mut end = start;
                        while end < len && bytes[end] != quote {
                            end += 1;
                        }
                        if end < len {
                            return Some(unescape_xml_entities(&tag_content[start..end]));
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// ZIP内の特定エントリをサイズ制限付きで UTF-8 文字列として読み込む
pub fn read_zip_text_entry<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    norm_to_actual: &HashMap<String, String>,
    target_path: &str,
    max_bytes: u64,
) -> Option<String> {
    let norm = normalize_zip_entry_path(target_path);
    let actual_name = norm_to_actual.get(&norm)?;
    let mut entry = zip.by_name(actual_name).ok()?;
    let size = entry.size();
    if size > max_bytes {
        return None;
    }
    let buf = read_entry_limited(&mut entry, actual_name, size, max_bytes).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// XHTML / SVG ラッパーファイル内から参照されている画像パス群（`<img src>` / `<image href>` / `<image xlink:href>`）を順番に抽出する
pub fn extract_images_from_xhtml(xhtml_path: &str, xhtml_text: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut reader = quick_xml::Reader::from_str(xhtml_text);
    reader.config_mut().trim_text(true);

    let mut ignore_depth = 0usize;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(e)) => {
                let local = e.local_name();
                let name = local.as_ref();
                if name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("style") {
                    ignore_depth += 1;
                    continue;
                }
                if ignore_depth > 0 {
                    continue;
                }
                extract_image_from_xml_element(&e, xhtml_path, &mut results);
            }
            Ok(quick_xml::events::Event::End(e)) => {
                let local = e.local_name();
                let name = local.as_ref();
                if (name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("style"))
                    && ignore_depth > 0
                {
                    ignore_depth -= 1;
                }
            }
            Ok(quick_xml::events::Event::Empty(e)) => {
                if ignore_depth > 0 {
                    continue;
                }
                extract_image_from_xml_element(&e, xhtml_path, &mut results);
            }
            Ok(quick_xml::events::Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    results
}

fn extract_image_from_xml_element(
    e: &quick_xml::events::BytesStart<'_>,
    xhtml_path: &str,
    results: &mut Vec<String>,
) {
    let local = e.local_name();
    let name = local.as_ref();
    if name.eq_ignore_ascii_case("img") {
        for attr in e.attributes().flatten() {
            if attr.key.local_name().as_ref().eq_ignore_ascii_case("src") {
                if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        results.push(resolve_zip_relative_path(xhtml_path, trimmed));
                    }
                }
                break;
            }
        }
    } else if name.eq_ignore_ascii_case("image") {
        let mut href_val: Option<String> = None;
        let mut xlink_val: Option<String> = None;
        for attr in e.attributes().flatten() {
            let full_key = attr.key.as_ref();
            let local_key = attr.key.local_name();
            if full_key.eq_ignore_ascii_case("xlink:href") {
                if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                    xlink_val = Some(val.trim().to_string());
                }
            } else if local_key.as_ref().eq_ignore_ascii_case("href") && href_val.is_none() {
                if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                    href_val = Some(val.trim().to_string());
                }
            }
        }
        if let Some(chosen) = xlink_val.or(href_val).filter(|s| !s.is_empty()) {
            results.push(resolve_zip_relative_path(xhtml_path, &chosen));
        }
    }
}

/// OPF 解析結果
enum EpubOpfResult {
    /// 全ページの正規化パス一覧
    Full(Vec<String>),
    /// 高速サムネイル抽出用の先頭画像パスと推定ページ数
    Fast { first_image: String, page_count: u32 },
}

/// EPUB の OPF (`container.xml` -> `.opf`) を解析する内部関数
/// `stop_at_first_static == true` の場合は最初の有効静止画が解決できた時点で即座に打ち切る（Early Exit・O(1) XHTML展開）
fn parse_epub_opf_internal<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    stop_at_first_static: bool,
) -> Option<EpubOpfResult> {
    let mut norm_to_actual: HashMap<String, String> = HashMap::new();
    let mut fallback_opf: Option<String> = None;

    for name in zip.file_names().flatten() {
        let name = name.as_ref();
        if super::is_macos_system_entry(name) {
            continue;
        }
        let norm = normalize_zip_entry_path(name);
        if fallback_opf.is_none() && norm.ends_with(".opf") {
            fallback_opf = Some(name.to_string());
        }
        norm_to_actual.insert(norm, name.to_string());
    }

    // 1. META-INF/container.xml から OPF パスを特定（なければ .opf ファイルへフォールバック）
    let opf_path = read_zip_text_entry(zip, &norm_to_actual, "META-INF/container.xml", 256 * 1024)
        .and_then(|container_xml| {
            let mut reader = quick_xml::Reader::from_str(&container_xml);
            loop {
                match reader.read_event() {
                    Ok(quick_xml::events::Event::Start(e))
                    | Ok(quick_xml::events::Event::Empty(e)) => {
                        if e.local_name().as_ref().eq_ignore_ascii_case("rootfile") {
                            for attr in e.attributes().flatten() {
                                if attr
                                    .key
                                    .local_name()
                                    .as_ref()
                                    .eq_ignore_ascii_case("full-path")
                                {
                                    if let Ok(fp) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                                        let resolved = resolve_zip_relative_path("", fp.trim());
                                        if !resolved.is_empty() {
                                            return Some(resolved);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Ok(quick_xml::events::Event::Eof) | Err(_) => break,
                    _ => {}
                }
            }
            None
        })
        .or(fallback_opf)?;

    let opf_text = read_zip_text_entry(
        zip,
        &norm_to_actual,
        &opf_path,
        super::MAX_METADATA_UNCOMPRESSED_SIZE,
    )?;

    #[derive(Clone)]
    struct ManifestItem {
        resolved_href: String,
        media_type: String,
    }

    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut spine_idrefs: Vec<String> = Vec::new();
    let mut cover_item_id: Option<String> = None;
    let mut meta_cover_id: Option<String> = None;

    // 2. OPF 内の <meta>, <item>, <itemref> を quick_xml で1パス走査（名前空間・コメント対応）
    const MAX_EPUB_SPINE_ITEMS: usize = 10_000;
    let mut opf_reader = quick_xml::Reader::from_str(&opf_text);
    loop {
        match opf_reader.read_event() {
            Ok(quick_xml::events::Event::Start(e))
            | Ok(quick_xml::events::Event::Empty(e)) => {
                let local = e.local_name();
                let name = local.as_ref();
                if name.eq_ignore_ascii_case("item") {
                    let mut id_opt = None;
                    let mut href_opt = None;
                    let mut media_type = String::new();
                    let mut is_cover = false;
                    for attr in e.attributes().flatten() {
                        let lk = attr.key.local_name();
                        let k = lk.as_ref();
                        if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                            if k.eq_ignore_ascii_case("id") {
                                id_opt = Some(val.into_owned());
                            } else if k.eq_ignore_ascii_case("href") {
                                href_opt = Some(val.into_owned());
                            } else if k.eq_ignore_ascii_case("media-type") {
                                media_type = val.into_owned();
                            } else if k.eq_ignore_ascii_case("properties")
                                && val
                                    .split_whitespace()
                                    .any(|p| p.eq_ignore_ascii_case("cover-image"))
                            {
                                is_cover = true;
                            }
                        }
                    }
                    if let (Some(id), Some(href)) = (id_opt, href_opt) {
                        if is_cover {
                            cover_item_id = Some(id.clone());
                        }
                        manifest.insert(
                            id,
                            ManifestItem {
                                resolved_href: resolve_zip_relative_path(&opf_path, &href),
                                media_type,
                            },
                        );
                    }
                } else if name.eq_ignore_ascii_case("itemref") {
                    if spine_idrefs.len() < MAX_EPUB_SPINE_ITEMS {
                        for attr in e.attributes().flatten() {
                            if attr
                                .key
                                .local_name()
                                .as_ref()
                                .eq_ignore_ascii_case("idref")
                            {
                                if let Ok(idref) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                                    spine_idrefs.push(idref.into_owned());
                                }
                                break;
                            }
                        }
                    }
                } else if name.eq_ignore_ascii_case("meta") {
                    let mut is_cover_meta = false;
                    let mut content_opt = None;
                    for attr in e.attributes().flatten() {
                        let lk = attr.key.local_name();
                        let k = lk.as_ref();
                        if let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                            if k.eq_ignore_ascii_case("name") && val.eq_ignore_ascii_case("cover") {
                                is_cover_meta = true;
                            } else if k.eq_ignore_ascii_case("content") {
                                content_opt = Some(val.into_owned());
                            }
                        }
                    }
                    if is_cover_meta {
                        if let Some(c) = content_opt {
                            meta_cover_id = Some(c);
                        }
                    }
                }
            }
            Ok(quick_xml::events::Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    let effective_cover_id = cover_item_id.or(meta_cover_id);

    // 重複 idref による再展開 DoS 防止用キャッシュおよび累積展開上限（32MB）
    const MAX_TOTAL_XHTML_BYTES: usize = 32 * 1024 * 1024;
    let mut xhtml_cache: HashMap<String, Vec<String>> = HashMap::new();
    let mut total_xhtml_bytes: usize = 0;

    // マニフェスト項目から正規化画像パス群を解決するクロージャ
    let mut resolve_item_images = |item: &ManifestItem, zip_ref: &mut ZipArchive<R>| -> Vec<String> {
        let norm_href = normalize_zip_entry_path(&item.resolved_href);
        if super::is_valid_image_entry(&norm_href) && norm_to_actual.contains_key(&norm_href) {
            return vec![norm_href];
        }
        if let Some(cached) = xhtml_cache.get(&norm_href) {
            return cached.clone();
        }
        let lower_mt = item.media_type.to_ascii_lowercase();
        let is_wrapper = norm_href.ends_with(".xhtml")
            || norm_href.ends_with(".html")
            || norm_href.ends_with(".htm")
            || norm_href.ends_with(".svg")
            || norm_href.ends_with(".xml")
            || lower_mt.contains("html")
            || lower_mt.contains("svg")
            || lower_mt.contains("xml");
        let resolved = if is_wrapper && total_xhtml_bytes < MAX_TOTAL_XHTML_BYTES {
            if let Some(xhtml_text) =
                read_zip_text_entry(zip_ref, &norm_to_actual, &item.resolved_href, 512 * 1024)
            {
                total_xhtml_bytes = total_xhtml_bytes.saturating_add(xhtml_text.len());
                if total_xhtml_bytes <= MAX_TOTAL_XHTML_BYTES {
                    extract_images_from_xhtml(&item.resolved_href, &xhtml_text)
                        .into_iter()
                        .map(|p| normalize_zip_entry_path(&p))
                        .filter(|norm_img| {
                            super::is_valid_image_entry(norm_img)
                                && norm_to_actual.contains_key(norm_img)
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        xhtml_cache.insert(norm_href, resolved.clone());
        resolved
    };

    // 高速先頭抽出モード: 表紙またはSpine先頭1ページ目のみを展開して即座に終了（2ページ目以降のXHTMLは一切解凍しない）
    if stop_at_first_static {
        let valid_spine_len = spine_idrefs
            .iter()
            .filter(|id| manifest.contains_key(*id))
            .count();

        let cover_img = effective_cover_id
            .as_ref()
            .and_then(|cid| manifest.get(cid))
            .and_then(|c_item| {
                resolve_item_images(c_item, zip)
                    .into_iter()
                    .find(|img| super::is_valid_static_image_entry(img))
            });

        let mut first_spine_img: Option<String> = None;
        for idref in &spine_idrefs {
            if let Some(item) = manifest.get(idref) {
                if let Some(norm_img) = resolve_item_images(item, zip)
                    .into_iter()
                    .find(|img| super::is_valid_static_image_entry(img))
                {
                    first_spine_img = Some(norm_img);
                    break;
                }
            }
        }

        let cover_in_spine = cover_img
            .as_deref()
            .map(|c_path| {
                spine_idrefs.iter().any(|idref| {
                    manifest.get(idref).is_some_and(|item| {
                        resolve_item_images(item, zip)
                            .iter()
                            .any(|img| img == c_path)
                    })
                })
            })
            .unwrap_or(false);

        return match (cover_img, first_spine_img) {
            (Some(c_img), Some(s_img)) => {
                // 表紙が spine 外で、かつ spine 先頭画像とも異なる場合は表紙が先頭に追加されるため+1
                let extra_cover = usize::from(!cover_in_spine && c_img != s_img);
                let first = if !cover_in_spine { c_img } else { s_img };
                let count = (valid_spine_len + extra_cover).max(1) as u32;
                Some(EpubOpfResult::Fast {
                    first_image: first,
                    page_count: count,
                })
            }
            (Some(c_img), None) => Some(EpubOpfResult::Fast {
                first_image: c_img,
                page_count: valid_spine_len.max(1) as u32,
            }),
            (None, Some(s_img)) => Some(EpubOpfResult::Fast {
                first_image: s_img,
                page_count: valid_spine_len.max(1) as u32,
            }),
            (None, None) => None,
        };
    }

    let mut ordered_norm_paths: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    for idref in &spine_idrefs {
        if let Some(item) = manifest.get(idref) {
            for norm_img in resolve_item_images(item, zip) {
                if seen.insert(norm_img.clone()) {
                    ordered_norm_paths.push(norm_img);
                }
            }
        }
    }

    // 表紙が manifest でのみ指定され spine に含まれていなかった場合は先頭(0番目)に追加
    if let Some(cid) = effective_cover_id {
        if let Some(cover_item) = manifest.get(&cid) {
            let cover_imgs = resolve_item_images(cover_item, zip);
            let mut insert_idx = 0usize;
            for c_img in cover_imgs {
                if seen.insert(c_img.clone()) {
                    let pos = insert_idx.min(ordered_norm_paths.len());
                    ordered_norm_paths.insert(pos, c_img);
                    insert_idx += 1;
                }
            }
        }
    }

    if ordered_norm_paths.is_empty() {
        None
    } else {
        Some(EpubOpfResult::Full(ordered_norm_paths))
    }
}

/// EPUB の OPF から論理ページ順の正規化画像パス一覧を取得
pub fn parse_epub_spine_image_paths<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
) -> Option<Vec<String>> {
    match parse_epub_opf_internal(zip, false)? {
        EpubOpfResult::Full(paths) => Some(paths),
        EpubOpfResult::Fast { .. } => None,
    }
}

/// EPUB の OPF (`<manifest>` / `<spine>`) から画像エントリ一覧を論理ページ順に並べ替える
pub fn resolve_epub_ordered_entries<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    raw_entries: &[ArchiveImageEntry],
) -> Option<Vec<ArchiveImageEntry>> {
    let ordered_norms = parse_epub_spine_image_paths(zip)?;
    let mut entry_by_norm: HashMap<String, ArchiveImageEntry> =
        HashMap::with_capacity(raw_entries.len());
    for e in raw_entries {
        entry_by_norm.insert(normalize_zip_entry_path(&e.name), e.clone());
    }

    let mut resolved = Vec::with_capacity(ordered_norms.len());
    for norm in ordered_norms {
        if let Some(entry) = entry_by_norm.get(&norm) {
            resolved.push(entry.clone());
        }
    }

    if resolved.is_empty() {
        None
    } else {
        Some(resolved)
    }
}

/// EPUB の高速サムネイル生成用に、先頭画像エントリ情報と画像総数を O(1) で解決する
pub fn resolve_epub_first_image_fast<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
) -> Option<(String, u32)> {
    let (first_norm, spine_count) = match parse_epub_opf_internal(zip, true)? {
        EpubOpfResult::Fast {
            first_image,
            page_count,
        } => (first_image, page_count),
        EpubOpfResult::Full(_) => return None,
    };

    for name in zip.file_names().flatten() {
        let name = name.as_ref();
        if super::is_valid_static_image_entry(name) && normalize_zip_entry_path(name) == first_norm {
            return Some((name.to_string(), spine_count));
        }
    }
    None
}
