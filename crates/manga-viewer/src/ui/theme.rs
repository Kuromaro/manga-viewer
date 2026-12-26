use gpui::{hsla, rgb, rgba, Hsla, Rgba, WindowBackgroundAppearance};
use manga_core::{ThemeMode, WindowMaterial};

use crate::platform::windows::{detect_system_dark_mode, is_mica_supported};

/// RGB 値（`0x00RRGGBB`）の相対輝度から、明背景（暗色テキストが適切）かどうかを判定する
pub fn is_light_rgb(color: u32) -> bool {
    let r = ((color >> 16) & 0xff) as f32;
    let g = ((color >> 8) & 0xff) as f32;
    let b = (color & 0xff) as f32;
    0.299 * r + 0.587 * g + 0.114 * b >= 140.0
}

/// `WindowMaterial` を GPUI の `WindowBackgroundAppearance` へ変換する
pub fn to_gpui_background(material: WindowMaterial, supported: bool) -> WindowBackgroundAppearance {
    if !supported {
        return WindowBackgroundAppearance::Opaque;
    }
    match material {
        WindowMaterial::Mica => WindowBackgroundAppearance::MicaBackdrop,
        WindowMaterial::MicaAlt => WindowBackgroundAppearance::MicaAltBackdrop,
        WindowMaterial::Solid => WindowBackgroundAppearance::Opaque,
    }
}

/// アプリ全体で共有するカラーテーマトークン
#[allow(dead_code)] // 将来拡張用の予約トークンを含む
#[derive(Clone, Copy)]
pub struct ThemeTokens {
    pub is_dark: bool,
    pub is_backdrop_active: bool,

    // ウィンドウ背景・ヘッダー透過階層
    pub window_bg: Hsla,
    pub header_bg: Hsla,

    // 基本背景階層 (--bg-primary .. --bg-hover)
    pub bg: Rgba,
    pub surface: Rgba,
    pub bg_tertiary: Rgba,
    pub surface_elevated: Rgba,
    pub surface_hover: Rgba,

    // カード・選択
    pub card_bg: Rgba,
    pub card_hover: Rgba,
    pub selected_bg: Rgba,

    // テキスト (--text-primary / --text-secondary / --text-muted)
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,

    // 境界線
    pub border: Rgba,
    pub border_hover: Rgba,
    pub border_subtle: Rgba,
    pub border_highlight: Hsla,

    // アクセント・危険色・警告色
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_subtle: Hsla,
    pub accent_text: Rgba,
    pub danger: Rgba,
    pub danger_hover: Rgba,
    pub danger_subtle: Hsla,
    pub warning_amber: Rgba,

    // バッジ・ガラスパネル・オーバーレイ
    pub badge_bg: Rgba,
    pub badge_text: Rgba,
    pub glass_bg: Hsla,
    pub glass_border: Hsla,
    pub overlay_dim: Hsla,
    pub hud_bg: Hsla,
    pub card_thumb_overlay_bg: Hsla,
    pub card_thumb_overlay_border: Hsla,

    // 重複理由バッジ用トークン (ShelfView.svelte 準拠)
    pub dup_group_bg: Hsla,
    pub dup_group_border: Hsla,
    pub dup_group_text: Rgba,
    pub dup_size_bg: Hsla,
    pub dup_size_border: Hsla,
    pub dup_size_text: Rgba,
    pub dup_title_bg: Hsla,
    pub dup_title_border: Hsla,
    pub dup_title_text: Rgba,
    pub dup_visual_bg: Hsla,
    pub dup_visual_border: Hsla,
    pub dup_visual_text: Rgba,
}

impl ThemeTokens {
    #[allow(dead_code)]
    pub fn resolve(mode: ThemeMode) -> Self {
        Self::resolve_with_material_support(mode, WindowMaterial::Solid, false)
    }

    pub fn resolve_with_material(mode: ThemeMode, material: WindowMaterial) -> Self {
        Self::resolve_with_material_support(mode, material, is_mica_supported())
    }

    pub fn resolve_with_material_support(
        mode: ThemeMode,
        material: WindowMaterial,
        mica_supported: bool,
    ) -> Self {
        let is_dark = match mode {
            ThemeMode::System => detect_system_dark_mode(),
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
        };
        let mut tokens = if is_dark {
            Self::dark()
        } else {
            Self::light()
        };
        tokens.apply_material(material, mica_supported);
        tokens
    }

    pub fn apply_material(&mut self, material: WindowMaterial, mica_supported: bool) {
        let active = mica_supported && material != WindowMaterial::Solid;
        self.is_backdrop_active = active;
        if !active {
            self.window_bg = self.bg.into();
            self.header_bg = self.surface.into();
            return;
        }
        match (self.is_dark, material) {
            (true, WindowMaterial::Mica) => {
                self.window_bg = rgba(0x0f101300).into();
                self.header_bg = rgba(0x17181c66).into();
            }
            (true, WindowMaterial::MicaAlt) => {
                self.window_bg = rgba(0x0f101300).into();
                self.header_bg = rgba(0x17181c55).into();
            }
            (false, WindowMaterial::Mica) => {
                self.window_bg = rgba(0xf8fafc00).into();
                self.header_bg = rgba(0xffffff66).into();
            }
            (false, WindowMaterial::MicaAlt) => {
                self.window_bg = rgba(0xf8fafc00).into();
                self.header_bg = rgba(0xffffff55).into();
            }
            (_, WindowMaterial::Solid) => {
                self.window_bg = self.bg.into();
                self.header_bg = self.surface.into();
            }
        }
    }

    pub fn dark() -> Self {
        let bg = rgb(0x0f1013);
        let surface = rgb(0x17181c);
        Self {
            is_dark: true,
            is_backdrop_active: false,
            window_bg: bg.into(),
            header_bg: surface.into(),
            bg,
            surface,
            bg_tertiary: rgb(0x202227),
            surface_elevated: rgb(0x282a30),
            surface_hover: rgb(0x2e3138),

            card_bg: rgb(0x18191d),
            card_hover: rgb(0x212328),
            selected_bg: rgb(0x1c2538),

            text: rgb(0xf4f4f7),
            text_secondary: rgb(0x9ba1ad),
            text_muted: rgb(0x656c7b),

            border: rgb(0x2b2e36),
            border_hover: rgb(0x3f4451),
            border_subtle: rgb(0x1e2026),
            border_highlight: hsla(0., 0., 1., 0.07),

            accent: rgb(0x3b82f6),
            accent_hover: rgb(0x60a5fa),
            accent_subtle: rgba(0x3b82f626).into(),
            accent_text: rgb(0xffffff),
            danger: rgb(0xef4444),
            danger_hover: rgb(0xdc2626),
            danger_subtle: rgba(0xef444426).into(),
            warning_amber: rgb(0xf59e0b),

            badge_bg: rgba(0xffffff14),
            badge_text: rgb(0xe2e8f0),
            glass_bg: rgba(0x17181cc7).into(),
            glass_border: hsla(0., 0., 1., 0.09),
            overlay_dim: hsla(0., 0., 0., 0.65),
            hud_bg: hsla(0.67, 0.08, 0.10, 0.88),
            card_thumb_overlay_bg: rgba(0x0f1013bd).into(),
            card_thumb_overlay_border: hsla(0., 0., 1., 0.14),

            dup_group_bg: rgba(0x0f1013db).into(),
            dup_group_border: hsla(0., 0., 1., 0.22),
            dup_group_text: rgb(0xf3f4f6),
            dup_size_bg: rgba(0x260e10e0).into(),
            dup_size_border: rgba(0xf8717199).into(),
            dup_size_text: rgb(0xfecaca),
            dup_title_bg: rgba(0x261c0ce0).into(),
            dup_title_border: rgba(0xfbbf2499).into(),
            dup_title_text: rgb(0xfde68a),
            dup_visual_bg: rgba(0x0d192be0).into(),
            dup_visual_border: rgba(0x60a5fa99).into(),
            dup_visual_text: rgb(0xbfdbfe),
        }
    }

    pub fn light() -> Self {
        let bg = rgb(0xf8fafc);
        let surface = rgb(0xf1f5f9);
        Self {
            is_dark: false,
            is_backdrop_active: false,
            window_bg: bg.into(),
            header_bg: surface.into(),
            bg,
            surface,
            bg_tertiary: rgb(0xe2e8f0),
            surface_elevated: rgb(0xffffff),
            surface_hover: rgb(0xe2e8f0),

            card_bg: rgb(0xffffff),
            card_hover: rgb(0xf8fafc),
            selected_bg: rgb(0xdbeafe),

            text: rgb(0x0f172a),
            text_secondary: rgb(0x475569),
            text_muted: rgb(0x94a3b8),

            border: rgb(0xcbd5e1),
            border_hover: rgb(0x94a3b8),
            border_subtle: rgb(0xe2e8f0),
            border_highlight: hsla(0., 0., 1., 0.85),

            accent: rgb(0x2563eb),
            accent_hover: rgb(0x3b82f6),
            accent_subtle: rgba(0x2563eb1f).into(),
            accent_text: rgb(0xffffff),
            danger: rgb(0xdc2626),
            danger_hover: rgb(0xb91c1c),
            danger_subtle: rgba(0xdc26261a).into(),
            warning_amber: rgb(0xf59e0b),

            badge_bg: rgb(0xe2e8f0),
            badge_text: rgb(0x1e293b),
            glass_bg: rgba(0xf8fafcd1).into(),
            glass_border: hsla(0., 0., 0., 0.08),
            overlay_dim: hsla(0., 0., 0., 0.45),
            hud_bg: hsla(0., 0., 0.98, 0.92),
            card_thumb_overlay_bg: rgba(0x0f1013bd).into(),
            card_thumb_overlay_border: hsla(0., 0., 1., 0.14),

            dup_group_bg: rgba(0x0f1013db).into(),
            dup_group_border: hsla(0., 0., 1., 0.22),
            dup_group_text: rgb(0xf3f4f6),
            dup_size_bg: rgba(0x260e10e0).into(),
            dup_size_border: rgba(0xf8717199).into(),
            dup_size_text: rgb(0xfecaca),
            dup_title_bg: rgba(0x261c0ce0).into(),
            dup_title_border: rgba(0xfbbf2499).into(),
            dup_title_text: rgb(0xfde68a),
            dup_visual_bg: rgba(0x0d192be0).into(),
            dup_visual_border: rgba(0x60a5fa99).into(),
            dup_visual_text: rgb(0xbfdbfe),
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::WindowBackgroundAppearance;
    use manga_core::{ThemeMode, WindowMaterial};

    use super::{is_light_rgb, to_gpui_background, ThemeTokens};

    #[test]
    fn detects_light_rgb_luminance() {
        assert!(!is_light_rgb(0x000000));
        assert!(!is_light_rgb(0x18181b));
        assert!(!is_light_rgb(0x404040));
        assert!(is_light_rgb(0xcccccc));
        assert!(is_light_rgb(0xf8fafc));
        assert!(is_light_rgb(0xffffff));
    }

    #[test]
    fn maps_window_material_to_gpui_background() {
        assert_eq!(
            to_gpui_background(WindowMaterial::Mica, true),
            WindowBackgroundAppearance::MicaBackdrop
        );
        assert_eq!(
            to_gpui_background(WindowMaterial::MicaAlt, true),
            WindowBackgroundAppearance::MicaAltBackdrop
        );
        assert_eq!(
            to_gpui_background(WindowMaterial::Solid, true),
            WindowBackgroundAppearance::Opaque
        );
        // 非対応OSでは常に Opaque にフォールバック
        assert_eq!(
            to_gpui_background(WindowMaterial::Mica, false),
            WindowBackgroundAppearance::Opaque
        );
        assert_eq!(
            to_gpui_background(WindowMaterial::MicaAlt, false),
            WindowBackgroundAppearance::Opaque
        );
    }

    #[test]
    fn resolves_transparent_tokens_only_when_backdrop_active() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let mica =
                ThemeTokens::resolve_with_material_support(mode, WindowMaterial::Mica, true);
            assert!(mica.is_backdrop_active);
            assert_eq!(mica.window_bg.a, 0.0);
            assert!(mica.header_bg.a < 1.0 && mica.header_bg.a > 0.0);

            let mica_alt =
                ThemeTokens::resolve_with_material_support(mode, WindowMaterial::MicaAlt, true);
            assert!(mica_alt.is_backdrop_active);
            assert_eq!(mica_alt.window_bg.a, 0.0);
            assert!(mica_alt.header_bg.a < mica.header_bg.a);

            let solid =
                ThemeTokens::resolve_with_material_support(mode, WindowMaterial::Solid, true);
            assert!(!solid.is_backdrop_active);
            assert_eq!(solid.window_bg.a, 1.0);
            assert_eq!(solid.header_bg.a, 1.0);

            let fallback =
                ThemeTokens::resolve_with_material_support(mode, WindowMaterial::Mica, false);
            assert!(!fallback.is_backdrop_active);
            assert_eq!(fallback.window_bg.a, 1.0);
            assert_eq!(fallback.header_bg.a, 1.0);
        }
    }
}
