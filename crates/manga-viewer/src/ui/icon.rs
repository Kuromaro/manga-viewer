use std::time::Duration;

use gpui::*;

/// アプリケーション全体で使用する SVG アイコン識別子（`Icon.svelte` 準拠）
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconName {
    Folder,
    FolderOpen,
    Settings,
    Search,
    X,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    ChevronLeft,
    ArrowUpDown,
    BookOpen,
    Book,
    Tag,
    Edit,
    Trash,
    Scissors,
    Copy,
    Keyboard,
    Mouse,
    Sun,
    Moon,
    Monitor,
    HardDrive,
    Sliders,
    Maximize,
    Minimize,
    Play,
    PlayFilled,
    Pause,
    Check,
    RefreshCw,
    AlertTriangle,
    File,
    Flag,
    User,
    Star,
    StarFilled,
    Info,
    Sparkles,
}

impl IconName {
    /// テストおよび検証用の全バリアント配列
    #[cfg(test)]
    pub const ALL: &[Self] = &[
        Self::Folder,
        Self::FolderOpen,
        Self::Settings,
        Self::Search,
        Self::X,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::ChevronRight,
        Self::ChevronLeft,
        Self::ArrowUpDown,
        Self::BookOpen,
        Self::Book,
        Self::Tag,
        Self::Edit,
        Self::Trash,
        Self::Scissors,
        Self::Copy,
        Self::Keyboard,
        Self::Mouse,
        Self::Sun,
        Self::Moon,
        Self::Monitor,
        Self::HardDrive,
        Self::Sliders,
        Self::Maximize,
        Self::Minimize,
        Self::Play,
        Self::PlayFilled,
        Self::Pause,
        Self::Check,
        Self::RefreshCw,
        Self::AlertTriangle,
        Self::File,
        Self::Flag,
        Self::User,
        Self::Star,
        Self::StarFilled,
        Self::Info,
        Self::Sparkles,
    ];

    /// [`crate::ui::assets::EmbeddedAssets`] 内のアセットパスを返す
    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::Folder => "icons/folder.svg",
            Self::FolderOpen => "icons/folder-open.svg",
            Self::Settings => "icons/settings.svg",
            Self::Search => "icons/search.svg",
            Self::X => "icons/x.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronUp => "icons/chevron-up.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::ArrowUpDown => "icons/arrow-up-down.svg",
            Self::BookOpen => "icons/book-open.svg",
            Self::Book => "icons/book.svg",
            Self::Tag => "icons/tag.svg",
            Self::Edit => "icons/edit.svg",
            Self::Trash => "icons/trash.svg",
            Self::Scissors => "icons/scissors.svg",
            Self::Copy => "icons/copy.svg",
            Self::Keyboard => "icons/keyboard.svg",
            Self::Mouse => "icons/mouse.svg",
            Self::Sun => "icons/sun.svg",
            Self::Moon => "icons/moon.svg",
            Self::Monitor => "icons/monitor.svg",
            Self::HardDrive => "icons/hard-drive.svg",
            Self::Sliders => "icons/sliders.svg",
            Self::Maximize => "icons/maximize.svg",
            Self::Minimize => "icons/minimize.svg",
            Self::Play => "icons/play.svg",
            Self::PlayFilled => "icons/play-filled.svg",
            Self::Pause => "icons/pause.svg",
            Self::Check => "icons/check.svg",
            Self::RefreshCw => "icons/refresh-cw.svg",
            Self::AlertTriangle => "icons/alert-triangle.svg",
            Self::File => "icons/file.svg",
            Self::Flag => "icons/flag.svg",
            Self::User => "icons/user.svg",
            Self::Star => "icons/star.svg",
            Self::StarFilled => "icons/star-filled.svg",
            Self::Info => "icons/info.svg",
            Self::Sparkles => "icons/sparkles.svg",
        }
    }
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
