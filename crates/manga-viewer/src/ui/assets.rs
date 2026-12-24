use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

macro_rules! stroke_svg {
    ($body:expr) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"##,
            $body,
            "</svg>"
        )
        .as_bytes()
    };
}

macro_rules! filled_svg {
    ($body:expr) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="#000000" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"##,
            $body,
            "</svg>"
        )
        .as_bytes()
    };
}

/// バイナリ内蔵 SVG アイコンアセット（Lucide Icons 準拠）
///
/// UI アイコン出典・ライセンス:
/// - Lucide (https://lucide.dev/) - ISC License
/// - Portions derived from Feather (https://feathericons.com/) - MIT License
/// - Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2023 as part of Feather (MIT).
/// - All other copyright (c) for Lucide are held by Lucide Contributors 2026.
pub(crate) const ICON_ASSETS: &[(&str, &[u8])] = &[
    (
        "icons/folder.svg",
        stroke_svg!(
            r##"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" />"##
        ),
    ),
    (
        "icons/folder-open.svg",
        stroke_svg!(
            r##"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2" />"##
        ),
    ),
    (
        "icons/settings.svg",
        stroke_svg!(
            r##"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" /><circle cx="12" cy="12" r="3" />"##
        ),
    ),
    (
        "icons/search.svg",
        stroke_svg!(r##"<circle cx="11" cy="11" r="8" /><path d="m21 21-4.3-4.3" />"##),
    ),
    (
        "icons/x.svg",
        stroke_svg!(r##"<path d="M18 6 6 18" /><path d="m6 6 12 12" />"##),
    ),
    (
        "icons/chevron-down.svg",
        stroke_svg!(r##"<path d="m6 9 6 6 6-6" />"##),
    ),
    (
        "icons/chevron-up.svg",
        stroke_svg!(r##"<path d="m18 15-6-6-6 6" />"##),
    ),
    (
        "icons/chevron-right.svg",
        stroke_svg!(r##"<path d="m9 18 6-6-6-6" />"##),
    ),
    (
        "icons/chevron-left.svg",
        stroke_svg!(r##"<path d="m15 18-6-6 6-6" />"##),
    ),
    (
        "icons/arrow-up-down.svg",
        stroke_svg!(
            r##"<path d="m21 16-4 4-4-4" /><path d="M17 20V4" /><path d="m3 8 4-4 4 4" /><path d="M7 4v16" />"##
        ),
    ),
    (
        "icons/book-open.svg",
        stroke_svg!(
            r##"<path d="M2 3h6a4 4 0 0 1 4 4v14a3 3 0 0 0-3-3H2z" /><path d="M22 3h-6a4 4 0 0 0-4 4v14a3 3 0 0 1 3-3h7z" />"##
        ),
    ),
    (
        "icons/book.svg",
        stroke_svg!(
            r##"<path d="M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H20v20H6.5a2.5 2.5 0 0 1-2.5-2.5Z" /><path d="M6 6h10" /><path d="M6 10h10" />"##
        ),
    ),
    (
        "icons/tag.svg",
        stroke_svg!(
            r##"<path d="M12 2H2v10l9.29 9.29c.94.94 2.48.94 3.42 0l6.58-6.58c.94-.94.94-2.48 0-3.42L12 2Z" /><path d="M7 7h.01" />"##
        ),
    ),
    (
        "icons/edit.svg",
        stroke_svg!(
            r##"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" /><path d="m15 5 4 4" />"##
        ),
    ),
    (
        "icons/trash.svg",
        stroke_svg!(
            r##"<path d="M3 6h18" /><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6" /><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2" /><line x1="10" x2="10" y1="11" y2="17" /><line x1="14" x2="14" y1="11" y2="17" />"##
        ),
    ),
    (
        "icons/scissors.svg",
        stroke_svg!(
            r##"<circle cx="6" cy="6" r="3" /><path d="M8.12 8.12 12 12" /><path d="M20 4 8.12 15.88" /><circle cx="6" cy="18" r="3" /><path d="M14.8 14.8 20 20" />"##
        ),
    ),
    (
        "icons/copy.svg",
        stroke_svg!(
            r##"<rect width="14" height="14" x="8" y="8" rx="2" ry="2" /><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />"##
        ),
    ),
    (
        "icons/keyboard.svg",
        stroke_svg!(
            r##"<rect width="20" height="16" x="2" y="4" rx="2" /><path d="M6 8h.001" /><path d="M10 8h.001" /><path d="M14 8h.001" /><path d="M18 8h.001" /><path d="M8 12h.001" /><path d="M12 12h.001" /><path d="M16 12h.001" /><path d="M7 16h10" />"##
        ),
    ),
    (
        "icons/mouse.svg",
        stroke_svg!(r##"<rect x="5" y="2" width="14" height="20" rx="7" /><path d="M12 6v4" />"##),
    ),
    (
        "icons/sun.svg",
        stroke_svg!(
            r##"<circle cx="12" cy="12" r="4" /><path d="M12 2v2" /><path d="M12 20v2" /><path d="m4.93 4.93 1.41 1.41" /><path d="m17.66 17.66 1.41 1.41" /><path d="M2 12h2" /><path d="M20 12h2" /><path d="m6.34 17.66-1.41 1.41" /><path d="m19.07 4.93-1.41 1.41" />"##
        ),
    ),
    (
        "icons/moon.svg",
        stroke_svg!(r##"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z" />"##),
    ),
    (
        "icons/monitor.svg",
        stroke_svg!(
            r##"<rect width="20" height="14" x="2" y="3" rx="2" /><line x1="8" x2="16" y1="21" y2="21" /><line x1="12" x2="12" y1="17" y2="21" />"##
        ),
    ),
    (
        "icons/hard-drive.svg",
        stroke_svg!(
            r##"<line x1="22" x2="2" y1="12" y2="12" /><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" /><line x1="6" x2="6.01" y1="16" y2="16" /><line x1="10" x2="10.01" y1="16" y2="16" />"##
        ),
    ),
    (
        "icons/sliders.svg",
        stroke_svg!(
            r##"<line x1="4" x2="4" y1="21" y2="14" /><line x1="4" x2="4" y1="10" y2="3" /><line x1="12" x2="12" y1="21" y2="12" /><line x1="12" x2="12" y1="8" y2="3" /><line x1="20" x2="20" y1="21" y2="16" /><line x1="20" x2="20" y1="12" y2="3" /><line x1="1" x2="7" y1="14" y2="14" /><line x1="9" x2="15" y1="8" y2="8" /><line x1="17" x2="23" y1="16" y2="16" />"##
        ),
    ),
    (
        "icons/maximize.svg",
        stroke_svg!(
            r##"<path d="M8 3H5a2 2 0 0 0-2 2v3" /><path d="M21 8V5a2 2 0 0 0-2-2h-3" /><path d="M3 16v3a2 2 0 0 0 2 2h3" /><path d="M16 21h3a2 2 0 0 0 2-2v-3" />"##
        ),
    ),
    (
        "icons/minimize.svg",
        stroke_svg!(
            r##"<path d="M8 3v3a2 2 0 0 1-2 2H3" /><path d="M21 8h-3a2 2 0 0 1-2-2V3" /><path d="M3 16h3a2 2 0 0 1 2 2v3" /><path d="M16 21v-3a2 2 0 0 1 2-2h3" />"##
        ),
    ),
    (
        "icons/play.svg",
        stroke_svg!(r##"<polygon points="6 3 20 12 6 21 6 3" />"##),
    ),
    (
        "icons/play-filled.svg",
        filled_svg!(r##"<polygon points="6 3 20 12 6 21 6 3" />"##),
    ),
    (
        "icons/pause.svg",
        stroke_svg!(
            r##"<rect width="4" height="16" x="6" y="4" rx="1" /><rect width="4" height="16" x="14" y="4" rx="1" />"##
        ),
    ),
    (
        "icons/check.svg",
        stroke_svg!(r##"<path d="M20 6 9 17l-5-5" />"##),
    ),
    (
        "icons/refresh-cw.svg",
        stroke_svg!(
            r##"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" /><path d="M21 3v5h-5" /><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" /><path d="M8 16H3v5" />"##
        ),
    ),
    (
        "icons/alert-triangle.svg",
        stroke_svg!(
            r##"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z" /><line x1="12" x2="12" y1="9" y2="13" /><line x1="12" x2="12.01" y1="17" y2="17" />"##
        ),
    ),
    (
        "icons/file.svg",
        stroke_svg!(
            r##"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" /><path d="M14 2v4a2 2 0 0 0 2 2h4" />"##
        ),
    ),
    (
        "icons/flag.svg",
        stroke_svg!(
            r##"<path d="M4 15s1-1 4-1 5 2 8 2 4-1 4-1V3s-1 1-4 1-5-2-8-2-4 1-4 1z" /><line x1="4" x2="4" y1="22" y2="15" />"##
        ),
    ),
    (
        "icons/user.svg",
        stroke_svg!(
            r##"<path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2" /><circle cx="12" cy="7" r="4" />"##
        ),
    ),
    (
        "icons/star.svg",
        stroke_svg!(
            r##"<polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2" />"##
        ),
    ),
    (
        "icons/star-filled.svg",
        filled_svg!(
            r##"<polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2" />"##
        ),
    ),
    (
        "icons/info.svg",
        stroke_svg!(
            r##"<circle cx="12" cy="12" r="10" /><path d="M12 16v-4" /><path d="M12 8h.01" />"##
        ),
    ),
    (
        "icons/sparkles.svg",
        stroke_svg!(
            r##"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z" /><path d="M20 3v4" /><path d="M22 5h-4" /><path d="M4 17v2" /><path d="M5 18H3" />"##
        ),
    ),
];

/// バイナリ内蔵 SVG アイコンアセットソース
pub struct EmbeddedAssets;

impl AssetSource for EmbeddedAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let normalized = path.trim_start_matches('/');
        Ok(ICON_ASSETS
            .iter()
            .find(|(p, _)| *p == normalized)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let prefix = path.trim_start_matches('/');
        Ok(ICON_ASSETS
            .iter()
            .filter(|(p, _)| prefix.is_empty() || p.starts_with(prefix))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_svg_assets_are_valid_and_loadable() {
        let assets = EmbeddedAssets;
        let listed = assets.list("icons/").unwrap();
        assert_eq!(listed.len(), ICON_ASSETS.len());

        for (path, _) in ICON_ASSETS {
            let loaded = assets
                .load(path)
                .unwrap()
                .unwrap_or_else(|| panic!("missing asset: {}", path));
            let text = std::str::from_utf8(&loaded).unwrap().trim();
            assert!(text.starts_with("<svg "), "invalid svg header: {}", path);
            assert!(text.ends_with("</svg>"), "invalid svg footer: {}", path);
            assert!(
                text.contains("stroke=\"#000000\"") || text.contains("fill=\"#000000\""),
                "alpha-mask svg must use solid #000000 stroke/fill attribute: {}",
                path
            );
        }
    }
}
