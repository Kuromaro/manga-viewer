pub const APP_NAME: &str = "Manga Viewer";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CORE_VERSION: &str = manga_core::CORE_VERSION;
pub const LICENSE_SUMMARY: &str = "MIT OR Apache-2.0";
pub const COPYRIGHT: &str = "Copyright (c) 2026-2027 Kuromaro";
pub const TECH_STACK: &str = "Rust / GPUI 0.3.0 (fork: 46ee1ede, DirectX 11) / manga-core";

pub const LICENSE_MIT_TEXT: &str = include_str!("../../../../LICENSE-MIT");
pub const LICENSE_APACHE_TEXT: &str = include_str!("../../../../LICENSE-APACHE");

pub struct RustCrateLicense {
    pub name: &'static str,
    pub version: &'static str,
    pub license: &'static str,
    pub description: &'static str,
}

pub const RUST_THIRD_PARTY_LICENSES: &[RustCrateLicense] = &[
    RustCrateLicense {
        name: "gpui",
        version: "0.3.0 (fork: 46ee1ede)",
        license: "Apache-2.0",
        description: "GPU アクセラレーテッド Rust UI フレームワーク (Windows D3D11 共有テクスチャ拡張版)",
    },
    RustCrateLicense {
        name: "gpui_renderer_d3d11",
        version: "0.3.0 (fork: 46ee1ede)",
        license: "Apache-2.0",
        description: "GPUI Direct3D 11 レンダラー (PaintSurface 共有テクスチャ・HDR トーンマッピング拡張版)",
    },
    RustCrateLicense {
        name: "gpui_platform",
        version: "0.3.0 (fork: 46ee1ede)",
        license: "Apache-2.0",
        description: "GPUI Windows プラットフォームバックエンド",
    },
    RustCrateLicense {
        name: "manga-core",
        version: manga_core::CORE_VERSION,
        license: "MIT OR Apache-2.0",
        description: "アーカイブ解析・レイアウト判定・キャッシュ管理コアエンジン",
    },
    RustCrateLicense {
        name: "redb",
        version: "5.0.1",
        license: "MIT OR Apache-2.0",
        description: "Pure Rust 組み込みキーバリューストア",
    },
    RustCrateLicense {
        name: "memmap2",
        version: "0.9.12",
        license: "MIT OR Apache-2.0",
        description: "ゼロコピー仮想メモリマッピング",
    },
    RustCrateLicense {
        name: "zip",
        version: "9.10.0",
        license: "MIT",
        description: "ZIP / CBZ / EPUB アーカイブ解析・展開",
    },
    RustCrateLicense {
        name: "flate2 / zlib-rs",
        version: "1.1.10 / 0.6.8",
        license: "MIT OR Apache-2.0 / Zlib",
        description: "Deflate / Zlib 高速圧縮・展開エンジン",
    },
    RustCrateLicense {
        name: "crc32fast",
        version: "1.5.3",
        license: "MIT OR Apache-2.0",
        description: "SIMD 最適化高速 CRC32 (IEEE) チェックサム検証",
    },
    RustCrateLicense {
        name: "sevenz-rust2",
        version: "0.27.0",
        license: "Apache-2.0",
        description: "Pure Rust 7z / CB7 アーカイブ解析・展開",
    },
    RustCrateLicense {
        name: "lzma-rust2",
        version: "0.26.1",
        license: "Apache-2.0",
        description: "LZMA / LZMA2 圧縮・展開実装",
    },
    RustCrateLicense {
        name: "bzip2 / libbz2-rs-sys",
        version: "0.6.1 / 0.2.7",
        license: "MIT OR Apache-2.0 / bzip2-1.0.6",
        description: "Bzip2 アルゴリズム展開サポート",
    },
    RustCrateLicense {
        name: "ppmd-rust",
        version: "1.5.2",
        license: "CC0-1.0 OR MIT-0",
        description: "PPMd アルゴリズム展開サポート",
    },
    RustCrateLicense {
        name: "lopdf",
        version: "0.48.0",
        license: "MIT",
        description: "Pure Rust PDF 埋め込み画像抽出",
    },
    RustCrateLicense {
        name: "image",
        version: "0.25.10",
        license: "MIT OR Apache-2.0",
        description: "画像デコード・エンコード（JPEG / PNG / WebP / BMP / GIF）",
    },
    RustCrateLicense {
        name: "zune-jpeg",
        version: "0.5.15",
        license: "MIT OR Apache-2.0 OR Zlib",
        description: "SIMD 最適化高速 JPEG デコーダー",
    },
    RustCrateLicense {
        name: "wpd",
        version: "0.2.0 (git: 32db2ea1)",
        license: "BSD-2-Clause",
        description: "SIMD 最適化高速 WebP デコーダー",
    },
    RustCrateLicense {
        name: "fearless_simd",
        version: "1.4.0",
        license: "Apache-2.0 OR MIT",
        description: "安全志向 SIMD 抽象化レイヤー（wpd デフォルト機能依存）",
    },
    RustCrateLicense {
        name: "fast_image_resize",
        version: "6.2.0",
        license: "MIT OR Apache-2.0",
        description: "SIMD 最適化高速画像リサイズ（サムネイル生成）",
    },
    RustCrateLicense {
        name: "media",
        version: "0.9.1",
        license: "MIT OR Apache-2.0",
        description: "Pure Rust マルチメディアコンテナ（MP4 / Matroska）解析基盤",
    },
    RustCrateLicense {
        name: "rust_h264",
        version: "0.6.1",
        license: "MIT OR Apache-2.0",
        description: "Pure Rust H.264 動画フレームデコーダー",
    },
    RustCrateLicense {
        name: "rvp9-decoder",
        version: "0.2.0-alpha.4",
        license: "BSD-3-Clause",
        description: "Pure Rust VP9 動画フレームデコーダー（WebM サムネイル生成）",
    },
    RustCrateLicense {
        name: "windows",
        version: "0.62.2",
        license: "MIT OR Apache-2.0",
        description: "Win32 / Direct3D 11 / DXGI / Media Foundation ネイティブ API バインディング",
    },
    RustCrateLicense {
        name: "directories",
        version: "5.0.1",
        license: "MIT OR Apache-2.0",
        description: "OS 標準データ・キャッシュディレクトリパス解決",
    },
    RustCrateLicense {
        name: "option-ext",
        version: "0.2.0",
        license: "MPL-2.0",
        description: "Option 型拡張ユーティリティ（dirs-sys 依存）",
    },
    RustCrateLicense {
        name: "sha2",
        version: "0.10.9",
        license: "MIT OR Apache-2.0",
        description: "SHA-256 ハッシュ算出（キャッシュキー生成）",
    },
    RustCrateLicense {
        name: "notify",
        version: "6.1.1",
        license: "CC0-1.0",
        description: "クロスプラットフォームファイルシステム変更監視",
    },
    RustCrateLicense {
        name: "notify-debouncer-mini",
        version: "0.4.1",
        license: "MIT OR Apache-2.0",
        description: "ファイル監視イベントのデバウンス集約",
    },
    RustCrateLicense {
        name: "parking_lot",
        version: "0.12.5",
        license: "MIT OR Apache-2.0",
        description: "高効率同期プリミティブ",
    },
    RustCrateLicense {
        name: "flume",
        version: "0.11.1",
        license: "MIT OR Apache-2.0",
        description: "高効率マルチプロデューサー・マルチコンシューマーチャネル",
    },
    RustCrateLicense {
        name: "smallvec",
        version: "1.16.6",
        license: "MIT OR Apache-2.0",
        description: "スタック最適化小容量ベクタ",
    },
    RustCrateLicense {
        name: "serde",
        version: "1.0.229",
        license: "MIT OR Apache-2.0",
        description: "構造化データシリアライズ・デシリアライズフレームワーク",
    },
    RustCrateLicense {
        name: "serde_json",
        version: "1.0.154",
        license: "MIT OR Apache-2.0",
        description: "JSON フォーマットパーサー・シリアライザー",
    },
    RustCrateLicense {
        name: "toml",
        version: "0.8.23",
        license: "MIT OR Apache-2.0",
        description: "TOML フォーマットパーサー・シリアライザー",
    },
    RustCrateLicense {
        name: "quick-xml",
        version: "0.42.0",
        license: "MIT",
        description: "高速 XML パーサー（EPUB 解析用）",
    },
    RustCrateLicense {
        name: "regex",
        version: "1.13.1",
        license: "MIT OR Apache-2.0",
        description: "線形時間正規表現エンジン（ReDoS 耐性 NG キーワード検証用）",
    },
    RustCrateLicense {
        name: "thiserror",
        version: "2.0.21",
        license: "MIT OR Apache-2.0",
        description: "Rust 標準 Error トレイト派生マクロ",
    },
    RustCrateLicense {
        name: "embed-resource",
        version: "3.0.12",
        license: "MIT",
        description: "Windows 実行ファイル用アイコン・リソース埋め込み",
    },
];

pub struct ThirdPartyAssetLicense {
    pub name: &'static str,
    pub license: &'static str,
    pub description: &'static str,
    pub copyright: &'static str,
}

pub const THIRD_PARTY_ASSET_LICENSES: &[ThirdPartyAssetLicense] = &[ThirdPartyAssetLicense {
    name: "Lucide Icons",
    license: "ISC / MIT",
    description: "UI ベクターアイコンセット（一部 Feather Icons 由来: https://lucide.dev/）",
    copyright: "Copyright (c) Lucide Contributors 2026; portions Copyright (c) Cole Bemis 2013-2023 (Feather, MIT)",
}];

pub fn format_app_version_summary() -> String {
    format!(
        "{} v{}\nCore Engine (manga-core): v{}\nStack: {}\nLicense: {}\n{}",
        APP_NAME, APP_VERSION, CORE_VERSION, TECH_STACK, LICENSE_SUMMARY, COPYRIGHT
    )
}
