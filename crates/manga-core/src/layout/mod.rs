//! 漫画ページの見開きスマートレイアウト判定および冒頭ページ（袖・見返し）分類モジュール。

mod front_matter;
mod spread;

pub use front_matter::{
    classify_front_matter, classify_front_matter_with_video, FrontMatterDetectionResult,
    FrontMatterSpec,
};
#[cfg(test)]
use front_matter::{classify_vertical_page_fast, FastPageClass};
pub use spread::{
    compute_narrow_right_page_ratio, get_scrubber_page_index, resolve_target_spread_from_scrubber,
    ImageDimension, LayoutEngine, PageSpread, SpreadLayoutOptions, ViewMode,
    NARROW_RIGHT_PAGE_RATIO_THRESHOLD,
};

#[cfg(test)]
#[path = "../layout_tests.rs"]
mod tests;
