# 更新履歴 (CHANGELOG)

本プロジェクトのすべての重要な変更は、このファイルに記録されます。

## [Unreleased]

## [v2.21.1] - 2027-01-02

### 🔒 セキュリティ・防御強化 (`manga-core` `v8.2.0`)
- **自動アップデータの検証・適用処理の強化**:
  - 信頼 URL 検証（制御文字・空白・別リポジトリ URL・ドットセグメント・空セグメント・パーセントエンコード区切り文字・プロトコル相対リダイレクトの拒否）、`work_dir` / `manifest_path` のルート配下検証（途中シンボリックリンク・末尾重複区切り拒否・既存ファイル/リンク削除エラー伝播）、`asset_name` の `:`（ADS）拒否、NTFS 末尾ドット/スペースを考慮した保護パス判定、および別ホストへのリダイレクト時の追加ヘッダー送出抑止を追加しました。
  - Windows 環境でアセットを排他読込（`FILE_SHARE_READ`）で保持したまま同一ハンドルから SHA-256 検証・展開（またはインストーラー実行）するよう強化し、TOCTOU リスクを低減しました。
  - ポータブル版 ZIP 展開の最大エントリ数制限（1,024 件）、`.part` 追記による拡張子衝突回避、リンク切れシンボリックリンクのロールバック対象化を実施しました。
- **アーカイブ・メディア・ファイル検証の強化**:
  - ソリッド 7z の非対象エントリ読捨上限（256 MB・偽装 `size == 0` を含むキャンセル/上限ドレイン強化・`ZipBombDetected` 伝播による二重スキップ防止）、PDF `DecodeParms` の間接参照解決とフォールバック時のセキュリティエラー保持、`zune_jpeg` 寸法上限の明示指定、単体動画 4 経路の読込上限超過検知（`ZipBombDetected`）と空ファイル時の `unsatisfiable` 応答、暗号化 ZIP 動画の Stored 経路除外を追加しました。
  - EPUB `container.xml` の実在エントリ確認、うごイラフレーム遅延の上限クランプ（60 秒）、ファイル名 UTF-16 長チェック（255 文字）、動画 RGB24 変換および先読み計算のオーバーフロー対策、`StoragePaths::can_write_to_dir()` の `create_new` 化を実施しました。
- **リリースワークフロー**:
  - `release.yml` の `permissions: contents: write` をジョブ単位に縮小し、`github.ref_name` を `env:` 経由で参照＆非タグ実行時のブランチ名サニタイズを行うよう修正しました。

### 🐛 不具合修正・UI 改善
- **設定画面の選択カード表示を修正**:
  - 選択状態を示すチェックバッジをコンテンツ描画後に配置して最前面化し、裏に回り込む不具合を解消しました。
  - テーマ選択カードの選択時枠線色を他の設定カードと同様にアクセント色（`theme.accent`）へ統一しました。
- **バックグラウンド処理・安定性の改善**:
  - `dHash` バックフィル時の競合上書き防止・トランザクション挿入失敗時の中断、`redb` 走査エラー時の復旧遷移、`PlayerControl::set_paused` のロック順序修正、アニメーション再生スレッド起動失敗時のエラー通知・アップロード失敗時のスピン防止、FSR スロット再確保時のキー／フレーム破棄、2 重起動通知の待機時間延長（1 秒 → 4 秒 / 受信側 0.5 秒 → 3 秒）を実施しました。

### ♻️ 内部リファクタリング
- Clippy 警告解消、重複コード共通化・循環依存解消、`manga-core`（`archive` / `sevenz` / `library` / `store` / `layout`）および `manga-viewer`（`shelf` / `reader` / `settings` / `app` / `platform/windows` / `media/wmf_player` / `ui/text_buffer`）の大規模モジュール分割整理を実施しました（挙動変更なし）。

### 🧪 CI・テスト拡充
- CI に `--features manga-viewer/perf-log` の Clippy / テスト検証および Clippy `-D warnings` を追加し、検出された `perf_log.rs` の警告を修正しました。
- セキュリティ（アップデータ・リダイレクト・排他読込）、PDF 共通処理、バイト範囲、動画解析、重複検知（MIH）、監視フィルタ、命名・一括リネーム、リーダーキュー・境界値、`TextInput` IME/Undo/Redo のテストを拡充し、フレーキー要因を解消しました。
- E2E テストを 18 件 → **24 件** に拡充しました（EPUB spine 順・PDF・うごイラの非 ZIP 閲覧、実 `ReaderView` 全画面切替＆閉じるフック、D&D 移動・競合スキップ/上書き、一括リネーム、単体/一括削除確認、設定のディスク永続化・英語翻訳反映）。
- ワークスペース全体で Clippy 警告 0 件、テスト **394 件** 通過（`--features manga-viewer/perf-log` 含む: `manga-core` 224 件、`manga-viewer` 170 件／既定 feature では 384 件）を確認しました。

## [v2.21.0] - 2026-12-31

### ✨ 新機能 (`manga-core` `v8.1.0`)
- **低解像度静止画の拡大表示向け GPU FSR 1.0 EASU 補正を追加（デフォルト ON）**:
  - 元解像度が表示物理サイズより小さい静止画を **拡大表示するときのみ**、D3D11 Compute Shader（`FSR 1.0 EASU` / RCAS なし）でエッジ適応補間を適用してぼけを抑えます。
  - 縮小表示時は従来どおり CPU 側 `fast_image_resize`（Mitchell フィルタ）のみを実行するため、モアレ対策には影響しません。
  - 静止画キャッシュ（`page_cache`）は従来の `CpuImage` のまま維持し、拡大結果の GPU 共有テクスチャは表示中の最大 2 枠（見開き左右）のみ保持して書籍クローズ時に解放することで、VRAM 消費を一定上限内に抑えます。
  - **設定 → 外観 → ビューアー表示 →「低解像度画像の拡大補正 (FSR 1.0 EASU)」** から ON/OFF を即時切替・保存できます（非 Windows 環境や GPU 利用不可時は通常の CPU 描画へ自動フォールバック）。

### 🧪 検証・開発ツール
- 画質・処理時間（`upload` / GPU Timestamp Query / `readback` / VRAM / `.cso` サイズ）を単一 HTML 比較ビューアーで比較できる独立ベンチマークツール `tools/upscale-bench/` を追加しました。
- `manga-viewer` 単体テスト（116 件）・`manga-core` 単体テスト（199 件）の通過、およびリリースビルド成功を確認しました。

## [v2.20.2] - 2026-12-31

### 🐛 不具合修正
- **ウィンドウ表示 → フルスクリーン → ウィンドウ表示に戻した際、2回目のウィンドウ表示（縮小表示）でモアレが発生する不具合を修正しました**:
  - 静止画キャッシュの再利用判定（`is_cached_frame_fresh_for_box`）で、縮小方向のリサイズ時も再デコード（CPU 側 Mitchell 縮小）がスキップされないよう期待寸法との一致判定（`actual == expected`）へ変更しました。
  - これにより、フルスクリーンからウィンドウ表示へ戻した際も GPUI 側のバイリニア縮小ではなく Mitchell 縮小済みフレームが描画され、モアレの再発を防止します。

### 🧪 テスト
- `manga-viewer` 単体テスト（115 件）の通過を確認しました。

## [v2.20.1] - 2026-12-31

### 🐛 改善・文言修正
- **起動時のアップデート自動確認から 24 時間間隔スロットルを撤廃し、文言と挙動を一致させました**:
  - 「起動時に自動で更新を確認」が ON の場合、前回確認時刻にかかわらず起動時に 1 回だけ最新バージョンを確認する挙動へ統一しました（`If-None-Match` による `304 Not Modified` は GitHub API レート制限を消費せず、新版公開中は ETag を保持しないため再起動時も通知バッジが維持されます）。
  - 設定説明文から「24 時間間隔でバックグラウンド確認」の表現を削除しました。
  - 最終確認日時がある場合の `Idle` ステータス文言を「未実行」から案内文へ出し分け、表示の矛盾を解消しました。
  - ※ `manga-core` の既存公開 API（`AUTO_UPDATE_CHECK_INTERVAL_SECS` / `should_auto_check`）は後方互換性維持のため残置しています。

### 🧪 テスト
- `manga-viewer` 単体 115 件・E2E 全 18 件の通過、および `cargo clippy --workspace --all-targets` 警告 0 件を確認しました。

## [v2.20.0] - 2026-12-31

### ✨ 新機能 (`manga-core` `v8.0.0`)
- **本棚検索欄の OR 検索対応**:
  - スペース区切り AND / `-ワード` 除外検索に加え、大文字 `OR` および `|`（スペースあり・なし両対応）による OR 検索を追加しました。
  - 演算子の優先順位は **OR が AND より高い** 方式を採用しました（例: `作者A OR 作者B 作品 -除外` → `(作者A OR 作者B) AND 作品 AND NOT 除外`）。
  - 小文字 `or` や引用符内（`"A OR B"` / `"x|y"`）はリテラル検索として扱い、先頭・末尾・連続の `OR` / `|` は無視します。
  - 右クリックからのキーワード AND 追記時の重複判定も、単一要素の AND 条件として既に含まれている場合のみ重複とみなすよう調整しました。

### 🎨 UI 改善
- **検索欄のショートカットキーバッジを削除**:
  - 本棚ヘッダー検索欄内の `/ or Ctrl+F` バッジを削除し、入力・プレースホルダー表示領域を広げました（`/`・`Ctrl+F` によるフォーカス操作自体は維持）。
  - 検索欄のプレースホルダーを「`検索 (AND / OR / -除外)`」／「`Search (AND / OR / -exclude)`」に更新しました。

### ⚠️ 破壊的変更 (`manga-core` `v8.0.0` MAJOR)
- `manga_core::search::ParsedSearchTokens` の `include: Vec<String>` フィールドを `include_groups: Vec<Vec<String>>` に変更しました。

## [v2.19.1] - 2026-12-31

### ♻️ リファクタリング・配布構成の簡素化
- **アップデーターを自己マルチコール方式（単一 `.exe` 構成）へ転換**:
  - 別バイナリ `crates/manga-updater`（`manga-updater.exe`）および `crates/common_winhttp.rs` を廃止し、`manga-viewer` 内の通常モジュール（`platform/winhttp.rs` / `updater_worker.rs` / `updater_window.rs`）へ統合しました。
  - 更新時は実行中の `manga-viewer.exe` 自身を `%TEMP%\MangaViewerUpdate\<tag>\manga-viewer-updater.exe` へコピーし、`--manga-viewer-run-updater <manifest.json>` で起動します（`SingleInstanceGuard`・設定・`perf-log` 初期化前に分岐するため既存インスタンスと競合しません）。
  - ポータブル版の単一 `.exe` 構成へ戻り、`manga-updater.exe` の誤単独起動を構造的に解消しました。
  - `v2.19.0` からの移行互換性として、インストーラー版は `installer/manga-viewer.iss` の `[InstallDelete]`、ポータブル版は起動時のクリーンアップ処理で残存する旧 `manga-updater.exe` を自動削除します。

### 🧪 テスト
- `manga-core` 203 件（単体 198 / 統合 1 / doc 4）、`manga-viewer` 単体 115 件・E2E 全 18 件の通過、および `cargo clippy --workspace --all-targets` 警告 0 件を確認しました。

## [v2.19.0] - 2026-12-31

### ✨ 新機能 (`manga-core` `v7.3.0`)
- **アプリ内アップデート機能（専用 `manga-updater.exe`・GPUI ミニウィンドウ・検証付き適用）**:
  - Windows 標準の **WinHTTP**（外部クレート追加ゼロ・自動プロキシ対応）を用い、GitHub Releases（`releases/latest`）から最新バージョンを 24 時間間隔（ETag キャッシュ付き）で自動確認する機能を追加しました（起動時自動確認は設定画面から ON/OFF 可能、既定: ON）。
  - 新バージョン検出時は本棚ヘッダーの設定ボタンにドットバッジとトースト通知を表示し、閲覧中（リーダー表示中）は割り込みません。
  - 設定画面 →「アプリ情報」タブに「ソフトウェア更新」セクションを追加し、手動確認・今すぐ更新・リリースページ表示・このバージョンのスキップ・リリースノート表示・配布形態確認に対応しました。
  - 「今すぐ更新」を押すと確認ダイアログを挟まず本体を即終了し、一時コピーした専用アップデーター（`crates/manga-updater` / `manga-updater.exe`）の GPUI ミニウィンドウで終了待機・ダウンロード（進捗バー・不確定バー・`MB/s`・残り時間・キャンセル/再試行/リリースページ/再起動）・`SHA256SUMS.txt` 検証・更新適用・自動再起動までを一貫実行します（PowerShell スクリプト不使用）。
  - ダウンロード時は HTTPS 強制・信頼ホスト限定（リダイレクト先再検証）・`SHA256SUMS.txt` による SHA-256 検証を必須化しています。
  - `.installed` マーカーの有無で配布形態を判別し、**インストーラー版**は `setup.exe` を `/SILENT /CLOSEAPPLICATIONS /NORESTART` でサイレント上書き適用後に自動再起動、**ポータブル版**は `settings.toml` / `cache/` / `.installed` を保護したまま `manga-viewer.exe`・`manga-updater.exe` と同梱ドキュメント（`README*.md` / `CHANGELOG.md` / `LICENSE-*` 等）をバックアップ＆ロールバック付きで差し替えて再起動します。
  - 開発ビルドでは誤った自己上書きを防ぐため、アプリ内更新適用を無効化しています。

### 🔧 公開 API・設定構造体追加 (`manga-core` `v7.3.0` MINOR)
- `manga-core::update` モジュールを新設し、`UpdateVersion` / `UpdateChannelKind` / `UpdateAsset` / `ReleaseInfo` / `UpdateManifest` / `parse_github_release_json` / `parse_sha256sums` / `compute_file_sha256` / `is_trusted_update_url` / `should_auto_check` / `should_notify_update` / `extract_portable_zip_safe` / `apply_portable_files_with_rollback` 等を公開しました。
- `AppConfig` に `check_updates_on_startup`（既定 `true`）、`skipped_update_version`、`last_update_check_epoch`、`last_update_etag` を追加しました（`#[serde(default)]` で後方互換維持）。
- `StoragePaths::INSTALLED_MARKER_FILE` を公開しました。

### 🧹 リファクタリング・品質改善
- ワークスペース全体（`manga-core` / `manga-viewer` / `manga-updater`）の `cargo clippy --workspace --all-targets` 警告を 0 件に解消しました。

### 📦 配布・CI
- `release.yml` および `installer/manga-viewer.iss` に `manga-updater.exe` のビルドと同梱を追加しました。

### 🧪 テスト
- `manga-core` 203 件（単体 198 / 統合 1 / doc 4）、`manga-viewer` 単体 114 件・E2E 全 18 件（`e2e_reader` 6 / `e2e_settings` 2 / `e2e_shelf` 7 / `e2e_ui_components` 3）、`manga-updater` コンパイル＆テストの通過、および `cargo clippy --workspace --all-targets` 警告 0 件を確認しました。

## [v2.18.0] - 2026-12-27

### ⚡ パフォーマンス・メモリ改善 (`manga-core` `v7.2.0`)
- **うごイラ・アニメーション画像の共通 GPU 共有リング 6 枠移行＆ CPU 2 モード再生**:
  - `media/gpu_ring.rs`（`Rgba8FrameUploader`, `SHARED_RGBA8_RING_SLOT_COUNT = 6`）を新設し、うごイラとアニメーション WebP / GIF を動画プレイヤーと同じ 6 枠の D3D11 共有リングバッファへ統合してフレーム単位の GPU テクスチャ／NT ハンドル常駐を削減しました。
  - うごイラに CPU 2 モード再生（予算 `96 MiB` 以内は全フレーム CPU RGBA8 保持、超過時は先読み `12` フレームのストリーミング再生）および未キャッシュのソリッド 7z 向け縮小フォールバック安全弁（`256 MiB`）を導入しました。
  - `ANIM_RESIZER` の内部ワークバッファが `8 MiB` を超えた直後に自動解放するようにしました。
- **リーダーのページキャッシュ上限・先読み並列数の適正化と退避優先順位修正**:
  - `PREFETCH_WORKER_COUNT` を `4 → 2`、`PAGE_CACHE_LIMIT` を `16 → 12`、`PAGE_CACHE_MAX_BYTES` を `256 MiB → 144 MiB` に調整しました（`PREFETCH_AHEAD = 6` / `PREFETCH_BEHIND = 2` は維持）。
  - `retain_page_cache_by_distance` に `cache_retention_key` を導入し、退避優先順位を「表示中見開き → 前方先読み → 後方保持 → それ以前の履歴」に揃えて、先読み完了直後のページが過去履歴に負けて即座に破棄される重複デコード（スラッシング）を解消しました。
  - 実アプリ計測（`perf-log`、`32168` → `36124`）で `peak_alloc_mb: 405.64 → 290.26 MiB`（−28.4%）、`peak_ws_mb: 676.77 → 480.55 MiB`（−29.0%）、連続閲覧時の重複デコード 0 件、終了時 `live_alloc_mb: 0.94 MiB` / VRAM `0.00` を確認しました。また `36088`（`2160 px` 相当・`2456×2456` PNG + `1080×1080` `webp_anim` + うごイラ + `webm`）で `peak_alloc_mb: 279.94 MiB`（`2248` の 4 並列時 `402.44 MiB` から −122.50 MiB）、終了時 `live_alloc_mb: 0.93 MiB` / VRAM `0.00` を確認しました。
- **想定外メモリ残存の解消＆不透明 VP8 WebP の RGB デコード**:
  - 書籍クローズ時にリサイザ内部バッファと共有 GPU コンテキストを解放するようにし、`MITCHELL_RESIZER` も 800 万画素超または内部バッファ `8 MiB` 超で自動解放するようにしました。
  - 不透明な非可逆 WebP 静止画（`VP8`）を `wpd` から RGB（3ch）で直接出力し、後段 Mitchell リサイズ時の `alpha_buffer` 確保と 4ch 処理を省略しました。
- **本棚サムネイルの省メモリ化**:
  - 本棚サムネイルキャッシュ上限を `600 → 240` に引き下げ、横長表紙のデコード時中央クロップ（`240×340` 基準）を追加しました。
- **`perf-log` 診断拡張**:
  - `mem_diag` 等の診断出力を拡張し、`redb` ストアレジストリ・ペンディングサムネイル・GPU コンテキスト・リサイザの保持状況を計測可能にしました。

### 🐛 バグ修正
- **アニメーション WebP / GIF・うごイラの `1,920 px` 解像度上限を動画と統一**:
  - 動画（`wmf_player.rs`）と同様、`resolve_media_target_box` を用いて **GPU 共有リング経路では `1,920 px` で頭打ちにせず物理表示サイズをそのまま利用**し、`1,920 px` 上限は CPU フォールバック経路および `target_box` 未指定時のみ適用するよう修正しました（`96 MiB` CPU 予算／ソリッド 7z `256 MiB` 安全弁は維持）。
- **うごイラのウィンドウ拡大リサイズ追従・デバイスロスト時の GPU 判定リセット**:
  - `UgoiraResizeInfo` / `should_restart_ugoira_for_resize` を追加し、うごイラ表示中にウィンドウを拡大して出力解像度が実際に上がる場合のみデバウンス後に再起動するよう修正しました（縮小・元解像度済み・ソリッド 7z 予算上限到達時・CPU フォールバック `1,920 px` 上限到達時は不要な再起動を抑制）。
  - `Rgba8FrameUploader::try_upload_gpu` で D3D11 デバイスロスト・スロット作成失敗・`get_or_init() == None` 時に `self.gpu` を `None` へリセットし、`has_gpu()` が CPU フォールバック経路（`1,920 px` 上限）へ正しく切り替わるようにしました（次回フレーム以降で再取得を再試行）。

### 🔧 公開 API 追加 (`manga-core` `v7.2.0` MINOR)
- `MangaArchive::has_solid_blocks(&self) -> bool` / `MangaArchive::are_all_solid_blocks_cached(&self) -> bool` を追加しました。
- 診断用の `store::store_registry_stats() -> (usize, usize, usize, usize, usize)` を追加しました。

### 🧪 テスト
- `manga-core` 192 件（単体 187 / 統合 1 / doc 4）、`manga-viewer` 単体 114 件・E2E 全 18 件（`e2e_reader` 6 / `e2e_settings` 2 / `e2e_shelf` 7 / `e2e_ui_components` 3）の通過を確認しました。

### 🔧 依存関係
- 依存クレートの追加・更新はありません（`RUST_THIRD_PARTY_LICENSES` 同期不要）。

## [v2.17.0] - 2026-12-27

### ✨ 新機能 (`manga-core` `v7.1.0`)
- **アーカイブ内アニメーション WebP / GIF 対応**:
  - ZIP / CBZ / 7z / CB7 / EPUB 内の複数フレーム WebP / GIF を高速ヘッダ・コンテナ走査（`probe_pages_batch_with_cancel` / `detect_animated_image_format`）で自動検出し、リーダー上で見開きモード時も単独表示（`PageSpread::Single`）を強制して自動ループ再生するようにしました。
  - WebP は `wpd`（`Animation::Composited`）優先＋`image::codecs::webp::WebPDecoder` フォールバック、GIF は `image::codecs::gif::GifDecoder` による逐次キャンバス合成デコード（寸法・512 MiB 割当上限・2,000 フレーム上限付き）を採用しました。
  - 再生側は 96 MiB キャッシュ予算超過時のストリーミング自動移行、Windows での D3D11 共有テクスチャ／NT ハンドル数抑制（`MAX_CACHED_GPU_FRAMES = 128` 超過時は `CpuBgra` キャッシュへフォールバック）、0ms 遅延の 100ms 補正、最小化時の一時停止、リサイズ拡大時のキャッシュ再構築、D3D11 デバイスロスト時のストリーミング復帰に対応しました。
  - 32 MiB 超で一次プローブが仮判定（`is_animated = true`）となった静止画 GIF / WebP について、フルデコードで静止画確定した際に `animated_pages` 解除・プレイヤー停止・スプレッド再結合を行い、遅延プローブによる再登録を防ぐ `decoded_static_pages` ガードを追加しました。
  - 本棚・サムネイル・`MediaType`・`.redb` スキーマ・表紙設定は従来の通常静止画と同一のままです（単体 `.webp` / `.gif` 直接オープンおよび再生操作 UI は対象外）。

### 🔧 公開 API 追加 (`manga-core` `v7.1.0` MINOR)
- `archive::animated` モジュール（`AnimatedImageFormat`, `is_animated_image_candidate_entry`, `probe_animated_image_from_prefix`, `detect_animated_image_format`, `decode_animated_frames_streaming`）を追加しました。
- `PageProbeResult` および `MangaArchive::probe_pages_batch_with_cancel` / `decode_page_with_animation_flag` / `decode_page_timed_with_animation_flag` を追加しました（既存 `decode_page` / `get_dimensions_batch_with_cancel` の互換性を維持）。

### 🧪 テスト
- `manga-core` 185 件（integration 1 / doc 4）、`manga-viewer` 単体 110 件・E2E 全 18 件（`e2e_reader` 6 / `e2e_settings` 2 / `e2e_shelf` 7 / `e2e_ui_components` 3）の通過を確認しました。

### 🔧 依存関係
- 依存クレートの追加・更新はありません（`RUST_THIRD_PARTY_LICENSES` 同期不要）。

## [v2.16.1] - 2026-12-27

### 🐛 バグ修正・安定性強化 (`manga-core` `v7.0.0`)
- **一括リネーム・スワップ／チェーン時のデータ整合性修正**:
  - 一括リネーム結果を `HashMap` で一括反映し、`ManagedImageCache::rename_keys_batch` でスワップ／チェーン時のサムネイル上書き GC 破棄・書籍リスト重複を防止しました。
  - `FolderRedbStore::alias_many` をトランザクション内 2 段階化し、インメモリ `entries` 更新も含めてスワップ・チェーン時にサムネイル・メタデータ・dHash・書籍設定が欠損しないよう修正しました。
  - 第 1 段階の一時ファイルに非サポート拡張子（`.mvtmp`）を使用して監視・DB 汚染を防ぎ、ロールバック失敗で残留した一時ファイル（`BatchRenameOutcome.stranded`）を通知して実ディレクトリへ再同期するよう改善しました。
  - 一括リネーム後の選択状態・アンカー・フォーカス追従をソート・フィルタ再構築前に写像し、フィルタ外選択を除外するようにしました。
- **`.redb` ストア管理・キャッシュ操作の並行性修正**:
  - `remove_redb_store_if_empty` を追加して `path_open_lock` → `write_lock` 保持下で空判定・レジストリ解除・削除を原子化し、他スレッド保持時は `REDB_WEAK_STORES` を維持して `DatabaseAlreadyOpen` を防止しました。
  - `CACHE_OP_GATE`（読込共有／削除排他）と `flush_book_store_updates()` により、キャッシュ削除・保存先変更・起動時掃除と非同期 `.redb` 保持者（`BOOK_STORE_TX` / サムネイルワーカー等）を直列化しました。
  - キャッシュ保存先変更時に `std::fs::canonicalize` 正規化比較のうえで旧キャッシュディレクトリを削除するようにしました。
- **リーダー・メディア・画像処理の修正**:
  - 「次の本／前の本」キー長押し時に `is_opening_book` 完了を待つようにし、メモリスパイク等で表示が詰まった際のスキップ表示を防止しました。併せて別本オープン失敗時に前本表示へ留まる際の `current_book_path` を前本へ復元するようにしました。
  - `resize_raw_mitchell` 失敗時・`0×0`・バッファ長不一致時の `panic!` / `.expect()` を解消し、安全にフォールバックするようにしました。
  - `recover_stale_gpu_frames_if_needed` で `stop_ugoira()` を呼び、`ugoira_anim_gen` 未更新によるアニメーションループ並走競合を防止しました。
  - `PdfLazy` の後続ページ未対応フィルタ・失敗時に `lopdf` フォールバック（セキュリティエラーはそのまま伝播）を追加し、8-bit `/Indexed` 末尾パディング対応や `SMask` 異常時フォールバックを行いました。
  - `wmf_player.rs` のデバイスロスト時ソフトウェアフォールバックと動画二重展開を修正し、`ManagedImageCache::insert` での同一 `Arc` 上書き誤 GC 破棄を修正しました。
  - `PrefetchQueue` / `OpenBookQueue` の `in_flight` 解除に RAII ガードを導入し、`OpenFailed` 時の `app.rs` と `reader` の復帰契約を統一しました。
- **本棚・設定・UI・監視の修正**:
  - `handle_external_paths` に一括処理中・削除確認・一括リネームモーダル表示中のガードを追加しました。
  - `run_duplicate_detection` 世代不一致時の `is_checking_duplicates` 誤クリア、内部 FS 操作直後 1.2 秒間のウォッチャーイベント全破棄（単一キュー＋再 `stat` 遅延反映へ変更）、2 重起動 IPC 時の事前検証・キャッシュ削除中ガードを修正しました。
  - `TextInput` の IME 変換中キー伝播抑止・境界防御、外観設定プレビューの保存失敗時ロールバック、システムテーマ監視ループのエンティティ破棄時終了、Windows `copydata_wndproc` の NUL 終端除去・退避順修正を行いました。
  - `ConfigManager::new` の `Io` エラー時上書き消失防止、`orphan_by_fingerprint` 現存書籍除外、`rename_book_item` 単体動画メタ保持・上書き保護、`import_books` 一時名短縮・シンボリックリンク退避置換、サムネイル中間コミット失敗分の最終再試行（`failed_pending_by_db`）、`reader` 側ファイル名変換の `to_string_lossy()` 統一を行いました。

### 🔒 セキュリティ修正
- **PDF マルチフィルタ / 非 Flate ストリーム展開の上限徹底**: `lopdf::Stream::decompressed_content()` の無制限呼び出しを廃止し、多段フィルタ（最大 8 段）および `FlateDecode` / `ASCIIHexDecode` / `ASCII85Decode` / `RunLengthDecode` すべてに上限付き展開を適用、未対応フィルタを拒否しました。
- **`is_unc_path` の判定精度修正**: ローカル拡張長パス（`\\?\C:\...`）・デバイスパス（`\\.\...`）・`///...`・シェア欠落 `//?/UNC/nas` を誤判定しないよう修正し、小文字 `\\?\unc\server\share` を正しく UNC 判定するようにしました。

### ⚡ パフォーマンス改善
- **ソリッド 7z 再展開時のキャッシュ総量二重加算修正**: `cached_bytes_total` を差分更新に修正し、不要な再展開ループと退避を解消しました。
- **未キャッシュサムネイル生成・反映の最適化**: 画面外全冊の事前 JPEG 読込・デコード・即時破棄をやめて可視範囲のみオンデマンド読込に変更し、`CancelledSameFolder` 時の DB コミット済みメタデータ反映、サムネイル進捗キャッシュの増分更新・完了時更新、常駐ワーカープール化、`path -> index` 参照高速化を行いました。
- **その他の負荷軽減**: EPUB 高速サムネイル抽出の O(1) Early Exit 修正、`matches_search_tokens` の冗長な `display_lower` 生成削除、`page_rx` バッチ内 `recompute_spreads()` 集約、`decode_page_inner` ロック外デコード、`ShelfChangeEvent::Upserted` へのメタデータ同梱による重複 `stat` I/O 排除、削除確認・一括リネームモーダルの表示上限 200 件化（一括リネームはエラー行優先表示）およびプレビュー結果キャッシュを行いました。

### ⚠️ 破壊的変更 (`manga-core` `v7.0.0`)
- **`manga-core` 公開 API**: `ShelfChangeEvent::Upserted(PathBuf)` を `ShelfChangeEvent::Upserted { path: PathBuf, metadata: Option<(u64, u64)> }` へ変更しました。また `store::remove_redb_store_if_empty`・`watcher::BATCH_RENAME_TMP_PREFIX`・`watcher::is_batch_rename_temp_path` を追加しました。

### 🧪 テスト
- `manga-core` 173 件（`test_solid_sevenz_reextraction_keeps_cached_bytes_total_exact`・`detects_unc_paths` 拡張・`alias_many_handles_swap_and_chain_without_data_loss`・`test_commit_pending_thumbnail_chunk_isolates_failures_for_single_retry` 等）、`manga-viewer` 93 件（`rename_keys_batch_handles_swap_and_chain_without_gc_loss`・`swap_rename_preserves_distinct_redb_entries`・`held_nav_throttle_waits_for_open_book_and_spread_ready`・`deferred_watcher_queue_coalesces_and_prefers_rescan`・`re_stat_deferred_paths_reflects_current_disk_state`・`same_cache_dir_normalizes_relative_and_case_variants`・`batch_preview_display_rows_prioritizes_errors_above_limit` 等）、E2E 17 件、doc-test 4 件の通過を確認しました。

### 🔧 依存関係
- 依存クレートの追加・更新はありません（`RUST_THIRD_PARTY_LICENSES` 同期不要）。

## [v2.16.0] - 2026-12-27

### ⚡ パフォーマンス・メモリ改善 (`manga-core` `v6.2.0`)
- **`wpd` による WebP 高速デコード導入**:
  - `decode_image_bytes_checked` の WebP 経路へ `halidecx/wpd 0.2.0`（`rev = "32db2ea1"`, `BSD-2-Clause`, `fearless_simd` SIMD）を統合しました（非対応・軽微な構文逸脱時は既存 `image` クレートへ自動フォールバック）。
  - 事前寸法・画素数検証（`VP8X` 16,384px 超過時の実寸法エラー保持を含む）と `n_threads: 1` を適用し、実アプリ計測（`webp_vp8`）で平均デコード時間が `58.48 ms → 32.13 ms`（約 -45% / 1.82×、ログ `9748` では 314/314 件 100% `wpd` 動作）に改善されました。
- **非暗号化 PDF のゼロコピー遅延 `mmap` ロード・オンデマンド解決 (`pdf_lazy`)**:
  - 全サイズの非暗号化 PDF 向けにゼロコピー遅延 `mmap` ローダー（`ArchiveBackend::PdfLazy`）を実装し、リーダー表示およびサムネイル生成へ適用しました（非対応・破損・暗号化 PDF 時は既存 `lopdf` 経路へフォールバックし、サムネイル抽出の 2 パス読込閾値 16 MB はフォールバック側で使用）。
  - 画像 XObject 解決と `/Pages` ページツリー解決をオンデマンド化（`/Resources`・`/Rotate` 継承、3 スレッド並列安全、負キャッシュ付き）し、実アプリ計測で `.pdf` の `archive_open` が平均 `2.03 ms → 0.50 ms`（最大 `12.83 ms → 0.81 ms`、全件 1 ms 未満）に高速化されました。
- **`open_book` の並列 HDD スラッシング対策**:
  - 書籍切替の `open_book` 処理を専用単一スレッドの `OpenBookQueue` で直列化し、高速連続切替時の並列 HDD シーク競合を解消しました（実アプリ計測で最大並列 `1`・`queue_wait_ms` 最大 `0.02〜0.03 ms`）。
- **メモリ残留・ピーク肥大化対策**:
  - 初回 `open_book` 時にウィンドウ物理サイズヒントを反映し、元解像度バッファの一時確保を回避しました。
  - リーダーのページキャッシュ上限を `24 枚 / 512 MiB` → **`16 枚 / 256 MiB`** に適正化しました。
  - `REDB_STORES` に LRU 上限を追加し、複数フォルダ切替時のキャッシュハンドル肥大化を防止しました。

### ✨ 機能・診断ツール
- **構造化パフォーマンス計測 (`perf-log` feature、既定無効)**:
  - `MANGA_VIEWER_PERF_LOG`（ファイルまたはディレクトリ指定・書き込み可否チェック対応）で RAM / VRAM / 各処理時間を JSONL 記録する任意 feature を追加しました。
  - `page_load` の展開 / デコード / リサイズ分離、`img_fmt`（`webp_vp8` / `webp_vp8l` / `webp_anim` 判別）、`webp_decoder`（`wpd` / `fallback`）、キャッシュ件数、`dim_batch` の `req_id` / `ext` / `canceled` を記録できます。
  - 開発用分析スクリプト `scripts/analyze-perf-log.py`（`summary` / `dups` / `trace` / `diff`）を整備しました。

### 🐛 バグ修正
- **両開きモード・横律速時の左右ページ上下端揃え**: ウィンドウサイズが横ピッタリ・縦に隙間が出る両開き表示時に、左右画像の上下端を共通高さで揃えるよう修正しました。
- **縮小方向の不要なページ再デコード回避**: 縮小リサイズで十分な場合の不要なページ再デコードを防止しました。
- **`e2e_settings` キャッシュクリアテストのフレーク修正**: 自動再生成とのレースを解消しました。

### 🧪 テスト
- `manga-core` に `wpd` WebP デコード回帰テスト 7 件（寸法/画素数上限超過・奇数長 lossy `VP8 `・`VP8X` + `ALPH` フィルタ 0..3・メタデータ・末尾パディング欠落フォールバック・`webp_decoder` ラベル）および `pdf_lazy` の遅延ページツリー/XObject/並列解決テスト群を追加しました。

### 🔧 依存関係
- `wpd 0.2.0`（`git: 32db2ea1`, `BSD-2-Clause`）および `fearless_simd 1.4.0`（`Apache-2.0 OR MIT`）を追加し、`RUST_THIRD_PARTY_LICENSES` を同期しました。

## [v2.15.0] - 2026-12-26

### ✨ 新機能 (`manga-core` `v6.1.0`)
- **本棚の複数選択・一括削除・一括リネーム機能**:
  - `Ctrl`+クリック（トグル）、`Shift`+クリック / `Shift`+矢印・`Home`・`End`（範囲選択）、`Ctrl+A`（表示中を全選択）、`Esc`（解除）による複数選択に対応しました（検索・フィルタで非表示になった項目は自動解除）。
  - 複数選択中の右クリックメニュー（一括リネーム・選択解除・削除）および `F2` / `Delete` ショートカットからの一括操作に対応しました。
  - **一括リネームモーダル**: 文字列置換・接頭辞/接尾辞追加・一括表記整形・共通括弧トークン（`[...]` / `(...)`）編集の 4 モード、変更前後プレビュー、既存ファイル／バッチ内衝突チェック、およびスワップ・チェーン変更対応の 2 段階リネームを実装しました。
  - 一括処理中は `is_running_batch_op` と内部 FS アクション抑制により、ファイル監視による不要な再スキャンを防止します。
- **削除確認モーダルの刷新（1 件・複数件共通）**:
  - 1 件削除・複数件削除の両方を専用モーダルに統一し、長いファイル名も折り返し＋全件スクロールで確認しやすいファイル名一覧表示にしました（初期フォーカスは安全のため「キャンセル」）。
- **閲覧画面の背景色設定 (`manga-core` `v6.1.0` MINOR)**:
  - 設定画面（外観タブ）にリーダー背景色のプリセット（黒 / ダークグレー / グレー / 白）およびカスタム HEX 入力を追加し、`AppConfig` に永続化・即反映されるようにしました。

### 🧪 テスト
- `manga-viewer` に `shelf::batch_rename::tests`（5 件: 共通トークン抽出・置換/削除・衝突検出・接頭辞/接尾辞・2 段階スワップリネーム）を追加しました。

### 🔧 依存関係
- 依存クレートの追加・更新はありません（`RUST_THIRD_PARTY_LICENSES` 同期不要）。

## [v2.14.0] - 2026-12-25

### ⚡ パフォーマンス・メモリ改善 (`manga-core` `v6.0.0`)
- **ZIP/CBZ (`Deflated`) のロックフリー並列展開キャッシュ**:
  - `ArchiveBackend::Zip::locations` に `CachedZipEntryLocation`（`loc` + `deflated_span`）を導入し、`extract_page_bytes`・`extract_page_range`・`decode_page`・`get_dimensions_batch_with_cancel` で `Stored` だけでなく `Deflated` も `Mutex<ZipArchive>` をロックせず `mmap` スライスから直接展開・ヘッダ読取できるようになりました。
  - 実測（HDD ベンチマーク Tier 2 S1）で `4000×6000` Deflate CBZ の `scan` が `117.16 ms → 1.94 ms`（-98.3%）、`p0..4` が `571.99 ms → 383.63 ms`（-32.9%）、`100p` Heavy Deflate CBZ の `scan` が `27.23 ms → 9.97 ms`（-63.4%）に高速化されました。
- **ページデコードの 1 パス化・ゼロコピー化・PDF の PNG 往復排除**:
  - `decode_image_bytes_checked` を 1 パス化（JPEG は `zune-jpeg` 直接デコード、非 JPEG は `ImageReader::into_decoder()` → 寸法検証 → `DynamicImage::from_decoder()`）。
  - 7z の `decode_page` は `extract_page_bytes_arc` 経由で `Arc<Vec<u8>>` からコピーゼロでデコードするよう改善しました。
  - PDF に `decode_pdf_page_image` を追加し、生ピクセル／回転／`/SMask` 付きページの PNG エンコード・デコード往復と単純 JPEG のクローンを排除しました。
- **RGB8 / Luma8 → BGRA8 変換とうごイラ系デコードの最適化**:
  - `dynamic_image_to_render_image_fitted` の `Luma8` / `Rgb8` → BGRA8 変換を `vec![0u8; ...]` + `as_chunks_mut::<4>()` の `zip` ループへ変更し、実測で変換時間が **-30.3%〜-45.3%** 高速化されました。
  - `decode_bytes_to_visual_frame` を `into_decoder()` の 1 パスデコード＋Windows GPU 経路での元チャンネル数縮小後に RGBA8 変換する方式へ更新し、うごイラ 40 フレーム（`2000×2000`）の初回フレーム表示（`ttff`）が `52.12 ms → 29.10 ms`（-44.2%）、総デコード時間が `530.83 ms → 282.20 ms`（-46.8%）に改善されました。
- **リーダー UI 描画・イベント・先読み・寸法スキャンの最適化**:
  - 書籍タイトル（`BookNameParser::parse_fast`）を `open_book` 時にキャッシュし、`render()` 内の `config_manager.lock()` とキーヒント整形を HUD 表示時のみに限定しました。
  - カーソル自動非表示タイマーを単一タスク・デッドライン更新方式に変更し、`page_rx` 受信を最大 16 件バッチ取り込み＋必要時のみ `cx.notify()` へ削減しました。
  - `page_in_paired_spread` による `target_box_for_page` の O(1) 判定化、`PREFETCH_AHEAD` `4 → 6` / `PREFETCH_WORKER_COUNT` `3 → 4` 調整、および `spawn_dimension_scan` の段階チャンクスキャン（0p 除外・初回 16p・以降 48p）を実施しました。
  - Tier 2 S3（`4000×6000` 85ms 高速捲り）で読み込み待ち率 `8.0% → 0.0%`・`wait_p95` `73.05 ms → 0.00 ms` を達成しました。

### ✨ 機能・UX 改善（破壊的設定変更を含む）
- **本棚ソート順のフォルダ別保存とフォルダ履歴 10 件制限の撤廃 (`manga-core` `v6.0.0` MAJOR)**:
  - `AppConfig` からグローバルな `sort_order` を廃止し、`RecentFolderEntry` に `sort_order` を追加してフォルダ単位で並び順を記憶するよう変更しました（レガシー TOML 読み込み互換対応）。
  - フォルダ別設定（表示モード・ソート順）を保持するため、`recent_folders` の最大 10 件制限を撤廃しました。
- **グローバル表示モード設定の廃止と本棚ヘッダーボタン配置変更**:
  - `AppConfig` から `spread_mode` を廃止し、外観設定タブからグローバル表示モード項目を削除しました（未設定フォルダの既定値は見開き表示）。
  - 本棚ヘッダーのソートボタンと重複チェックボタンの配置を入れ替えました。

### 🧪 テスト
- `manga-core` に Deflated ZIP キャッシュ再利用・`decode_image_bytes_checked`・PDF 直接デコード・7z ゼロコピー `decode_page` の各テストを追加しました。
- `manga-viewer` に `decode_bytes_to_visual_frame` 1 パスデコード・`build_paired_spread_flags` / `compute_target_box_for_page` O(1) 整合性テストを追加しました。

### 🔧 依存関係
- 依存クレートの追加・更新はありません（`RUST_THIRD_PARTY_LICENSES` 同期不要）。

## [v2.13.0] - 2026-12-25

### ⚡ パフォーマンス・メモリ改善 (`manga-core` `v5.6.0`)
- **ZIP CRC32 検証の SIMD 高速化 (`crc32fast`)**:
  - `manga-core` の Stored / Deflate ZIP 検証で使用していたビット単位 CRC32 実装を `crc32fast`（`1.5.3`、`MIT OR Apache-2.0`）へ置換し、`pub fn compute_crc32` を追加しました。
  - 実測（HDD ベンチマーク `4000×6000` Stored PNG 68.7 MiB）で CRC32 計算が `321.65 ms → 1.65 ms`（約 195 倍）、抽出処理全体が `338.71 ms → 9.22 ms`（約 36.7 倍）に高速化されました。
- **`ArchiveBackend::Zip` の `archive.lock()` 競合解消**:
  - 非暗号化 Deflate エントリの展開および `get_dimensions_batch_with_cancel` の Deflate ヘッダ 2KB 展開・寸法解析をロック外へ移動し、1 ページごとの短時間ロック取得・即解放へ変更しました。
  - オープン直後の `dimension_scan` 同時競合（`4000×6000` Deflate CBZ）が `117.16 ms → 1.65 ms`（約 71 倍）に改善されました。
- **Stored ZIP のゼロコピーデコード**:
  - `MangaArchive::decode_page` が Stored ZIP エントリを `mmap` スライス上で直接 CRC32 検証・デコードし、`slice.to_vec()` の一時ヒープコピーを排除しました（`prefetched_page` キャッシュも参照）。
- **`RGB8` / `L8` のままの Mitchell 縮小（ピークメモリ半減・縮小約 2 倍高速化）**:
  - `dynamic_image_to_render_image_fitted` で縮小前の無条件 `into_rgba8()` 膨張をやめ、`ImageLuma8`（`U8`）・`ImageRgb8`（`U8x3`）のまま SIMD Mitchell 縮小し、縮小後バッファだけを `BGRA` 変換するよう変更しました（`RGBA8` / 透過画像は従来経路を維持）。
  - `4000×6000` 同時読み込み時のピークメモリ増加が `+488.7 MiB → +256.2 MiB`（約 -48%）、Mitchell 縮小時間が `37.34 ms → 18.85 ms`（約 2 倍高速）に改善されました。

### 🐛 バグ修正
- **両開き時の最終ページ中央単独表示統一**:
  - 両開き表示で最終ページが片側白紙ダミー付きの半面表示にならないよう、中央単独表示へ統一しました。

### 🔧 依存関係・ライセンス同期
- `manga-core/Cargo.toml` に既存 `Cargo.lock` 内の `crc32fast = "1.5"`（`1.5.3`）を直接依存として追加し、`settings/licenses.rs` の `RUST_THIRD_PARTY_LICENSES` へ同期しました（新規ダウンロード・外部クレート追加 0 件）。

### 🧪 テスト
- `manga-core` に `test_crc32_matches_reference_and_standard_vector` を追加しました。
- `manga-viewer` に `downscales_rgb8_and_luma8_without_expanding_before_resize` を追加しました。

## [v2.12.2] - 2026-12-25

### 🐛 バグ修正・パフォーマンス改善 (`manga-core` `v5.5.2` 据え置き)
- **静止画パイプラインを物理表示サイズ縮小（`CpuImage`）へ復帰**:
  - 元解像度 GPU 共有テクスチャ常時保持で発生していた高解像度漫画でのメモリスパイク・ストール・黒瞬断（`LOADING`）を解消するため、静止画は `fast_image_resize` 6.2 SIMD Mitchell で物理表示サイズへ縮小する O(1) 方式へ戻しました。
  - D3D11VA 動画再生（NV12 / P010 共有リング）およびうごイラ再生の `WindowsSurfaceHandle` 共有テクスチャ経路は引き続き維持し、うごイラには `target_box` 上限縮小（`gpu_cap_box`）を適用して小ウィンドウ表示時のモアレ再発を防ぎました。
  - リーダーのページキャッシュバイト予算上限を推定 **512 MiB**（枚数上限 24 枚）に調整し、未キャッシュページの容量見積り（`estimate_page_bytes`）を縮小後サイズ基準へ修正しました。
- **先読みキューの優先度制御・昇格ブロック解消**:
  - `flume::unbounded` + `prefetch_gen` キャンセル方式を優先度付き `PrefetchQueue`（`Mutex` + `Condvar`）へ置き換え、現在表示中ページの優先実行・待機中ジョブの昇格／パージ・旧書籍ジョブの即時破棄・デコード後の関連性再チェックを実装しました。
  - 長押しめくり時の `is_current_spread_ready()` 判定を `.any()` から `.all()` へ変更し、見開き片側のみロード済みの状態で次見開きへ進む挙動を改善しました。
  - `expected_fitted_dimensions` / `is_cached_frame_fresh_for_box` により、縮小後寸法が変わらない場合の不要な再デコードを回避しました。

### 🔧 依存関係・ライセンス同期
- `manga-viewer/Cargo.toml` の `[patch.crates-io]`（`gpui` フォーク 13 クレート）を `https://github.com/Kuromaro/gpui.git` のコミット `46ee1ede`（`SampleGrad` 非一様制御フロー修正・`MipLevels` SRV 対応済み）へピン留めし、`Cargo.lock` および `settings/licenses.rs` のハッシュ表記を同期しました。
- ※ `v2.12.1` タグは GitHub Immutable Releases 制約により再利用不可のため、本リリースを `v2.12.2` としています。

### 🧪 テスト
- `prefetch_queue_prioritizes_current_promotes_waiting_and_purges_stale_jobs` および `expected_fitted_dimensions_and_freshness_use_downscaled_target` を追加しました。

## [v2.12.0] - 2026-12-25

### ✨ 新機能・パフォーマンス改善 (`manga-core` `v5.5.2` 据え置き)
- **フォーク版 GPUI (`Kuromaro/gpui`) による Windows D3D11 共有テクスチャ描画 (`PaintSurface`) の実装**:
  - `gpui` / `gpui_renderer_d3d11` (`v0.3.0`) のフォーク版（`https://github.com/Kuromaro/gpui.git`）を `[patch.crates-io]`（コミット `9daf730b` 固定）で導入し、Windows でも DXGI 共有 NT ハンドル＋`IDXGIKeyedMutex` 経由の外部 D3D11 テクスチャを GPUI シーンの通常レイヤー（半透明 HUD・モーダル・`WindowControlArea` と同一 Z 順合成）として描画できるようになりました。
  - 専用 HLSL シェーダー（`surface_vs` / `surface_ps`、SRV スロット `t4` / `t5`）により、角丸・クリップ・UV クロップ・回転/反転・縮小時の 4×4 Mitchell フィルタ・NV12/P010 YUV→RGB 変換・ST.2084 PQ HDR→ACES トーンマッピング・市松模様背景合成に対応しました。
  - 共有リソースは `Weak<()>` 生存トークンにより自動回収され、デバイスロスト復旧時にもキャッシュが安全に再構築されます。
- **静止画・うごイラの GPU テクスチャ描画移行と省メモリ化**:
  - アプリ側専用の `ID3D11Device`（`GpuMediaContext`: GPUI と同一アダプタ LUID、`BGRA_SUPPORT | VIDEO_SUPPORT` + `ID3D11Multithread` 保護）を導入し、静止画・うごイラを元解像度 RGBA8 共有テクスチャとして直接アップロードする共通 `VisualFrame` 経路を実装しました。
  - ウィンドウリサイズ・表示モード切替時の CPU 再デコード・再リサイズおよび全画素 `RGBA→BGRA` スワップを撤廃し、ヘッドレス E2E テストや非対応環境では従来 CPU `RenderImage` 経路へ自動フォールバックします。
  - 高解像度漫画閲覧時のメモリ膨張を抑えるため、`page_cache` に枚数上限（24 枚）に加えて推定 **256 MiB** のバイト予算上限（現在表示中ページは保護）を導入し、アップロード時の一時複製（`to_rgba8` → `into_rgba8`）も削減しました。
- **動画 D3D11VA ハードウェアデコード＆4K/60fps ゼロコピー映像パイプライン**:
  - Windows Media Foundation（`IMFSourceReader`）に `IMFDXGIDeviceManager`（D3D11VA）を接続し、トリプルバッファ共有リング（NV12 / P010）経由で GPU 内ゼロコピー転送を行う再生経路を追加しました。
  - GPU 経路では `MAX_RENDER_SIDE = 1920` 上限を撤廃し、アパーチャ領域（`MF_MT_MINIMUM_DISPLAY_APERTURE`）の UV クロップおよび 10bit HDR（BT.2020 PQ）→ SDR トーンマッピングに対応しました。
  - `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` による高精度ペーシングと遅延フレームドロップ制御（連続ドロップ上限ガード付き）を実装しました。非対応環境では従来ソフトウェア RGB32 経路へ自動フォールバックします。

### 🐛 バグ修正
- **書庫内動画再生時のメモリ二重保持を解消**:
  - `run_playback_loop_auto` で `source.clone()` により書庫内動画バイト列（最大 200 MB）を再生中ずっと保持していた問題を修正し、`ArchivePage` / `File` はフォールバック時のみ再オープンするよう変更しました。
- **奇数寸法動画のリングバッファ再確保ループを修正**:
  - NV12 / P010 の偶数アライメント後サイズでテクスチャ寸法を比較するよう修正し、フォーマット変更時の `current_type` 更新漏れも解消しました。
- **コードレビュー指摘事項の修正**:
  - D3D11VA 共有リングバッファ（4 スロット化）で使用中スロットを上書きしないよう `WindowsSurfaceHandle::is_unique()` による空き判定を追加しました。
  - デバイスロスト復旧後に古い世代の `GpuSurface` が `page_cache`・`video_frame`・`ugoira_state` に残って空白表示になる問題を修正しました。
  - D3D11VA 初回フレーム前のフォーマット/リング再確保/コピー失敗をソフトウェアフォールバックへ倒すよう修正し、`Bytes` 経路の早期 drop によるデッドフォールバックも解消しました。
  - アパーチャ未設定時のマクロブロックパディング領域露出防止、`Surface::paint` の `uv_rect`/回転考慮、HDR フルレンジ（`Bt2020PqHdrFull`）・Mitchell クランプ境界補正、`WAIT_ABANDONED` 時の `ReleaseSync(0)`＋再オープン、256 MiB 予算に基づく先読み抑制、うごイラ第1フレームのヘッダ寸法先読みによる二重デコード解消を行いました。

### 🧪 テスト
- フォーク側 `gpui_renderer_d3d11` に、実 GPU 上で共有 `RGBA8` / `NV12` / `P010`（BT.2020 PQ HDR）描画・`uv_rect` クロップ・90 度回転・角丸・半透明 `Quad` 合成・`content_mask` クリップ・自動解放を検証する `render_to_image` テストを追加しました。
- `manga-viewer` に `classify_frame_timing_handles_wait_present_drop_and_cap`、`align_video_dimension_aligns_yuv_formats_to_even`、`compute_aperture_uv_rect_handles_crop_and_padding_fallback`、`classify_color_space_distinguishes_sdr_hdr_and_range`、`retain_page_cache_enforces_byte_budget_and_protects_current_pages` を追加しました。

### 🔧 依存関係・ライセンス同期
- `windows = "0.62"` の features に `Win32_Graphics_Direct3D`, `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common`, `Win32_Security` を追加しました（新規外部クレート追加 0 件）。
- `settings/licenses.rs` の `gpui` / `gpui_renderer_d3d11` / `windows` 表記を実構成に同期しました。

## [v2.11.4] - 2026-12-24

### 🧪 テスト基盤・品質改善 (`manga-core` `v5.5.2`)
- **GPUI ヘッドレス E2E テスト基盤の追加と主要フロー検証**:
  - `gpui` の `test-support` フィーチャー（`TestAppContext` / `VisualTestContext`）を `[dev-dependencies]` に導入し、本棚・リーダー・設定画面・UI 部品のヘッドレス E2E テスト 4 スイート（計 16 件）を追加しました。
  - 本棚（読込・リサイズ列数追従・検索/ソート/重複・F2 リネーム異常系/正常系・外部ドロップ取込・フォルダ選択・起動時の欠落履歴フォルダ非同期掃除）、リーダー（ダブルクリック遷移・HUD 戻る・ページ送り・隣接書籍切替・外部ドロップ・破損アーカイブ復帰・終了時保存・全画面閉じるフック）、設定（全 5 タブ・テーマ/言語切替・NG 検証/登録・キャッシュクリア確認）、UI 部品（`TextInput`・`ConfirmModal` 実描画クリック）をカバーしています。
  - `crates/manga-viewer` を `src/lib.rs` + 薄い `src/main.rs` 構成へ分離し、テスト時のみ Win32 API や常駐監視を差し替える `PlatformHooks` および `debug_selector` を追加しました。
  - ※ 追加依存（`proptest`、`futures-concurrency`、`postage` 等）は `[dev-dependencies]` のみであり、本番リリースバイナリおよび同梱サードパーティライセンス一覧には影響しません。
- **既存単体・結合テストの精査修正とリファクタリング**:
  - `manga-core` 側で、恒真アサーションの修正、`PENDING_META_TEST_LOCK` 共通化による並列競合解消、固定 `sleep` のタイムアウト付きポーリング化、実仕様に即した期待値・異常系補強、`layout.rs` の肥大テスト分割（8 テストへ分離）、`archive/tests.rs` の重複整理・早期 `drop` を実施しました。
  - `manga-viewer` 側で、`LocaleGuard` によるグローバルロケール競合防止、LRU 退避・NG エラー種別・文字数上限等の検証強化、本番経路 `apply_missing_recent_folders_cleanup_memory` の直接テスト化、`filter_third_party_licenses_from` 切り出しによる固定データ検証化、`define_icons!` マクロによる `IconName` 定義の一本化を実施しました。
  - ユーザー向け機能・UI 仕様の変更はありません。

## [v2.11.3] - 2026-12-23

### 🐛 バグ修正 (`manga-core` `v5.5.1` 据え置き)
- **検索絞り込み・解除時のカードフォーカス追従修正**:
  - 検索での絞り込み・解除・検索確定（Enter / 履歴・お気に入り選択）・コンテキストメニューからのキーワード検索・手動での検索語全削除（Backspace 等）において、フォーカス中の本が絞り込み結果に残っている場合は同じ本を追従維持するよう修正しました。
  - 選択中の本が絞り込み結果から外れた場合は先頭カードへ切り替え、解除時は絞り込み中にフォーカスしていたカード（0 件時は検索前のカード）を維持します。
  - 選択中の本を削除した場合のみ、先頭へ飛ばず削除前の位置付近を維持するよう調整しました。

## [v2.11.2] - 2026-12-23

### 🐛 バグ修正 (`manga-core` `v5.5.1`)
- **サムネイル縮小・JPEG パススルー判定の縦サイズ基準化**:
  - 横長画像が `240 × 340` の幅基準で小さく縮小され、本棚表示でぼやけていた問題を修正しました。縦サイズ（`340` px）を基準にアスペクト比を維持して縮小するよう変更し、縦が `340` px 以下の JPEG は幅が `240` px を超えても再エンコードせずパススルーします。
  - ※ 既存のキャッシュ済みサムネイルは、キャッシュクリア等で再生成するまで旧サイズのままになります。

## [v2.11.1] - 2026-12-23

### 🐛 バグ修正 (`manga-core` `v5.5.0` 据え置き)
- **重複チェック時の指摘バッジの多言語化対応**:
  - 英語表示時に重複チェックの指摘バッジ（サイズ一致／タイトル一致／表紙類似）が日本語のまま表示されていた問題を修正しました（`Same size` / `Same title` / `Similar cover`）。

## [v2.11.0] - 2026-12-23

### ✨ 新機能・UI 改善 (`manga-core` `v5.5.0`)
- **多言語化対応（日本語 / 英語）**:
  - 外部クレートを使用しない型安全な `i18n` モジュール（`ja` / `en`）を追加し、本棚・リーダー・設定画面・コンテキストメニュー・各種ダイアログ・`CoreError` 表示を日本語／英語に対応しました。
  - 設定画面の「外観・表示」タブに「言語 / Language」セレクタ（`System` / `日本語` / `English`）を追加し、即時保存・即時反映に対応しました。
  - デフォルトは `System`（Windows の表示言語が日本語なら日本語、それ以外は英語）で、英語表示時の件数表記は単数／複数形に対応しています。
  - `manga-core` の `AppConfig` に `language: Language` フィールド（`#[serde(default)]` で後方互換維持）を追加しました。
- **本棚カードの書名ホバーツールチップ**:
  - 本棚カードの書名にマウスホバーした際、元のファイル名を折り返しツールチップで表示するよう改善しました。
- **本棚カードのページ数バッジ表記の簡素化**:
  - ページ数バッジから `P` 表記を削除し、視認性を高めました。
- **閲覧画面の「本棚に戻る」ボタンのスタイル統一**:
  - 閲覧画面上部バーの「本棚に戻る」ボタンを他のアイコンボタンスタイルに統一しました。

### 🐛 バグ修正・リファクタリング
- **検索ボックス・ドロップダウンの操作性改善**:
  - 検索ボックスのアイコンやショートカット表記エリアのクリックでも入力フォーカスされるよう修正しました。
  - 検索ドロップダウンの表示高さとホイール伝播停止を修正しました。
- **リネーム候補ポップアップの制御改善**:
  - リネームダイアログの括弧サジェスト候補が別箇所のクリックで閉じるよう修正しました。
- **NG キーワード正規表現のコンパイル効率化**:
  - `manga-core` で NG キーワードの正規表現二重コンパイルを解消し、1 回コンパイルへ整理しました。

## [v2.10.0] - 2026-12-22

### ✨ 新機能・UI 改善 (`manga-core` `v5.4.0`)
- **閲覧画面の上部バーを本棚ヘッダーに統一**:
  - リーダー画面の上部バーを本棚ヘッダーのデザイン・操作感に統一し、全画面切替ボタンと終了（閉じる）ボタンを配置しました。

### ⚡ パフォーマンス・セキュリティ・依存クレート更新
- **`redb` を `5.0.1` へ更新（旧形式キャッシュ自動リセット対応）**:
  - `2.6.4` → `5.0.1` へ更新し、新規 DB サイズの大幅削減・並列読込および書き込みの高速化を取り込みました。
  - 既存の `redb 2.x` 形式キャッシュ DB を検知した場合はエラーで停止せず自動で削除（削除不可時は `.legacy.<ts>.bak` へ退避）し、`redb 5.0` 形式で新規作成します。
- **主要依存クレートの更新とサードパーティライセンス一覧（`licenses.rs`）の同期**:
  - `zip` (`9.10.0`)、`sevenz-rust2` (`0.25.0` → `0.27.0` / `lzma-rust2` `0.25.0` → `0.26.1`)、`quick-xml` (`0.37.5` → `0.42.0`)、`fast_image_resize` (`5.5.0` → `6.2.0`)、`lopdf` (`0.46.0` → `0.48.0`)、`rust_h264` (`0.2.0` → `0.6.1`)、`image` (`0.25.10`)、`zune-jpeg` (`0.5.15`) を最新化しました。
  - DoS 対策（`quick-xml` の重複属性/名前空間確保修正・`sevenz-rust2` の不正辞書サイズ事前拒否）および高速化（`fast_image_resize` の AVX2 畳み込み改善・`sevenz-rust2` 非ソリッド展開高速化）を取り込みました。
  - `quick-xml 0.42` の `&str` API（`archive/epub.rs`）および `lopdf 0.48` の `Object::Real(f64)`（`archive/pdf.rs`）へ追従しました。

## [v2.9.2] - 2026-12-22

### 🐛 バグ修正 (`manga-core` `v5.3.0` 据え置き)
- **設定ダイアログ・本カードの角丸部分のはみ出しを修正**:
  - GPUI の `overflow_hidden()` が角丸でクリップしない挙動に対応し、外枠のボーダー幅を差し引いた内側角丸半径を子要素に適用しました。
  - 設定ダイアログのヘッダー（`rounded_t(11px)`）、サイドバー（`rounded_bl(11px)`）、コンテンツスクロール領域（`rounded_br(11px)`）、および本カードの表紙サムネイル枠・画像（選択時 `rounded_t(8px)` / 非選択時 `rounded_t(9px)`）の角丸境界から下地や画像がはみ出さないようにしました。

## [v2.9.1] - 2026-12-22

### 📝 ドキュメント・ライセンス表記 (`manga-core` `v5.3.0` 据え置き)
- **UI アイコン（Lucide / Feather）の出典・ライセンス表記を追加**:
  - `README.md` / `README.en.md`、`src/ui/assets.rs`、および設定画面「アプリ情報」タブにサードパーティ製アセットとして Lucide Icons（ISC License / 一部 Feather 由来 MIT License）の著作権・ライセンス表記を追加しました。
- **README のライセンス URL を HTTPS 化**:
  - `README.md` / `README.en.md` のライセンス URL（`opensource.org/licenses/...`）を `https://` へ統一しました。
- **GitHub Issue テンプレートを追加**:
  - `.github/ISSUE_TEMPLATE/` にバグ報告用フォーム（`bug_report.yml`）および空白 Issue 無効化設定（`config.yml`）を追加しました。

## [v2.9.0] - 2026-12-22

### ✨ 新機能・UI 刷新 (`manga-core` `v5.3.0`)
- **Mica / Mica Alt ウィンドウ背景マテリアル対応**:
  - Windows 11 22H2（Build 22621）以降向けに `WindowMaterial`（`Mica` / `MicaAlt` / `Solid`）を追加し、設定画面の「外観・表示」タブから選択可能にしました（非対応 OS では自動でソリッドへフォールバック）。
  - テーマ手動切替時にも `DWMWA_USE_IMMERSIVE_DARK_MODE` を同期し、ウィンドウ枠やスナップ周辺の配色を一致させました。リーダー表示中は集中読書体験を維持するため不透明の純黒固定としています。
- **ヘッダー統合カスタムタイトルバー & 本棚ヘッダー整理**:
  - `TitlebarOptions::appears_transparent` と `WindowControlArea` を用いて OS タイトルバーを本棚ヘッダーへ統合し、ドラッグ移動・ダブルクリック最大化・Windows 11 スナップレイアウト・最小化/最大化/復元/閉じるボタンをネイティブ動作で実装しました。
  - フォルダを開く・見開き↔単頁・重複チェック・ソート・設定の各ボタンを `32×32px` 正方形アイコン＋ホバーツールチップ付きに統一し、役割別グループ配置・縦セパレーター・検索ボックス幅拡張（`250px`）・ドロップダウン位置の定数計算補正を行いました。
- **設定ダイアログの即反映対応**:
  - 下部フッター（キャンセル・保存）を撤去し、カラーテーマ・ウィンドウ背景・表示設定・キー/マウスバインド・NG キーワードを操作と同時に即時保存・反映する構成へ刷新しました（通常変更時はトーストなし）。
  - キャッシュ保存先の変更・標準戻しのみ、既存キャッシュ削除に伴う誤操作防止のため確認ダイアログを経由する安全設計としています。
- **サムネイル生成進捗インジケーター & 通知 UI 統一**:
  - バックグラウンドのサムネイル生成進捗を右下にピル表示し、デコード失敗時は専用フォールバックカードを表示するよう改善しました。
  - トースト通知とサムネイル進捗表示を右下の共通コンテナへ統合しました。

### 📝 ドキュメント
- README 用の本棚サンプル画像（`docs/screenshot-shelf.jpg`）を新 UI・Mica 対応版へ差し替えました。

## [v2.8.1] - 2026-12-22

### 🐛 バグ修正・リファクタリング (`manga-core` `v5.2.1`)
- **隅付き括弧（`【】`）を対象外に変更**:
  - キーワード抽出・カテゴリ分類・重複検出・リネーム補完・表記整形の括弧判定対象から `【】` を除外し、`[]` / `()` / `{}` / `（）` / `［］` の 5 種へ統一しました。
  - 併せてリネーム補完候補の収集でも `【】` を `[...]` へ正規化しないよう更新しました。
- **タイトル内・末尾丸括弧の判定精度向上**:
  - 重複検出（`extract_normalized_duplicate_key`）で、タイトル本体途中の括弧（全角・半角問わず）および分類・作者・パート以外の丸括弧をタイトルの一部として保持するよう改善し、`[XXX] YYYYYYZZZZ` vs `[XXX] YYYYYY（A）ZZZZ` や `[XXX] YYYYYY (A) (C)` vs `[XXX] YYYYYY (B) (C)` を不一致として判定できるよう修正しました。
  - カテゴリ別キーワード抽出（`extract_categorized_keywords`）で、末尾の角括弧（`[DL版]` 等）とその直前（または末尾）の丸括弧 1 つをタグ/NG 除外対象とし、タイトル途中の丸括弧（例: `[BBB] XXXX (D) (EEE, FFF) [DL版].zip` の `(D)`）をタイトルに保持するよう改善しました。
- **括弧定数・ヘルパーの共通化**:
  - `naming.rs` と `search.rs` に重複定義されていた `BRACKET_PAIRS` / `SEPARATOR_CHARS` を共通化し、指定括弧を除外してタイトル文字列を再構築する `rebuild_text_excluding_brackets` を導入して `search.rs` / `duplicate.rs` 間で統一しました。

## [v2.8.0] - 2026-12-22

### ✨ 新機能・パフォーマンス改善 (`manga-core` `v5.2.0`)
- **NAS / ネットワーク共有への耐性強化**:
  - UNC パス（`\\` / `//`）および Windows マップ済みリモートドライブ（`GetDriveTypeW` による `DRIVE_REMOTE`）を判定する `net_path` モジュール（`is_unc_path` / `is_network_path`）を追加しました。
  - ローカルではゼロコピー `Mmap` を維持しつつ、ネットワークパスでは `Read` ベースのメモリバッファ読込（`SharedArchiveData::Bytes`、上限 512MB）へ自動切替し、SMB 瞬断・スリープ復帰時の OS 例外（in-page error）によるクラッシュリスクを回避しました。
  - `find_missing_recent_folders` の先行除外対象をリモートドライブへ拡張し、オフライン時の履歴誤削除・タイムアウト待ちを防止しました。
- **初回サムネイル一括生成パイプラインの高速化**:
  - 事前取得済みメタデータ（`file_size` / `modified_time`）を受け取る `BatchThumbnailTarget` / `generate_thumbnails_batch_with_meta_cancellable` を追加し、本棚からの生成時に重複していた `fs::metadata` 呼び出しを排除しました（既存 `&[PathBuf]` API は後方互換ラッパーとして維持）。
  - CPU ワーカーの `try_recv` + 2ms スリープ待機を `Condvar` ベースの有界キュー（`BoundedWorkQueue`）へ置き換え、即時起床・高速キャンセルに対応しました。
  - 非 ZIP（PDF / 7z / 動画）の同時 I/O を上限 2 に抑える軽量セマフォ（`IoSemaphore`）と、ネットワークパスでの 2 スレッド先読みプロデューサーを導入しました。
  - 重複チェック前の事前一括生成（`spawn_duplicate_pregen_worker`）で 64 件ごとのチャンク分割を廃止し、単一パイプラインで処理するよう刷新しました（64 件ごとの `redb` 中間コミットは継続）。
- **大容量 PDF サムネイル生成の省メモリ化**:
  - `lopdf 0.46` の `LoadOptions::max_decompressed_size`（64MB）を設定し、オブジェクト/xref ストリームの展開爆弾防御を強化しました。
  - 16MB 超の大容量 PDF に対して 2 パスフィルタロードを導入し、Pass 1 でページ構造と先頭画像 ID（＋`/SMask`）を特定、Pass 2 で対象画像のみ本体を保持するよう改善しました（`rayon` 並列パース対応の共有 `RwLock` 管理、暗号化 PDF は 1 パス再利用）。
  - `/Subtype` 除去を全ページから先頭ページのみへ限定し、ロード直後のバッファ早期解放を追加しました。

### 🐛 バグ修正・監視堅牢化
- **フォルダ監視の一時エラー誤削除防止・UI スレッド I/O 解消**:
  - `ShelfWatcher` で `symlink_metadata()` が `ErrorKind::NotFound` の場合のみ削除イベントを送るよう修正し、一時的な通信エラーやアクセス拒否による誤削除を防止しました。
  - 更新イベントの `std::fs::metadata` 取得を監視スレッド側へ移動して UI スレッドのブロッキングを解消し、監視開始失敗時に手動更新（`F5`）を案内するトースト通知を表示するよう改善しました。

## [v2.7.1] - 2026-12-21

### 🔒 安全性・信頼性向上 (`manga-core` `v5.1.2`)
- **Windows `Mmap` 共有モード契約の厳格化**: `open_file_for_shared_read` を `FILE_SHARE_READ` のみ（`share_mode(1)`）へ修正し、`extract_first_zip_video_range` も経由するよう統一して外部変更・トランケート時の未定義動作リスクを解消しました。
- **PDF デコード安全性・正確性の改善**: `FlateDecode` + `DecodeParms`（PNG Predictor 10..=15 / TIFF Predictor 2 / Predictor 1）の上限付きストリーミング展開対応、8bit `DeviceCMYK` 色化け修正と画素値検証テスト強化、サブバイト画像の末尾パディング許容、`/SMask` 付き PDF サムネイルの白背景アルファ合成統一を行いました。
- **ソリッド 7z・単体動画・ZIP / EPUB の堅牢化**: ソリッド 7z の退避済みページ再要求時リトライと全ブロック横断 512MB キャッシュ退避、うごイラ 7z の偽 `ZipBombDetected` 回避、`extract_single_video_range` の空読み出しアンダーフロー修正、全 `zip.by_name` のエラー変換統一、EPUB Fast/Full モード間の表紙 `spine` 判定統一、`get_dimensions_batch_with_cancel` の `MAX_IMAGE_PIXELS` 検証統一を行いました。
- **`redb` ストア・ライブラリ管理の整合性強化**: `FolderRedbStore` の `write_lock` 徹底・`remove_many` ロック範囲短縮、`REDB_WEAK_STORES` 同期、`remove_keys_by_folder_hash_in_cache` による実パス削除および未ロード `.redb` 無効化対応、`rename_book_item` のファイル名・拡張子グループ・symlink 検証強化、外部リネーム時の `BookSettings`（`file_size` / `modified_time` フィンガープリント）自動引き継ぎ対応、インポート一時ファイル名衝突防止と symlink 保護、`delete_book_with_cache` / `ShelfWatcher` の `symlink_metadata` 対応、重複検出の巻数ガード改善、ルートパス正規化保護を行いました。

### 🐛 バグ修正・パフォーマンス改善
- **GPU テクスチャリーク解消と `O(1)` LRU キャッシュ化**: `TextureGcQueue` の上限超過時直接ドロップ切り捨てを廃止して `Window::drop_image` で段階解放するよう変更し、`ManagedImageCache` を世代番号付き償却 `O(1)` LRU へ刷新しました。
- **うごイラ・WMF 動画再生の安定化**: うごイラの 512 MiB メモリ予算超過時に面積比ダウンスケールを行うよう修正し、エラー時の `is_buffering` 固着を解消しました。WMF 再生でも PTS 逆行時のペーシング基準リセット、一時停止中の余剰フレーム送信抑止、`CURRENTMEDIATYPECHANGED` エラー伝播、サムネイル抽出時の二重縮小回避を実装しました。
- **本棚・リーダー・設定・UI の改善**:
  - 本棚: 可視範囲サムネイル優先デバウンス飢餓の解消、`ThumbnailReadyEvent` の `batch_gen` 照合、重複検出の `all_books` 変更競合・`is_checking_duplicates` 固着解消、事前生成の二重カウント防止、リネーム後の選択追従・候補抑制フラグ追加、D&D の部分失敗再同期・`OpenFirstDirectly` 選択復元・同名/symlink 衝突検出、監視イベントの単体動画メタデータ・選択追従、ドロップダウン背景の透過抑止。
  - リーダー: `auto_left_second_page == false` 時の保存済み `front_matter` 復元、`PageSpread::Single` のフル幅デコード化、寸法スキャン完了時・リサイズ時の再プリフェッチ、`spawn_book_store_update` の FIFO 直列化、`render` での `AppConfig` 全体クローン廃止。
  - 設定・OS 連携・共通 UI: `save_and_close` の `cache_dir_changed` 非同期化・失敗時ロールバック、`refresh_cache_size` の競合ガード、マルチモニタ混在 DPI での個別モニタ DPI 復元（`GetDpiForMonitor`）、`is_own_window_minimized()` の `HWND` キャッシュ、欠落履歴クリーンアップのロック外 I/O 化、固定テーマ時のレジストリ参照抑止、`Mitchell` `Resizer` の `thread_local!` 再利用、`TextInput` の左方向選択スクロール追従・IME 状態解除・`Ctrl+Alt` 非干渉化、モーダル背景の中クリック/サイドボタン遮断、トースト通知の最大幅・省略対応。

## [v2.7.0] - 2026-12-21

### ✨ 新機能・UI/UX 改善
- **各ダイアログのキーボード操作・フォーカス表示対応**:
  - 共通確認ダイアログ（本棚の削除確認・環境設定のキャッシュ削除確認）で、`←` / `→` / `Tab` によるボタン移動、`Enter` / `Space` による実行、`Esc` によるキャンセルおよびフォーカスリング表示に対応しました（初期フォーカスは危険操作では「キャンセル」、非危険操作では「確定」）。
  - 外部 D&D 追加モーダル（競合時の上書き／スキップ切替・移動／コピー／そのまま開く／キャンセル）および重複チェック前サムネイル生成モーダル（生成前の開始／キャンセル切替・生成中の中断）でも、`Tab` / `Shift+Tab` / 矢印キー / `Enter` / `Space` / `Esc` 操作に対応しました。
  - リネームモーダルで、補完候補非表示時の `Tab` / `Shift+Tab` によるテキスト入力欄と各ボタン間の循環移動・フォーカス表示に対応しました。
- **設定ダイアログのキャッシュフォルダ設定に SSD 推奨の注釈を追加**:
  - ストレージタブのキャッシュ保存先設定に SSD 推奨の案内を追加しました（`manga-core` は変更なしのため `v5.1.1` 据え置き）。

### 🐛 バグ修正
- **`TextInput` の再入による二重借用 panic を解消**:
  - リネーム欄の `Enter` / `Esc`、環境設定 NG キーワード入力欄の `Enter`、本棚検索欄の `Enter`（ドロップダウン候補選択時）・`Esc`（入力あり時）で発生していた `cannot read TextInput while it is already being updated` panic を修正しました。
  - `TextInput` の直接コールバック（`on_submit` / `on_escape`）を廃止し、`EventEmitter`（`cx.subscribe` / `cx.subscribe_in`）経由へ統一して構造的に再発を防止しました。

## [v2.6.2] - 2026-12-20

### 🐛 バグ修正・ドキュメント改善
- **Inno Setup インストーラーの日本語フォント明示指定**:
  - Windows サンドボックスなど非日本語システムロケール環境でインストーラー本文・ボタンが豆腐（`□`）になる問題を解消するため、`manga-viewer.iss` の `[LangOptions]` で日本語ダイアログフォントを `Yu Gothic UI` に明示指定しました（`manga-core` は変更なしのため `v5.1.1` 据え置き）。
- **必要環境への Visual C++ 再頒布可能パッケージ案内追記**:
  - `README.md` / `README.en.md` の必要環境に Microsoft Visual C++ 再頒布可能パッケージ (x64) の公式ダウンロードリンクと、`VCRUNTIME140.dll` エラー時の案内を追記しました。

## [v2.6.1] - 2026-12-20

### 🔒 セキュリティ修正
- **`zip` クレートを `9.10.0` へ更新 (`manga-core` `v5.1.1`)**:
  - Dependabot で報告されていた `zip` クレートの脆弱性 6 件（critical 2 / high 2 / moderate 2、修正版 `9.0.5`）を解消するため、`zip` を `2.6.1` → `9.10.0` へ更新しました。
  - `zip 9.x` の API 変更（`file_names()` の `Result<Cow<'_, str>, ZipError>` 化および `data_start()` の `Option<u64>` 化）に対応し、サードパーティライセンス一覧（`settings/licenses.rs`）も同期しました。

## [v2.6.0] - 2026-12-20

### ✨ 新機能
- **Inno Setup インストーラーの追加**:
  - Windows 向けの Inno Setup インストーラー（`manga-viewer-v*-windows-x64-setup.exe`）を追加し、インストール時に「現在のユーザーのみ（`%LOCALAPPDATA%\Programs`）」と「すべてのユーザー（`Program Files`）」を選択できるようにしました（日本語／英語 UI 自動選択、スタートメニュー登録、デスクトップショートカット任意選択、既存インスタンス起動検知）。
  - ファイル関連付け・右クリック連携は含まず、アンインストール時は `%LOCALAPPDATA%\MangaViewer` の設定・キャッシュを保持します。
  - 既存のポータブル版 `.zip` も引き続き配布し、`SHA256SUMS.txt` に両ファイルのチェックサムを記録します。
- **インストール版マーカー（`.installed`）の対応 (`manga-core` `v5.1.0`)**:
  - 実行ファイルと同階層に `.installed` マーカーが存在する場合、書き込み権限の有無にかかわらずポータブルモード判定をスキップし、`%LOCALAPPDATA%\MangaViewer` を使用するよう `StoragePaths::resolve()` を更新しました。

## [v2.5.2] - 2026-12-20

### 🐛 UI/UX 改善
- **書籍カードホバー効果の強化**:
  - 非選択カードのホバー時に外側 1px リング（`BoxShadow`）を重ね、レイアウトシフト 0 でフォーカス青枠（2px）と同じ太さに揃えました。
  - ホバー時にカードを 4px 上方向へリフトし、接地影・環境影の 2 層ドロップシャドウを適用することで浮き上がり感を強めました（ダーク／ライト両テーマ対応、`manga-core` は変更なしのため `v5.0.1` 据え置き）。

## [v2.5.1] - 2026-12-20

### 🔧 変更・リリース基盤整備
- **GitHub 公開準備および CI / Release 自動化**:
  - 日英ドキュメントを整備し、英語版 `README.en.md` を新規追加、`README.md` に言語切替リンク・Releases からの導入手順・SmartScreen 警告の注記を追加しました。
  - GitHub Actions ワークフロー（`.github/workflows/ci.yml` / `.github/workflows/release.yml`）を追加し、Windows ランナーでの `clippy` / テスト実行およびタグ push 時のポータブル zip・`SHA256SUMS.txt` 自動リリース添付に対応しました。
  - ビルド再現性の確保のため `Cargo.lock` を Git 追跡対象に変更しました。
  - `manga-viewer` および `manga-core` の `Cargo.toml` にメタデータ（`description` / `authors` / `repository`）を追記しました（`manga-core` の `Cargo.toml` 変更に伴い `v5.0.1` へパッチ更新）。
  - 開発リポジトリから GitHub へ `manga-viewer/` のみをクリーンに一方向同期するスクリプト（`scripts/sync-github.ps1`）を追加しました。

## [v2.5.0] - 2026-12-20

### ✨ 新機能
- **本棚・設定画面・各種ダイアログへの縦オーバーレイスクロールバー追加**:
  - 共通コンポーネント `ui/scrollbar.rs` を新設し、常時表示（控えめな半透明表示・ホバー／ドラッグ時強調）、つまみのドラッグ操作、トラッククリックによるシーク、大量冊数時の最小つまみ高さ保証、非スクロール時の自動非表示に対応しました。
  - **本棚グリッド**（`uniform_list`）に加え、**設定画面右ペイン**（タブ切替時の先頭リセット対応）、**最近開いたフォルダ一覧**、**検索履歴＆お気に入り一覧**、**右クリックメニューのキーワードサブメニュー**、**リネームモーダルのサジェスト候補**、**D&D インポートモーダルのファイル一覧** の全 7 箇所へ適用しました（ダーク／ライト両テーマ対応、`manga-core` は変更なしのため `v5.0.0` 据え置き）。

## [v2.4.1] - 2026-12-20

### 🐛 バグ修正・UI/UX 改善
- **フォルダ移動時のフォーカス・表示位置・検索状態の改善**:
  - フォルダ移動時（同一フォルダを「開く」等で選び直した場合を含む）に検索クエリをクリアし、ソート順最初の本へフォーカスおよび先頭スクロール（`ScrollStrategy::Top`）するように修正しました。
  - 「フォルダを開く」ボタン・履歴ドロップダウン・本棚およびリーダー画面へのフォルダ D&D からの移動後に、本棚グリッドへキーボードフォーカスを戻すようにしました。
  - `F5` 再読込・ファイルウォッチャー検知・D&D インポート後の再読込では、従来の選択復元および検索状態維持を保っています（`manga-core` は変更なしのため `v5.0.0` 据え置き）。

## [v2.4.0] - 2026-12-20

### ⚠️ 破壊的変更（v2 移行の一環）
- **設定・キーバインドの旧互換フォールバックおよび廃止済みフィルター項目の削除**:
  - `KeyBindings` の単一文字列／暗黙エイリアス互換デシリアライザ（`StringOrVec`、`deserialize_key_list_with_legacy_alias` 等）を削除し、素の `Vec<String>` に統一しました。
  - 既定キー名およびキー正規化を `"Left"` / `"Right"` / `"Up"` / `"Down"` / `"Space"` に統一し、旧 Web キー名（`"Arrow*"` / `" "` / `"spacebar"`）のエイリアス互換を削除しました。
  - `ViewMode` の `#[serde(alias = "Auto")]` および旧キャッシュ配置の自動移行（`migrate_legacy_cache_files`）を削除しました。
  - GPUI 版で廃止済みの `ImageFilterMode`、`AppConfig::image_filter`、`MouseAction::CycleFilterMode`、`KeyBindings::viewer_cycle_filter_mode` を削除しました。
  - 上記の公開 API・設定構造体の破壊的変更に伴い、`manga-core` を `v5.0.0` へメジャーアップデートしました。

## [v2.3.0] - 2026-12-20

### ⚠️ 破壊的変更（v2 移行の一環）
- **設定ファイルおよび `redb` 書籍個別設定の TOML 化（後方互換なし）**:
  - アプリケーション設定ファイルを `settings.json` から `settings.toml` へ移行し、`ValueAfterTable` 回避のため `AppConfig` のフィールド順を整理しました。
  - `redb`（`BOOK_SETTINGS_TABLE`）に保存される書籍個別設定（`BookSettings`）も JSON から TOML 形式へ統一しました。
  - 既存の `settings.json` および既存 `.redb` 内の JSON 形式 `BookSettings` レコードは自動読み込みされません（デフォルト値での開始／再判定となります）。
  - `manga-core` の公開型 `CoreError` に `TomlSer` / `TomlDe` バリアントを追加したため、`manga-core` を `v4.0.0` へメジャーアップデートしました。

### 🔧 変更・依存整理
- `manga-core` に直接依存として `toml = "0.8"` を追加し（`Cargo.lock` 上の既存 `toml 0.8.23` をそのまま解決）、`settings/licenses.rs` のサードパーティライセンス一覧へ追記しました。
- `manga-viewer` クレート側で未使用だった `serde_json` 依存を削除しました（`manga-core` のうごイラ `animation.json` 解析用依存は維持）。

## [v2.2.1] - 2026-12-20

### 🔧 変更・内部整理
- **クレート名および実行ファイル名の変更**:
  - アプリ本体のクレート名・ディレクトリ名を `manga-gpui` から `manga-viewer` にリネームし、ビルド成果物を `manga-viewer.exe` に統一しました。
  - これに合わせて `Cargo.toml`、`README.md` の起動・ビルド手順を更新しました（`manga-core` は変更なしのため `v3.0.0` 据え置き）。

## [v2.2.0] - 2026-12-20

### ✨ 新機能・UI/UX 改善
- **本棚グリッドレイアウトと最小ウィンドウサイズの改善**:
  - カード幅を `170px` 固定＋中央揃えとし、ウィンドウ幅に応じた列数上限を解除しました。
  - 最小ウィンドウサイズ（`1024×684` 論理 px）を設定し、ヘッダー（フォルダ選択欄・検索ボックス）の幅をスリム化して 5 列表示が収まるように調整しました。
- **可視範囲サムネイルの優先投入の強化**:
  - 未生成サムネイルの優先投入上限を `16` → `64` 冊に拡大し、`active_priority_uncached` 管理によるスクロール・リサイズ時の再投入制御を改善しました。

### 🐛 バグ修正
- **削除確認ダイアログのクローズ漏れ修正**:
  - 本棚で書籍削除を実行した後も確認ダイアログが画面に残り続ける不具合を修正しました。

### 📝 ドキュメント・テスト
- 現状の実装に沿わなくなった手動デバッグテスト項目を整理・削除しました（`doc/MANUAL_DEBUG_TEST_PLAN.md`）。
- `manga-core` の結合テスト（`tests/library_workflow.rs`）を新設し、`duplicate.rs` / `search.rs` / `watcher.rs` および `manga-gpui` 本棚ロジック（列数計算・優先サムネイル順序制御）の単体テストを拡充しました（合計 133 → 145 件）。

## [v2.1.0] - 2026-12-19

### ✨ 新機能
- **リーダーの Mitchell 物理サイズ縮小表示対応**:
  - 静止画・うごイラ・動画の各再生パスで、ステージの物理ピクセルサイズに合わせた Mitchell リサンプリング縮小を導入し、高解像度ページのモアレ軽減と描画品質を向上しました。

### 🐛 バグ修正
- **動画フレーム縮小時の RGB 黒潰れ修正**:
  - WMF 動画縮小処理で alpha=0 時に RGB が黒潰れする不具合を `use_alpha(false)` の指定により解消しました。

### ♻️ リファクタリング・内部品質改善
- **大規模ファイルのモジュール分割・テスト分離**:
  - `shelf/mod.rs`（`header.rs` / `card.rs` / `thumbnails.rs` / `watcher.rs` / `actions.rs`）、`settings/mod.rs`（`tabs/` / `ui_helpers.rs`）、`reader/mod.rs`（`loader.rs` / `stage.rs`）を責務別サブモジュールへ分割しました。
  - `manga-core` の `archive/mod.rs`・`library/mod.rs`・`archive/sevenz/mod.rs` のユニットテストを外部 `tests.rs` へ分離しました。
- **型整理・重複解消・Clippy 0警告化**:
  - 括弧パース（`find_leading_classification_idx`）・リーダー永続化（`spawn_book_store_update`）・サムネイルトークン非空判定（`non_empty_thumbnail_token`）を共通化しました。
  - `#[allow(clippy::too_many_arguments)]` 全10箇所および `#[allow(clippy::type_complexity)]` をパラメータ構造体（`SpreadLayoutOptions`, `ThumbnailBatchEntry`, `ThumbnailPutRecord` 等）へ置き換え、`cargo clippy --workspace --all-targets` の警告を 0 件にしました。
- **コアエンジンバージョン更新 (`manga-core v3.0.0`)**:
  - `LayoutEngine::calculate_spreads_full` および `FolderRedbStore::put_with_dhash` / `put_many` / `put_many_with_dhashes` の公開 API シグネチャ変更（破壊的変更）に伴い、`manga-core` を `3.0.0` へメジャーアップデートしました。

## [v2.0.0] - 2026-12-18

### 🚀 アーキテクチャ刷新（Rust + GPUI 0.3.0 ネイティブ UI 移行）
- **WebView2 (Tauri + Svelte) から Pure Rust + `gpui 0.3.0` (DirectX 11) へ完全移行**:
  - 36 種内蔵 SVG アイコン・カラートークン・64 段 Undo/Redo 付き `TextInput`・共通モーダル/トーストを備えたデザインシステムを構築しました。
  - 本棚（仮想スクロールグリッド、検索履歴/お気に入り連動、右クリックキーワード抽出、括弧サジェスト付きリネーム、D&D インポート、重複チェック & 事前一括生成、フォルダ監視）を移植・強化しました。
  - リーダー（中央ノド密着見開きステージ、冒頭自動判別、アイランド型フローティングピル HUD、RTL シークバー、うごイラ並列ストリーミング再生、Windows Media Foundation インライン動画再生、有界先読みプール、アトミック本切替）を実装しました。
  - 2 カラム設定モーダル（キー/マウス直接キャプチャ、システムテーマリアルタイム追従、NG ワード正規表現管理、OSS ライセンス一覧）および Windows 単一インスタンス `WM_COPYDATA` 転送・マルチモニタ補正・欠落履歴自動掃除を実装しました。
  - 旧 Tauri / Svelte / npm 関連ファイルを退役させ、ポータブル単一 `.exe`（`manga-gpui.exe`）へ一本化しました（`ImageFilterMode` / `G` キー画質補正および `Shift+F12` サムネイルモニターは設計方針により廃止）。

### 🔧 コアエンジン・ライセンス同期
- 内部コアエンジン `manga-core` のバージョンを `2.6.0` へ更新しました（重複検出・検索/リネームサジェスト・検索履歴/お気に入り連動等の機能追加）。
- サードパーティ OSS ライセンス一覧（`crates/manga-gpui/src/settings/licenses.rs`）を `Cargo.lock` の実構成に同期しました。

## [v1.20.2] - 2026-12-14

### 🎨 UI/UX 改善
- **ビューアー表示設定の UI と説明文の改善 (`SettingsModal.svelte`)**:
  - 「デフォルト表示モード」を「見開き表示で開く」の ON/OFF トグルスイッチに変更し、1ページ目の表紙単独表示・横長画像の全幅表示に加え、本ごと・フォルダごとの個別設定が優先される旨を明記しました。
  - 「袖・見返し自動判別（実験的）」を「見開きの開始位置を自動調整」へ改称し、実験的バッジを削除して見開きズレ防止の役割を分かりやすく整理しました。

## [v1.20.1] - 2026-11-28

### 🐛 バグ修正・UI/UX 改善
- **本棚ビューのフォーカス枠残留・検索表示遅延・フォルダ切替時サムネイル停止の修正 (`ShelfView.svelte`)**:
  - 検索絞り込み時のフォーカス枠残留および表示遅延・スクロール追従の不具合を修正しました。
  - サムネイル生成バッチ実行中に別フォルダへ移動した場合でも、移動先フォルダでサムネイル生成が継続するよう実行トークン管理（`activeBatchRunId`）を導入しました。
- **リーダー・モーダル UI の安定性・アクセシビリティ改善 (`ReaderView.svelte`, `SettingsModal.svelte`, `BookRenameModal.svelte`)**:
  - 高速ページ送り・書籍切替時の世代管理とレースコンディションを解消し、キーボード操作（設定画面サイドバータブ等）・フォーカス管理・ARIA 属性を全面改善しました。

### 🛡️ セキュリティ・堅牢性強化（コードレビュー指摘 214 件の包括修正）
- **境界防御・IPC/プロトコル検証の強化 (`archive/mod.rs`, `commands/*.rs`, `protocols/mod.rs`, `capabilities/default.json`, `lib.rs`)**:
  - パストラバーサルおよびシンボリックリンクの検証を強化し、カスタムプロトコルを `GET`/`HEAD` のみに制限しました。また、リリースビルド時の WebView2 開発者ツール・デフォルトコンテキストメニューを無効化しました。
- **ReDoS 対策および展開リソース保護 (`safe-regex2`, `naming.rs`, `archive/zip.rs`, `archive/sevenz.rs`, `archive/pdf.rs`)**:
  - 除外キーワード正規表現の安全な検証（`safe-regex2` 導入および Rust `regex` サイズ制限）、7z キャンセルガード（`AwaitedPageGuard`）、ZIP/7z/PDF の展開サイズ・エントリ数上限およびタイムアウト保護を強化しました。

### 🔧 内部品質・メンテナンス
- 内部コアエンジン `manga-core` のバージョンを `2.5.1` へ更新しました。
- サードパーティ OSS ライセンス一覧（`src/lib/appInfo.ts`）を最新の `Cargo.lock` / `package-lock.json` に同期しました。

## [v1.20.0] - 2026-11-27

### ✨ 新機能
- **単体 MP4 / M4V 動画ファイルの WebM 同等サポート (`archive/mod.rs`, `library.rs`, `commands/mod.rs`, `bookUtils.ts`)**:
  - `SupportedFormat` およびフロントエンドの `SUPPORTED_BOOK_EXTENSIONS` に `.mp4` / `.m4v` を追加し、単体ファイルの本棚スキャン・ドラッグ＆ドロップ追加・リネーム・HTTP `Range` ストリーミング再生・サムネイル生成（Pure Rust H.264 デコード＋WebView2 フォールバック）に WebM と同レベルで対応しました。
  - 内部コアエンジン `manga-core` のバージョンを `2.5.0` へ更新しました。

### 📝 ドキュメント改善
- **README 刷新 (`README.md`)**:
  - 「主な特徴」を現在の実装実態に合わせて簡潔化・同期し、「技術スタック」および開発・ビルド手順を最新化しました。

## [v1.19.1] - 2026-11-27

### 🎨 デザイン・アセット改善
- **アプリケーションアイコン刷新 (`app-icon.png`, `src-tauri/icons/`)**:
  - コミック紙面・斜めコマ割り・スクリーントーン風ドット・吹き出し・右下の青めくり（ドッグイヤー）をモチーフとした新デザイン（周囲透過・1024×1024 サイズ最大化）へ刷新し、Windows 用 `.ico` を含む全プラットフォーム向けアイコンアセットを再生成しました。

## [v1.19.0] - 2026-11-26

### ✨ 新機能
- **7z / CB7 アーカイブ対応 (`sevenz-rust2`, `archive/sevenz.rs`, `archive/mod.rs`)**:
  - Pure Rust 製 `sevenz-rust2` による `.7z` / `.cb7` アーカイブの展開・閲覧・サムネイル生成に対応しました（AES-256 / Bzip2 / PPMd 対応）。
  - ソリッド 7z アーカイブでも表紙最優先表示とザッピング時の即時中断耐性を確保しています。
- **設定画面「アプリ情報」タブ・ライセンス一覧ビューアー追加 (`SettingsModal.svelte`, `appInfo.ts`, `vite.config.ts`)**:
  - 設定画面に「アプリ情報」カテゴリーを追加し、アプリケーション本体および `manga-core` のバージョン、技術スタック、著作権表記の確認とワンクリックコピーに対応しました。
  - 本プロジェクトのデュアルライセンス（`LICENSE-MIT` / `LICENSE-APACHE`）全文のインライン展開表示、および Rust クレート / npm パッケージのサードパーティ OSS ライセンス一覧（区分フィルター＆キーワード検索対応）を実装しました。

### ⚡ パフォーマンス改善
- **うごイラ表示パイプライン高速化と 7z 二重展開の排除 (`ugoiraStream.ts`, `archive/sevenz.rs`)**:
  - うごイラ表示パイプラインを高速化し、7z アーカイブ読み込み時の二重展開を排除しました。

## [v1.18.1] - 2026-11-25

### ⚡ Fast-Cover（表紙最短表示）パイプライン改善
- **ZIP オープン時の全ページ Local File Header ランダムシーク廃止 (`archive/zip.rs`, `archive/mod.rs`)**:
  - `open_zip_archive_cached` / `open_zip_archive` の初期化時に全ページへ `by_index_raw` / `data_start()` でシークしていた処理を廃止し、末尾 Central Directory のメモリ情報（`zip.file_names()`）のみから目次を構築するよう変更（各ページの物理配置情報は初回アクセス時にオンデマンド解決・キャッシュ）。OS キャッシュ未載の初回オープン時のディスク待ちを解消しました。
- **`open_book` での表紙一発プリフェッチと二重解凍・ロック競合の排除 (`archive/mod.rs`, `commands/reader.rs`)**:
  - `prefetch_page_and_get_dimension` により、表紙（0 ページ目）のバイト列抽出・寸法取得・オンメモリ保持を 1 回で完了させ、直後の `manga-page://localhost/0` リクエストへ `ZipArchive` の Mutex ロック待ち 0ms・再解凍なしで即返却するよう最適化しました。
- **バックグラウンド袖判定タスクとの I/O・ロック競合排除 (`commands/reader.rs`, `protocols/mod.rs`, `archive/mod.rs`)**:
  - `open_book` 時に進行中の本棚サムネイル生成バッチを即時停止し、`current_archive` をバックグラウンドタスク起動より前に登録。さらに `notify_cover_served` / `wait_until_cover_served` により表紙のプロトコル配信完了（または最大 80ms）まで袖判定の 1 ページ目以降の解凍を待機させ、初めて開く本でも表紙が最短で表示されるようにしました。

## [v1.18.0] - 2026-11-25

### ⚡ パフォーマンス大幅改善
- **動画ストリーミング（HTTP Range）のゼロコピー範囲読込 (`single_video.rs`, `zip.rs`, `archive/mod.rs`, `protocols/mod.rs`)**:
  - 単体動画は `File::seek` + `take`、Stored ZIP 内動画は `Mmap` + `data_start()` により要求されたバイト範囲のみ直接切り出すよう刷新し、再生開始・シークごとの動画全体（最大 200MB）RAM 読込を廃止。
  - 単体動画サムネイルの 16MB 超過フォールバックも `Mmap` ゼロコピー参照へ変更。
- **ZIP Central Directory（目次）の再利用 (`archive/mod.rs`, `zip.rs`)**:
  - アーカイブオープン時に各エントリの物理位置情報と再利用用 `ZipArchive` を保持。Stored エントリはロックなしで直接スライス、Deflated エントリも目次再パースなしで展開するよう高速化。
- **一括サムネイル生成の逐次 I/O＋並列デコードパイプライン化 (`library.rs`, `zip.rs`, `archive/mod.rs`, `ShelfView.svelte`)**:
  - 1 スレッド逐次ファイル読込（HDD ヘッド移動を抑制）→ 最大 8 ワーカー並列デコード・リサイズ・RGB8 直接 dHash 算出 → 単一トランザクション一括 `redb` コミットの 2 段階パイプラインへ刷新。
  - フォルダ単位の `folder_hash` キャッシュおよび重複チェック前生成のバッチサイズ引き上げ（16 → 64 冊）を実施。
- **グローバルロック競合の解消 (`config.rs`, `store.rs`, `lib.rs`, `protocols/mod.rs`, `commands/library.rs`, `commands/settings.rs`)**:
  - `ConfigManager` のディスク書き込みをロック外へ分離し、`custom_cache_dir` 未変更時の不要な書き込みテスト・旧キャッシュ移行走査をスキップ。
  - `AppState` に `RwLock` の有効キャッシュディレクトリ参照を追加し、`REDB_STORES` も `RwLock`＋パス単位オープンロックへ変更して、設定保存・DB オープン中でも `manga-thumb://` 配信が阻害されないよう改善。
- **PDF サムネイル生成の PNG 往復廃止 (`pdf.rs`, `archive/mod.rs`)**:
  - FlateDecode や `/Rotate`・`SMask` 付きの PDF 先頭ページについて、PNG エンコード→再デコード往復を経ずにデコード済み画像から直接リサイズ＋JPEG 化するよう最適化。
- **うごイラ並列先読み・動画サムネイル並列化・リーダー共有 LRU キャッシュ (`ugoiraStream.ts`, `ShelfView.svelte`, `ReaderView.svelte`)**:
  - うごイラフレーム取得を最大 5 本の並列先読みウィンドウ化（省メモリな `StreamTarget` 設計は維持し、中断時は未消費 `ImageBitmap` を確実解放）。
  - `.webm` 動画サムネイルのキャプチャを `preload="metadata"` かつ最大 4 並列ワーカープール化。
  - リーダー画面に最大 12 ページの共有 LRU デコードキャッシュを導入して重複デコードを解消し、高速連打中断時の Promise 未解決リークを修正。
- **大規模本棚（数千〜数万冊）の検索・リネーム・重複検知 UI 最適化 (`bookUtils.ts`, `ShelfView.svelte`, `BookRenameModal.svelte`, `duplicateWorker.ts`)**:
  - 検索トークンの事前パース・大規模棚での 120ms デバウンス・`WeakMap` パス正規化キャッシュを導入。
  - リネームモーダルの重複判定を `Set` による O(1) 化し、大規模棚での括弧サジェスト辞書をアイドル時間に非同期構築。
  - 500 冊以上の本棚での重複検知を Web Worker（`duplicateWorker.ts`）へオフロードし、メインスレッドのフリーズを解消。

### ✨ UX・UI 改善
- **重複チェック前の全サムネイル生成進捗バーのリアルタイム更新 (`ShelfView.svelte`)**:
  - 64 冊単位の一括 DB コミットを維持したまま、`thumbnail-item-ready` イベントおよび動画キャプチャ 1 本完了ごとに進捗バーと件数が 1 冊ずつ滑らかに進むよう改善。
- **ボタン表記の明確化 (`ShelfView.svelte`)**:
  - 本棚ヘッダーの `[重複]` ボタン表記を `[重複チェック]` に変更。

### 📝 ドキュメント・開発環境
- 手動デバッグ用テスト項目一覧を追加し、`package-lock.json` 同期および E2E 型チェック（`tsc --noEmit -p tsconfig.e2e.json`）を導入。

## [v1.17.2] - 2026-11-21

### 🐛 バグ修正
- **設定モーダル「除外フィルター」タブのキーボードフォーカス修正 (`SettingsModal.svelte`)**:
  - 登録済み NG キーワードチップのフォーカス対象セレクタを `.modern-chip`（非フォーカス `div`）から `.chip-edit-trigger`（`<button>`）へ修正し、`ArrowDown` / `Tab` によるチップへのフォーカス移動および `ArrowLeft` / `ArrowRight` による操作を復旧。

### 🧪 テスト品質・保守性改善
- **単体テスト（Vitest / Rust）のリファクタリング**:
  - `components.test.ts` に混在していた純粋関数テストを `src/lib/*.test.ts`（`bookUtils.test.ts`, `layoutUtils.test.ts`, `inputBindings.test.ts`, `shortcutUtils.test.ts`, `api.test.ts`）へ分離・重複排除。
  - Vitest テストに `afterEach` クリーンアップ（DOM・ストア・モック・グローバル変数リセット）を追加し、タイマー計測テストの非決定性を排除。
  - Rust テストの一時ディレクトリ管理を `tempfile::tempdir()` へ統一し、`AppState`・アーカイブ生成テストヘルパーを共通化。
- **結合テスト（Playwright E2E / Rust IPC DTO）のリファクタリング**:
  - `e2e/fixtures/tauri-mock.ts` に `api.ts` の型定義を導入し、`request_thumbnails_batch`, `set_book_front_matter`, `rename_book`, `open_book`, `key_bindings`, `__TAURI_EVENT_PLUGIN_INTERNALS__` の IPC モック契約を本番仕様へ同期。
  - `setupApp` フィクスチャへ `pageerror` / `console.error` 共通監視を組み込み、肥大化していたスペックファイルから `ugoira-player.spec.ts` / `settings-modal.spec.ts` を分割。
  - `src-tauri/src/commands/mod.rs` に主要 IPC DTO（`BookDetails`, `BatchThumbnailResult`）の `serde_json` シリアライズ契約テストを追加。

## [v1.17.1] - 2026-11-20

### 📝 ドキュメント・コード品質改善
- **Rust (`manga-core` / `src-tauri`) のドキュメント・安全性コメント整備**:
  - `manga-core` に `#![warn(missing_docs)]` を導入し、クレート・全モジュール・公開 API の `rustdoc`（`///` / `//!`）および `# Errors` セクションを整備（`cargo doc` 警告 0 件を達成）。
  - 純粋ロジック（`BookNameParser::parse`、`natural_compare`、`LayoutEngine::calculate_spreads`、`normalize_folder_path`）に実行可能な Doctest（`# Examples`）を追加。
  - Rust ワークスペース内の全 `unsafe` ブロック（`Mmap::map`、Win32 API、WebView2 COM 呼び出し）に安全性の根拠を示す `// SAFETY:` コメントを付与。
  - `src-tauri` の `#[tauri::command]` 関数およびカスタムプロトコル（`manga-thumb://` / `manga-page://`）の IPC 契約仕様を明記。
- **フロントエンド (`src/lib` / `src/components`) の TSDoc 整備**:
  - `api.ts` の Tauri IPC ラッパー・型定義、各種ストア・ユーティリティ、および Svelte 5 コンポーネントの `$props()` インターフェースへ TSDoc（`/** ... */`）を付与。

## [v1.17.0] - 2026-11-19

### ✨ 機能改善・UX向上
- **重複チェック前の全サムネイル生成確認・進捗モーダル導入 (`DuplicatePreGenModal.svelte`, `ShelfView.svelte`)**:
  - `[重複]` ボタン押下時にフォルダ内の未生成サムネイル有無を事前チェックし、未生成がある場合は確認モーダル（未生成冊数 / 全冊数の表示）を表示してから全件生成を実行するよう改善（全件生成済みの場合は即座に重複モードへ移行）。
  - 生成中はプログレスバー・処理済み件数・失敗スキップ件数を表示し、「中断」ボタンで生成済みキャッシュを保持したまま通常モードへ安全に復帰可能に。
  - 重複モード中のバックグラウンド全件サムネイル生成を廃止し、通常モードと同じ可視範囲＋上下バッファのみの生成へ統一して重複閲覧中の負荷・引っかかりを解消。

### ⚡ パフォーマンス改善
- **統合重複検知アルゴリズムの高速化 (`bookUtils.ts`)**:
  - `detectDuplicateBooks` 内部ループでの Svelte 5 `$state` Proxy `get` トラップを排除し、必要フィールドを `Int32Array` / `Float64Array` / プレーン配列へ事前抽出するよう最適化。
  - `Uint8Array` ビットマスク化による大量 `Set` アロケーション削減に加え、Level 3（表紙 64-bit dHash 類似判定）にハミング距離先行チェックおよび鳩の巣原理に基づく Multi-Index Hashing（MIH）を導入し、大容量ライブラリでも重複モード移行を一瞬で完了できるよう高速化。

## [v1.16.0] - 2026-11-19

### ✨ 新機能
- **重複・類似作品検知フィルター (`ShelfView.svelte`, `bookUtils.ts`, `archive/mod.rs`, `store.rs`, `library.rs`)**:
  - 本棚ヘッダーの検索欄左側に独立したトグルボタン `[重複]` を追加し、3段階の統合アルゴリズムで重複・類似作品を抽出可能に：
    - **Level 1（サイズ一致）**: ファイルサイズ完全一致（ページ数矛盾なし）
    - **Level 2（タイトル一致）**: 正規化コアタイトル＋作者/サークル名一致（「前編」「後編」「上」「下」等のパート表記は括弧内外を問わず別作品として正確に区別）
    - **Level 3（表紙類似）**: 表紙サムネイルの 64-bit dHash（9×8 水平輝度勾配ハッシュ）ハミング距離による類似判定（単色無地除外・ページ数差ガード・シリーズ別巻/別パートガード付き）
  - 重複抽出時はサムネイル上部に2段構成（1段目: グループ番号 `#1`・ファイルサイズ、2段目: 該当したすべての条件のアイコン付きカラーバッジ）を表示。
- **リネームモーダルへの括弧内サジェスト補完＆ワンクリック表記整形 (`BookRenameModal.svelte`, `bookUtils.ts`)**:
  - `[` または `(` を入力すると、本棚内カタログから集計したサークル・作者・分類・タグ候補をドロップダウン補完（キーボード `↑`/`↓`/`Enter`/`Tab` 選択対応）。
  - 全角括弧・スペース・余分な空白をワンクリックで標準フォーマットへ整える表記整形ボタンを追加。
- **本棚からのエクスプローラー連携 (`commands/library.rs`, `ShelfView.svelte`, `BookContextMenu.svelte`)**:
  - 作品の右クリックメニュー「エクスプローラーで開く」および `Ctrl+E` ショートカットから、Win32 Shell API（`SHOpenFolderAndSelectItems`）により対象ファイルを選択した状態でエクスプローラーを起動可能に（既存ウィンドウ再利用・特殊文字/カンマ含むファイル名にも対応）。

### ⚡ パフォーマンス改善・バグ修正
- **サムネイルバッチ生成の即時キャンセル＆安定化 (`lib.rs`, `commands/library.rs`, `library.rs`, `store.rs`, `ShelfView.svelte`)**:
  - フォルダ移動・スクロール・リーダー遷移時に Rust 側バッチループを即座に中断し、I/O ロック待ちや旧フォルダ DB のメモリ残留を防止。
  - `loadLibrary` 完了時の偽スクロール判定（`isLoading` / `ResizeObserver`）を排除し、フォルダ切替直後に待ち時間ゼロでサムネイル生成を開始するよう改善。
  - バッチ生成時の dHash 二重 JPEG デコードおよび単色表紙の再バックフィルを排除。
- **メインスレッド描画最適化 (`ShelfView.svelte`)**:
  - `thumbnail-item-ready` 受信時の `requestAnimationFrame` ハンドラから `books = [...books]` 全件配列コピーと全件ループを廃止し、O(1) 要素差分更新およびバッチ完了時重複再評価へ改善（DevTools の `'requestAnimationFrame' handler took <N>ms` Violation 警告を解消）。
- **UI 不具合修正 (`BookContextMenu.svelte`)**:
  - 本棚コンテキストメニューで「絞り込み」以外の項目へホバー移動した際、開いていた絞り込みサブメニューを自動的に閉じるよう修正。

## [v1.15.2] - 2026-11-18

### 🐛 不具合修正
- **本番ビルドでのうごイラ再生時 CSP ブロック修正 (`tauri.conf.json`)**:
  - `app.security.csp` の `connect-src` に `http://manga-page.localhost` および `manga-page:` を追加し、`tauri build` による本番実行ファイル（`manga-viewer.exe`）で `ugoiraStream.ts` の `fetch()` がブロックされて画面が真っ暗になる問題を修正。

## [v1.15.1] - 2026-11-18

### 🛡️ セキュリティ・安定性・品質改善
- **IPC 入力検証・アクセス制御の強化 (`src-tauri/commands`)**:
  - `delete_book` の `thumbnail_path`、`import_books` の `source_paths`、`save_settings` のパス設定、および `remove_recent_folder` に対してパストラバーサル・UNC パス・キャッシュディレクトリ境界検証を追加。
  - `clear_cache` / `get_cache_size` を非同期（`spawn_blocking`）化し、`config_manager` ロックを解放してからディレクトリ操作を実行するよう改善。
  - `ShelfWatcher` 起動失敗時の監視状態巻き戻しおよび `Mutex` `PoisonError` 時のアーカイブ解放処理を改善。
- **パーサー・デコーダのパニック／OOM 対策 (`manga-core`)**:
  - EPUB XML パーサー（`epub.rs`）の非 ASCII 文字に対する UTF-8 境界外パニックおよび表紙挿入時の重複インデックス範囲外パニックを修正。
  - 画像・動画デコード前の寸法・画素数事前チェック（ImageBomb / OOM 対策）および `layout.rs` での `u32` 乗算オーバーフロー対策を追加。
  - PDF（`pdf.rs`）の 1/2/4bit vs 8bit Grayscale 判定順序修正、JPEG/PNG 埋め込み `SMask` の実寸法検証、SMask 付き JPEG の拡張子整合性修正、および Indexed カラー展開ヘルパーのリファクタリングを実施。
  - `store.rs` / `config.rs` / `library.rs` / `zip.rs` における `redb` コミットとオンメモリ索引の原子性確保、`FifoCache::remove` 肥大化防止、`ConfigManager::save` 一時ファイル競合解消、Windows `\` パス・`...` ファイル名対応を実施。
- **カスタムプロトコル・フロントエンドの改善 (`protocols/mod.rs`, `src/`)**:
  - `manga-page://` プロトコルで HTTP `Range`（`206 Partial Content` / `Accept-Ranges: bytes`）に対応し、動画シークの安定性を向上。`manga-thumb://` の `Content-Type` 動的判定およびエラーレスポンスヘッダを統一。
  - `ReaderView.svelte` / `ShelfView.svelte` のページ遷移・表紙設定・ドラッグ＆ドロップ時の非同期競合および `$effect` 過剰再実行を修正。
  - `ugoiraStream.ts` の初期化失敗・エラー時の `ImageBitmap` / `VideoEncoder` 解放漏れを修正し、`SettingsModal.svelte` / `BaseModal.svelte` のエラー通知とアクセシビリティ（`role="menuitem"`・`aria-label`・ボタン入れ子解消）を改善。

## [v1.15.0] - 2026-11-18

### 📄 PDF 対応の互換性・品質強化 (`manga-core`)
- **ページ `/Rotate` 回転補正と寸法入替 (`pdf.rs`, `archive/mod.rs`)**:
  - ページ辞書および `/Parent` 継承チェーンから `/Rotate`（90 / 180 / 270度）を取得し、抽出画像への回転適用および `get_dimensions_batch_with_cancel` における幅・高さの入れ替えに対応（見開きレイアウト判定を正確化）。
  - `rotation == 0` の JPEG は従来どおり再エンコードなしの直接パススルーを維持。
- **カラー空間・ビット深度の拡充 (`pdf.rs`)**:
  - `/ColorSpace /Indexed`（`DeviceRGB` / `DeviceGray` / `DeviceCMYK` ベースのパレットカラー）および 2bit / 4bit コンポーネント画像の展開に対応。
  - `/SMask`（ソフトマスク）の展開と RGBA8 アルファ合成に対応。
- **権限保護 PDF の自動復号と `lopdf` 0.46 更新 (`Cargo.toml`, `pdf.rs`)**:
  - `lopdf` を `0.34` → `0.46` へ更新し、AES-256（R=5 / R=6）を含む最新の暗号化・復号サポートを取り込み。
  - `load_mem` による自動復号と `is_pdf_encrypted` 判定の二重復号干渉を修正し、閲覧パスワードなし（権限保護のみ）の PDF を自動的に開けるよう改善（ユーザーパスワード必須 PDF は引き続き `EncryptedPdf` として保護）。
- **内部リファクタリング**:
  - 旧 `UgoiraPlayer` 用の未使用ヘルパー・キーバインド・テストを削除。

## [v1.14.0] - 2026-11-18

### ✨ うごイラの `<video>` タグによる WebCodecs + MSE ストリーミング再生統合
- **うごイラ再生基盤の刷新 (`ugoiraStream.ts`, `ReaderView.svelte`)**:
  - 専用の `UgoiraPlayer.svelte` を廃止し、他の動画ファイルと同じく `ReaderView.svelte` 内の `<video>` タグで再生するよう統合。
  - `WebCodecs (VideoEncoder)` ＋ `webm-muxer` ＋ `MediaSource (MSE)` を用い、ZIP 内のフレーム画像を先頭から逐次エンコードしながらストリーミング供給（VP9 優先 / VP8 フォールバック）。
- **解像度・フレームレート連動の動的ビットレート算出 (`ugoiraStream.ts`)**:
  - 解像度（`width × height`）と `animation.json` の平均 `delay` から算出した平均 fps（5〜60 fps クランプ）、およびコーデック係数に基づいてターゲットビットレート（1.5〜20 Mbps）を動的算出する `computeUgoiraTargetBitrate` を実装。
- **ザッピング耐性・プロトコル CORS 修正 (`protocols/mod.rs`, `ReaderView.svelte`, `ugoiraStream.ts`)**:
  - ページプロトコル（`handle_page_protocol`）のエラー応答（400/404/500）にも `Access-Control-Allow-Origin` ヘッダーを付与し、ザッピング時の `fetch` キャンセルに伴う CORS エラーを解消。
  - 作品切り替え時のストリーム停止（`stop()`）と解放（`dispose()`）を分離し、`renderedUgoiraBookPath` ガードにより切り替え直前の `0.webm` フォールバック（404）を防止。

## [v1.13.0] - 2026-11-14

### ✨ 方式Cによる冒頭レイアウト判定の統合・右細幅ページ右寄せ対応 & 操作割り当て設定の刷新
- **方式C（横長ページスキップ＋高速袖・見返し判定）と `FrontMatterSpec` レイアウトシステムの組み込み (`manga-core`, `src-tauri`, `layoutUtils.ts`, `ReaderView.svelte`, `store.rs`)**:
  - 従来の2ページ目固定型（`SecondPageType` / `hasSecondPageOffset`）を刷新し、`FrontMatterSpec`（`body_start`, `pair_prev_with_body`）ベースの見開きレイアウトシステムを再構築。
  - 1ページ目（表紙）をスキップしたあと、2ページ目以降の横長画像（帯・ピンナップ等）をヘッダ解像度取得のみでデコードせず単頁として次へ送り、最初に現れた縦長ページに対して高速袖・見返し判定（見返し2パス目早期break、袖8%/15%打ち切り）を実行する方式Cを採用。
  - `bodyStart >= 2` のケースも含め、フロントエンドのオンデマンドスプレッド計算（`resolveOnDemandSpread`）、シークバー解決（`resolveTargetPageFromScrubber`）、および「1ページ進む」（`resolveStepNextPageState`）がすべて `FrontMatterSpec` と整合するよう統一。
- **見開き右細幅ページ（袖等）の右寄せ・白地埋め (`layoutUtils.ts`, `ReaderView.svelte`)**:
  - 見開き2枚表示時に右ページが左ページ幅の 85% 以下である場合（カバー袖等）、左ページの描画サイズに合わせて右寄せ配置し、余白を白地（`#ffffff`）で埋める `computeNarrowRightPageFrame` および専用フレーム描画を追加。
- **表紙単独表示の固定化 (`config.rs`, `layout.rs`, `reader.rs`, `SettingsModal.svelte`, `layoutUtils.ts`, `ReaderView.svelte`)**:
  - 見開きモード時の1ページ目（表紙）単独表示を固定仕様とし、設定画面の「表紙の単独表示」項目および `single_cover` / `singleCover` 変数・分岐を削除。
- **操作割り当て設定の一元化・UI刷新 & 検索ショートカット強化 (`inputBindings.ts`, `SettingsModal.svelte`, `ShelfView.svelte`)**:
  - キー・マウス操作定義を `inputBindings.ts` へ一元管理化し、設定画面の入力割り当てをカテゴリー分類・項目拡充・2つ目キー（副キー）対応へ刷新。
  - 本棚ビューの検索ボックスへフォーカスするショートカットに `Ctrl+F` / `Cmd+F` を追加。
  - ZIP / ファイル一覧のソートにおいて Windows 自然順（`StrCmpLogicalW`）を適用し、記号先頭ファイル等の並び順を統一。

## [v1.12.0] - 2026-11-14

### ✨ 検索ワードのブックマーク（お気に入り）機能追加 & 非対応ファイルD&D無視対応 (Search Keyword Bookmarks & Ignore Unsupported D&D)
- **検索ワードのお気に入り（ブックマーク）機能 (`ShelfView.svelte`, `Icon.svelte`)**:
  - 検索欄内の `☆/★` ボタンから現在の検索ワードをお気に入りとして全フォルダ共通で永続保存（`localStorage`: `manga_viewer_search_bookmarks`）および解除が可能に。
  - 検索ドロップダウン上部に「お気に入り」、下部に「検索履歴」を統合表示し、検索履歴行の `☆` ボタンからの昇格や、`ArrowDown` / `ArrowUp` キーでの連続ナビゲーションに対応。
  - ドロップダウンの最大高さを調整し、お気に入りと検索履歴を合わせて20件までスクロールなしで一括表示できるよう改善。
  - お気に入りと検索履歴を相互排他で管理（登録時は履歴から削除、解除時は最新の履歴として復元、お気に入り登録済みワードは検索・選択時も履歴に再追加しない）。
- **本棚ビューへの非対応ファイルD&Dの安全な無視 (`library.rs`, `ShelfView.svelte`, `api.ts`)**:
  - 本棚ビューへ非対応形式のファイルがドラッグ＆ドロップされた場合、エラー表示やドロップモーダルを出さずに安全に無視するよう修正。

## [v1.11.2] - 2026-11-13

### 🔧 全ソースコードレビュー指摘事項の修正・リファクタリング & テスト再構築 (Code Review Fixes, Refactoring & Test Reconstruction)
- **セキュリティ・境界検証の強化 (`commands/mod.rs`, `protocols/mod.rs`, `config.rs`, `tauri.conf.json`)**:
  - `validate_book_path` / `validate_folder_path` にて `..` トラバーサルおよびリモート UNC パスを拒否するよう強化。
  - `manga-page://` の `video-preview` 配信時にコンテキスト照合（監視フォルダ・表示中書籍・最近使ったフォルダ）を導入し、任意ファイルの読み出しを遮断。
  - 大文字拡張子（`.PNG`, `.JPG` 等）のページインデックスパース対応、リリースビルドでの開発用オリジン CORS 許可制限、CSP 内の未使用 `asset:` ディレクティブ整理を実施。
  - `migrate_legacy_cache_files` が 16 桁 hex 名のキャッシュ DB（`.redb`）のみを移行対象とするよう制限。
- **Rust コアの堅牢化・メモリ効率改善 (`manga-core`)**:
  - `epub.rs` の XML 属性抽出でバイト列比較へ移行し非 UTF-8 境界スライスによるパニックを解消、OPF 解析結果型（`EpubOpfResult`）を型安全化。
  - `single_video.rs` の `extract_single_video_bytes` におけるサイズ上限超過エラー返却、先頭フレーム抽出時の段階読み込み導入。
  - `zip.rs` の動画サイズ上限定数統一、`archive/mod.rs` のバックスラッシュ区切り macOS システムファイル除外、`video.rs` の `ImageRef::new` によるゼロコピーリサイズ、`store.rs` の `BookSettings` 単独リネーム移行漏れ修正と `FifoCache` による保留キャッシュの FIFO 破棄化。
- **非同期処理・状態管理・ウィンドウ復元の改善 (`src-tauri`)**:
  - クリップボード操作・バッチパス検証・書籍ストア解決・履歴クリーンアップを `spawn_blocking` へオフロードし、Tokio ワーカースレッドおよび `config_manager` ロックの長時間占有を解消。
  - `reader.rs` のストア・キー解決ヘルパー共通化、`background_layout_task` の `abort()` 管理、`set_book_cover` / `save_thumbnail_data` の I/O ロック同期。
  - 最大化状態でウィンドウを閉じた際に通常サイズと座標を維持するよう修正。
- **フロントエンドの不具合修正・リーク防止・共通化 (`src/`)**:
  - `SettingsModal` の右クリック無条件抑止バグを修正（入力割り当て待機中のみ抑止）、`ErrorModal` / `BookRenameModal` のボタンフォーカス時 Enter 誤動作を修正。
  - `ShelfView` / `ReaderView` の非同期 `listen()` 解除レースコンディション対策、タイマーの `onDestroy` クリーンアップ、`BaseModal` / `ErrorModal` / `TextInputContextMenu` の表示中限定イベントリスナー登録化、`TextInputContextMenu` 状態管理の共通化（`textInputContextMenu.svelte.ts`）。
  - `App.svelte` の `System` テーマ動的追従・本リストフォールバック、`ShelfView` カードおよび `ReaderView` シークバーのアクセシビリティ属性追加、`UgoiraPlayer` のフレーム待機時ビジーループ緩和。
- **テストの再構築・拡充**:
  - 偽陽性となっていたパストラバーサルテスト（`test_protocol_query_book_path_validation`）を実在ファイルベースへ再構築し、マルチバイト XML・UNC パス・`FifoCache`・モーダルキーボード操作回帰等の単体テストを追加（Rust 96 件、Vitest 123 件、E2E 74 件通過）。

## [v1.11.1] - 2026-11-07

### 🐛 うごイラ作品経由ザッピングの安定化 & コードレビュー改善・テスト整合性向上 (Ugoira Zapping Stabilization, Code Review Refinements & Test Alignment)
- **うごイラ作品を経由した連続ザッピング時の停止・フォーカス暴走・誤エラーの解消 (`ReaderView.svelte`, `UgoiraPlayer.svelte`, `protocols/mod.rs`)**:
  - うごイラから次の書籍への遷移開始時に、進行中の全フレーム取得タスク（`AbortController`）およびアニメーションループを即時中断し、次書籍のロード完了まで書籍ナビゲーションキーの重複発火を遮断。
  - `ReaderView` と `UgoiraPlayer` 間で `isBookLoading` 状態および `lastKeyNavTime` を共有し、うごイラ作品でザッピングが停止したり、キーを押し続けた分だけ本棚フォーカスが進み続ける問題を根絶。
  - バックエンド側で `should_attempt_self_repair_open` を導入し、既に次の本へ遷移した後に届いた古い書籍フレーム要求による無駄なディスク再オープン（I/O・ロック競合）を防止。
  - 本棚復帰時や世代交代時の正常なキャンセル例外（`"Book opening cancelled"`）を検知し、誤ったエラーモーダルが表示されないよう改善。
- **多段モーダル表示時のキーイベント競合防止とフォーカストラップ一本化 (`BaseModal.svelte`, `focusTrap.ts`)**:
  - `BaseModal` に `modalStore.activeModalId` 判定を追加し、最前面のモーダルのみが `Escape` やキー操作を処理するよう制御。
  - モーダル内のフォーカストラップを `focusTrap.ts` の純粋ロジックに一本化し、重複実装を整理。
- **ネイティブクリップボード処理の堅牢化 (`clipboard.rs`)**:
  - Win32 API における `GlobalAlloc` 確保後、`GlobalLock` または `SetClipboardData` 失敗時に確実に `GlobalFree` を呼び出すメモリリーク防止ガードを追加。
- **UI実装とテスト・型定義の整合性向上 (`ShelfView.svelte`, `bookUtils.ts`, `tauri-mock.ts`, `layoutUtils.ts`)**:
  - 本棚カードのメディア種別バッジ描画を `getShelfBadgeInfo` 実関数呼び出しへ統一。
  - サポート外形式エラーメッセージのヒント文に `WebM (.webm)` を追記。
  - E2Eモック（`tauri-mock.ts`）のイベント・戻り値構造を実バックエンドと同期。
  - オンデマンド見開き移行に伴い不要となった旧方式の未使用ヘルパー関数を整理し、単体テストを現行稼働コードへ統合。

## [v1.11.0] - 2026-11-06

### ✨ 単体動画ファイル対応（MP4/M4V/WebM）& Pure Rust VP9 サムネイル & 本棚選択状態の単一情報源化 (Single Video Format Support, Pure Rust VP9 Thumbnail & Shelf Selection Unification)
- **単体動画ファイル（`.mp4`, `.m4v`, `.webm`）の本棚表示・インライン再生対応 (`manga-core`, `library.rs`, `video.rs`, `ShelfView.svelte`, `ReaderView.svelte`)**:
  - ZIPアーカイブ内の動画ページに加え、フォルダ直下に配置された単体の動画ファイル（`.mp4`, `.m4v`, `.webm`）を本棚の書籍一覧にシームレスに表示・管理し、ダブルクリックでビューアー内インライン再生（ループ・音声ミュート・操作バー）が可能に。
  - 本棚カード右下に動画再生マークバッジ（▶）を表示し、動画ファイルであることを視覚的に明示。
  - 巨大動画の無制限メモリ展開によるクラッシュを防ぐ `MAX_VIDEO_UNCOMPRESSED_SIZE` 安全ガードを適用。
- **Pure Rust VP9 / WebM 動画サムネイルデコードの追加 (`manga-core`, `video.rs`, `rvp9-decoder`)**:
  - `rvp9-decoder` クレートを導入し、外部バイナリ（ffmpeg等）に一切依存せず、Pure Rust のみで WebM (VP9) 動画の先頭キーフレームを瞬時に画像抽出・サムネイル生成するエンジンを実装。
- **ウィンドウ絶対座標基準のポインター監視によるリーダーUI表示の適正化 (`ReaderView.svelte`)**:
  - 動画やレターボックス（上下左右の黒帯余白）表示時において、コンテンツ描画領域の差異に関わらずウィンドウの最上端・最下端へのマウス移動を確実に検知し、上部バーおよび下部HUDが即座に表示されるよう改善。
- **本棚選択状態の単一情報源化（`selectedBookPath` 一本化）とモーダル開閉時のフォーカス巻き戻り解消 (`App.svelte`, `ShelfView.svelte`, `bookUtils.ts`)**:
  - `initialBookPath`（`lastOpenedBookPath`）と `selectedBookPath` の2重管理を撤廃し、最上位の `selectedBookPath` を単一情報源（Single Source of Truth）として `<ShelfView bind:selectedBookPath />` に一本化。
  - 名前変更ダイアログ、設定モーダル、削除確認ダイアログ等の各種モーダルを開閉した際、以前読んだ本へフォーカスが巻き戻ってしまう構造的不具合を根本解決。

## [v1.10.0] - 2026-11-03

### ✨ 本棚ビューの選択状態管理の単一情報源化 & 復帰描画・リサイズ安定性の抜本的改善 (Shelf Selection Redesign, Return Render Restoration & Scroll Anchoring Stabilization)
- **選択状態管理の単一情報源化（Single Source of Truth: `selectedBookPath`）と派生インデックス導出 (`bookUtils.ts`, `ShelfView.svelte`)**:
  - `selectedIndex` の生状態（`$state`）管理を撤廃し、選択中書籍のパス（`selectedBookPath`）からリアクティブに解決する派生値（`$derived` / `resolveShelfSelectionIndex`）へ全面移行。
  - 絞り込み検索中の書籍削除（`resolveSelectionAfterDelete`）や検索クリア時（`resolveSelectionOnSearchClear`）において、直前に選択されていた書籍（または全体リストにおける隣接書籍）へフォーカスが確実に追従・復帰するよう純粋関数で再設計。
  - 同一フォルダ再スキャン時（`resolveSelectionAfterScan`）の位置維持および別フォルダ切り替え時の先頭復帰を整理。
- **ビューアーから本棚復帰時（`becameActive`）の寸法再計測・スクロール同期およびサムネイル生成候補の適正化 (`ShelfView.svelte`)**:
  - 親コンポーネントが非アクティブ時に `display: none` で保持することによる復帰直後のコンテナ寸法 0px 化を検知し、`gridContainerEl.clientWidth` / `clientHeight` および `scrollTop` を即時再同期。
  - `measureGridMetrics()` および選択要素へのスクロール追従（`scrollSelectedIntoView()`）を実行してからサムネイル生成キューをスケジュールすることで、本棚復帰時のカード空白化バグおよび画面外サムネイルの誤優先生成を解消。
- **ウィンドウリサイズ時の Chromium Scroll Anchoring 干渉による自動スクロール暴走の抑止 (`ShelfView.svelte`, `bookUtils.ts`)**:
  - スクロールコンテナ（`.grid-container`）および仮想スクロールの上下スペーサー要素に `overflow-anchor: none;` を適用。
  - ウィンドウサイズを連続して変更した際に、カード幅・列数の再計算やスペーサー伸縮をブラウザが誤認してスクロール位置を加算し続ける正のフィードバックループ（無限連鎖）を完全に根絶。
  - リサイズ時や最小化時のゼロ除算・負数・非有限数ガード関数 `calculateGridColumns` を導入。

## [v1.9.0] - 2026-11-02

### ✨ 袖・見返し判定精度向上 & 1ページ進むシフト永続化 & パフォーマンス計測拡充 (Flap & Endpaper Detection Refinement, Step Next Page Shift Persistence, Performance Instrumentation)
- **袖・見返し自動判定の精度向上 (`layout.rs`, `classify_second_page`)**:
  - 横長画像（`width > height`）である場合、帯・ピンナップ・横長口絵などを考慮して即座に本文（`SecondPageType::Body`）と判定するルールを追加。
  - 見返し（`SecondPageType::Endpaper`）の判定ロジックを拡張し、従来の白地無地だけでなく、黒・黄色などの単色カラー無地（色差・分散の極めて小さいページ）も正確に見返しとして判定・除外。
- **2ページ目左単独表示時の1ページ進むシフト補正 & 永続化 (`layoutUtils.ts`, `ReaderView.svelte`, `commands/reader.rs`)**:
  - 2ページ目が本文判定等で左単独表示（左: 2枚目, 右: 白紙ダミー）されている状態で1ページ進む（`S`キー）を実行した際、次見開き（4-3）へ飛ばずに `[右: 2枚目, 左: 3枚目]`（"3-2"）へと自然にシフトして表示されるよう挙動を改善。
  - 1ページ進むの連続押下時でも偶奇基準（`hasSecondPageOffset`）を動的に反転・追従させ、その調整結果を `BOOK_SETTINGS_TABLE`（`set_book_flap_detection` IPC）に即時永続化。再度同じ本を開いた際も手動調整した見開きオフセット状態が維持されるよう改善。
- **パフォーマンス計測（`perf.ts`）の計測ポイント整理・拡充および計測不整合の修正 (`perf.ts`, `ReaderView.svelte`, `UgoiraPlayer.svelte`, `ShelfView.svelte`, `commands/reader.rs`)**:
  - 初回オープン時（`isFirstMount`）の `coverRender` 計測において、DOM更新後に画像のGPUデコード完了までを確実に待機（`waitForImagesDecoded`）してから完了記録するよう修正。
  - うごイラ作品（`UgoiraPlayer`）の初回オープンおよび書籍移動時にも `BookOpen` / `BookNav` を正確に記録するようコールバックを追加し、うごイラから通常マンガへの前後の本移動時も `BookNav` として正しく分類されるよう修正。
  - 前のページへ戻る際（`prevPage`）の先行寸法取得時間を `PageTurn` の `stages.predecodeCheck` に統合し、表示モード切替（`V`キー）時にも `PageTurn` を記録。
  - バックグラウンド袖判定（`SpreadsResolved`）において、Rust側のファイル抽出時間（`extract_ms`）、解析時間（`classify_ms`）、タスク合計時間（`flap_detect_ms`）を通知ペイロードへ追加し、内訳付きで詳細ログ・タイムライン記録。
  - 本棚（`ShelfView`）におけるフォルダスキャン時間（`LibraryScan`）およびサムネイルバッチ生成時間（`ThumbnailBatch`）の計測を `perf.ts` に統合。

## [v1.8.0] - 2026-11-02

### 🚀 ビューアー表示・レイアウトアーキテクチャの抜本的刷新 (Reader Flow Redesign, On-Demand Layout & Scrubber Alignment)
- **「インメモリ先行デコード（`img.decode()`）＋単一DOMステージ」への全面刷新 (`ReaderView.svelte`)**:
  - 従来の固定常駐ダブルスロット機構（A/Bスワップ: `slotSpreads[0/1]`, `activeSlotIndex`, スワップセーフティタイマー等）を全廃。
  - 次に表示する画像をメモリ上で非同期先読みし、ブラウザの画像デコーダー（`img.decode()`）でGPUデコードと実寸検証を完了させてから単一ステージ（`renderedSpread`）へアトミックに反映する構造へ刷新。
  - 黒画面露出（フリッカー）ゼロを維持しながら、DOM構造の大幅な簡素化、省メモリ化、およびWebM動画や単頁/見開き混在時の状態同期不整合を完全根絶。
- **キー長押しパラパラめくり間隔の半減（85ms）＆ 描画完了ゲート（`isSpreadRendered`）の導入 (`layoutUtils.ts`, `ReaderView.svelte`, `UgoiraPlayer.svelte`)**:
  - キー長押し時のリピート間隔を従来の180msから約半減となる **85ms**（秒間約11〜12画面）へ短縮。
  - 現在表示中の画像・表紙・うごイラ先頭フレームが画面上に完全に描画完了するまで次の遷移を実行しない「描画完了ゲート」をビューアーとうごイラプレイヤーの双方に徹底し、超高速パラパラめくり時でも画面スキップや破綻のない滑らかな読書体験を実現。単発キー押し時は75msのチャタリング防止ガードを適用。
- **事前スプレッド配列の廃止と「現在ページベースのオンデマンド見開き判定」への刷新 (`layoutUtils.ts`, `ReaderView.svelte`)**:
  - 書籍全体の全ページサイズを事前に走査してスプレッド配列（`activeSpreads`）を生成・逆算する仕組みを撤廃。
  - 現在の基準ページ番号とその場の画像属性（横長・動画・表紙・2ページ目オフセット）のみから1画面分の表示構成をオンデマンド決定する純粋関数 `resolveOnDemandSpread` へ統一。
  - 単頁モード（フォルダ設定）で開いた書籍の偶数ページが横長と誤認されて見開き切替が阻害されるバグを解消。
- **最終見開きで100%終端（`max`）に一致する高精度シークバー設計 (`layoutUtils.ts`, `ReaderView.svelte`)**:
  - シークバーの分母を不変の総ページ数（`total_pages - 1`）で完全固定し、遅い袖判定や途中の表示モード変更による目盛りのガタつきを排除。
  - 見開き2枚表示時は左ページ（到達ページ）の番号をシークバーの現在値（`getScrubberPageIndexForSpread`）とすることで、最終ページが見開き状態（左右2枚表示）のときでもシークバーのツマミが確実に左端（100%・`max`）まで進みきるよう改善。
- **ゼロIPCによる表示モード切替（`V`キー）および1ページ進む（`S`キー）のメモリ内即時再構成 (`ReaderView.svelte`)**:
  - バックエンドへの `open_book` IPC再要求を行わず、フロントエンドのメモリ内で 0ms でレイアウト切替を行い、裏で KVS に非同期保存。
  - 1ページ進む（`S`キー）も基準ページを `+1` するだけで以降の見開きペアが自然に1ページずれるシンプルな設計へ刷新。
- **バックエンド非同期タスクの軽量化（全ページ寸法走査の廃止）および競合・状態引き継ぎの改善 (`commands/reader.rs`, `protocols/mod.rs`, `App.svelte`, `layoutUtils.ts`)**:
  - オンデマンド見開き解決への移行に伴い、バックエンド `open_book` の非同期タスクで行っていた全ページ寸法走査ループを廃止し、2ページ目（1ファイルのみ）の袖判定に特化。袖判定キャッシュヒット時はバックグラウンドタスク起動自体をスキップ。
  - カスタムプロトコル `manga-page://` の自己修復オープン時、`active_book_path` との正規化パス照合（`should_store_repaired_archive`）を追加し、ザッピング直後の遅延リクエストによるアーカイブ上書き競合を防止。
  - ビューアー上で `G` キーにより切り替えた画質補正フィルター状態をセッション保持・同期し、通常マンガ（`ReaderView`）とうごイラ（`UgoiraPlayer`）間のザッピング移動時にも補正設定が維持されるよう改善。

## [v1.7.1] - 2026-11-01

### 🐛 WebM複数ZIPでのMediaType判定バグ解消 & サムネイル保存時の引数引き回し撤廃 (Multi-WebM MediaType Fix & Zero-Arg-Passing Architecture)
- **WebM動画が複数含まれるZIPアーカイブでのMediaType判定維持と本棚バッジ表示の正常化 (`archive.rs`, `ShelfView.svelte`, `commands/library.rs`)**:
  - 静止画がなく複数のWebM動画のみで構成されるZIPファイルにおいて、動画キャプチャ時にメディア種別が動画単体（`MEDIA_TYPE_VIDEO`）として上書き代入され、本棚に再生マーク（▶）が表示されていた不具合を解消。
  - 書籍の主属性である画像扱い（`MediaType::Image` (0)）のメタデータを正しく維持し、ファイル数（例: 「5」）の数字バッジが正常に表示されるよう改善。
- **オンメモリ保留バッファ（`PENDING_BOOK_META`）の導入による引数引き回しの完全根絶 (`store.rs`, `library.rs`)**:
  - 静止画サムネイルが存在しない動画アーカイブのスキャン時、ZIP展開時点で確定したメタデータ（`page_count`, `media_type`）をバックエンド側の一時保留バッファへ保持し、`thumbnail-item-ready` イベント経由でフロントエンドへ先行通知。
  - フロントエンドから動画フレームキャプチャ結果を保存する際、フロント・バックエンド間で `media_type` や `page_count` を引数として引き回す（たらい回しにする）ことなく、バックエンド自身が確定メタデータを自動解決。
  - redb KVS への保存はサムネイル画像とメタデータを同時に 1 回のトランザクション（1 回の `fsync`）でアトミックコミットし、HDD へのシーク競合防止とデータの完全整合性を両立。
- **手動表紙設定時（`set_book_cover`）のメタデータ維持 (`commands/reader.rs`)**:
  - リーダー画面からの手動表紙更新時も自動解決パイプライン（`save_thumbnail_bytes_with_options`）を使用し、既存のページ数やメディア種別を確実に維持して保存するよう整合。

## [v1.7.0] - 2026-10-31

### ✨ ビューアー操作時のカーソル自動非表示・本棚バッジ簡素化・アーカイブ上限拡張 (Auto-Hide Cursor, Badge Refinement & 200MB Entry Limit)
- **ビューアー閲覧中のキーボード操作時およびアイドル時のマウスカーソル自動非表示 (`ReaderView.svelte`, `layoutUtils.ts`)**:
  - キーボード操作（ページ送り等）時、画面中央のカーソルを即時に非表示化（`cursor-hidden` クラス適用、`cursor: none !important;`）。
  - マウス操作停止時、約2.5秒経過でカーソルを自動非表示にして作品への没入感を向上。
  - マウス移動（1px以上）で即座にカーソルを復帰・再表示。
  - 上部・下部バー等のUIエリアにマウスカーソルが位置している間は非表示化を保留し、操作性を維持。
- **MediaType判定規則の改修と本棚バッジのページ表記簡素化 (`archive.rs`, `bookUtils.ts`, `ShelfView.svelte`)**:
  - 本棚カード右上のバッジ表記から冗長な「P」サフィックスを廃止し、数字のみ（例: 「32」）のすっきりとしたデザインへ改修。動画作品は「VIDEO」バッジを維持。
  - アーカイブ内のメディア種別判定を改善し、動画・静止画混在時でも作品の主属性に応じた適切なMediaType判定を実現。
- **アーカイブ展開の安全上限サイズを一律200MBへ拡張 (`archive.rs`)**:
  - アーカイブ（Zip/Cbz/Epub/Pdf）内のエントリ展開安全上限サイズを、静止画・動画問わず一律200MBに拡張。高解像度動画や大容量画像を含む書籍も安全かつ確実に閲覧可能に改善。

## [v1.6.4] - 2026-10-30

### 🐛 動画ページ移動時のスロット要素化け解消 & クエリデコード改善 & うごイラ遷移の安定化 (Video Navigation Fix, Query Percent-Decode & Ugoira Slot Sync)
- **動画ページ（.webm）を含む書籍から次の本への移動時に発生する 400 エラーの解消 (`protocols/mod.rs`)**:
  - カスタムストリーミングプロトコルハンドラーにおいて、クエリパラメータ `p` のパーセントデコード（URL デコード）処理を修正。スペースや全角文字、URL エンコードが混在するファイルパスでも正確にデコードし、400 Bad Request やファイル探索失敗を根絶。
- **スロットごとの独立した動画ページ判定 (`slotVideoPages`) による要素化けの根絶 (`ReaderView.svelte`)**:
  - スロット内の各ページが動画か否かを判定する `slotVideoPages` をダブルスロットごとに個別配列（`[number[], number[]]`）として完全分離管理。新書籍のロード中やスワップ過渡状態でも古い動画ページ情報が混入せず、動画ページが `<img>` タグとして誤レンダリングされる現象を完全防止。
- **うごイラ作品から通常漫画への遷移時における表紙の即時スロット割り当て (`ReaderView.svelte`)**:
  - うごイラ作品（`UgoiraPlayer` 表示中）から漫画作品への前後の本移動（`PageDown` / `PageUp`）時、メディア種別切替（`isFromUgoira && !isToUgoira`）を検知してスロット0（`slotSpreads[0]`, `slotBooks[0]`, `slotVideoPages[0]`）に新書籍の表紙スプレッドを即座に確定初期化し、`activeSlotIndex = 0` に即時切り替えることで、表紙画像が遅延・欠落なく即時表示されるよう改善。
  - `prepareSpreadTransition` 内でのスロット配列更新時、配列全体を再代入することで Svelte 5 のリアクティビティを確実化。
- **`UgoiraPlayer` の非同期画像リクエスト競合解消 & パッシブ wheel の導入**:
  - 不要になった直前のフレーム取得リクエストを `AbortController` で安全に中断し、競合時のサイレント処理を徹底。
  - スクロールブロッキング警告を防止するため、ホイールイベントリスナーへ `{ passive: true }` を適用。
- **本棚における Svelte 5 `ownership_invalid_mutation` 開発時警告の解消 (`ShelfView.svelte`, `App.svelte`)**:
  - `ShelfView` の `config` prop を `let { config = $bindable(null), ... }` とし、`App.svelte` 側で `bind:config={config}` を指定して双方向バインディング化。フォルダ表示モード（見開き/単ページ）のトグル操作時に警告が一切出力されないクリーンな設計へ改善。

## [v1.6.3] - 2026-10-29

### 🐛 見開き表示時の横長画像ページ送りスキップ解消 & ゼロオーバーヘッド整合レイアウト (Landscape Navigation Fix & Zero-Overhead Layout Sync)
- **Rust バックエンド整合スプレッド計算エンジン (`calculateSpreads`) の導入**:
  - 見開き表示設定時、画像ロード時に横長判定された際に局所分割のみを行っていたことで後続ページの見開き偶奇ペアリングが崩れる問題を解消。
  - Rust 側のレイアウトエンジン（`LayoutEngine::calculate_spreads_full`）と 100% 同一の規則で全スプレッドを整合再計算する純粋関数 `calculateSpreads` を実装。横長画像の手前ページを単独化し、後続ページを正常な見開きペアとして整列。
- **読書基準ページ維持による先行ページスキップ（DOM破棄）の根絶**:
  - 見開き内で進む側の左ページが横長と判明した際、横長ページのインデックスへ短絡ジャンプして手前の右側ページが DOM から強制 unmount 破棄されてスキップされていた不具合を修正。
  - 順方向・逆方向のページ送り方向（`lastPageTurnDirection`）に応じた読書基準ページを維持し、全ページが1枚も漏れず順次表示されるよう改善。
- **確定スプレッド通知 (`book-spreads-resolved`) との安全なマージ (`extractLandscapePagesFromSpreads`)**:
  - バックグラウンド走査完了時に Rust から通知されるスプレッドと、クライアント側で判明した横長ページ一覧（`knownLandscapePages`）をマージし、未検出スプレッドによる上書き巻き戻しを完全に防止。
- **表紙表示速度（`perf.ts` / Fast-Cover）へのオーバーヘッド 0ms 厳守**:
  - Rust バックエンド側には一切の追加走査やブロッキング処理を導入せず、Fast-Cover（0.02秒オープン）の最高速パイプラインを 100% 維持。

## [v1.6.2] - 2026-10-29

### 🐛 見開き設定時の横長画像2枚表示解消 & 表紙表示性能保護 (Landscape Spread Display Fix & Fast-Cover Protection)
- **見開き設定時における横長画像の常時単独全幅表示セーフガード (`handleImageLoadedInSlot`)**:
  - 見開き表示設定（`Spread` モード）時、表示対象の画像が横長（幅 > 高さ、比率 > 1.15）である場合に隣のページとペアに組まれて左右に2枚並んでしまう不具合を解消。
  - 画像読み込み時（`onload`）に物理寸法からアスペクト比を即座に判定（`isLandscapeDimensions`）し、見開きペアから単独全幅表示（`single`）へ動的に分割・正規化（`normalizeSpreadsForLandscapePage`）するクライアント側セーフガードを実装。
- **表紙表示性能（`perf.ts`）の完全保護と二重ロード待ちの排除**:
  - バックグラウンドの確定スプレッド通知（`book-spreads-resolved`）受信時、現在表示中のスプレッド構成に変化がない場合（表紙単独表示のままの場合など）はスロット切り替え（`prepareSpreadTransition`）を一切発火させないようガード。表紙オープン時（`BookOpen` / `Fast-Cover`）の描画完了時間（`coverRender`）の遅延を完全に防止。
- **Svelte 5 `state_proxy_equality_mismatch` 開発時警告の解消**:
  - スプレッドの等価性をオブジェクト参照（`===`）ではなくプロパティ値で安全に判定する純粋関数 `isSpreadEqual` を導入。リアクティブ `$state` Proxy と新しく生成されたプレーンオブジェクト間の参照比較による警告を完全解消。
- **右開き見開きの基準ページ番号算出の正常化**:
  - `currentFileIndex` において、右開き見開きの基準ページ（`right_page ?? left_page`）を正しく参照するよう修正。

## [v1.6.1] - 2026-10-28

### 🚀 連続ザッピング時の表紙表示停止解消 & 書籍切替インフライト・ガード (Fast Zapping & Book Navigation Optimization)
- **高速キーリピート時の書籍切替インフライト・ガード (`shouldTriggerBookNavKey`) 導入**:
  - リーダー画面においてキーリピート（`PageUp` / `PageDown` 等）による高速な書籍切り替え（ザッピング）時、先行する書籍の読み込みタスクがインフライト（実行中）である場合に多重発火して画面更新が停止・スキップされる現象を解消。
  - 前回の書籍ロード完了（`isLoadingBook = false`）を待機してから次巻へ進めるインフライト同期判定ロジックを導入し、キーリピート（約180ms等）でも確実に各書籍の表紙を表示しながら安定して遷移。
- **寸法走査バックグラウンドタスクの即時キャンセル対応 (`get_dimensions_batch_with_cancel`)**:
  - 書籍切り替え時に古い書籍の非同期寸法スキャンタスクをキャンセルトークンにより即時中断・破棄し、不要なディスク I/O やスレッド占有を完全排除してレスポンスを向上。

## [v1.6.0] - 2026-10-27

### ⌨️ モーダル・設定画面のキーボード操作 & フォーカストラップ刷新 (Modal Focus Trap & Spatial Navigation)
- **モーダルフォーカストラップ基盤の刷新と背景キーイベントの完全遮断**:
  - `modalStore.svelte.ts` と `focusTrap.ts` による一元的なモーダルスタック管理を導入。モーダル展開中は `Tab` / `Shift+Tab` による循環トラップを徹底し、背景（本棚・リーダー）へのキーイベント伝播（矢印キーで本が開いてしまう等）を確実に遮断。
  - フォーカスリング（`:focus-visible`）の視認性を改善し、太さ 2px のアクセントカラーとオフセットリングによりキーボード操作中のフォーカス位置を明瞭化。
- **設定モーダル (`SettingsModal`) の `BaseModal` 完全統合**:
  - 設定画面を独自オーバーレイから共通の `BaseModal` 基盤へ統合。
  - 右上の「✕（閉じる）」ボタンを全廃し、`Esc` キーまたはフッターのアクションボタン（キャンセル・保存）で閉じる統一された操作体系へ集約。
  - 初期フォーカスを自動的にサイドバーの「外観・表示」タブへ設定。
- **全タブにおける空間的キーボードナビゲーション（Spatial Navigation）の実現**:
  - **外観・表示タブ**: 
    - カラーテーマ（システム連動・ダーク・ライト）は `←`/`→` でテーマ選択・切替。
    - テーマカード上で `Tab` または `↓` を押すと、直接次の項目である「デフォルト表示モード」（select）へフォーカス移動。
    - 「デフォルト表示モード」で `↑` または `Shift+Tab` を押すとカラーテーマの選択中カードへ復帰。
    - 「GPU画質補正フィルター」で `↑` を押した際、直前の「袖・見返し自動判別」スイッチへ正しく移動するようインデックスベースのナビゲーションへ修正。
    - カラーテーマの選択状態を青枠線からチェックマークバッジ（✓）のみの表示に変更し、フォーカスリング（青枠線）との視覚的混同を解消。
  - **操作・入力設定タブ**: 
    - テーブル内の各行間を `↑`/`↓` で列（キーボード枠列/マウス枠列）を維持したまま直感的に移動可能に。
    - 同一行内のセル間（キーボード枠 ⇄ 解除 ⇄ マウス枠 ⇄ 解除）を `←`/`→` で移動。最左端で `←` を押すとサイドバータブへ復帰。
  - **ストレージタブ**: 
    - 1行目のボタングループ（保存先を変更 ⇄ 標準に戻す）を `←`/`→` で移動。
    - 上段（保存先グループ）と下段（キャッシュ全削除）を `↑`/`↓` で移動。
  - **除外フィルタータブ**: 
    - テキスト入力欄のキャレット移動を保護しつつ、`Tab` や `↓` で「追加/更新」ボタンや登録済みタグチップ一覧へスムーズに移動。
    - タグチップ間を `←`/`→`/`↑`/`↓` で移動可能。
  - **共通領域境界**: 
    - 全タブで最上部から `↑` を押すとサイドバータブへ復帰。
    - 全タブで最下部から `↓` を押すとフッターのキャンセルボタンへ移動。
    - フッターボタン（キャンセル・保存）上で `↑` を押すと各タブの末尾項目へ復帰。
- **ラジオボタン & チェックボックスの `Enter` 決定サポート**:
  - チェックボックスに加えてラジオボタン（`input[type="radio"]`）でも `Enter` キーでの選択決定に対応。
- **ボタン遷移エフェクトの整理**:
  - キーボード移動時の不要な遅延・残像を防ぐため、ボタンの不要な transition を削除しキビキビとした操作感を実現。

## [v1.5.0] - 2026-10-27

### 🌟 モーダル共通基盤の構築と確認ダイアログのモダン化 (BaseModal & Modern Confirm Dialog)
- **Windows 標準ダイアログ（`ask()`）の全廃とアプリ内モダン確認ダイアログ (`ConfirmModal`) の導入**:
  - キャッシュ全削除および本棚での作品削除時に表示されていた Win32 ネイティブダイアログを全廃。アプリのデザインシステム（フロストガラス調・ダーク/ライトテーマ）に調和したモダンな確認ダイアログ（`ConfirmModal`）と、Svelte 5 Runes を用いた Promise 駆動型 API（`confirmDialog`）を実装。
  - 危険操作（削除）時におけるキャンセルボタンへの自動フォーカスや、`Escape` キー押下時の安全なキャンセル動作により、誤操作を防止。
- **共通モーダル基盤コンポーネント (`BaseModal`) の構築**:
  - バックドロップ（`.modal-backdrop`）、グラスパネル（`.glass-panel`）、フォーカストラップ（`trapFocusModal`）、`Escape` キー監視、およびヘッダー（タイトル・アイコン・閉じるボタン）の枠組みを単一の共通基盤コンポーネントへ集約。
  - `zIndex` プロパティ（デフォルト `200`、最前面 `10000`）により、入力欄コンテキストメニュー（`z-index: 2001`）との前後関係を正確に制御。
- **既存モーダルの `BaseModal` 共通化リファクタリング**:
  - `ErrorModal`（作品オープンエラー詳細）、`BookRenameModal`（F2ファイル名変更）、`BookDropModal`（フォルダへのドロップ追加）を `BaseModal` をベースとした実装へ刷新し、200行を超える重複コード・スタイルを削減。
  - 各モーダルにおいて個別のキーボード監視やバックドロップクリック処理を基盤へ委譲し、自身の固有ロジックに集中できる構造へ整理。
- **UI文言の洗練 & 非ブロッキング通知への移行**:
  - `BookDropModal` のボタンラベルおよび上書きオプションから不要な「（推奨）」表記を削除（「移動する」「既存ファイルを上書きする」へ統一）。
  - 設定保存・履歴削除失敗時の `window.alert()` を非ブロッキングなトースト通知（`toast.show`）へ移行。

### ⏱️ リーダー画面の描画完了パフォーマンス計測機能の追加 (Performance Instrumentation)
- **非同期レンダリング完了タイムの精密計測**:
  - 書籍オープン（`BookOpen`）、ページ送り（`PageTurn`）、書籍間移動（`BookNav`）において、Rust バックエンドでの展開から裏スロット画像ロード、A/Bスロットスワップ完了までの実所要時間（ミリ秒）を計測し、`window.__PERF_TIMINGS__` へ記録する計測ユーティリティを実装。

### 🧪 テストスイート拡充 (Test Assurance)
- **E2Eテストの拡充**:
  - 本棚での作品削除確認ダイアログ、および設定モーダルでのキャッシュ全削除確認ダイアログについて、表示・キャンセル・削除実行フローおよびキャンセルボタンへの自動フォーカスを検証する Playwright E2E テストを追加。
- **単体・コンポーネントテストの追加**:
  - `dialogStore` の状態遷移・Promise 解決テスト、および `BookDropModal` の文言検証テストを追加し、単体テスト計 77 件全件合格を達成。

## [v1.4.0] - 2026-10-26

### 🎨 リーダー画面のUI集約・中央タイトル化 & 設定メニュー新設 (UI & UX Refactor)
- **上部ツールバーのミニマル化と中央タイトル配置**:
  - 上部に散在していた操作ボタン群を下部HUDへ移設し、上部バーは「本棚に戻る」ボタンと作品タイトルのみのクリーンな中央配置へ整理。読書中の視界ノイズを最小限に抑制。タイトル未設定時はファイル名へ安全に自動フォールバック。
- **下部フローティングHUDへの操作集約**:
  - ページ送り（1ページ進む/戻る）、書籍間移動（前の本/次の本）、全画面切り替え、および各種詳細設定を呼び出す「歯車（設定）」ボタンを下部HUDへ統合。
- **フライアウト型「設定メニュー」の導入**:
  - 歯車ボタンから展開するフロストガラス調のフライアウトメニューに、表示モード切替（見開き/単ページ）、表紙サムネイル設定、GPU画質補正フィルター切替を集約。
  - ページめくり・書籍移動・シークバー操作時にメニューが自然に自動クローズし、Escキー押下時はメニュー開閉状態にかかわらず直ちに本棚へ戻れる直感的なキーボード操作を両立。
- **アクセシビリティ & コンポーネント構造の最適化**:
  - 設定ボタンへの `aria-expanded` / `aria-haspopup` 属性およびメニューへの `role="menu"` 付与によるスクリーンリーダー対応。
  - GPUシェーダー定義SVGを独立共通コンポーネント [`GpuFilters.svelte`] へ切り出し、リーダー画面およびうごイラプレイヤー間での重複を完全解消。

### 🎬 うごイラプレイヤーのUI刷新 & 再生制御の最適化 (Ugoira Player Enhancement)
- **リーダー画面と統一されたモダンUI**:
  - うごイラプレイヤーの上部バーも中央タイトル配置へ整理し、下部HUD右側に「再生/一時停止」「設定（歯車）」「全画面表示」のボタングループを集約。
  - 画質補正、表紙サムネイル設定、再生速度切替、ループ再生ON/OFFを設定フライアウトメニューへ統合。
- **再生速度トグル循環 & 起動中セッション保持**:
  - 再生速度（0.5x ➔ 1.0x ➔ 1.5x ➔ 2.0x ➔ 0.5x）をワンクリックで手軽に切り替えられるトグル循環化。
  - アプリ起動中は再生速度およびループ再生の設定状態がメモリ保持され、作品を切り替えたり本棚に戻っても前回の視聴設定をシームレスに維持。
- **ループOFF再生完了時のHUD自動表示抑止 & 停止時CPU負荷のゼロ化**:
  - ループOFFで最終フレームまで再生が終了した際、下部HUDが不要にポップアップしないよう表示条件を最適化。
  - 一時停止、ループOFF終了、コマ送り、ホイール操作時のすべての停止ケースにおいて `requestAnimationFrame` を完全に停止・破棄し、アイドル時のCPU消費を 0% 化。
- **最終フレーム停止時からの自動巻き戻し再生 & 確定フレーム長判定**:
  - 最終フレームで停止した状態から再生を再開（クリック・Spaceキー等）した際、先頭フレームへ自動的に巻き戻してから最初から再生を開始するよう挙動を改善。
  - プリロード進行中（バックグラウンドロード過渡期）においても確定総フレーム長を参照することで、誤巻き戻しを完全に防止。
- **シークバー操作後のフォーカス自動解除**:
  - スライダー操作完了時にフォーカスを自動解除（`blur()`）し、キーボード操作との二重発火を防止。
- **プリロード境界制御の堅牢化**:
  - フレーム画像ロード途中の過渡期において、未ロード段階のフレーム境界で誤って再生終了と誤認停止しないよう、総フレーム数（`totalFrames`）とロード完了配列（`loadedImages.length`）のバッファリング待機ロジックを最適化。

### 🧪 テストスイート拡充 (Test Assurance)
- **E2Eテスト・単体テストの拡充**:
  - リーダーおよびうごイラプレイヤーのHUD集約、フライアウト設定メニューの開閉・自動クローズ、セッション保持、再生巻き戻しを網羅する Playwright E2E テストを追加。
  - 再生速度循環（`cyclePlaybackSpeed`）、セッション保持ゲッター/セッター、および再生再開巻き戻し判定（`shouldRewindOnPlay`）の実関数単体テスト（Vitest）を追加。

## [v1.3.2] - 2026-10-26

### 🐛 リーダー画面のキーボードページ遷移における画面スキップバグの解消 (Bug Fix)
- **キーボード操作時の多重遷移・フォーカス重複発火の完全防止**:
  - キーボードによるページ遷移時（`NextPage`, `PrevPage` 等）において、`e.preventDefault()` を徹底し、ブラウザのネイティブ動作（フォーカスされたシークバー `<input type="range">` の値変更やボタンクリックとの重複）による二重遷移を根絶。
  - シークバー操作完了時（`handleScrubberCommit`）にフォーカスを自動解除（`blur`）するセーフティ処理を追加。
  - 80ms の入力チャタリング・過剰連打抑止ガードを導入し、キースイッチの接点バウンスや微小バーストによる意図しない多重進行を防止。

### ⚡ キー長押しによる連続ページ送り（パラパラめくり）のサポート (Keyboard Navigation)
- **レートリミット付きキーリピート処理の導入 (`shouldTriggerReaderKey`)**:
  - キー長押し（`e.repeat = true`）を検知し、OSの超高速リピート（毎秒30回以上）による描画破綻や画面スキップを防ぐため、秒間約5.5画面（180ms間隔）のレートリミット制御を適用。
  - 長押しによる素早い読み飛ばし（パラパラめくり）を快適に行えるようにしつつ、途中の見開き画面が描画されずにスキップされる現象を解消。

### 🧹 入力クールダウン制御の共通化 & テストスイート拡充 (Refactoring & Testing)
- **マウスホイール判定ロジックの共通化 (`shouldTriggerWheelScroll`)**:
  - [ReaderView.svelte] および [UgoiraPlayer.svelte] 内に重複していたホイールスクロールのチャタリング防止ロジック（80ms）を、[layoutUtils.ts] の純粋関数 `shouldTriggerWheelScroll` へ集約。
- **キーボードナビゲーション E2E テストの導入**:
  - Playwright による実ブラウザテスト [reader-navigation.spec.ts] を新設し、矢印キーでの順次ページ遷移、短時間バーストの抑止、およびキー長押し時のレートリミット連続進行を網羅的に検証。

## [v1.3.1] - 2026-10-26

### 🌟 固定常駐ダブルスロット機構（A/Bスワップ）によるチラつき・暗転・遅延の完全根絶 (Flicker-Free Reader Architecture)
- **常駐ダブルスロット（Slot 0 / Slot 1）と `visibility: visible / hidden` による 0ms 即時スワップ**:
  - Chromium / WebView2 の画像更新時に発生する透明化（1〜2フレームの黒背景フラッシュ）を根絶するため、DOM 上に常駐する2つのスロット（ピンポンバッファ）を導入。
  - 次のスプレッド画像を非アクティブな裏スロットで先行デコードし、全画像が同期準備完了した瞬間に単一クラス `.active` による `visibility` 切替のみで 0ms 即時スワップ。
  - フェードイン・透過（`opacity`）アニメーションやディミングを完全排除し、ページめくり、高速ザッピング（90msシークドラッグ）、書籍間移動（`PageDown`/`PageUp`）のいずれにおいても黒背景の露出が 0 フレームの快適な描画を実現。
- **同期画像デコードの徹底**:
  - `<img>` タグの `decoding="async"` を撤廃し、裏スロット内での画像デコード完了通知を同期的に捕捉してスワップする堅牢な制御を確立。
- **UIレイヤー整合性の確保**:
  - `z-index` の動的操作を廃止し、上部ツールバーや下部フローティングHUD、クリック領域とのスタッキング競合を防止。

### 📖 横長表紙・見開きスキャン時の白紙見返しダミー比率正規化 (Layout & Visual Fix)
- **片側見開き白紙枠フォールバック寸法の自動正規化**:
  - 表紙が横長（見開き全体スキャンやイラスト等、`width > height`）である作品において、2ページ目の見開き（片側本文・片側白紙見返し）へ遷移した際に白紙枠が横長に縮小されて上下に黒帯が発生する不具合を解消。
  - フォールバック寸法が横長の場合は幅を半分（`width / 2`）にした縦長比率へ自動正規化し、画面の上下高さいっぱい（100%）に隙間なくフィットする白紙見返しを描画。
- **Svelte 5 テンプレート内での白紙枠リアクティブ同期**:
  - テンプレート内で画像寸法ステートをダイレクトに追跡し、本文画像のロード完了と同時に白紙枠寸法が即座に同期・再計算されるよう改善。

### 🧪 過渡状態検証テストスイートの拡充 (Test Assurance)
- **過渡フレーム厳格検証 E2E テストの導入**:
  - キー押下直後の過渡フレームにおける `opacity === '1'` および `visibility === 'visible'` の直接アサーション。
  - 5連打高速キー入力耐性、シークバー高速ザッピング追従、書籍間遷移の画面暗転ゼロ検証、横長表紙からの白紙見返し上下黒帯不在（BoundingBox検証）を追加。

## [v1.3.0] - 2026-10-25

### ⚡ BOOK_SETTINGS_TABLE の新設 & KVS ストレージ設計の刷新 (Architecture & Storage)
- **書籍設定・事前解析キャッシュテーブル（`BOOK_SETTINGS_TABLE`）の導入**:
  - 旧表示モード専用テーブル（`view_modes`）を、書籍固有の個別設定および事前解析結果を統合管理する `BOOK_SETTINGS_TABLE` へ刷新。
  - Serde（JSONバイナリ）による柔軟なデータ構造体 `BookSettings` を導入し、将来の各ページ種別分類（表紙、袖、見返し、本文、裏表紙等）の拡張に対しても完全なスキーマ進化と後方互換性を担保。
- **redb 全テーブルキーの `thumb_key` 完全統一 & リネーム・削除同期**:
  - `THUMBS_TABLE`、`META_TABLE`、`BOOK_SETTINGS_TABLE` の全主キーを、ファイル名・サイズ・更新日時から算出される `thumb_key` へ完全統一。
  - `alias_many`（リネーム）および `remove_many`（削除）の単一 ACID トランザクション内に `BOOK_SETTINGS_TABLE` の操作を統合。アプリ内操作はもちろん、Windows エクスプローラー等での外部リネーム時にもサムネイルと個別設定・袖判定キャッシュが自動でアトミックに引き継がれ、外部削除時にも孤立ゴミデータが残らない完全同期を実現。

### 🚀 袖判定キャッシュによるザッピングの極限高速化 (Performance & UX)
- **袖・見返し自動判別（`flap_detection`）の即時キャッシュ化**:
  - 見開き表示時の「2ページ目左側単独（袖・見返し自動判別）」において、初回の画像デコード＆サンプリング走査結果を `BOOK_SETTINGS_TABLE` に即時キャッシュ保存。
  - 2回目以降の閲覧時（ザッピング時）は、ZIP からの 2 ページ目画像バイナリ展開（数MB）および JPEG デコード・走査解析を完全にスキップ（0ms）し、瞬時に確定スプレッドでビューアーを開く超高速化を実現。
- **表示モード（`view_mode`）の厳格な3状態管理**:
  - 個別設定を「見開き固定 (`Some(Spread)`)」「単ページ固定 (`Some(Single)`)」「未設定・フォルダ設定準拠 (`None`)」の3状態として厳密に管理。
  - 袖判定キャッシュのみが保存されている書籍でも表示モードが `None` を維持し、「フォルダ設定 ➔ 全体デフォルト」へのフォールバックが正しく機能する堅牢な設計を確立。
  - サムネイル生成（`META_TABLE` 作成）より先に `BOOK_SETTINGS_TABLE` が作成された場合でも、次回オープン時やフォルダ再スキャン時にキャッシュが消失しないようテーブル未作成判定および孤立キー管理を堅牢化。

### ✨ クリップボード連携強化 & UI/UX 改善 (Clipboard & UI/UX)
- **Win32 ネイティブクリップボード API 直結（権限確認ダイアログの完全抑止）**:
  - Tauri バックエンドに Windows ネイティブのクリップボード読み書きコマンド（`read_clipboard`, `write_clipboard`）を実装。
  - テキスト入力欄のカスタム右クリックメニュー（切り取り・コピー・貼り付け）や絞り込み操作時に、WebView2 標準のブラウザ権限確認・貼り付け警告ダイアログを一切表示せず、ネイティブアプリとして即座に動作するよう改善。
- **右クリック「絞り込み」選択時のキーワード自動コピー**:
  - 本棚のコンテキストメニュー「絞り込み」からキーワードを選択した際、本棚の絞り込みと同時に該当キーワードを自動的にクリップボードへコピーするよう改善。
- **検索履歴ドロップダウンの10件一括表示 & テキスト入力メニューの操作性修正**:
  - 検索履歴ドロップダウンの最大高さを拡張し、最大10件の履歴がスクロールバーなしで一目で確認・選択できるよう改善。
  - テキスト入力後にカスタム右クリックメニューの「全選択」「消去」がグレーアウトして選択できなくなる不具合を修正。
- **サムネイル作成モニターのショートカット変更（`Shift+F12`）& 開発環境 `F12` 対応**:
  - 開発環境で `F12` キーによる開発者ツール（DevTools）を標準利用できるよう有効化し、サムネイル作成モニターのショートカットを `Shift+F12` に変更。

## [v1.2.0] - 2026-10-24

### 📚 マルチフォーマット対応の拡充 (CBZ / EPUB / PDF Support)
- **CBZ (`.cbz`) & EPUB (`.epub`) アーカイブ対応 (Phase 1)**:
  - 共通マルチフォーマット判定基盤（`BookFormat`）を導入し、従来の ZIP 形式に加え CBZ および EPUB 形式のコミック・書籍アーカイブのシームレスな認識・閲覧に対応。
  - EPUB 形式では OPF マニフェスト（`content.opf`）解析および spine 順序解析を実装し、画像アセットを適切なページ順序でインテリジェントに整列・展開。
  - ドラッグ＆ドロップによる本棚への追加、ファイル名変更（リネーム）、除外フィルター、単一ファイル KVS（`redb`）キャッシュキー生成など、既存の全機能をマルチフォーマットへ完全統合。
- **PDF (`.pdf`) 埋め込み画像ストリーム直接抽出対応 (Phase 2)**:
  - Pure Rust 製 PDF パーサー `lopdf` を採用し、外部レンダラーや C/C++ 依存なしで PDF 内部の埋め込み画像ストリーム（DCTDecode / FlateDecode 等）を直接抽出・展開。
  - スキャン漫画・イラスト集等の PDF を、ZIP と同様の超高速ゼロコピー・低負荷パイプライン（`manga-page://`, `manga-thumb://`）で閲覧可能に。
  - ページ番号インデックスと自然順ソートを統合し、正確なページ順序での閲覧を保証。

### ⚡ 互換性・パフォーマンス改善 & UI文言統一 (Compatibility & UI Polishing)
- **EPUB / PDF の画像展開パフォーマンスおよび互換性向上**:
  - EPUB の画像パス解決処理を堅牢化し、大文字・小文字混在拡張子や相対パス指定の互換性を向上。
  - PDF の複数カラースペース（DeviceRGB, DeviceGray, Indexed 等）およびカラー反転ビットに対する確実なフォールバック対応を実装。
- **UI 文言のマルチフォーマット統一**:
  - ツールバー、本棚ヘッダー、ドラッグ＆ドロップ確認モーダル等の UI テキストを「ZIP」限定表記から「アーカイブ・書籍ファイル」へ自然に統一。

### 🧪 実関数呼び出しテストの拡充 (Test Assurance)
- ダミーモックを廃止し、実際の ZIP, CBZ, EPUB, PDF ファイルを動的生成して `manga-core` およびバックエンドの抽出・判定ロジックを直接検証する網羅的テストスイートを追加。

## [v1.1.0] - 2026-10-24

### ⚡ サムネイル生成のRGB8・JPEG単一パイプライン化 & ZIP展開高速化 (Performance & Architecture)
- **JPEG単一パイプラインによるサムネイル生成の極限高速化**:
  - WebPエンコード処理を全面廃止し、JPEG単一パイプラインへ統一。
  - すでにJPEGフォーマットである画像エントリは再デコード・再エンコードを行わず、直接パススルー保存。
  - 高速デコーダー `zune-jpeg` を採用し、RGB8直接処理とスレッドローカルで再利用されるリサイザー（`Resizer`）により、サムネイル生成時の毎回のメモリ確保・解放オーバーヘッドを根絶。
- **SIMD zlib-rs / deflate-flate2 によるZIP展開の高速化**:
  - `zip` クレートの展開バックエンドを SIMD 最適化された `deflate-flate2` へ移行し、ZIP アーカイブ内画像の展開速度を大幅に向上。

### 🎨 GPU処理軽減最適化 & リアルタイム画質補正フィルター機能 (GPU Shaders & Display)
- **リアルタイムGPU画質補正フィルターの導入**:
  - ビューアーおよびうごイラプレイヤーに、SVG / GPU シェーダーを活用した3種類のリアルタイム画質補正フィルターを実装：
    - `くっきり補正 (Sharpen)`: シャープ化畳み込み行列により、輪郭やスクリーントーンのボケをくっきり補正。
    - `紙焼き・コントラスト補正 (PaperWhite)`: コントラスト・明度調整により、古いスキャン特有の黄ばみ・くすみを飛ばして白黒を際立たせる補正。
    - `高精細くっきり＋紙焼き補正 (ClearManga)`: 輪郭強調と紙焼き補正を組み合わせた最高画質モード。
- **ビューアー上部バーでのワンクリック循環切替 & 設定画面での初期値保存**:
  - ビューアーおよびうごイラ上部バーに専用ボタンを新設し、クリックするたびに「補正OFF ➔ くっきり ➔ 紙焼き補正 ➔ 高精細+紙焼き」をワンタッチで即座に切替可能。
  - 設定画面の「外観・表示」からデフォルトの画質補正フィルターモードを選択・永続化可能。
- **うごイラプレイヤーのGPU・CPU負荷軽減最適化**:
  - アニメーション再生時の requestAnimationFrame ループおよびキャンバス再描画処理を最適化し、GPU/CPU消費電力を大幅に低減。

### 🏷️ 設定画面の除外キーワード再編集機能 (Settings & Usability)
- **インラインキーワード再編集機能の導入**:
  - 設定画面の「除外キーワード」において、登録済みキーワードチップをクリックするだけで入力欄にテキストが復帰し、即座にインライン再編集・修正が可能。
  - 入力欄のテキストを空にして Enter（または登録ボタン）を押すことで自動削除され、`Esc` キーを押すことで変更を即座にキャンセル可能。

## [v1.0.10] - 2026-10-24

### 🖱️ メニュー・ドロップダウン操作性刷新 (Click-Outside Architecture)
- **全メニュー・ドロップダウンのバックドロップ全廃とダイレクト操作化**:
  - 本棚の作品コンテキストメニュー、最近開いたフォルダ一覧ドロップダウン、テキスト入力欄共通コンテキストメニューから、全画面を覆ってクリックを遮断していた透明バックドロップ（`backdrop`）を全廃。
  - 外側判定（Click-Outside）方式へ刷新し、メニューやドロップダウンが開いている状態でも背後要素へのクリックが一切遮断されないダイレクトな操作感を実現。
- **本棚コンテキストメニューの別本クリック選択・右クリック切替連動**:
  - ある本のコンテキストメニューを表示した状態で別の本を左クリックすると、メニューが閉じると同時に即座にその本が選択（フォーカス）されます。
  - 別の本を右クリックした場合は、その本が選択状態になり、直ちにその本のコンテキストメニューへシームレスに切り替えて開き直します。
- **フォルダ一覧・テキストメニュー表示中の直接操作**:
  - フォルダ履歴一覧の展開中や検索欄の右クリックメニュー表示中であっても、本棚カードや各種UIボタンを一発で直接クリック・操作できます。

### 🔍 検索欄 & テキスト入力コンテキストメニュー改善 (Search & Context Menu)
- **テキスト選択範囲と青色ハイライトの完全維持**:
  - 検索欄やファイル名変更モーダルでテキストを選択して右クリックした際、選択範囲が解除されず青色ハイライトを維持したままコンパクトメニュー（切り取り・コピー・貼り付け等）を表示。
- **検索履歴ドロップダウンの左クリック開閉トグル**:
  - 未フォーカス時は左クリックで履歴オープン、フォーカス中は再度左クリックでトグル閉鎖する自然なライフサイクルを導入。
  - 本棚カード選択時（左クリック・ダブルクリック）や外側UI操作時に検索欄のフォーカスを自動解除（`blur`）し、キーボード操作との競合を防止。

### 🎨 UI / UX 改善 (UI Usability)
- **ライトテーマ時のビューアーUIボタンスタイルの視認性向上**:
  - ビューアー上部バーの各種アクションボタン（戻る、単頁/見開き切替、表紙設定、全画面等）において、マウスオーバー時の文字色およびアイコン色を白（`#ffffff`）に設定。
  - キーボードショートカットのヒントバッジ（`.kbd-hint`）もホバー時に白文字・半透明白背景へ適応させ、青背景（`--accent-color`）との間で W3C WCAG 基準を満たす十分なコントラストを確保。
- **うごイラプレイヤーUIと通常ビューアーUIの整合性向上**:
  - `Icon` コンポーネントに正式な一時停止アイコン（`pause`）を追加し、再生中の停止ボタンの誤ったアイコン表示（`minimize`）を是正。
  - うごイラプレイヤーのボタン定義（上部バー・下部HUD）を通常ビューアーと同一化し、ホバー時の青背景＋白文字およびキーヒント連動スタイルを適用。
  - 上部バーのタイトル伸縮（`flex: 1`）やコンテナサイズ指定を通常ビューアーと揃え、レイアウトの安定性と統一感を向上。
- **ビューアーおよびうごイラUIのキーバインド設定動的追随**:
  - キー名称整形ユーティリティ（`formatKeyDisplay`）を新設し、`Escape` ➔ `Esc`、`ArrowLeft` ➔ `←`、アルファベット大文字化などの可読性表記変換に対応。
  - 通常ビューアーおよびうごイラプレイヤーの「全画面表示（`viewer_toggle_fullscreen`）」および「本棚に戻る（`viewer_back_to_shelf`）」ボタンについて、ツールチップ（title）およびキートップヒントバッジ（`.kbd-hint`）が設定変更に即時連動して正しく表示されるよう改善。

### ⚙️ 開発環境・品質保証・パフォーマンス改善 (Architecture, Performance & QA)
- **テキスト入力選択保持ハンドラーの統一適用と型検査（`svelte-check`）完全パス化**:
  - `BookRenameModal`、`ShelfView`、`SettingsModal`（除外キーワード入力欄）のすべてに `handleTextInputMouseDown` を明示的に import・適用し、`svelte-check` による静的型・識別子検査でエラー 0 件・警告 0 件を達成。
- **コンポーネント分割と DRY 原則による保守性向上**:
  - 本棚の作品コンテキストメニューを `BookContextMenu.svelte` へ分離。
  - パス正規化処理（`normalizePathKey` / `normalize_folder_path`）、ReDoS 脆弱性判定（`isPotentiallyVulnerableRegex`）、モーダル内フォーカストラップ（`trapFocusModal`）、および Tauri バックエンドのアーカイブ解放処理を共通化。
  - エラー通知をブロッキングな `alert()` から非ブロッキングなトースト通知（`toast.show`）へ統一し、カスタムプロトコルの CORS オリジン検証（`resolve_allowed_cors_origin`）を導入。
- **フロントエンド & Rust コアのパフォーマンス最適化**:
  - 検索トークン照合（`matchesSearchTokens`）における表示名小文字化キャッシュ（`WeakMap`）および正規表現の事前コンパイル・キャッシュ化を導入。
  - Rust `manga-core` において、うごイラフレームマッピングを `HashMap` により $O(F + E)$ へ高速化し、見開き余白判定（`is_margin_col`）の輝度計算を高速な整数演算へ統一。
- **リポジトリ改行コードの LF 統一**:
  - `.gitattributes` を導入し、リポジトリ全体の改行コードを LF に統一。Windows 環境での改行コード不一致を根絶。
- **実関数単体テスト（Vitest）および実ブラウザ E2E テスト（Playwright）の拡充**:
  - ソース文字列一致検査を廃止し、実関数を直接呼び出す単体テストへ刷新。
  - 本棚コンテキストメニューの選択切替、右クリックメニュー切替、各モーダル入力欄の選択保持・Click-Outside 動作を検証する実動ブラウザ E2E テストを追加（全25件 PASS）。

## [v1.0.9] - 2026-10-23

### 🧹 キャッシュ管理 & UI改善 (Cache Management & UI Usability)
- **フォルダ履歴削除時のキャッシュ連動自動削除**:
  - フォルダ履歴の `✕` ボタンからフォルダを削除した際、そのフォルダに紐づく `<folder_hash>.redb` キャッシュファイルおよびオンメモリ DB レジストリを自動的に削除。不要になった本棚のサムネイル・メタデータを即座にディスクから解放。
- **フォルダ履歴ドロップダウンの表示最適化**:
  - 履歴ドロップダウンメニュー内の表示対象を「現在開いていない他フォルダ」のみに絞り込み。
  - 現在開いているフォルダしか履歴にない場合（他フォルダの履歴が 0 件の場合）はドロップダウンを表示せず、通常のフォルダパス表示にフォールバック。
- **アプリ起動時の不在フォルダ自動クリーンアップ ＆ ドライブ未接続セーフティガード**:
  - アプリ起動時にフォルダ履歴内の各パスの実在性を検証し、外部で削除またはリネームされた不在フォルダの履歴およびキャッシュファイル（`<folder_hash>.redb`）を自動削除。
  - 外付けHDDやUSBメモリ等のドライブ自体がPCから一時的に外れている場合は、セーフティガードにより履歴とキャッシュを保護（誤削除を防止）。

### 🛡️ データ損失防止 & リソース管理 (Data Safety & Stability)
- **多重起動の防止とフォーカス復帰 (`tauri-plugin-single-instance`)**:
  - 二重起動時に後発プロセスを即座に終了させ、すでに起動している既存メインウィンドウを最前面に復帰（最小化解除 `unminimize`、表示 `show`、フォーカス付与 `set_focus`）。不要なプロセス多重生成によるメモリ浪費やファイルロック競合を防止。

## [v1.0.8] - 2026-10-21

### ⚡ メモリ最適化 & パフォーマンス (Memory & Performance)
- **redb キャッシュサイズの適正化 (Phase 1)**:
  - 組み込み KVS `redb` の初期化時にデフォルト 1GB となっていたページキャッシュを明示的に 32MB に制限（`set_cache_size(32 * 1024 * 1024)`）。大量サムネイル走査時のメモリ肥大化を解消。
- **サムネイルプロトコルのキャッシュヘッダー見直し (Phase 2)**:
  - `manga-thumb://` のレスポンスヘッダーから `immutable` を撤廃し、`private, max-age=3600` に設定。WebView2 (Chromium) レンダラーによる画面外非圧縮ビットマップの無制限保持を抑止し、往復スクロール性能を損なわずに自然なガベージコレクションを促進。
- **サムネイル完了イベントの再描画集約 (Phase 3)**:
  - `ShelfView` において、サムネイル生成完了イベントごとの配列クローン更新を `requestAnimationFrame`（16ms 周期）に集約。サムネイル生成中の V8 ヒープ消費急増とガベージコレクションによる画面フリーズを解消。
- **フォルダ切替時の旧 KVS ストア・一時バッファ即時解放 (Phase 4)**:
  - フォルダ遷移時に `store::retain_active_store` を呼び出し、現在表示中フォルダ以外の旧 `redb` インスタンスをキャッシュから即座に drop 解放。また書き込み保留バッファをクリア。
- **フォルダ切替時の旧書籍 Mmap・寸法キャッシュ即時解放 (Phase 5)**:
  - `scan_library` 時に新フォルダ配下でない旧書籍の `current_archive`（メモリマップ）および寸法キャッシュを `None` にリセットし、メモリとファイルロックを即時解放。
- **フォルダ切替時の旧書籍配列クリア (Phase 6)**:
  - `ShelfView` でのライブラリ読み込み開始直後に `books = []` および選択状態を初期化し、新旧データ重複によるメモリピークと V8 ヒープ滞留を根絶。

## [v1.0.7] - 2026-10-21

### 🛡️ データ損失防止 & リソース管理 (Data Safety & Stability)
- **リーダー画面のライフサイクル競合解消**:
  - `reader_generation`（世代番号）および `active_book_path` を導入し、非同期 `open_book` 完了直前の二重検証により、ザッピング離脱時のメモリマップ誤上書きを防止。
  - `close_book` コマンドに対象書籍パスの検証を導入し、本棚復帰時の遅延クローズ要求によって新たに開かれた別の書籍のメモリマップが誤解放される競合を根絶。
- **旧カスタムキャッシュの自動マイグレーション**: 旧バージョンのカスタム保存先直下に残された `*.redb` ファイルを専用サブディレクトリ `MangaViewerCache` 配下へ安全に自動移動する機構を導入。
- **サムネイル書き込み保留バッファの上限保護**: オンメモリ一時バッファ `PENDING_THUMBNAIL_BYTES` に上限（最大 256 件）を導入し、ディスクコミット失敗時や大量要求時のメモリリークを防止。
- **ストリーミング自己修復時の二重オープン防止**: `page_self_repair_lock` による Double-Checked Locking を導入し、並行ストリーミング要求が同時に発生した際の同一書籍の重複オープンおよび Mmap 多重生成を防止。

### ⚡ パフォーマンス最適化 (Performance)
- **シンボリックリンク ZIP の透過対応**: `scan_folder` において、`entry.file_type()` がシンボリックリンクの場合のみ `path.is_file()` へフォールバックすることで、通常の物理ファイルに対する stat 0 回を維持しつつシンボリックリンク ZIP を透過認識。

### 🧪 テスト品質・セキュリティ・保守性 (Test & Maintenance)
- **共通ユーティリティへのロジック集約と実コード検証**:
  - `layoutUtils.ts` に `calculateFittedSize` を共通化し、単体テストで本番同一ロジックを検証。
  - `bookUtils.ts` に `isDuplicateFileName`, `getShelfBadgeInfo`, `deriveThumbnailDebugStatus` を集約し、各モーダル・ビューおよび単体テストから直接呼び出し。
  - `ReaderView` の不要な空 window resize ハンドラーおよび未使用インポートを完全削除。
- **Rust コア単体テストの拡充**:
  - `protocols::decode_query_param` の包括的単体テスト（正常、欠損、空文字、不正パーセント記法など）を追加。
  - `commands::reader::close_book_internal` のパス不一致時無視および一致時解除の単体テストを追加（Rust 側テスト全 47 件パス）。

## [v1.0.6] - 2026-10-20

### 🛡️ データ損失防止 & リソース管理 (Data Safety & Stability)
- **リネーム時の既存書籍上書き防止**: リネーム先パスの存在確認（大文字小文字変更の同一ファイルを除く）およびフロントエンド側でのリアルタイム重複バリデーションを追加し、ファイル損失を根絶。
- **キャッシュ全削除の限定化**: `clear_cache` でディレクトリ一括削除（`remove_dir_all`）を廃止し、`*.redb`（および `.redb.tmp`）のみを安全に抽出削除するよう変更。またカスタムキャッシュ先設定時は専用サブディレクトリ `MangaViewerCache` に隔離。
- **`manga-page://` 自己修復時のファイルロック競合防止**: 書籍オープンを Mutex ロック外で実行し HDD 待ちフリーズを防止。また `close_book` 実行後は遅延先読みリクエストがアーカイブを再保持してファイルがロックされる不具合を防止。
- **サムネイルコミット失敗時のフォールバック**: `put_many` 失敗時にオンメモリキャッシュを握りつぶして消滅させず、安全に温存。

### ⚡ パフォーマンス最適化 (Performance)
- **キャッシュディレクトリ判定のインメモリ化**: サムネイル要求ごとのテストファイル書き込み（`can_write_to_dir`）を完全撤廃し、起動時・設定保存時のみ解決するようキャッシュ。
- **`open_book` の非同期化**: ZIP オープンおよび全ページヘッダー読み取りを `spawn_blocking` 化し、Tokio 非同期ワーカースレッドのブロッキングを完全解消。
- **フォルダスキャンの stat 削減**: `scan_folder` 内での `path.is_file()` を `entry.file_type()` に置き換え、大容量本棚読み込み時の無駄なファイル属性システムコールを根絶。
- **ZIP 目録走査の高速化**: `zip.by_index` から `by_index_raw` へ変更し、解凍器初期化コスト削減と暗号化等非対応エントリによる巻き添えオープン失敗を防止。
- **サムネイル生成時のメモリコピー削減**: バッチ書き込み時のバイト列重複クローンをムーブセマンティクスへ最適化。
- **リサイズ時の不要な再オープン通信の停止**: ウィンドウサイズ変更時の不要な `openBook` 呼出を廃止。

### 🧪 テスト品質・セキュリティ・保守性 (Test & Maintenance)
- **テストの実コード検証化**: `components.test.ts` 内の独自再実装関数を全廃し、本番コード（`matchesSearchTokens`, `getSpreadPages`, `findSpreadIndexForPage`, `computeDummyBlankSize` 等）を直接 import して 100% 正確に検証するテストスイートへ刷新。
- **IPC 入力バリデーションの統一**: 全コマンドで `validate_book_path` / `validate_folder_path` を統一適用。
- **サムネイルトークンの 16 進数厳格検証**: Windows ドライブ文字混入によるパストラバーサルを遮断。
- **ウィンドウ最小化時の無効座標保存防止**: `(-32000, -32000)` 座標が保存される不具合を防止。
- **未使用プラグイン `tauri-plugin-fs` の削除**: 不要な依存関係およびファイル権限を削除し攻撃面を縮小。
- **プロトコルハンドラーのモジュール分離**: `src-tauri/src/protocols/` へ約 250 行のストリーミング処理を綺麗に分離。未発火イベント `spreads-updated` のコードを完全クリーンアップ。

## [v1.0.5] - 2026-10-20

### 🐛 不具合修正 (Bug Fixes)
- **うごイラ表示中におけるキーイベント二重発火（書籍スキップ現象）の解消**
  - 親コンポーネント（`ReaderView`）の `handleKeyDown` 冒頭に `bookDetails.ugoira_metadata` ガードを追加。
  - うごイラ表示中に ↑ / ↓ キー（または PageUp / PageDown）を押した際、親と子（`UgoiraPlayer`）のキーリスナーが重複発火して本が 2 冊進んでしまう（1冊飛ばされる）不具合を根絶。
- **うごイラプレイヤーの固定 `Enter` キー割り当ての削除**
  - 再生／一時停止のショートカットキーを `Space` キー単独に統一し、意図しない誤作動を防止。

## [v1.0.4] - 2026-10-20

### 🐛 不具合修正 (Bug Fixes)
- **うごイラの高速ザッピング時における読み込み競合の根絶 ＆ `manga-page://` プロトコルのオンデマンド自己修復化**
  - **ストリーミングプロトコルの自己修復**: 高速ザッピング時に非同期コマンド（`open_book`）の完了順序が逆転して `current_archive` と要求パスが不一致になった場合でも、409 Conflict で拒絶せず、要求された書籍アーカイブをオンデマンドで開いて確実に画像バイナリを返却（200 OK）。同時にメモリマップを同期更新し、409 永久膠着を根絶。
  - **世代管理とリクエスト即時アボート**: `UgoiraPlayer` に `currentLoadGen` を導入し、書籍切替時やアンマウント時に未完了の画像リクエストを `onload = null; src = ''` で一括即時破棄。ザッピング時の通信キャンセルやパス不一致を正常な操作中断としてサイレント処理。
  - **キー連動による完全初期化**: `ReaderView` 側で `{#key displayedBook.path}` を付与し、作品切替時に古いプレイヤーを確実にアンマウント・再初期化。前の作品が画面に居座り続ける不整合を構造的に根絶。
  - **0コマ目即時描画 ＋ 4並行スロットル付きロード ＋ 自動リトライ**: 0コマ目を最優先で即座に取得・描画（体感待ち時間ゼロ）。残りのフレームを 4並行で順次ロードし、一時的な通信エラーには最大2回の自動リトライを実施。
  - **ブロッキング `alert()` および勝手な本棚強制退場の全廃**: フレーム取得失敗時でもスピナーを確実に解除し、穏やかなトースト通知を行うよう改善。
  - **ページ番号バッジの桁数適応型完全固定（シークバー伸縮ジッター根絶）**: 総フレーム数に応じた枠幅予約（`ch` 単位）と等幅数字（`tabular-nums`）を適用し、再生中のバッジ・シークバーの横揺れを根絶。
  - **再生中ホイールコマ送り時の一時停止排他制御**: ホイール操作時は再生ループを一時停止し、アニメーションとの競合チラつきを防止。

## [v1.0.3] - 2026-10-20

### ✨ 機能追加・改善 (Features & Changed)
- **シークバードラッグ時の画像リクエストスロットリング（過剰負荷・HDDスラッシング根絶）**
  - **ゼロ遅延バッジ追従**: シークバーのドラッグ中、つまみ位置および下部バッジ（`currentPageText`）を 0ms（遅延なし）でリアルタイムに追従更新（`4-3 / 32` などスプレッド単位で正確に同期）。
  - **画像描画スロットリング（90ms・Latest-Wins）**: 連続ドラッグ中の本編画像（`<img>`）更新を約 90ms（毎秒約10回）に間引き、過剰な画像解凍リクエストを約 90% 削減して HDD スラッシングや描画スタッターを完全に防止。
  - **ドラッグ中の先読み完全休止**: ドラッグ操作中は先読みタスクを即座に破棄（`clearPrefetches`）し、現在表示中の 1 画面に I/O を 100% 集中。つまみを離した瞬間に最終ページを即座に確定描画し、100ms 後に通常読書用の先読みを静かに再開。
  - **スプレッド近似フォールバック**: `findSpreadIndexForPage` を改良し、指定ページが白紙やスキップ等で直接存在しない場合でも、先頭（0）にワープせず最も近いスプレッドへ安全にフォールバック。
  - **ページ番号バッジの桁数適応型完全固定（シークバー伸縮ジッター根絶・1000ページ超対応）**: 書籍の総ページ数の桁数からバッジの最小幅（`ch` 単位）を静的確定し、等幅数字（`tabular-nums`）と併用。ページ送りや見開き／単ページ遷移時でもバッジおよび中央スラッシュの位置がミリ単位で固定され、シークバーが左右に伸び縮みする横揺れ現象を完全に排除。1000ページ超の合本版でもはみ出さず美しく整頓。
- **ハイブリッド表示モード記憶機構の導入（本固有 > フォルダ設定 > アプリ全体設定）**
  - **3階層フォールバック判定**: 書籍オープン時、①本固有の設定（redb KVS）、②本棚フォルダの初期設定（`config.json` の `recent_folders` 連動）、③アプリ全体のデフォルト設定の順で適用される柔軟なハイブリッド記憶機構を構築。
  - **本棚ヘッダーでのフォルダ単位モード切替**: フォルダを開いている際、ヘッダーの冊数バッジの左隣にカプセル型のフォルダ表示モード切替ボタン（`.folder-mode-btn`）を新設。ワンクリックでその本棚フォルダの初期モード（見開き／単ページ）をトグル変更可能。
  - **フォルダ履歴との完全連動**: `config.json` 内の `recent_folders` 配列の各要素を `{ path, view_mode }` オブジェクト化。履歴ドロップダウンに現在のモードバッジを表示し、履歴削除時にはフォルダ設定も自動クリーンアップ。
  - **閲覧中の個別記憶 (`V` キー)**: ビューアーで `V` キーを押すと、その本固有の表示モードとして各本棚の `<folder_hash>.redb` 内の `BOOK_VIEW_MODE_TABLE` へ即座に保存・記憶（トースト通知: `📄 表示モード（この本）: 単ページ表示`）。
  - **OSD トースト通知のルート一元化**: `ShelfView` / `ReaderView` / `UgoiraPlayer` の各コンポーネントに散在していた `<OsdToast />` を `App.svelte` の最上位ルートへ一元配置し、DOM 上の重複と警告を解消。

### 🎨 外観・UI改善 (UI/UX)
- **ビューアー＆うごイラUIのライトテーマ視認性最適化**
  - ライトテーマ時における上部バー（書籍タイトル、各種ボタン）、下部フローティングHUD（ページ番号バッジ、シークバー、キートップヒント）のハードコードされた白文字・白背景の競合を抜本解消。
  - すべてのUI要素をCSSテーマ変数（`var(--text-primary)`, `var(--bg-elevated)`, `var(--border-color)` 等）へ完全統一し、ライトテーマでも高いコントラストと洗練された視認性を確保。
  - うごイラ再生画面（`UgoiraPlayer`）のコントロールバーや速度選択プルダウンにも同一の最適化を適用。

### ✨ 機能改善 (Changed)
- **表示モードの2系統集約 & ワンタッチトグル化（見開き表示 / 単ページ表示）**
  - 従来の3種類（自動 / 強制見開き / 強制単ページ）を見直し、直感的でシンプルな「見開き表示（`Spread`）」「単ページ表示（`Single`）」の2系統に整理。
  - ビューアー上の `V` キーまたは上部バーボタンで、ワンタッチで「見開き表示 ⇄ 単ページ表示」をトグル切り替え可能に刷新（トースト通知も「📖 見開き表示」「📄 単ページ表示」と直感的に表示）。
  - 設定画面の「デフォルト表示モード」も2択に整理し、過去の設定値（`"Auto"`）は `"Spread"` として解釈する後方互換性を付与。
- **横長画像の常時単独全幅表示（モード不問）**
  - 見開き表示モード中であっても、見開きぶち抜き画像や横長画像（幅 > 高さ）は、隣の縦長ページとペアに組まず、常に1枚で中央全幅（`PageSpread::Single`）として表示。
  - 書籍オープン時に全ページの画像寸法を先頭2KBヘッダーから高速一括取得（物理解凍なし・約2〜3ms）することで、判定漏れによる見開きペア誤配置を100%根絶。

## [v1.0.2] - 2026-10-19

### ⚡ リファクタリング (Refactor)
- **コードベースの大規模構造整理・ドメイン分離 (Codebase Modernization)**
  - **Rust Core の KVS カプセル化 (`crates/manga-core/src/store.rs`)**: `library.rs` 内に散在していた `redb` の低レイヤー操作、テーブル定義、およびオンメモリレジストリ（`FolderRedbStore`, `CachedBookMeta`）を `store.rs` へ完全カプセル化（約 380 行削減）。
  - **フロント純粋ロジックの抽出 (`src/lib/bookUtils.ts`)**: `ShelfView.svelte` にインライン記述されていた括弧解析、キーワード抽出、ReDoS 耐性検証、ファイル名バリデーション等（約 400 行）を純粋 TypeScript モジュールへ分離。単体テスト実行時間を 646ms から 5ms へ爆速化。
  - **巨大 UI モーダルのコンポーネント分離 & トースト一元化**: リネームモーダル（`BookRenameModal.svelte`）および ZIP D&D モーダル（`BookDropModal.svelte`）を独立コンポーネント化し、`ShelfView` から約 850 行のモーダル HTML/CSS を削除。OSD トースト通知を Svelte 5 runes グローバルストア（`src/lib/toast.svelte.ts`）および共通コンポーネント（`src/components/OsdToast.svelte`）へ集約。
  - **Tauri IPC コマンドのドメイン分割 (`src-tauri/src/commands/`)**: 1,215 行に膨らんでいた `src-tauri/src/lib.rs` を `reader.rs`（ビューアー系）、`library.rs`（本棚系）、`settings.rs`（設定・ウィンドウ系）、`mod.rs`（セキュリティ検証）へ分割。`lib.rs` を約 384 行へ大幅スリム化。

### 🐛 不具合修正 (Fixed)
- **HDD 最適化: キャンセルトークン付き2ページ目限定非同期判定パイプライン（ザッピング無負荷 ＆ 確定スプレッド即時提供の両立）**
  - **キャンセルトークンによるザッピング即時中断 (`layout_cancel_token`)**: ユーザーがザッピングで次の本へ移動した瞬間に、直前のタスクを `cancel_token.store(true)` で解凍前・解析前・完了前の各ステップで即時脱出・破棄。過去の処理がキューに溜まることを物理的にゼロ化し、ザッピング連打時の IPC コマンド詰まりとハングアップを根絶。
  - **2ページ目限定の最優先非同期判定 (`spawn_blocking`) ＆ 最初から 100% 確定したスプレッド生成**: 過去に HDD スラッシングを引き起こしていた「全ページ寸法走査ループ（何百回ものランダムシーク）」は完全撤廃したまま、「2ページ目（1ファイルのみ）」を `spawn_blocking` の非同期タスクで判定。立ち止まった本では最初から袖・見返し判定済みの確定スプレッド（`spreads`）が返却されるため、2ページ目にめくった瞬間の「２・３ページ見開き誤露出（数秒後に判定されて左側に2ページ目）」を 100% 根絶。
  - **「表紙単独OFF＋見開き表示」時の物理的事実の活用**: 表紙単独表示が OFF の時は最初から 0 と 1 の 2 ファイルが読み込まれて表示される（HDD 上でシーケンシャル配置のためザッピングでも無負荷）基本仕様に基づき、先頭 2 ファイルに限定した局所的かつ確実なパイプラインに純化。
- **連続読書パイプラインの包括的最適化（ページ送り・シーク・レイアウト安定化）**
  - **進行方向バイアス先読み（前方最優先・後方抑制）**: 次へ進む方向（前方 `+1`, `+2` スプレッド）を最優先でリクエストし、過去の後方ページは直前（`-1`）のみに抑制することで、次ページめくりの先読み完了率を極大化。
  - **シークバー操作時の先読み抑制**: スライダーのドラッグ中は先読みを完全休止し、ドラッグ完了時（`onchange`）または停止時のみ遅延先読みを発火させて I/O スラッシングを根絶。
  - **同一書籍内キャッシュによる戻りめくり 0ms 化**: `manga-page://` プロトコルのレスポンスヘッダーに `Cache-Control: private, max-age=3600` を付与し、同じ本の中で前ページへ戻る際の再解凍コストをゼロ化。
  - **バックグラウンド走査の協調的 I/O 休止**: チャンク走査間に 30ms の微小休止を挿入し、表紙から本編に入った直後のユーザー読書中画像 I/O に磁気ヘッド帯域を 100% 優先。
  - **読書中左右反転ジャンプ防止**: バックグラウンドで袖・見返しの補正スプレッドが生成された際、スプレッドの即時更新を表紙（`currentSpreadIdx === 0`）表示中に限定。本編読書中は現在の見開きペアを維持し、読書中に突然画面が左右反転する視覚的ジャンプを 100% 抑止。
  - **白紙ダミーのレイアウトシフト (CLS) 根絶**: 見開き枠および白紙ダミーを最初から静的な CSS 等分レイアウト（左右 50% 枠）化し、画像ロード後の画面のガタつきを根絶。
- **連続書籍切り替え（ザッピング）時の引っかかり・画像破損マーク・メモリ肥大化を抜本解消**
  - **ザッピング用インメモリキャッシュの完全撤廃 & ゼロコピー同期即答化**: 初回オープン時に 2 ページ目の画像展開・SIMD デコードがブロック実行されていた問題を解消。同期パスでの画像解凍を全廃し、先頭ヘッダーのみ読み取りで 0.01 秒未満で初期スプレッドを即答。袖・見返しの検証はバックグラウンド非同期タスクへ移行。
  - **遅延先読み（Debounced Lazy Prefetch）の導入**: 書籍切り替え直後の不要な前後先読みを停止し、めくりが停止して 300ms 経過した時、または同一書籍内のページめくり時のみ静かに先読みを実行。ザッピング中の I/O 負荷を約 80% 削減し、WebView2 レンダープロセスの非圧縮ビットマップ蓄積を根絶。
  - **先読み画像の明示的メモリ解放 (`clearPrefetches`)**: 新書籍オープン時およびビューアー終了時に、進行中・保持中の先読み `Image` オブジェクトの参照を即座に破棄（`src = ''`）し、メモリリークを防止。
  - **ステート同期の厳格アトミック化 & 画像エラー自動リカバリ**: 新書籍のロード完了時にスプレッドインデックスと書籍情報を同一フレームでアトミックに確定し、旧インデックス混入による 404 エラーを防止。また `<img>` に `onerror` 自動リトライ（80ms）を実装し、過渡的なタイミングでの「画像が無いマーク」の発生を根絶。
  - **Latest-Wins 原則による連打制御**: 入力ガード（ブロック）を一切行わず、ユーザーの連続キー入力・マウス操作に即座に追従しつつ、直前の未完了処理を速やかに破棄して常に最新の 1 冊に全リソースを集中。

---

## [v1.0.1] - 2026-10-19

### 🐛 不具合修正 (Fixed)
- **CSP (Content Security Policy) ポリシー設定による画像・動画・サムネイル読み込み遮断を解消**
  - Windows (WebView2) 環境において、カスタムプロトコルが内部オリジン `http://manga-thumb.localhost` および `http://manga-page.localhost` としてリクエストされる仕様に基づき、CSP の `img-src` および `media-src` にこれらの内部オリジンをホワイトリスト追加。
  - `connect-src` を内部 IPC 通信（`ipc:`, `http://ipc.localhost`）に限定することで、外部データ送信（データ漏洩）や XSS 脅威をブラウザ層で完全遮断しつつ、サムネイルおよびビューアー画像の正常な高速ストリーミング表示を両立。
  - 最新の設定画面 UI に合わせて Playwright E2E テスト（全 12 件）を更新・パスを確認。

---

## [v1.0.0] - 2026-10-19 (Official Release)

### ✨ 新機能 (Added)
- **2ページ目の袖・見返し・本文の高速自動判別アルゴリズムの導入**
  - ZIPアーカイブ内の2ページ目の画像を高速SIMD JPEGデコーダ（`zune-jpeg`）等を活用して超高速にデコード・分析し、画像種別（`Flap` [袖], `Endpaper` [見返し], `Body` [本文]）をミリ秒単位で自動分類する機能（`classify_second_page`）を追加。
  - **見返し判定**: 画面全体が無地（白〜薄灰、文字描線なし）である場合は通常見開き（2右・3左）とし、余計な空白を挟まないよう最適化。
  - **袖判定（縦貫通ストライプ検査アルゴリズム）**: 外端から上端〜下端まで一切遮られない縦貫通余白列の連続幅を検査。これにより、白い衣装や背景白の多い本文作画コマ（`本文6.webp` 等）を袖と誤判定させず、確実に本文として検知。
  - **前後の本ザッピング用インメモリキャッシュ (`second_page_type_cache`)**: 書籍の判別結果をメモリ上に保持し、ビューアー上での連続書籍切り替え時に 0.00ms でキャッシュ再利用。アプリの軽快さを完全に維持。
- **見開き片側単独表示時の白一色・同サイズ白紙ダミーページ描画**
  - 2ページ目左側単独（あるいは右側単独）配置となった際、空白側に存在する側のページと全く同一の表示サイズ（幅・高さ）で白一色（`#ffffff`）のダミーページを自動配置。
  - ウィンドウサイズ変更や全画面表示（F11）にもリアルタイムで自動追従し、自然な本を開いたような見開きレイアウトを実現。
- **設定画面の簡素化・判定サイズ閾値の完全廃止**
  - ファイルサイズによる曖昧な閾値設定（`left_second_page_threshold_kb`）およびバックエンド・フロントエンドのフォールバック判定処理を完全撤廃。
  - 設定画面（⚙️）の「ビューアー表示」に **「袖・見返し自動判別 [実験的]」** トグルスイッチを導入し、画像解析によるスマート判別をシンプルにON/OFFできるように改善。
- **オンデマンド・キーワード抽出への「分類」カテゴリ追加**
  - `(コミック) [サークルA (作者名B)] タイトル.zip` のようにファイル名先頭に位置する丸括弧 `( ... )` または `（ ... ）` を「分類」カテゴリとして認識するロジックを追加。
  - 絞り込みサブメニューに新アイコン（`folder`、アンバーカラー `#fbbf24`）とラベル「分　類」を導入し、`分　類 ➔ サークル ➔ 作　者 ➔ タイトル ➔ タ　グ` の順序で自然に整頓表示。

### 🛡️ セキュリティ (Security)
- **レッドチーミング監査に基づく包括的セキュリティ堅牢化**
  - **ヘッダー偽装型 Zip Bomb 物理展開上限ストリームの強制**: ZIP ヘッダー内の非圧縮サイズ情報に依存せず、すべての展開処理で `take(MAX_SIZE + 1)` による物理ストリーム上限（静止画50MB、動画200MB、メタデータ10MB）を適用。ヘッダーを小さく偽装した高圧縮 Zip Bomb に対しても、物理展開バイト数が上限を超えた瞬間に `CoreError::ZipBombDetected` で確実に遮断。
  - **厳格な Content Security Policy (CSP) の有効化**: `tauri.conf.json` の CSP を設定。外部ネットワーク接続を遮断しつつアプリ内部オリジン（`http://manga-thumb.localhost`, `http://manga-page.localhost`）と IPC のみをホワイトリスト許可し、悪意ある外部データ送信やスクリプトインジェクション（XSS）をブラウザレイヤーで完全に遮断。
  - **IPC コマンドのパス検証 & パストラバーサル防止**: `open_book`, `rename_book`, `delete_book`, `set_book_cover`, および `manga-page` 動画ストリーミングにおいて、`.zip` 拡張子の強制・実在ファイル検証・パストラバーサル文字排除（`..` やスラッシュ）を徹底し、不正な任意ファイル操作を未然防御。

### 🐛 不具合修正 (Fixed)
- **前後の書籍移動（ザッピング）時の瞬間的なチラつき（ブラックフリッカー）を完全解消**
  - ビューアー上で「次の本」「前の本」へ遷移した際、次書籍のオープン完了前に前書籍の画像DOM要素が一瞬破棄されビューアー背景（黒画面）が露出していた問題を解消。
  - 前の書籍の画面描画を維持したまま裏で新書籍をロードし、準備完了瞬間に同一フレームでアトミックに差し替える「シームレス・ハンドオフ設計」を導入。これにより、連続遷移時にも一切のチラつきなく極めて滑らかな読書・ザッピング体験を実現。
- **右クリック絞り込み実行時の検索履歴プルダウン同時表示を抑止**
  - コンテキストメニューからキーワードを選択して絞り込みを適用した際、検索入力欄の `onfocus` イベントが誘発されて履歴ドロップダウンが画面に被さっていた問題を解消。
  - ドロップダウンを確実に閉じるとともに入力欄への過剰フォーカスを外し、本棚の選択状態・キーボードナビゲーションを維持するように改善。

---

## [v0.12.0] - 2026-10-18

### ✨ 新機能 (Added)
- **2ページ目左側単独表示（見開き左右ズレ自動防止）機能 ＆ 可変サイズ閾値設定**
  - 表紙（1ページ目）の直後が本編開始（左ページ）である作品において、2ページ目が指定サイズ以上の場合、見開きの左側（`left_page`）のみに配置し右側（`right_page: None`）を空白枠として保持するレイアウト機能を追加。
  - 3ページ目以降の見開きペア（`[右: 3, 左: 4]` 等）が本来の雑誌・単行本の正しい左右配置に自動整合され、見開きぶち抜きの左右反転やノンブルズレを未然に防止。
  - **可変サイズ判定閾値**: 白紙や警告等のダミーページと実質的な本編画像を正確に判別できるよう、設定画面の「外観・表示」タブにトグルスイッチ（デフォルト: ON）および「判定サイズ (KB)」（数値入力、デフォルト: 20 KB）を追加。
  - **WebM動画ページの常時単ページ（中央）表示**: アーカイブ内に含まれる WebM 動画ページは、見開き表示中であっても横長画像と同様に前後の見開きペアから独立させ、常に単独全幅（中央）で表示するようレイアウト計算を強化。
  - **数値入力の境界値サニタイズ**: 設定画面の判定サイズ入力において、空文字や負数、上限値超過（102400 KB 超）を安全にクランプ・フォールバック（デフォルト: 20 KB）するよう堅牢化。
  - **Hit-testing 検証付き E2E テストの拡充**: ビューアー遷移時に左側のみに画像が描画され右側が空白であること、WebM動画が単ページ中央表示されること、および設定画面での境界値サニタイズと保存が正常に行われることを自動検証。

---

## [v0.11.0] - 2026-10-18

### ✨ 新機能 (Added)
- **右クリック時オンデマンド・キーワード抽出機能 ＆ カテゴリ分類整頓**
  - 本棚の全件スキャン（2万冊走査時）における括弧解析・文字列分割処理を完全排除し、スキャン時はタイトル正規化のみを高速処理（`BookNameParser::parse_fast`）するよう改善。
  - 本棚の作品カードを右クリックして「絞り込み」メニューを表示した瞬間にのみ、該当の1冊についてファイル名からキーワードをオンデマンド抽出（`extractCategorizedKeywords`）。
  - **キーワードのカテゴリ自動分類**: ファイル名の主要角括弧 `[...]`（サークル・作者）および内包丸括弧 `(...)`、括弧外テキスト（タイトル）、その他の括弧（タグ）を解析し、「サークル」「作者」「タイトル」「タグ」の4種に自動分類。
  - **整頓表示 ＆ カテゴリ別ベクターSVGアイコン**: 右クリック「絞り込み」サブメニュー内の並び順を `サークル ➔ 作者 ➔ タイトル ➔ タグ` に固定し、各項目の先頭にカテゴリ別のクリーンなベクターSVGアイコン（サークル: `flag` [ピンク], 作者: `user` [パープル], タイトル: `book-open` [ブルー], タグ: `tag` [グリーン]）をインライン配置。幾何学形状の違いと上品なアクセントカラーにより、アプリ全体のモダンUIに完全統一された高い視認性を実現。
  - キーワード抽出処理がスキャンループから分離されたことで、初期フォルダ読み込みやフォルダ切り替えの速度・メモリ効率が劇的に向上。
  - キーワード変更時の本棚全件再スキャン（`loadLibrary`）を完全撤廃し、設定変更が即座に反映されるよう改善。
- **除外キーワード（NGワード）の正規表現（`/pattern/flags`）対応 ＆ 部分文字列サニタイズ（削り落とし）**
  - 設定画面の「除外キーワード」において、通常の文字列（`DL版`, `AI生成` 等）に加えて、スラッシュ記法による正規表現（例: `/^C\d+$/i`, `/^\d+p$/i`, `/_\d{5,}$/`）の登録に対応。
  - **部分文字列の削り落とし（サニタイズ）と除外の調和**: 正規表現で部分マッチした不要な文字列（例: 末尾の数値ID等）のみを綺麗に削り落としてキーワード本体を保持（全体マッチで空になった場合は丸ごと除外、通常ワードは完全一致で丸ごと除外）。
  - **リアルタイム構文検証**: 入力中の正規表現エラーをインラインで赤色警告表示し、不正な構文の登録を未然に防止。
- **テキスト入力欄共通自作コンテキストメニュー（`TextInputContextMenu`）の導入 ＆ 本棚余白・背景の右クリック抑止**
  - 本棚の検索入力欄、ファイル名変更（リネーム）モーダルの入力欄、および設定画面の除外キーワード（NGワード）追加欄のすべてに、統一コンポーネント `TextInputContextMenu` を導入。ブラウザ標準の長大なメニューを排除し、洗練された切り取り・コピー・貼り付け・全選択・消去メニューを提供。
  - 本棚全体の余白（グリッド背景やヘッダー余白等）および設定モーダル背景での右クリック時に、ブラウザ標準メニューが出ないよう安全に抑止。デスクトップアプリとして余分なブラウザUIの露出を根絶。

### 🐛 不具合修正 (Fixed)
- **レッドチーミング検証に基づくセキュリティ・UI堅牢性向上（指摘 1〜4 の全面解消）**
  - **指摘 1（モーダル上の Esc キー優先順位の適正化）**: リネームモーダル等の上で自作コンテキストメニューを開いた際に `Esc` を押すと、モーダルごと消滅していた不具合を修正。最前面のコンテキストメニューのみが安全に閉じ、二重押しでモーダルが閉じる正常なスタック順序へ改善。
  - **指摘 2（正規表現 ReDoS 未然防御）**: 設定画面の除外キーワード登録時に、指数時間バックトラッキング（ReDoS）を引き起こす危険な反復構造（`(\w+)+` 等）を構文検査で検知し、インライン赤字警告とともに追加をブロック。また、サニタイズ処理での文字列長を最大256文字にキャップしてフリーズリスクを物理遮断。
  - **指摘 3（Windows 禁止文字・予約名のリアルタイム検証）**: リネームモーダルにおいて、Windows の禁止文字（`\ / : * ? " < > |`）、末尾ピリオド/スペース、および予約デバイス名（`CON`, `PRN`, `AUX`, `NUL` 等）をリアルタイムに検査。エラー時は入力欄を赤枠表示して「変更する」ボタンを無効化し、OS エラーダイアログの表示を未然に根絶。
  - **指摘 4（モーダル展開時のフォーカストラップ）**: リネームモーダル、ZIP 追加モーダル、および設定モーダルにおいて、`Tab` / `Shift+Tab` キー押下時にフォーカスがモーダル内部のボタン・入力要素間のみで循環するフォーカストラップを導入。背景要素へのフォーカス漏れを遮断。
- **リネームモーダル等の上でテキスト入力右クリックメニューが背面に隠れてしまう不具合の修正**
  - モーダル（リネームモーダル: `z-index: 1100` 等）が表示されている状態で入力欄を右クリックした際、自作コンテキストメニューの `z-index` が `1050 / 1051` であったため、モーダル背景の奥に隠れてクリック操作ができなくなっていた問題を修正。
  - `TextInputContextMenu` の `z-index` を `2000 / 2001` へ引き上げ、DOM 上の配置順もモーダル群の後方へ再配置することで、いかなるモーダル上でも最前面に確実に表示・操作可能となるよう改善。
  - E2E テストにおいて単なる表示有無（`toBeVisible`）だけでなく、重なり順の判定（`document.elementFromPoint` による最前面検証）および実際のボタンクリック操作の検証を追加し、再発を防止。
- **検索履歴存在時の検索入力欄・検索枠右クリックによる自作メニュー表示の修正**
  - 検索履歴が存在する状態で検索欄を右クリックした際、直前の `focus` イベントで検索履歴ドロップダウンの全画面透明バックドロップ（`.dropdown-backdrop`）が画面最前面に展開され、右クリックイベントを横取りしてブラウザ標準メニューが表示されてしまう不具合を修正。
  - 右クリック押下時（`mousedown`）にドロップダウンを強制的に非表示化し、全画面透明バックドロップの割り込みを根絶。
  - `<input>` 内部だけでなく外側の検索枠コンテナ（`.search-box`）全体でも右クリックイベントを捕捉し、枠線付近や虫眼鏡アイコンを右クリックした場合でも自作コンテキストメニューが100%確実に表示されるよう改善。
- **設定画面表示時の本棚キー操作抑止および入力欄でのキー競合の修正**
  - 設定モーダル表示中にも本棚側のグローバルキーリスナーがアクティブであったため、除外ワード等の入力欄で `/` を入力した際に検索欄へフォーカスが移動してしまったり、左右矢印キーでカーソル移動しようとした際に本棚の本が選択移動してしまう不具合を修正。
  - `ShelfView` の `isActive` プロパティを設定画面表示中に `false` となるよう連動させ、さらに他入力要素フォーカス時のキー横取り防止安全ガードを追加。
- **うごイラ再生時の左右矢印キー操作の再生方向・スライダー合致化**
  - 右開き漫画基準（`←` 進む / `→` 戻る）のデフォルトキー割り当てがうごイラプレイヤーにも適用されていた問題を修正。
  - タイムラインスライダー（左➔右）およびアニメーション再生方向に合わせ、`→` で「コマ送り（進む）」、`←` で「コマ戻し（戻る）」となるよう直感的な方向へ逆転。

## [v0.10.0] - 2026-10-18

### ✨ 新機能 (Added)
- **スマート・サムネイルキュー制御（連続スクロール・キー移動・検索入力時の不要キュー完全根絶）の実装**
  - **真の可視領域優先キューイング（画面外バッファ逆転の根絶）**: 仮想スクロールの描画カクつき防止用バッファ（上下計4行）からの先行キュー投入を廃止。ユーザーの目に実際に見えている画面範囲（`actualVisibleBooks`: 約24冊）から最優先で 16 件を抽出し、画面外バッファは後回しにすることで、通過した画面外の本が画面中央の本より先に生成される待ち時間を完全根絶。
  - **サムネイルモニター（F12）の画面内カウント完全一致**: 「画面内未生成」および「画面内総数」のカウントを、非表示バッファを除外した真の画面内冊数（約24冊）に同期し、視覚情報と数値を 1 冊の狂いもなく完全一致。
  - **ウィンドウサイズ変更（リサイズ）＆列数・高さの実測完全同期**: `ResizeObserver` により実際の DOM（`.book-grid`）からブラウザの配置列数（`gridTemplateColumns` の実数）とカード実寸高さを動的再計測し、DPI スケーリング環境での列ズレを完全排除。ウィンドウ枠ドラッグ中もキューを保留し、サイズ決定時に新しく視界に入った本を即時キューへ投入。
  - **マウス・キーボード統合スクロール制御 (`scrollend` ＆ `isKeyNavigating`)**: ブラウザ（WebView2）標準の `scroll` および `scrollend` イベントを活用し、マウスホイール・スクロールバードラッグ・キーボード長押し（`↓`/`↑`/`PageDown` 等）の全移動操作を統一的なスクロール状態（`isUserScrolling`）で同期管理。特にキー長押し時にプログラムスクロール（`scrollTop` 代入）によって即時発火する偽の `scrollend` を `isKeyNavigating` で確実に遮断し、キーから指を離した瞬間（`keyup`）まで通過途中の不要なサムネイル要求を完全に抑止。
  - **保留引き継ぎ（`pendingScheduleOnIdle`）によるキュー消失デッドロックの完全解消**: スクロール停止の瞬間（キー離脱・ホイール静止時）に直前のバッチが実行中（`isBatchRunning`）であった場合でも要求を破棄せず保留フラグ（`pendingScheduleOnIdle`）を立て、直前バッチの完了直後にユーザーの目の前にある最新画面（真の可視領域）を対象に即時キューを発行。停止後にサムネイルが一切生成されなくなるタイマー消滅デッドロックを根絶。
  - **移動世代管理（Generation ID）**: スクロールやキーボード移動が発生するたびに `navGen` をインクリメント。通過中に発行された過去のバッチ通信結果を無効化し、ユーザーがピタッと止まった最新の停止位置の画面を最優先で処理。
  - **検索タイピング中の中間キュー保留**: 検索入力欄へのタイピング中やIME変換中はサムネイル生成キューの発行を完全保留。タイピング停止（250ms経過）または `Enter` 確定時に初めて最終的な検索結果画面の先頭16冊のみをスマートに投入し、入力完了時の不要なキュー待ち行列を根絶。
- **サムネイル1件ごとリアルタイム反映（プログレッシブ・ストリーミング生成）の実装**
  - 従来の「16件すべて完了するまで待ってから一括表示する」ストップ・アンド・ゴー方式を改善し、1件抽出されるごとに画面へ即座にポンと反映されるプログレッシブ・ストリーミング方式へ進化。
  - **オンメモリ一時バッファ（`PENDING_THUMBNAIL_BYTES`）の導入**:
    - 生成されたばかりのWebPバイト列をオンメモリ一時キャッシュへ即座に登録し、Tauri イベント `thumbnail-item-ready` を発信。
    - `manga-thumb://` カスタムプロトコルハンドラは redb コミット完了を待たずにこのオンメモリバッファを先行参照し、ミリ秒単位で画像を先行描画。
    - バッチ（最大16件）終了時に `redb` の単一トランザクション（1回の fsync）でディスク一括保存し、オンメモリバッファを安全にクリーンアップ。
    - **効果**: HDDの磁気ヘッド保護（直列シーク）とKVSの最高効率I/Oを100%維持したまま、ユーザーの体感待ち時間をほぼゼロに短縮。
  - **デバッグモニター（F12）とのリアルタイム連携**:
    - `thumbnail-item-ready` 受信時に `In-Flight` リストから該当書籍が即座に除外され、16 ➔ 15 ➔ 14 ... と1件ずつリアルタイムに消化されるカウントダウン表示に対応。
- **サムネイル作成キュー デバッグモニター（F12トグル表示）の実装**
  - サムネイル生成パイプラインのリアルタイム状況（稼働ステータス、In-Flight処理中ファイルリスト、画面内・本棚全体の進捗率、バッチ処理速度・平均ms/冊、スキップ・失敗件数）を可視化するフローティングHUD（すりガラス調パネル）を導入。
  - **F12キーでのトグル表示**: ブラウザ標準のDevTools起動を抑制し、F12キー押下で即座にデバッグモニターの表示／非表示を切替可能。
  - **最小化（コンパクト）モード**: タイトルバーの最小化ボタンから1行バッジ表示（ステータス＋画面内・全体の進捗数のみ）へ折りたたみ可能。
  - **負荷ゼロ設計**: モニター非表示時は追加計算を完全停止し、表示中もライブラリ全体走査をバッチ完了時・読込時のみに限定することで、2万冊環境でのスクロール性能・描画FPSを完全に維持。

### 🎨 外観・スタイル (Changed)
- **本棚ヘッダーUIのシンプル化と視覚ノイズの低減**
  - **「フォルダを開く」ボタンのアイコン化**: 青色ベタ塗り・テキスト付きの大きなボタンを廃止し、設定ボタンなどと共通規格の角丸アイコンボタン（`[📂]`、ツールチップ: `フォルダを開く`）へ刷新。
  - **画面上リロードボタンの廃止**: フォルダ監視（`shelf-changed`）や各種ファイル操作（D&D、削除、リネーム、表紙変更）によるリアルタイム自動同期が確立されたため、画面上のリロードボタン（`[🔄]`）を廃止（`F5` キー操作はセーフティネットとして継続維持）。
  - **フォルダ欄の大幅拡張 & スマートパス省略（先頭ドライブ＋末尾階層表示）**: フォルダ選択ボックスの上限幅（従来300px）を最大650pxへ拡大し、ヘッダーで最も広く専有するレイアウトへ変更。長いファイルパスや深い階層の書庫でも、先頭ドライブレターと末尾の重要階層を残すスマート省略（例: `D:\...\WeeklyJump\DragonBall`）を導入し、ツールチップでフルパスを確認可能に。ドロップダウン一覧メニューの幅もボタン幅追従＋最大850pxへ拡大し、履歴項目にもフォルダ欄と完全に同一のスマート省略ルールを統一適用。
  - **検索入力欄のフォーカス時アニメーション撤廃（固定幅化）**: フォーカス時に幅が+30px伸びる挙動を廃止し、260pxの固定幅に統一することで周囲のボタンの位置ズレを防止。

### ♻️ リファクタリング (Refactored)
- **`scheduleBatchThumbnails` の引数・制御フローのシンプル化**
  - スクロール中・検索入力中の即時 return ガードと重複していたデフォルト引数の不要な条件分岐を整理し、`delayMs = 20` の直接定義へ簡素化。

## [v0.9.0] - 2026-10-18

### ✨ 新機能 (Added)
- **ベクターSVGアイコンシステム（Lucide準拠のクリーンな線画セット）の導入**
  - OS絵文字を完全撤廃し、超軽量ベクターSVGコンポーネント（`<Icon>`）を新規導入。環境に左右されない統一感のある視覚デザインを実現。
- **設定パネル（SettingsModal）の2カラム構成への全面刷新**
  - 左サイドバー（「外観・表示」「操作・入力設定」「ストレージ」「除外フィルター」の4カテゴリー）＋ 右コンテンツカードの洗練されたデスクトップUIへ刷新。
  - **マウス操作割り当ての直接入力キャプチャ化**: ドロップダウン選択を全廃し、キーボードと同様に「枠クリック ➔ ホイール回転・右クリック・中クリック・サイドボタン直接入力」で即座にバインドされる直感操作へ統一。
  - **ビジュアルテーマ選択**: ミニチュアプレビュー付きカード選択（システム連動・ダーク・ライト）。
  - **モダン・入力コンポーネント**: 滑らかなトグルスイッチ（Switch）、キートップ風バッジ（`<kbd>`）、キャッシュ使用量メーター、アニメーション付きNGワードピルタグ。
- **ビューアー画面（ReaderView & UgoiraPlayer）のアイランド型フローティングHUD**
  - 画面全幅の暗い帯を廃止し、画面下部にふわりと浮くカプセル型（Pill-shaped）のすりガラス（`backdrop-filter: blur(16px)`）操作バーを採用。
  - スタイリッシュな現在ページバッジ（`4-3 / 32`）と、日本の漫画（右開き）にフィットするスリムなシークバースライダー。
  - OSDトースト通知をスプリングイージング（`cubic-bezier(0.16, 1, 0.3, 1)`）で滑らかにポップするモダンUIへ改善。
- **本棚画面（ShelfView）の洗練**
  - **検索入力欄の自作コンテキストメニュー**: Chromium標準の長大なメニュー（絵文字、パスワード管理、音声入力等）を完全遮断し、切り取り・コピー・貼り付け・すべて選択・消去のコンパクトな独自メニューを実装。
  - **検索履歴ドロップダウン（最大10件・個別削除対応）**: 検索語句を `localStorage` へ自動保存。検索欄フォーカス時または `↓` キーで展開し、フォルダ履歴と同様に各項目右端の `✕` ボタンから個別に削除可能。
  - **検索欄キーボードナビゲーション**:
    - `Enter`: 検索履歴登録後、入力欄のフォーカスを解除して本棚の先頭本を選択状態へ移行。そのまま矢印キーで本を選び即座に閲覧可能。
    - `↓` / `↑`: 履歴一覧の上下選択・リアルタイム反映（一番上で元の入力へ復帰）。
    - `Esc`: 履歴ドロップダウンを閉じ、元の入力へ復帰。
  - **サムネイル未作成時の静的プレースホルダー化**: グラデーション波打ちアニメーションを廃止し、静的な背景と落ち着いた半透明ベクターアイコン表示へ統一。
  - **フォルダ選択ボックスとソート選択のデザイン調和**: 余白、左アイコンの絶対配置、矢印、太文字（`font-weight: 600`）、ホバー挙動をソート選択ボックスと完全調和。
  - **フロストガラスバッジ**: すりガラス（`backdrop-filter: blur(8px)`）と微細なインナーハイライトボーダーを持つピル型バッジ（通常漫画: `32 P`、動画/うごイラ: クリーンなベクター再生アイコン）。
  - **KBar風検索バー**: SVG検索アイコン、ショートカットヒントバッジ（`/ or Ctrl+F`）、Webkitネイティブボタンを排除した専用クリアボタン（`✕`）を実装。
  - **スプリングホバー**: スプリングイージング（`cubic-bezier(0.16, 1, 0.3, 1)`）による滑らかな浮遊感とインナーシャドウ。

### 🎨 外観・スタイル (Changed)
- **モダンデザイントークン & レイヤードパレットの整備 (`app.css`)**
  - Tailwind Zinc/Slate系の上質な階層ダーク/ライトカラーパレット、多層シャドウ（Elevation）、すりガラスパネル（`glass-panel`）、境界線ハイライト（`inset 0 1px 0 rgba(255, 255, 255, 0.07)`）を整備。
- **設定画面の操作割り当てテーブルヘッダー中央揃え**: 「アクション」「キーボード」「マウス」の列見出しを美しく中央配置。


---

## [v0.8.0] - 2026-10-17

### ✨ 新機能 (Added)
- **本棚サムネイル右下の情報バッジ（ページ数・再生マーク）**
  - 本棚の各作品サムネイル右下に、作品の種類やボリュームを即座に把握できるオーバーレイバッジを実装。
    - 通常漫画: ページ数（例: `32 P`）
    - pixivうごイラ / WebM動画: 再生マーク（`▶`）
  - サムネイルバッチ生成時に ZIP 目録から 1 シークで静止画枚数とうごイラ/WebM有無を同時検出し、追加のディスクアクセス 0 回で取得。
  - キャッシュ済み書籍はオンメモリ索引から起動直後のスキャン時にディスクアクセス 0 回で即座に反映され、未キャッシュ書籍はサムネイル生成と同時にプログレッシブに表示。

### ⚡ パフォーマンス・改善 (Changed)
- **`redb` メタデータテーブルの統合 (`meta`)**
  - キャッシュ管理テーブルを `meta` (`key -> (file_size, modified_time, page_count, media_type)`) に集約し、オンメモリ索引から 4要素タプルを直接ロードすることで、複数テーブル同期や中間状態のハンドリングを排除して処理を最速化。

---

## [v0.7.0] - 2026-10-17

### ✨ 新機能 (Added)
- **仮想スクロールグリッド（Virtual Grid）＆ バッチサムネイル一括生成 (`request_thumbnails_batch`, `put_many`)**
  - 2 万冊規模の本棚でも画面内の可視行（約 30〜50 ノード）のみを DOM 描画する仮想スクロールを実装し、初期マウント・検索・ソート時のレンダリング負荷を激減。
  - 未キャッシュのサムネイルを最大 16 冊単位のバッチ要求にまとめ、HDD シークを直列化した上で `redb` の単一書き込みトランザクション（1 回の `fsync`）で一括コミット。
- **ビューアー内での手動表紙設定 (`T` キー) & 1ページ進む (`S` キー)**
  - 「ファイル名からは表紙を確定できない」前提に基づき、ビューアー（またはうごイラプレイヤー）で現在開いているページを `T` キーまたは上部バーボタン（見開き時は左/右選択可）で即座に表紙サムネイルとして `redb` に上書き登録可能（`?t=timestamp` キャッシュバスター付き）。
  - 現在どのページ（見開き・単ページ問わず）を表示していても、`S` キー（設定で変更・マウス割当可）または上部バーの「1頁進む」ボタンで基準ページを 1 ページだけ進め、その位置を起点に前後の見開きペアを再構成（`LayoutEngine::calculate_spreads_with_anchor`）する機能を実装。
  - 閲覧中に `V` キーまたは上部バーから「自動 / 強制見開き / 強制単ページ」を切り替え可能にし、先頭・最終ページや最初の本・最後の本への到達時を含む OSD トースト通知を追加。
- **スペース区切り AND 検索 ＆ `-word` 除外（NOT）検索**
  - 複数キーワードの掛け合わせ検索および `-word` による除外フィルタリングに対応。コンテキストメニューの「絞り込み」で `Ctrl+クリック` すると検索欄へ AND 追加。
- **本棚のユーザビリティ強化（履歴の個別削除・ZIP D&Dでの移動/コピー/上書き追加・冊数バッジ・カスタムリネームモーダル・ポータブル優先キャッシュ先指定）**
  - 最近開いたフォルダ履歴（最大 10 件）をカスタムドロップダウン化し、各項目右側の `✕` ボタンから個別に履歴を削除できる機能（`remove_recent_folder`）を追加。
  - 本棚フォルダを開いている状態で `.zip` ファイルをドラッグ＆ドロップした際、現在開いている本棚フォルダへ **移動 (`✂️ 移動する` 最優先配置)** または **コピー (`📥 コピーする`)** して追加できる確認モーダル（`import_books`、同名ファイルが存在する場合は上書き／スキップを選択可能、別ドライブ間の移動フォールバック対応）を実装。
  - 冊数バッジ（`表示中 / 総冊数`）を追加。
  - `window.prompt()` を廃止し、拡張子を除いたベース名を自動選択するカスタムリネームモーダル（`F2` キー対応）を実装。
  - ポータブル運用を重視し、デフォルト保存先をプログラムフォルダ内（`./cache`, `./config`）とした上で、書き込み不可時の多段フォールバックおよび設定画面での実パス表示・変更・リセット UI を追加。
  - うごイラプレイヤーの下部バーに再生/一時停止ボタン、再生速度セレクター（`0.5x`〜`2.0x`）、ループ切替ボタンを追加。

### ⚡ パフォーマンス・改善 (Changed)
- **非同期カスタムプロトコル化 (`manga-thumb://`, `manga-page://`) & Base64 完全廃止**
  - `manga-thumb://` と `manga-page://` を非同期プロトコル（`register_asynchronous_uri_scheme_protocol` + `spawn_blocking`）へ刷新し、HDD スピンアップ待ちでも UI スレッドを一切ブロックしない設計を実現。WebM 動画プレビューも `/video-preview.webm` ストリーミングに統合し Base64 IPC を全廃。
- **キャッシュファイル生成の適正化 & クリーンアップ**
  - サムネイル対象ファイルが存在しないフォルダや有効な画像が得られないフォルダでは空の `.redb` ファイルを作成せず、全書籍削除時には空になった `.redb` ファイルを自動削除。
- **1ページ進む・表示モード切替時の同一書庫＆寸法キャッシュ再利用**
  - 既に開いている `Arc<MangaArchive>` と取得済み画像寸法キャッシュ（`current_dimensions`）を再利用し、ディスクへの再アクセスなしで即座にスプレッドを再構成。

---

## [v0.6.0] - 2026-10-17

### ✨ 新機能 (Added)
- **組み込み KVS `redb` による単一ファイルキャッシュ (`<cache_dir>/<folder_hash>.redb`) & 専用プロトコル (`manga-thumb://`)**
  - 従来の個別 `.webp` ファイル群および本棚ごとのサブディレクトリを廃止し、キャッシュディレクトリ直下に本棚フォルダごとの単一 KVS ファイル `<folder_hash>.redb` を配置するアーキテクチャへ全面刷新。
  - オープン時に軽量なメタテーブル（`META_TABLE`）のみからオンメモリ索引を構築することで、2 万冊規模の本棚スキャンでもディスクの `exists()` システムコール 0 回を達成。
- **本棚フォルダのリアルタイム監視 (`ShelfWatcher`) & 外部リネーム自動引き継ぎ**
  - 開いている本棚フォルダをバックグラウンドで監視し、エクスプローラー等でのファイル追加・削除・名前変更を検知して 300ms デバウンスで自動再スキャン。
  - 外部でリネームされた ZIP ファイルも `(file_size, modified_time)` の指紋照合により単一トランザクション（`alias_many`）でサムネイルを再生成なしに自動引き継ぎ。

### ⚡ パフォーマンス・改善 (Changed)
- **サムネイル生成パイプラインの高速・省メモリ化**
  - 1 枚だけ抽出して閉じるサムネイル生成では `Mmap` ではなく `BufReader`（64KB）を使用し、OS の仮想メモリマッピング負荷を回避。
  - リサイズフィルタに `FilterType::Bilinear` を採用し、`ImageRgb8`（`U8x3`）は RGBA8 変換を省いて直接リサイズすることで CPU 演算とメモリアロケーションを大幅削減。
- **大規模本棚での $O(1)$ インデックス参照 (`bookByPath`)**
  - 配列の線形探索（`books.find`）を廃止し、`Map<string, MangaBookItem>` による $O(1)$ 検索へ移行。
- **ビューアー並行ストリーミング & 初期オープンの最適化**
  - `open_book` の非同期スプレッド検証タスクでオープン済みの `Arc<MangaArchive>` と先頭ページ寸法を再利用し、二重オープン・二重ヘッダー解析を排除。
  - `manga-page://` プロトコルで `Arc<MangaArchive>` クローン直後に Mutex ロックを即時解放し、見開き 2 ページやうごイラ複数フレームの完全並列解凍を実現。
  - うごイラ再生時に先頭フレームの `Image` インスタンスを再利用し、設定画面からのキャッシュクリア実行時に本棚サムネイルが即座に再生成されるよう改善。

### 🐛 不具合修正 (Fixed)
- **ビューアーで「次の本」を繰り返した際に直前の本の 1 ページ目が表示・キャッシュされる不具合を修正**
  - Svelte 5 の描画フェーズで `$effect` 発火前に新しい本の URL で古いアーカイブの 0 ページ目がリクエスト・キャッシュされる競合を、`loadedBookPath` による同期ガードと `manga-page://` 側の書籍パス一致検証（不一致時は `409 Conflict` / `no-store`）の二重防御で解消。
- **一度開いた本をリネーム・削除した際の Windows ファイルロックエラー（`os error 32`）を修正**
  - `rename_book` / `delete_book` 実行前に対象書籍がメモリマップ（`current_archive`）されていれば即座に解放するよう修正。
- **うごイラ再生時の逆コマ送りキーバインドの不具合を修正**
  - 前のページ（戻る）キー押下時に逆方向（`stepFrame(-1)`）へ正しくコマ送りされるよう修正。

---

## [v0.5.0] - 2026-10-16

### ✨ 新機能 (Added)
- **カスタムストリーミングプロトコル (`manga-page://`) によるゼロオーバーヘッド高速描画**
  - 従来の Base64 データ変換（メモリ約1.33倍消費およびGC負荷）を完全撤廃。
  - Tauri 2 のカスタム URI スキームプロトコルを実装し、Rust バックエンドから WebView2 のネイティブ描画パイプラインへダイレクトにストリーミング供給。長編通読時のメモリ使用量とレスポンスを大幅に改善。
- **プログレッシブレイアウト＆超高速オープン（約0.02秒）**
  - 作品を開いた際、先頭ページ群の寸法だけをヘッダーから最小限（2KB）で即座に読み込み、約0.02秒で1ページ目を先行表示。
  - 残りページはバックグラウンド非同期（`spawn_blocking`）で静かに検証し、横長見開き画像が存在する場合のみスプレッドを自動補正。
- **ファイル単位シークバーと現在ページ「4-3」表記**
  - ビューアー下部のシークバーをスプレッド（見開き単位）から実ファイル数単位（`0` 〜 `総ページ数-1`）へ刷新。
  - 見開き表示時は「4-3 / 100」のように両方のファイル番号を正確かつ自然にインジケーター表示。
- **裏表紙（余った最後の1ページ）の中央単独表示対応**
  - 見開き表示時に最後の1ページが単独で余った場合、表紙（1ページ目）と同様に中央単独ページとして美しくレイアウト。
- **入れ子括弧 `[サークル名 (作家名)]` の再帰的キーワード分解**
  - 二重・三重にネストされた括弧内のキーワードを再帰的に分解抽出。サークル名や作家名を個別に認識し、右クリック「絞り込み」から即座に絞り込み可能。
- **検索欄「✕」クリアボタンとEscapeキーによる解除**
  - 検索欄右端にワンクリックでクリアできる「✕」ボタンを新設。Escキーでも瞬時に絞り込みを解除し本棚へフォーカス復帰。
- **Windows WebView2 ブラウザアクセラレータキーの無効化**
  - F3（検索バー）や Ctrl+P（印刷ダイアログ）など、ビューアー操作と干渉する WebView2 デフォルトのブラウザショートカットを一括無効化。

### 🎨 改善・UI/UX (Changed)
- **絞り込み時・解除時のカーソル正確な追従とスクロール復元**
  - インデックス数値に依存しないファイルパス（`selectedBookPath`）主軸の選択追従モデルへ刷新。
  - 絞り込み時にその本が結果の先頭になく途中にあっても正確にフォーカスを当て、解除時にも数千冊の全件リストの中から元の本にピタリと選択枠を復元・スクロール。
- **コンテキストメニューの洗練**
  - 右クリックメニュー上段の冗長なファイル名ヘッダーを削除し、よりコンパクトでスピーディな操作感に改善。

### ⚡ パフォーマンス・安定性 (Performance & Reliability)
- **優先サムネイルキューの最適化＆CPU/メモリ急増防止**
  - スクロールを瞬間ジャンプ（`behavior: 'auto'`）に変更し、途中の数千冊の不要な交差検知（`IntersectionObserver`）を排除。
  - 「最大2並行」「画面内の本・選択中の本を最前列割り込み（LIFO）」「画面外離脱時の自動キャンセル」「絞り込み変更時のパージ」を完備し、1万冊規模の大量環境でもCPU/メモリが暴走しない堅牢なキュー管理を確立。
- **Svelte 5 Proxyリアクティビティの適正化**
  - サムネイル生成完了時の配列全体再生成（`books = [...books]`）を撤廃し、エフェクトの不要な再発火ループを根絶。
- **Rust側パニック要因の完全排除**
  - 画像リサイズ処理における `unwrap()` を安全なエラーハンドリング（`ok_or_else`）へ置き換え、クラッシュ耐性を強化。

### 🐛 不具合修正 (Fixed)
- **絞り込み解除後のEnterキー押下時のオープン対象を修正**
  - 検索欄フォーカス時に先頭（0番目）の本を決め打ちで開いていた問題を解消し、常にカーソルが当たっている本を確実に開くよう修正。

---

## [v0.4.0] - 2026-10-15

### ✨ 新機能 (Added)
- **pixivうごイラ（Ugoira）アニメーションZIP完全対応**
  - ZIPアーカイブ内の `animation.json` / `ugoira.json` を自動認識し、各フレーム画像とディレイ（ms）を高精度にパース。
  - `<canvas>` と `requestAnimationFrame` による高速ループ再生。
  - 通常漫画とうごイラを跨いでも前後の作品へシームレスに自動切り替え。
- **体感待ち時間ゼロのプログレッシブ即時再生**
  - 作品を開いた瞬間、先頭フレーム（0コマ目）を最優先で取得・即時描画。全フレームの展開完了を待つことなく0秒で画面が表示。
  - バックグラウンドで残りのフレームをストリーミング読み込みし、滑らかにループ再生へ移行。
- **アプリアイコンの全面刷新（Windows 11 Fluent Design）**
  - Modern Fluent Book（角丸透過スクエアプレート）の高品質マルチサイズアイコンを展開・適用。

### 🎨 改善・UI/UX (Changed)
- **うごイラUIと通常漫画UIの完全統合**
  - 上部・下部バーを通常漫画ビューアーと同一の「すりガラス調バー（`rgba(18, 18, 20, 0.88)` + `backdrop-filter: blur(8px)`）」およびスムーズなスライドインアニメーションに統一。
  - 下部コントロールを「フレームインジケーター（`現在 / 総数`）＋シークバー」のみの洗練された1行構成に統一。
- **設定画面のマウス操作・キーバインド連動**
  - 右クリック、サイドボタン（進む/戻る）、中ボタン、ホイール操作などの設定画面での割り当てにうごイラ時の操作も追随。
- **Rust側 ZIP連続一括展開の最適化**
  - 単一の `ZipArchive` インスタンスから全フレームを連続展開する `extract_ugoira_frames_bytes` を新設。ZIPセントラルディレクトリの再パースを排除し、展開時間を従来の 1/3 〜 1/5 に短縮。

### 🐛 不具合修正 (Fixed)
- **動画およびうごイラのウィンドウサイズ追随修正**
  - ウィンドウリサイズ時に動画やうごイラCanvasがアスペクト比を維持しつつウィンドウ全体に追随するよう修正。
- **全画面表示・作品切り替え時のバグ修正**
  - うごイラから次の本へ移動した際に全画面が解除されてしまう不具合を修正。
  - うごイラから通常本へ移動した際に「うごイラの読み込みに失敗しました」エラーダイアログが出るレースコンディションを完全解消。

---

## [v0.3.0] - 2026-10-14

### ✨ 新機能 (Added)
- **WebM動画ページのインライン自動ループ再生**
  - ZIPアーカイブ内の `.webm` 形式動画ファイルを自動認識し、ビューアー内でインライン自動ループ再生（ミュート・playsinline・単独ページ自動配置）。
- **WebM動画サムネイルの自動キャプチャ＆キャッシュ保存**
  - WebM動画の先頭フレームをWebView2を活用して自動キャプチャし、WebPサムネイルとしてディスクキャッシュ保存（VP8 / VP9 / AV1 すべての動画コーデックに対応）。
- **括弧内キーワードの区切り文字分割抽出**
  - `[]` や `()` などの括弧内に含まれるタグ文字列を、カンマ（`,` `，`）、読点（`、`）、スラッシュ（`/` `／`）、セミコロン（`;` `；`）で個別に分割抽出。
  - 括弧を除いた作品タイトル本体もキーワード一覧に含め、右クリック「絞り込み」からサークル・タグ・作品名で個別に即座に絞り込み可能。
- **設定画面でのNGワード即時反映**
  - 設定モーダルでNGワードを追加・削除して保存した際、手動リロード不要で現在開いている本棚を自動再スキャンし、即座にキーワード抽出結果へ反映。
- **モダン・スクロールバー (Windows 11 / Fluent風 スリークデザイン)**
  - 幅8pxのスリム化、完全透明レール、角丸カプセル形状、通常時半透明・ホバー/ドラッグ時ハイライトのスクロールバーをグローバル適用（ダーク/ライトテーマ完全連動）。
- **コンテキストメニュー（絞り込み）の可変幅化＆スマート見切れ防止**
  - サブメニューの横幅をキーワード文字列に合わせて自然に伸縮（最大30文字対応）。
  - ウィンドウ右端・下端付近での右クリック時、サブメニューを自動的に左側・上側へ反転展開し、画面外への飛び出しを完全に防止。

### 🐛 不具合修正 (Fixed)
- **絞り込み表示時のビューアー復帰位置ズレを修正**
  - 検索やキーワード絞り込みを行っている際、ビューアーから本棚に戻ると表示していた本と異なる位置へスクロール・フォーカスされてしまう不整合を解消（絞り込み後リスト基準のインデックス追従）。

### 🛠️ 改善・内部リファクタリング (Changed)
- **キーワード抽出アーキテクチャの完全一本化**
  - フロントエンド側に残っていた重複パース関数（`extractKeywords`）を全廃し、Rustバックエンド（`manga-core`）の `metadata.keywords` をSingle Source of Truthとして直接参照するように統合。
- **Rustコア処理の重複コード削減・統合**
  - `naming.rs` の括弧走査ロジックを1回の走査（`parse_brackets`）に集約し、処理コストと重複コードを半減。
  - `archive.rs` のmacOSシステム隠しファイル判定および画像・WebM判定を共通ヘルパーに統合。

---

## [v0.2.0] - 2026-10-14

### ✨ 新機能 (Added)
- **本棚右クリックコンテキストメニュー**
  - 作品カードを右クリックして、以下の操作を実行できる独自メニューを追加：
    - **開く**: その作品をビューアーで閲覧
    - **絞り込み**: ファイル名からサークル名・作家名・作品名などのキーワードを抽出し、ワンクリックで本棚を絞り込み（設定したNGワードは自動除外）
    - **名前変更**: 作品ZIPファイルの直接リネーム（サムネイルキャッシュも0秒追従）
    - **削除**: 作品ZIPファイルとサムネイルキャッシュの完全削除
- **キーバインド＆マウス操作のカスタマイズ**
  - 設定画面に「🎮 操作設定（キー・マウス）」タブを新設
  - 共通の6項目（「進む」「戻る」「次の本」「前の本」「全画面」「本棚に戻る」）に対し、任意のキーボードキーやマウス操作（ホイール上下、右クリック、中ボタン、サイドボタン1/2）を自由に割り当て可能
  - いつでも初期状態に戻せる「標準設定に戻す」ボタンを配置

### 🎨 改善・変更 (Changed)
- **本棚ビューの操作性向上**
  - シングルクリック: 本の選択（フォーカス枠表示）
  - ダブルクリック: 本を開く（ビューアー起動）
  - キーボード操作（矢印キーで選択移動、Enter/Spaceで開く）との一貫性を向上
- **削除処理の安全性強化**
  - ブラウザ同期ダイアログ（`confirm`）を廃止し、Tauriネイティブの非同期確認ダイアログ（`ask`）を採用
  - WebView2 環境における意図しない削除実行を完全に防止

---

## [v0.1.0] - 2026-10-14

### 🚀 初回リリース
- **HDD 特化の超高速・省リソース漫画ビューアー**
  - ゼロコピー ZIP マッピング (`memmap2`) による 0 秒アーカイブ起動
  - 先頭 16KB ストリーミング寸法取得による高速見開き自動判定（I/O量99%削減）
  - 読書中のサムネイル生成自動一時停止（HDDスラッシング解消）
  - スライドウィンドウ式メモリ管理（メモリ消費量十数MB一定）
- **Windows 標準の自然順ソート (`StrCmpLogicalW`)**
  - エクスプローラーと完全に同一の並び順でソート（スタックバッファによるゼロアロケーション最適化）
- **スマート本棚・キャッシュ管理**
  - 完全自動サムネイルキャッシュクリーンアップ（GC）
  - ビューポート優先読み込み（`IntersectionObserver`）
- **快適な読書UI**
  - 右開き漫画の自動見開き判定
  - 上下独立ホバーメニュー（70px 領域検知）
  - ウィンドウ位置・サイズ・最大化状態の自動記憶＆白チラつき防止
