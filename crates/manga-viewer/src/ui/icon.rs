use std::time::Duration;

use gpui::*;

/// `IconName` バリアント・`ALL` 一覧・アセットパスを単一定義から同時生成し、同期漏れを防ぐ。
macro_rules! define_icons {
    ($($variant:ident => $path:literal),+ $(,)?) => {
        /// アプリケーション全体で使用する SVG アイコン識別子（`Icon.svelte` 準拠）
        #[allow(dead_code)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum IconName {
            $($variant),+
        }

        impl IconName {
            /// テストおよび検証用の全バリアント配列
            #[cfg(test)]
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            /// [`crate::ui::assets::EmbeddedAssets`] 内のアセットパスを返す
            pub const fn asset_path(self) -> &'static str {
                match self {
                    $(Self::$variant => $path),+
                }
            }
        }
    };
}

define_icons! {
    Folder => "icons/folder.svg",
    FolderOpen => "icons/folder-open.svg",
    Settings => "icons/settings.svg",
    Search => "icons/search.svg",
    X => "icons/x.svg",
    ChevronDown => "icons/chevron-down.svg",
    ChevronUp => "icons/chevron-up.svg",
    ChevronRight => "icons/chevron-right.svg",
    ChevronLeft => "icons/chevron-left.svg",
    ArrowUpDown => "icons/arrow-up-down.svg",
    BookOpen => "icons/book-open.svg",
    Book => "icons/book.svg",
    Tag => "icons/tag.svg",
    Edit => "icons/edit.svg",
    Trash => "icons/trash.svg",
    Scissors => "icons/scissors.svg",
    Copy => "icons/copy.svg",
    Keyboard => "icons/keyboard.svg",
    Mouse => "icons/mouse.svg",
    Sun => "icons/sun.svg",
    Moon => "icons/moon.svg",
    Monitor => "icons/monitor.svg",
    HardDrive => "icons/hard-drive.svg",
    Sliders => "icons/sliders.svg",
    Maximize => "icons/maximize.svg",
    Minimize => "icons/minimize.svg",
    Play => "icons/play.svg",
    PlayFilled => "icons/play-filled.svg",
    Pause => "icons/pause.svg",
    Check => "icons/check.svg",
    RefreshCw => "icons/refresh-cw.svg",
    AlertTriangle => "icons/alert-triangle.svg",
    File => "icons/file.svg",
    Flag => "icons/flag.svg",
    User => "icons/user.svg",
    Star => "icons/star.svg",
    StarFilled => "icons/star-filled.svg",
    Info => "icons/info.svg",
    Sparkles => "icons/sparkles.svg",
}

/// 指定サイズ・色の SVG アイコン要素を生成する
pub fn icon(name: IconName, icon_size: Pixels, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(name.asset_path())
        .size(icon_size)
        .flex_shrink_0()
        .text_color(color.into())
}

/// 連続回転アニメーション付き（読込・処理中スピナー向け）の SVG アイコン要素を生成する
pub fn spinning_icon(name: IconName, icon_size: Pixels, color: impl Into<Hsla>) -> Svg {
    icon(name, icon_size, color).with_timed_transformation(
        TimedTransformation::rotation(Duration::from_millis(900), Transformation::default()),
    )
}

#[cfg(test)]
mod tests {
    use super::IconName;
    use crate::ui::assets::EmbeddedAssets;
    use gpui::AssetSource;

    #[test]
    fn every_icon_variant_maps_to_existing_asset() {
        let assets = EmbeddedAssets;
        for &variant in IconName::ALL {
            let path = variant.asset_path();
            assert!(
                assets.load(path).unwrap().is_some(),
                "icon variant {:?} references missing asset {}",
                variant,
                path
            );
        }
    }
}
