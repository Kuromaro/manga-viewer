//! 漫画ページの見開きスマートレイアウト判定および冒頭ページ（袖・見返し）分類モジュール。

use serde::{Deserialize, Serialize};

/// 表示モード
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    /// 見開き表示（横長画像は自動で1枚全幅表示）
    #[default]
    Spread,
    /// 単ページ表示（すべての画像を1枚ずつ表示）
    Single,
}

/// ページの配置状態
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PageSpread {
    /// 単独表示（表紙、横長画像、あるいはSingleモード）
    Single {
        /// 表示対象のページインデックス（0始まり）
        page_index: usize,
    },
    /// 日本の漫画（右開き見開き）
    /// 右側に前ページ（若い番号）、左側に次ページ
    Spread {
        /// 右側に配置されるページインデックス（0始まり）
        #[serde(skip_serializing_if = "Option::is_none")]
        right_page: Option<usize>,
        /// 左側に配置されるページインデックス（0始まり）
        #[serde(skip_serializing_if = "Option::is_none")]
        left_page: Option<usize>,
    },
}

impl PageSpread {
    /// このスプレッドに含まれる全ページインデックスを返す
    pub fn page_indices(&self) -> Vec<usize> {
        match self {
            PageSpread::Single { page_index } => vec![*page_index],
            PageSpread::Spread { right_page, left_page } => {
                let mut pages = Vec::new();
                if let Some(right) = right_page {
                    pages.push(*right);
                }
                if let Some(left) = left_page {
                    pages.push(*left);
                }
                pages
            }
        }
    }

    /// 指定されたページインデックスがこのスプレッドに含まれているか
    pub fn contains_page(&self, page: usize) -> bool {
        match self {
            PageSpread::Single { page_index } => *page_index == page,
            PageSpread::Spread { right_page, left_page } => {
                *right_page == Some(page) || *left_page == Some(page)
            }
        }
    }
}

/// 画像の寸法とアスペクト比情報
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageDimension {
    /// 画像の幅（ピクセル）
    pub width: u32,
    /// 画像の高さ（ピクセル）
    pub height: u32,
}

impl ImageDimension {
    /// 指定された幅と高さから [`ImageDimension`] を生成する
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// 横長画像（アスペクト比 > 1.15）かどうかを判定
    /// 2ページぶち抜きの見開きスキャン画像などを検出する
    pub fn is_landscape(&self) -> bool {
        if self.height == 0 {
            return false;
        }
        (self.width as f64 / self.height as f64) > 1.15
    }
}

/// [`LayoutEngine::calculate_spreads_full`] の追加オプション
#[derive(Debug, Clone, Copy, Default)]
pub struct SpreadLayoutOptions<'a> {
    /// 見開き基準ページ（手動アンカー指定）
    pub anchor_page: Option<usize>,
    /// 冒頭ページ構成仕様
    pub front_matter: Option<FrontMatterSpec>,
    /// 単独表示を強制する動画ページ番号一覧
    pub video_pages: &'a [usize],
}

/// レイアウト計算エンジン（1ページ目＝表紙の単独表示は固定）
#[derive(Debug, Clone)]
pub struct LayoutEngine {
    /// 2ページ目が本文の場合に左側単独で開始するか（袖・見返し自動判別 / 見開き左右ズレ自動防止）
    pub auto_left_second_page: bool,
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self {
            auto_left_second_page: true,
        }
    }
}

impl LayoutEngine {
    /// デフォルト設定（`auto_left_second_page: true`）で [`LayoutEngine`] を生成する
    pub fn new() -> Self {
        Self {
            auto_left_second_page: true,
        }
    }

    /// 2ページ目単独開始の自動調整オプションを指定して [`LayoutEngine`] を生成する
    pub fn with_options(auto_left_second_page: bool) -> Self {
        Self {
            auto_left_second_page,
        }
    }

    /// ページ一覧と画像寸法から、スプレッド（画面単位）のシーケンスを生成する
    ///
    /// # Examples
    ///
    /// ```
    /// use manga_core::{ImageDimension, LayoutEngine, PageSpread, ViewMode};
    ///
    /// let engine = LayoutEngine::new();
    /// let dims = vec![
    ///     Some(ImageDimension::new(800, 1200)),
    ///     Some(ImageDimension::new(800, 1200)),
    ///     Some(ImageDimension::new(800, 1200)),
    /// ];
    /// let spreads = engine.calculate_spreads(3, &dims, ViewMode::Spread, true);
    /// assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
    /// ```
    pub fn calculate_spreads(
        &self,
        total_pages: usize,
        dimensions: &[Option<ImageDimension>],
        mode: ViewMode,
        is_window_landscape: bool,
    ) -> Vec<PageSpread> {
        self.calculate_spreads_full(
            total_pages,
            dimensions,
            mode,
            is_window_landscape,
            SpreadLayoutOptions::default(),
        )
    }

    /// 指定された基準ページ（anchor_page）が見開きの開始（右ページ）となるよう前後のスプレッドを生成する。
    pub fn calculate_spreads_with_anchor(
        &self,
        total_pages: usize,
        dimensions: &[Option<ImageDimension>],
        mode: ViewMode,
        is_window_landscape: bool,
        anchor_page: Option<usize>,
    ) -> Vec<PageSpread> {
        self.calculate_spreads_full(
            total_pages,
            dimensions,
            mode,
            is_window_landscape,
            SpreadLayoutOptions {
                anchor_page,
                ..SpreadLayoutOptions::default()
            },
        )
    }

    /// 基準ページ、冒頭ページ構成仕様（FrontMatterSpec）、およびWebM動画ページを考慮してスプレッドを生成する
    pub fn calculate_spreads_full(
        &self,
        total_pages: usize,
        dimensions: &[Option<ImageDimension>],
        mode: ViewMode,
        _is_window_landscape: bool,
        options: SpreadLayoutOptions<'_>,
    ) -> Vec<PageSpread> {
        let SpreadLayoutOptions {
            anchor_page,
            front_matter,
            video_pages,
        } = options;
        if total_pages == 0 {
            return Vec::new();
        }

        // 実際の表示が見開きかどうかを決定
        let use_spread = match mode {
            ViewMode::Single => false,
            ViewMode::Spread => true,
        };

        if !use_spread {
            // 単ページモード: すべて1枚ずつ
            return (0..total_pages)
                .map(|page_index| PageSpread::Single { page_index })
                .collect();
        }

        // 横長画像、またはWebM動画ページは常に単独全幅表示（中央）
        let is_force_single = |idx: usize| -> bool {
            video_pages.contains(&idx)
                || dimensions
                    .get(idx)
                    .copied()
                    .flatten()
                    .map(|d| d.is_landscape())
                    .unwrap_or(false)
        };

        // 冒頭レイアウト（FrontMatterSpec）の適用条件:
        // - anchor_page が未指定（手動アンカーが優先）
        // - 総ページ数が2以上
        // - front_matter が解決済み（自動検出またはユーザー手動保存設定: MV-072）
        if anchor_page.is_none() && total_pages >= 2 {
            if let Some(spec) = front_matter {
                let mut spreads = Vec::new();
                let body_start = spec.body_start.min(total_pages - 1).max(1);

                // 0ページ目: 表紙単独
                spreads.push(PageSpread::Single { page_index: 0 });

                if body_start >= 2 {
                    // 1 .. body_start - 2 は単頁として消化（横長帯など）
                    for idx in 1..(body_start - 1) {
                        spreads.push(PageSpread::Single { page_index: idx });
                    }

                    let prev = body_start - 1;
                    if spec.pair_prev_with_body && !is_force_single(prev) && !is_force_single(body_start) {
                        spreads.push(PageSpread::Spread {
                            right_page: Some(prev),
                            left_page: Some(body_start),
                        });
                    } else {
                        spreads.push(PageSpread::Single { page_index: prev });
                        if is_force_single(body_start) || body_start == total_pages - 1 {
                            spreads.push(PageSpread::Single { page_index: body_start });
                        } else {
                            spreads.push(PageSpread::Spread {
                                right_page: None,
                                left_page: Some(body_start),
                            });
                        }
                    }
                } else {
                    // body_start == 1: 2ページ目が本文1（最終ページの場合は中央単独表示）
                    if is_force_single(1) || body_start == total_pages - 1 {
                        spreads.push(PageSpread::Single { page_index: 1 });
                    } else {
                        spreads.push(PageSpread::Spread {
                            right_page: None,
                            left_page: Some(1),
                        });
                    }
                }

                // body_start + 1 以降を通常ペアリング
                let mut idx = body_start + 1;
                while idx < total_pages {
                    if is_force_single(idx) {
                        spreads.push(PageSpread::Single { page_index: idx });
                        idx += 1;
                    } else if idx + 1 < total_pages {
                        if is_force_single(idx + 1) {
                            spreads.push(PageSpread::Single { page_index: idx });
                            idx += 1;
                        } else {
                            spreads.push(PageSpread::Spread {
                                right_page: Some(idx),
                                left_page: Some(idx + 1),
                            });
                            idx += 2;
                        }
                    } else {
                        spreads.push(PageSpread::Single { page_index: idx });
                        idx += 1;
                    }
                }
                return spreads;
            }
        }

        // anchor_page が指定されている場合はそのページを境界とし、
        // 未指定の場合は表紙（0ページ目）単独表示のため 1 を前方ペアリング開始位置とする
        let anchor = match anchor_page {
            Some(a) => a.min(total_pages - 1),
            None => 1.min(total_pages),
        };

        let mut spreads = Vec::new();

        // 1. anchor より前のページ (0 .. anchor) を anchor から逆方向にペアリング
        if anchor > 0 {
            let mut backward_spreads = Vec::new();
            let mut r = anchor;
            while r > 0 {
                let curr = r - 1;
                if is_force_single(curr) {
                    backward_spreads.push(PageSpread::Single { page_index: curr });
                    r -= 1;
                } else if curr >= 1 {
                    let prev = curr - 1;
                    if is_force_single(prev) {
                        backward_spreads.push(PageSpread::Single { page_index: curr });
                        r -= 1;
                    } else {
                        backward_spreads.push(PageSpread::Spread {
                            right_page: Some(prev),
                            left_page: Some(curr),
                        });
                        r -= 2;
                    }
                } else {
                    // 先頭ページ (0) が1枚余った場合は単独表示
                    backward_spreads.push(PageSpread::Single { page_index: 0 });
                    r -= 1;
                }
            }
            backward_spreads.reverse();
            spreads.extend(backward_spreads);
        }

        // 2. anchor 以降のページ (anchor .. total_pages) を順方向にペアリング
        let mut idx = anchor;
        while idx < total_pages {
            if is_force_single(idx) {
                // 横長画像またはWebM動画は1枚で全幅単独表示
                spreads.push(PageSpread::Single { page_index: idx });
                idx += 1;
            } else if idx + 1 < total_pages {
                if is_force_single(idx + 1) {
                    // 次のページが単独必須の場合は、現在のページを単独で表示し、次ページに備える
                    spreads.push(PageSpread::Single { page_index: idx });
                    idx += 1;
                } else {
                    // 2ページ通常ペアリング（右開き: right = idx, left = idx + 1）
                    spreads.push(PageSpread::Spread {
                        right_page: Some(idx),
                        left_page: Some(idx + 1),
                    });
                    idx += 2;
                }
            } else {
                // 最後の余った1ページ（裏表紙）は中央単独表示
                spreads.push(PageSpread::Single { page_index: idx });
                idx += 1;
            }
        }

        spreads
    }

    /// 指定されたページ番号が属するスプレッドのインデックスを探す
    pub fn find_spread_index(spreads: &[PageSpread], page_index: usize) -> Option<usize> {
        spreads.iter().position(|s| s.contains_page(page_index))
    }
}

/// 冒頭ページの構成仕様（本文開始位置と直前ページのペア可否）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontMatterSpec {
    /// 本文1のページインデックス（0始まり、表紙単独表示のため 1 以上）
    pub body_start: usize,
    /// 直前ページ (body_start - 1) を本文1の右隣に見開き配置するか
    pub pair_prev_with_body: bool,
}

/// 冒頭ページ判定の内部クラス（方式C）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FastPageClass {
    Body,
    Endpaper,
    Flap,
    Landscape,
}

/// 方式Cによる冒頭判定の結果と計測・寸法メタデータ
#[derive(Debug, Clone)]
pub struct FrontMatterDetectionResult {
    /// 判定された冒頭ページの構成仕様
    pub spec: FrontMatterSpec,
    /// 判定過程でスキャンされたページの `(ページインデックス, 画像寸法)` 一覧
    pub scanned_dimensions: Vec<(usize, ImageDimension)>,
    /// ページデータ抽出に要した時間（ミリ秒）
    pub extract_ms: f64,
    /// 画像解析・分類に要した時間（ミリ秒）
    pub classify_ms: f64,
}

/// 方式C: 1枚目（index 0）は表紙としてスルーし、2枚目以降で横長画像はヘッダ判定のみで次へ送り、
/// 最初に現れた縦長画像に対してのみ高速袖・見返し判定を実行して `FrontMatterSpec` を確定する。
pub fn classify_front_matter<F>(
    total_pages: usize,
    fetch_page_bytes: F,
) -> Option<FrontMatterDetectionResult>
where
    F: FnMut(usize) -> Option<Vec<u8>>,
{
    classify_front_matter_with_video(total_pages, &[], fetch_page_bytes)
}

/// 動画ページをスキップしつつ、最初に現れた縦長画像で高速袖・見返し判定を実行して `FrontMatterSpec` を確定する。
pub fn classify_front_matter_with_video<F>(
    total_pages: usize,
    video_pages: &[usize],
    mut fetch_page_bytes: F,
) -> Option<FrontMatterDetectionResult>
where
    F: FnMut(usize) -> Option<Vec<u8>>,
{
    if total_pages <= 1 {
        return None;
    }

    let scan_end = total_pages.min(6);
    let mut scanned_dimensions = Vec::new();
    let mut extract_ms_total = 0.0f64;
    let mut classify_ms_total = 0.0f64;

    for idx in 1..scan_end {
        if video_pages.contains(&idx) {
            continue;
        }
        let t_ext = std::time::Instant::now();
        let Some(bytes) = fetch_page_bytes(idx) else {
            // 単一ページの抽出失敗で全体アボートせず次ページまたはフォールバックへ進む
            continue;
        };
        extract_ms_total += t_ext.elapsed().as_secs_f64() * 1000.0;

        // まずヘッダから解像度だけ取得し、横長ならデコードせず次ページへ送る
        if let Some(dim) = crate::get_image_dimension_from_bytes(&bytes) {
            scanned_dimensions.push((idx, dim));
            if dim.is_landscape() {
                continue;
            }
        }

        let t_cls = std::time::Instant::now();
        let (cls, decoded_dim) = classify_vertical_page_fast(&bytes);
        classify_ms_total += t_cls.elapsed().as_secs_f64() * 1000.0;

        if scanned_dimensions.last().map(|(i, _)| *i) != Some(idx) {
            if let Some(dim) = decoded_dim {
                scanned_dimensions.push((idx, dim));
            }
        }

        match cls {
            FastPageClass::Landscape => continue,
            FastPageClass::Body => {
                return Some(FrontMatterDetectionResult {
                    spec: FrontMatterSpec {
                        body_start: idx,
                        pair_prev_with_body: false,
                    },
                    scanned_dimensions,
                    extract_ms: (extract_ms_total * 10.0).round() / 10.0,
                    classify_ms: (classify_ms_total * 10.0).round() / 10.0,
                });
            }
            FastPageClass::Endpaper | FastPageClass::Flap => {
                return Some(FrontMatterDetectionResult {
                    spec: FrontMatterSpec {
                        body_start: (idx + 1).min(total_pages - 1),
                        pair_prev_with_body: idx + 1 < total_pages,
                    },
                    scanned_dimensions,
                    extract_ms: (extract_ms_total * 10.0).round() / 10.0,
                    classify_ms: (classify_ms_total * 10.0).round() / 10.0,
                });
            }
        }
    }

    Some(FrontMatterDetectionResult {
        spec: FrontMatterSpec {
            body_start: 1,
            pair_prev_with_body: false,
        },
        scanned_dimensions,
        extract_ms: (extract_ms_total * 10.0).round() / 10.0,
        classify_ms: (classify_ms_total * 10.0).round() / 10.0,
    })
}

fn decode_fallback(image_bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let Ok(dim_reader) = image::ImageReader::new(std::io::Cursor::new(image_bytes)).with_guessed_format() else {
        return (Vec::new(), 0, 0);
    };
    let Ok((w, h)) = dim_reader.into_dimensions() else {
        return (Vec::new(), 0, 0);
    };
    if crate::archive::MangaArchive::validate_image_dimensions(w, h).is_err() {
        return (Vec::new(), 0, 0);
    }
    let Ok(mut reader) = image::ImageReader::new(std::io::Cursor::new(image_bytes)).with_guessed_format() else {
        return (Vec::new(), 0, 0);
    };
    reader.limits(crate::archive::build_image_decode_limits());
    match reader.decode() {
        Ok(img) => {
            let rgb = img.into_rgb8();
            let (rw, rh) = rgb.dimensions();
            if crate::archive::MangaArchive::validate_image_dimensions(rw, rh).is_err() {
                return (Vec::new(), 0, 0);
            }
            (rgb.into_raw(), rw, rh)
        }
        Err(_) => (Vec::new(), 0, 0),
    }
}

/// 縦長ページ画像に対する高速袖・見返し判定（見返し2パス目早期break・袖8%/15%打ち切り）
fn classify_vertical_page_fast(image_bytes: &[u8]) -> (FastPageClass, Option<ImageDimension>) {
    let (rgb_pixels, width, height) = if image_bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let cursor = std::io::Cursor::new(image_bytes);
        let mut decoder = zune_jpeg::JpegDecoder::new(cursor);
        let header_ok = decoder.decode_headers().is_ok()
            && decoder
                .dimensions()
                .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
                .map(|(w32, h32)| {
                    crate::archive::MangaArchive::validate_image_dimensions(w32, h32).is_ok()
                })
                .unwrap_or(false);
        if header_ok {
            if let Ok(pixels) = decoder.decode() {
                if let Some((w32, h32)) = decoder
                    .dimensions()
                    .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
                {
                    let rgb_len = (w32 as u64).saturating_mul(h32 as u64).saturating_mul(3);
                    let gray_len = (w32 as u64).saturating_mul(h32 as u64);
                    if (pixels.len() as u64) == rgb_len {
                        (pixels, w32, h32)
                    } else if (pixels.len() as u64) == gray_len {
                        let mut rgb = Vec::with_capacity(rgb_len as usize);
                        for g in pixels {
                            rgb.extend_from_slice(&[g, g, g]);
                        }
                        (rgb, w32, h32)
                    } else {
                        decode_fallback(image_bytes)
                    }
                } else {
                    decode_fallback(image_bytes)
                }
            } else {
                decode_fallback(image_bytes)
            }
        } else {
            (Vec::new(), 0, 0)
        }
    } else {
        decode_fallback(image_bytes)
    };

    let expected_rgb_len = (width as u64).saturating_mul(height as u64).saturating_mul(3);
    if width == 0 || height == 0 || (rgb_pixels.len() as u64) < expected_rgb_len {
        return (FastPageClass::Body, None);
    }

    let dim_val = ImageDimension::new(width, height);
    let dim = Some(dim_val);
    if dim_val.is_landscape() {
        return (FastPageClass::Landscape, dim);
    }

    // 1. 見返し判定（外周5%を除外した内側90%領域・2パス目早期break）
    let step = (width.max(height) / 80).max(1) as usize;
    let margin_x = (width as usize) / 20;
    let margin_y = (height as usize) / 20;
    let end_x = (width as usize)
        .saturating_sub(margin_x)
        .max(margin_x + 1)
        .min(width as usize);
    let end_y = (height as usize)
        .saturating_sub(margin_y)
        .max(margin_y + 1)
        .min(height as usize);
    let stride = (width * 3) as usize;

    let mut total_sampled = 0u64;
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;

    for y in (margin_y..end_y).step_by(step) {
        let row_offset = y * stride;
        for x in (margin_x..end_x).step_by(step) {
            total_sampled += 1;
            let px_offset = row_offset + x * 3;
            sum_r += rgb_pixels[px_offset] as u64;
            sum_g += rgb_pixels[px_offset + 1] as u64;
            sum_b += rgb_pixels[px_offset + 2] as u64;
        }
    }

    if total_sampled == 0 {
        return (FastPageClass::Body, dim);
    }

    let mean_r = (sum_r / total_sampled) as u8;
    let mean_g = (sum_g / total_sampled) as u8;
    let mean_b = (sum_b / total_sampled) as u8;

    let mut non_uniform_count = 0u64;
    let mut outlier_count = 0u64;
    let total_f = total_sampled as f32;
    let mut is_endpaper = true;

    'endpaper_loop: for y in (margin_y..end_y).step_by(step) {
        let row_offset = y * stride;
        for x in (margin_x..end_x).step_by(step) {
            let px_offset = row_offset + x * 3;
            let max_diff = rgb_pixels[px_offset]
                .abs_diff(mean_r)
                .max(rgb_pixels[px_offset + 1].abs_diff(mean_g))
                .max(rgb_pixels[px_offset + 2].abs_diff(mean_b));

            if max_diff > 20 {
                non_uniform_count += 1;
                if (total_sampled - non_uniform_count) as f32 / total_f < 0.98 {
                    is_endpaper = false;
                    break 'endpaper_loop;
                }
            }
            if max_diff >= 40 {
                outlier_count += 1;
                if outlier_count as f32 / total_f >= 0.003 {
                    is_endpaper = false;
                    break 'endpaper_loop;
                }
            }
        }
    }

    if is_endpaper {
        return (FastPageClass::Endpaper, dim);
    }

    // 2. 袖判定（8%/15%条件による走査打ち切り）
    let y_step = (height / 100).max(1) as usize;
    let x_step = (width / 200).max(1) as usize;
    let total_y_samples = (0..height as usize).step_by(y_step).count();
    let max_allowed_non_margin = (total_y_samples as f32 * 0.02).floor() as usize;

    let is_margin_col = |x: usize| -> bool {
        let mut non_margin_count = 0usize;
        for y in (0..height as usize).step_by(y_step) {
            let px_offset = y * stride + x * 3;
            let r = rgb_pixels[px_offset] as u32;
            let g = rgb_pixels[px_offset + 1] as u32;
            let b = rgb_pixels[px_offset + 2] as u32;

            let luminance = ((r * 77 + g * 150 + b * 29) >> 8) as u8;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let chroma = (max_c - min_c) as u8;

            let is_offwhite = luminance >= 210 && chroma <= 20;
            let is_black = luminance <= 35;

            if !(is_offwhite || is_black) {
                non_margin_count += 1;
                if non_margin_count > max_allowed_non_margin {
                    return false;
                }
            }
        }
        true
    };

    let width_f = width as f32;
    let mut left_margin_cols = 0usize;
    for x in (0..width as usize).step_by(x_step) {
        if is_margin_col(x) {
            left_margin_cols += 1;
            if (left_margin_cols * x_step) as f32 / width_f >= 0.15 {
                break;
            }
        } else {
            break;
        }
    }
    let left_ratio = (left_margin_cols * x_step) as f32 / width_f;

    if left_ratio > 0.08 && left_ratio < 0.15 {
        return (FastPageClass::Body, dim);
    }

    let mut right_margin_cols = 0usize;
    if left_ratio >= 0.15 {
        for x in (0..width as usize).rev().step_by(x_step) {
            if is_margin_col(x) {
                right_margin_cols += 1;
                if (right_margin_cols * x_step) as f32 / width_f > 0.08 {
                    return (FastPageClass::Body, dim);
                }
            } else {
                return (FastPageClass::Flap, dim);
            }
        }
        (FastPageClass::Flap, dim)
    } else {
        for x in (0..width as usize).rev().step_by(x_step) {
            if is_margin_col(x) {
                right_margin_cols += 1;
                if (right_margin_cols * x_step) as f32 / width_f >= 0.15 {
                    return (FastPageClass::Flap, dim);
                }
            } else {
                return (FastPageClass::Body, dim);
            }
        }
        (FastPageClass::Body, dim)
    }
}

/// 見開き右ページが左ページに比べて極端に細い場合に右寄せ白地埋めを行う比率しきい値
pub const NARROW_RIGHT_PAGE_RATIO_THRESHOLD: f32 = 0.85;

/// 見開き構成時の表示先頭ページからシークバー上の到達ページ番号（`0..total_pages`）を返す
pub fn get_scrubber_page_index(spread: &PageSpread) -> usize {
    match spread {
        PageSpread::Single { page_index } => *page_index,
        PageSpread::Spread {
            right_page,
            left_page,
        } => {
            if *right_page == Some(0) || *left_page == Some(0) {
                return 0;
            }
            match (*right_page, *left_page) {
                (Some(r), Some(l)) => r.max(l),
                (Some(r), None) => r,
                (None, Some(l)) => l,
                (None, None) => 0,
            }
        }
    }
}

/// シークバーで指定されたページ番号に対応するスプレッド配列内のインデックスを解決する
pub fn resolve_target_spread_from_scrubber(target_page: usize, spreads: &[PageSpread]) -> usize {
    if spreads.is_empty() {
        return 0;
    }
    if let Some(idx) = LayoutEngine::find_spread_index(spreads, target_page) {
        return idx;
    }
    spreads.len() - 1
}

/// 右ページが左ページ幅の 85% 以下の細幅である場合、左ページ基準の縦横比（`width / height`）を返す
pub fn compute_narrow_right_page_ratio(
    right: ImageDimension,
    left: ImageDimension,
) -> Option<f32> {
    if right.width == 0 || right.height == 0 || left.width == 0 || left.height == 0 {
        return None;
    }
    let left_aspect = left.width as f32 / left.height as f32;
    let right_aspect = right.width as f32 / right.height as f32;
    if right_aspect <= left_aspect * NARROW_RIGHT_PAGE_RATIO_THRESHOLD {
        Some(left_aspect)
    } else {
        None
    }
}










#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_page_mode() {
        let engine = LayoutEngine::default();
        let spreads = engine.calculate_spreads(5, &[], ViewMode::Single, true);

        assert_eq!(spreads.len(), 5);
        for (i, spread) in spreads.iter().enumerate() {
            assert_eq!(*spread, PageSpread::Single { page_index: i });
        }
    }

    #[test]
    fn test_spread_mode_with_cover() {
        let engine = LayoutEngine::new();
        // 5ページの書籍、すべて縦長（横長ではない）
        let dims = vec![Some(ImageDimension::new(800, 1200)); 5];
        let spreads = engine.calculate_spreads(5, &dims, ViewMode::Spread, true);

        // 表紙(0) -> [1, 2] -> [3, 4] 計3スプレッド
        assert_eq!(spreads.len(), 3);
        assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
        assert_eq!(
            spreads[1],
            PageSpread::Spread {
                right_page: Some(1),
                left_page: Some(2)
            }
        );
        assert_eq!(
            spreads[2],
            PageSpread::Spread {
                right_page: Some(3),
                left_page: Some(4)
            }
        );
    }

    #[test]
    fn test_spread_mode_landscape_detection() {
        let engine = LayoutEngine::new();
        // 0: 表紙(縦)
        // 1: 縦
        // 2: 見開きぶち抜き(横長: 1600x1200 => ratio 1.33 > 1.15)
        // 3: 縦
        // 4: 縦
        let dims = vec![
            Some(ImageDimension::new(800, 1200)),
            Some(ImageDimension::new(800, 1200)),
            Some(ImageDimension::new(1600, 1200)),
            Some(ImageDimension::new(800, 1200)),
            Some(ImageDimension::new(800, 1200)),
        ];

        let spreads = engine.calculate_spreads(5, &dims, ViewMode::Spread, true);

        // 0: 表紙単独 (0)
        // 1: 1ページ目は次が横長なので単独表示 (1)
        // 2: 2ページ目は横長なので単独全幅表示 (2)
        // 3: 3ページ目と4ページ目が見開き (right: 3, left: 4)
        assert_eq!(spreads.len(), 4);
        assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
        assert_eq!(spreads[1], PageSpread::Single { page_index: 1 });
        assert_eq!(spreads[2], PageSpread::Single { page_index: 2 });
        assert_eq!(
            spreads[3],
            PageSpread::Spread {
                right_page: Some(3),
                left_page: Some(4)
            }
        );
    }

    #[test]
    fn test_find_spread_index() {
        let engine = LayoutEngine::new();
        let dims = vec![Some(ImageDimension::new(800, 1200)); 4];
        let spreads = engine.calculate_spreads(4, &dims, ViewMode::Spread, true);
        // spreads:
        // [0] -> Single(0) (表紙)
        // [1] -> Spread(right: 1, left: 2)
        // [2] -> Single(3) (裏表紙・余った最後の1ページ)

        assert_eq!(LayoutEngine::find_spread_index(&spreads, 0), Some(0));
        assert_eq!(LayoutEngine::find_spread_index(&spreads, 1), Some(1));
        assert_eq!(LayoutEngine::find_spread_index(&spreads, 2), Some(1));
        assert_eq!(LayoutEngine::find_spread_index(&spreads, 3), Some(2));
        assert_eq!(LayoutEngine::find_spread_index(&spreads, 99), None);
    }

    #[test]
    fn test_spread_mode_odd_last_page_becomes_single() {
        let engine = LayoutEngine::new();
        // 4ページ: 0(表紙) -> [1, 2](見開き) -> 3(裏表紙/余り)
        let dims = vec![Some(ImageDimension::new(800, 1200)); 4];
        let spreads = engine.calculate_spreads(4, &dims, ViewMode::Spread, true);

        assert_eq!(spreads.len(), 3);
        assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
        assert_eq!(
            spreads[1],
            PageSpread::Spread {
                right_page: Some(1),
                left_page: Some(2)
            }
        );
        assert_eq!(spreads[2], PageSpread::Single { page_index: 3 });
    }

    #[test]
    fn test_calculate_spreads_with_anchor_step_one_page() {
        // 途中に横長画像があっても anchor_page を指定すれば確実にそのページを右ページとする見開きが構成されることを検証
        let engine = LayoutEngine::new();
        let portrait = Some(ImageDimension::new(800, 1200));
        let landscape = Some(ImageDimension::new(1600, 1200));

        // 0:縦, 1:横長, 2:縦, 3:縦, 4:縦, 5:縦
        let dims = vec![portrait, landscape, portrait, portrait, portrait, portrait];

        // 通常時 (anchor = None): [0], [1(横)], [2, 3], [4, 5]
        let normal = engine.calculate_spreads_with_anchor(6, &dims, ViewMode::Spread, true, None);
        assert_eq!(
            normal,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
                PageSpread::Spread {
                    right_page: Some(2),
                    left_page: Some(3)
                },
                PageSpread::Spread {
                    right_page: Some(4),
                    left_page: Some(5)
                },
            ]
        );

        // [2, 3] 表示中に「1ページ進む」を実行 -> anchor = Some(3)
        // 期待結果: [0], [1(横)], [2(単独)], [3, 4], [5(単独)]
        let stepped =
            engine.calculate_spreads_with_anchor(6, &dims, ViewMode::Spread, true, Some(3));
        assert_eq!(
            stepped,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
                PageSpread::Single { page_index: 2 },
                PageSpread::Spread {
                    right_page: Some(3),
                    left_page: Some(4)
                },
                PageSpread::Single { page_index: 5 },
            ]
        );
        assert_eq!(LayoutEngine::find_spread_index(&stepped, 3), Some(3));
    }

    fn portrait_dims(count: usize) -> Vec<Option<ImageDimension>> {
        vec![Some(ImageDimension::new(800, 1200)); count]
    }

    #[test]
    fn test_auto_left_second_page_body_starts_left_solo() {
        let engine = LayoutEngine::with_options(true);
        let portrait = portrait_dims(6);
        let spreads = engine.calculate_spreads_full(
            6,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 1,
                    pair_prev_with_body: false,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Spread {
                    right_page: None,
                    left_page: Some(1),
                },
                PageSpread::Spread {
                    right_page: Some(2),
                    left_page: Some(3),
                },
                PageSpread::Spread {
                    right_page: Some(4),
                    left_page: Some(5),
                },
            ]
        );
    }

    #[test]
    fn test_auto_left_second_page_flap_pairs_with_body() {
        let engine = LayoutEngine::with_options(true);
        let portrait = portrait_dims(6);
        let spreads = engine.calculate_spreads_full(
            6,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 2,
                    pair_prev_with_body: true,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Spread {
                    right_page: Some(1),
                    left_page: Some(2),
                },
                PageSpread::Spread {
                    right_page: Some(3),
                    left_page: Some(4),
                },
                PageSpread::Single { page_index: 5 },
            ]
        );
    }

    #[test]
    fn test_auto_left_second_page_skips_obi_then_pairs_flap() {
        let engine = LayoutEngine::with_options(true);
        let portrait = portrait_dims(6);
        let spreads = engine.calculate_spreads_full(
            6,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 3,
                    pair_prev_with_body: true,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
        assert_eq!(spreads[1], PageSpread::Single { page_index: 1 });
        assert_eq!(
            spreads[2],
            PageSpread::Spread {
                right_page: Some(2),
                left_page: Some(3),
            }
        );
    }

    #[test]
    fn test_auto_left_second_page_disabled_respects_explicit_spec() {
        // auto_left_second_page = false 時: front_matter が None なら通常見開き、明示 Some(spec) は適用される（MV-072）
        let engine_disabled = LayoutEngine::with_options(false);
        let portrait = portrait_dims(6);
        let spreads_auto = engine_disabled.calculate_spreads_full(
            6,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions::default(),
        );
        assert_eq!(
            spreads_auto[1],
            PageSpread::Spread {
                right_page: Some(1),
                left_page: Some(2),
            }
        );

        let spreads_explicit = engine_disabled.calculate_spreads_full(
            6,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 1,
                    pair_prev_with_body: false,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads_explicit[1],
            PageSpread::Spread {
                right_page: None,
                left_page: Some(1),
            }
        );
    }

    #[test]
    fn test_auto_left_second_page_landscape_second_is_solo() {
        let engine = LayoutEngine::with_options(true);
        let mut dims = portrait_dims(6);
        dims[1] = Some(ImageDimension::new(1600, 1200));
        let spreads = engine.calculate_spreads_full(
            6,
            &dims,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 1,
                    pair_prev_with_body: false,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(spreads[0], PageSpread::Single { page_index: 0 });
        assert_eq!(spreads[1], PageSpread::Single { page_index: 1 });
        assert_eq!(
            spreads[2],
            PageSpread::Spread {
                right_page: Some(2),
                left_page: Some(3),
            }
        );
    }

    #[test]
    fn test_auto_left_second_page_video_pages_are_solo() {
        let engine = LayoutEngine::with_options(true);
        let portrait = portrait_dims(6);
        let spreads = engine.calculate_spreads_full(
            6,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 1,
                    pair_prev_with_body: false,
                }),
                video_pages: &[1, 3],
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
                PageSpread::Single { page_index: 2 },
                PageSpread::Single { page_index: 3 },
                PageSpread::Spread {
                    right_page: Some(4),
                    left_page: Some(5),
                },
            ]
        );
    }

    #[test]
    fn test_auto_left_second_page_manual_anchor_takes_precedence() {
        let engine = LayoutEngine::with_options(true);
        let portrait = portrait_dims(6);
        let spreads = engine.calculate_spreads_full(
            6,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                anchor_page: Some(2),
                front_matter: Some(FrontMatterSpec {
                    body_start: 1,
                    pair_prev_with_body: false,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads,
            vec![
                PageSpread::Spread {
                    right_page: Some(0),
                    left_page: Some(1),
                },
                PageSpread::Spread {
                    right_page: Some(2),
                    left_page: Some(3),
                },
                PageSpread::Spread {
                    right_page: Some(4),
                    left_page: Some(5),
                },
            ]
        );
    }

    #[test]
    fn test_auto_left_second_page_two_page_book() {
        let engine = LayoutEngine::with_options(true);
        let portrait = portrait_dims(2);
        let spreads = engine.calculate_spreads_full(
            2,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 1,
                    pair_prev_with_body: false,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
            ]
        );
    }

    #[test]
    fn test_last_page_after_front_matter_becomes_single() {
        let engine = LayoutEngine::with_options(true);
        let portrait = portrait_dims(5);

        // ケース B: 動画ページ連続後に最終ページが body_start になる場合
        let spreads_video = engine.calculate_spreads_full(
            5,
            &portrait,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 4,
                    pair_prev_with_body: false,
                }),
                video_pages: &[1, 2, 3],
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads_video,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
                PageSpread::Single { page_index: 2 },
                PageSpread::Single { page_index: 3 },
                PageSpread::Single { page_index: 4 },
            ]
        );

        // ケース C: pair_prev_with_body = true でも直前ページが横長または動画の場合
        let mut dims_3p = portrait_dims(3);
        dims_3p[1] = Some(ImageDimension::new(1600, 1200));
        let spreads_landscape_prev = engine.calculate_spreads_full(
            3,
            &dims_3p,
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 2,
                    pair_prev_with_body: true,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads_landscape_prev,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
                PageSpread::Single { page_index: 2 },
            ]
        );

        // ケース D: body_start が最終ページ番号以上にクランプされる場合
        let spreads_clamped = engine.calculate_spreads_full(
            4,
            &portrait_dims(4),
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 5,
                    pair_prev_with_body: false,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads_clamped,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Single { page_index: 1 },
                PageSpread::Single { page_index: 2 },
                PageSpread::Single { page_index: 3 },
            ]
        );

        // 中間ページの左単独開始は従来どおり維持されること
        let spreads_mid = engine.calculate_spreads_full(
            3,
            &portrait_dims(3),
            ViewMode::Spread,
            true,
            SpreadLayoutOptions {
                front_matter: Some(FrontMatterSpec {
                    body_start: 1,
                    pair_prev_with_body: false,
                }),
                ..SpreadLayoutOptions::default()
            },
        );
        assert_eq!(
            spreads_mid,
            vec![
                PageSpread::Single { page_index: 0 },
                PageSpread::Spread {
                    right_page: None,
                    left_page: Some(1),
                },
                PageSpread::Single { page_index: 2 },
            ]
        );
    }

    #[test]
    fn test_view_mode_serde() {
        let mode_spread: ViewMode = serde_json::from_str(r#""Spread""#).unwrap();
        assert_eq!(mode_spread, ViewMode::Spread);

        let mode_single: ViewMode = serde_json::from_str(r#""Single""#).unwrap();
        assert_eq!(mode_single, ViewMode::Single);

        assert!(serde_json::from_str::<ViewMode>(r#""Auto""#).is_err());
    }

    /// テスト用の非圧縮 24-bit BMP 画像バイナリ（Top-Down）を生成するヘルパー
    fn create_test_bmp(
        width: u32,
        height: u32,
        mut pixel_fn: impl FnMut(u32, u32) -> [u8; 3],
    ) -> Vec<u8> {
        let row_bytes = (width * 3) as usize;
        let row_padded = (row_bytes + 3) & !3;
        let image_size = (row_padded * height as usize) as u32;
        let file_size = 54 + image_size;

        let mut buf = Vec::with_capacity(file_size as usize);
        // BITMAPFILEHEADER (14 bytes)
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&file_size.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&54u32.to_le_bytes());

        // BITMAPINFOHEADER (40 bytes)
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&(width as i32).to_le_bytes());
        buf.extend_from_slice(&(-(height as i32)).to_le_bytes()); // Top-Down
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&24u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&image_size.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());

        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = pixel_fn(x, y);
                buf.push(b);
                buf.push(g);
                buf.push(r);
            }
            buf.resize(buf.len() + (row_padded - row_bytes), 0);
        }
        buf
    }

    #[test]
    fn test_classify_vertical_page_landscape_is_landscape() {
        let landscape_white = create_test_bmp(200, 100, |_, _| [255, 255, 255]);
        assert_eq!(
            classify_vertical_page_fast(&landscape_white).0,
            FastPageClass::Landscape
        );

        let landscape_flap_like = create_test_bmp(200, 100, |x, y| {
            if x < 50 {
                [255, 255, 255]
            } else {
                [((x + y) % 200) as u8, 100, 50]
            }
        });
        assert_eq!(
            classify_vertical_page_fast(&landscape_flap_like).0,
            FastPageClass::Landscape
        );
    }

    #[test]
    fn test_classify_vertical_page_endpaper_all_solid_colors() {
        let white_endpaper = create_test_bmp(120, 180, |_, _| [250, 250, 250]);
        assert_eq!(
            classify_vertical_page_fast(&white_endpaper).0,
            FastPageClass::Endpaper
        );

        let black_endpaper = create_test_bmp(120, 180, |_, _| [10, 10, 10]);
        assert_eq!(
            classify_vertical_page_fast(&black_endpaper).0,
            FastPageClass::Endpaper
        );

        let yellow_endpaper = create_test_bmp(120, 180, |x, y| {
            let noise = ((x + y) % 5) as u8;
            [240 + noise, 210 + noise, 30 + noise]
        });
        assert_eq!(
            classify_vertical_page_fast(&yellow_endpaper).0,
            FastPageClass::Endpaper
        );

        let bordered_color_endpaper = create_test_bmp(200, 300, |x, y| {
            if !(4..196).contains(&x) || !(6..294).contains(&y) {
                [255, 255, 255]
            } else {
                [180, 50, 60]
            }
        });
        assert_eq!(
            classify_vertical_page_fast(&bordered_color_endpaper).0,
            FastPageClass::Endpaper
        );
    }

    #[test]
    fn test_classify_vertical_page_flap_and_body() {
        let left_flap = create_test_bmp(200, 300, |x, y| {
            if x < 50 {
                [255, 255, 255]
            } else if (x + y) % 7 == 0 {
                [20, 20, 20]
            } else {
                [200, 120, 80]
            }
        });
        assert_eq!(
            classify_vertical_page_fast(&left_flap).0,
            FastPageClass::Flap
        );

        let right_flap = create_test_bmp(200, 300, |x, y| {
            if x >= 150 {
                [0, 0, 0]
            } else if (x + y) % 7 == 0 {
                [20, 20, 20]
            } else {
                [80, 140, 210]
            }
        });
        assert_eq!(
            classify_vertical_page_fast(&right_flap).0,
            FastPageClass::Flap
        );

        let body_title_page = create_test_bmp(200, 300, |x, y| {
            let is_center_text = (60..140).contains(&x) && (120..160).contains(&y);
            let is_frame_line = (y == 30 || y == 270) && (10..190).contains(&x);
            if is_center_text || is_frame_line {
                [15, 15, 15]
            } else {
                [250, 250, 250]
            }
        });
        assert_eq!(
            classify_vertical_page_fast(&body_title_page).0,
            FastPageClass::Body
        );
    }

    #[test]
    fn test_classify_front_matter_skips_landscape_obi() {
        let cover = create_test_bmp(200, 300, |_, _| [100, 120, 200]);
        let landscape_obi = create_test_bmp(300, 100, |_, _| [220, 60, 60]);
        let left_flap = create_test_bmp(200, 300, |x, y| {
            if x < 50 {
                [255, 255, 255]
            } else if (x + y) % 7 == 0 {
                [20, 20, 20]
            } else {
                [200, 120, 80]
            }
        });
        let body = create_test_bmp(200, 300, |x, y| {
            if (60..140).contains(&x) && (120..160).contains(&y) {
                [15, 15, 15]
            } else {
                [250, 250, 250]
            }
        });
        let pages = [cover, landscape_obi, left_flap, body];
        let res = classify_front_matter(pages.len(), |idx| pages.get(idx).cloned()).unwrap();
        assert_eq!(
            res.spec,
            FrontMatterSpec {
                body_start: 3,
                pair_prev_with_body: true,
            }
        );
    }

    #[test]
    fn test_scrubber_and_narrow_right_ratio() {
        let spreads = vec![
            PageSpread::Single { page_index: 0 },
            PageSpread::Spread {
                right_page: Some(1),
                left_page: Some(2),
            },
        ];
        assert_eq!(get_scrubber_page_index(&spreads[0]), 0);
        assert_eq!(get_scrubber_page_index(&spreads[1]), 2);
        assert_eq!(resolve_target_spread_from_scrubber(2, &spreads), 1);

        let left = ImageDimension::new(1000, 1400);
        let narrow_right = ImageDimension::new(500, 1400);
        let normal_right = ImageDimension::new(980, 1400);
        assert!(compute_narrow_right_page_ratio(narrow_right, left).is_some());
        assert!(compute_narrow_right_page_ratio(normal_right, left).is_none());
    }
}
