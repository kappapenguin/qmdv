# qmdv 開発手順 (AGENTS.md)

> **qmdv** = Quick Markdown Viewer。Markdown / コードを閲覧に特化した Rust 製マルチプラットフォームビューア。
> このファイルは全サブエージェント共通の開発規約・手順です。**作業を始める前に必ず読むこと。**

## 1. プロジェクト概要と要件

出典: `docs/spec.md`

| 要件 | 目標値 / 内容 |
| --- | --- |
| 機能 | マルチウィンドウ / タブ / GitHub 互換 GFM / ディレクトリツリー / コード閲覧 |
| 編集 | 本文は読み取り専用。GFM タスクリストのチェックボックス（`- [ ]` / `- [x]`）のみクリック/タップでトグルし元ファイルへ安全に書き戻し可能（BOM・改行コード保持、外部変更時の位置ズレ検証付き） |
| 起動時間 | テキスト主体で **50ms（0.05秒）以内**（2 段階起動フォントロード＋画像ワーカー遅延起動により実測 44〜48ms。画像など重いバイナリの読み込み・デコードは初回描画後に非同期で行うため対象外） |
| RAM | **50MB 以内**（開発目標 45MB 以下） |
| 対応機能 | GFM 一式 + GitHub 拡張 HTML + 画像（全形式・アニメーション再生・SSRF 防御付きリモート画像） + LaTeX 数式 + Mermaid 図 + 検索拡張（`Aa` / `ab` / `.*`） + 元 Markdown ソースコピー（Markdown/HTML/基本画像/コード/数式フォールバック/Mermaid フォールバックは Pure Rust。LaTeX は KaTeX 0.19.1、Mermaid は mermaid.js 12.4.0 を固定同梱し OS WebView で実行） |
| 言語 / 対応OS | Rust / **実機対応: Windows・Android**（macOS・Linux は将来対応しやすい OS 非依存コア構造を維持） |
| Android 方針 | 初期要求の 50ms / 50MB 制約は対象外。`qmdv-core` / `qmdv-highlight` を JNI (`crates/qmdv-android`) で共用し、`android/`（Kotlin + Gradle + Android WebView + 同梱 Mermaid/KaTeX）で APK をビルド・検証。本文幅の既定は `auto`、セッション保存は `session.json` のみ（読込エラー・不正バージョン時は削除して空の `session.json` を自動再作成） |

## 2. ビルド・テスト・品質チェック手順

```bash
# 型チェック（最速）
cargo check --workspace --all-targets

# テスト
cargo test --workspace

# lint（必ず警告ゼロで通すこと）
cargo clippy --workspace --all-targets -- -D warnings

# フォーマット
cargo fmt --all

# リリースビルド（性能計測用）
cargo build --release
```

### 性能計測（各フェーズのマイルストーンで必須）
```bash
# 起動時間とRAM使用量を自己計測
cargo run --profile release-dist -p qmdv-app -- --bench-startup README.md
```
- 計測結果（日時 / 起動時間 ms / RAM MB / 対象ファイル）は `.handoff/session.md` の性能計測欄に記録する。
- 50MB を超える退行が発生した場合は、そのコミットで修正すること（持ち越さない）。

## 3. アーキテクチャ規約

### Mermaid / KaTeX（外部ブラウザエンジン依存箇所）の扱い（2026-12-01 決定）
- **Mermaid は本家 mermaid.js、LaTeX 数式は本家 KaTeX をデフォルトエンジンとして使用する**（表示意図の再現性を優先）。
  - 本家 `mermaid.min.js`（12.4.0, MIT）と `katex`（0.19.1, MIT: JS/CSS/woff2 フォント一式）を**バージョン固定で同梱**し（CDN・ネットワーク不使用）、OS のブラウザエンジン（Windows: WebView2 / macOS: WKWebView / Linux: WebKitGTK。`wry` crate 経由）の**単一共用 WebView** で実行する。
  - **バイナリサイズ最適化**: 同梱 JS/CSS アセットは gzip 圧縮してバイナリへ埋め込む（Mermaid 5.49MB → 1.59MB 相当）。
  - Mermaid は SVG 生成 → 既存 `resvg` でラスタライズ、KaTeX は WebView 内で描画・PNG 化 → `image` で RGBA 化し、いずれも既存の共通 LRU（10MB）にキャッシュする。
  - WebView は **Mermaid 図・数式・Pure Rust 未対応画像形式（AVIF / HEIC 等）が存在するときのみ遅延初期化**する（通常の Markdown / コード閲覧の起動 50ms・RAM 50MB には影響させない）。
  - WebView ランタイム不在・描画失敗時は、それぞれ Pure Rust の `qmdv-mermaid` / `qmdv-math`（さらに失敗時はコード/TeX 表示）へ段階的にフォールバックする。
  - **性能要件の例外**: Mermaid / KaTeX / 未対応画像形式（AVIF / HEIC 等）の WebView フォールバックなど外部エンジン依存箇所のメモリ・初回描画時間は 50MB / 50ms の対象外とする（それ以外の通常閲覧は従来どおり厳守）。
  - **バージョン固定**: 同梱バージョンは `assets/mermaid/VERSION` および `assets/katex/VERSION` に記録し、自動更新は行わない。

### Workspace 構成
```text
qmdv/
├── AGENTS.md                  # 本ファイル
├── README.md                  # 利用者向けドキュメント（機能・ビルド・ショートカット）
├── LICENSE                    # MIT + 同梱 Mermaid/KaTeX/Lucide の著作権表示
├── Cargo.toml                 # Workspace 定義
├── docs/
│   └── spec.md                # 仕様書（最新仕様）
├── .github/workflows/ci.yml   # CI（Windows ビルド / テスト / lint + Android JVM テスト）
├── assets/
│   ├── mermaid/               # mermaid.min.js(.gz) + VERSION（12.4.0 固定・gzip 同梱）
│   └── katex/                 # katex.min.js/.css, fonts/*.woff2, VERSION（0.19.1 固定）
├── android/                   # Android アプリ（Kotlin + Gradle + WebView + build-android.ps1）
└── crates/
    ├── qmdv-core/             # OS非依存コア: Markdown AST、GFM/HTML変換、コード行管理、
    │                          #   ディレクトリツリー、ファイル監視、検索、タブ/ウィンドウ状態管理
    ├── qmdv-highlight/        # 遅延ロード対応シンタックスハイライト（syntect）
    ├── qmdv-math/             # Pure Rust LaTeX 数式パーサ＆レイアウト（KaTeX フォールバック）
    ├── qmdv-mermaid/          # Pure Rust Mermaid パーサ＆グラフレイアウト（mermaid.js フォールバック）
    ├── qmdv-render/           # 仮想スクロール対応レイアウト＆描画（tiny-skia + cosmic-text）
    ├── qmdv-android/          # Android 用: OS 非依存 HTML レンダラ + JNI ブリッジ（cdylib/rlib）
    └── qmdv-app/              # winit/softbuffer アプリ本体（バイナリ）
```

### 依存関係ルール
- 依存方向: `qmdv-app` → (`qmdv-render` → `qmdv-core`) の順。上位から下位への逆依存は禁止。
- `qmdv-highlight` / `qmdv-math` / `qmdv-mermaid` / `qmdv-android` は `qmdv-core` を参照してよいが、`qmdv-render` / `qmdv-app` は参照しない（`qmdv-android` はアプリ層ではなく JNI 境界のため `qmdv-render` も参照しない）。
- **OS 固有 API の直接呼び出し禁止**。プラットフォーム差分は `winit` / `wry` / JNI 等の標準クレート・境界層に閉じ込める。
  - **例外**: 性能計測用のプロセス RAM 取得（`qmdv-app/src/bench.rs`、`cfg(windows)` / `cfg(target_os = "linux")` でゲート）のみ直接 OS API を許可する。他のクレート（core/render/math/mermaid/highlight）では引き続き禁止。
- `qmdv-core` / `qmdv-highlight` / `qmdv-math` / `qmdv-mermaid` / `qmdv-render` / `qmdv-android` は**ウィンドウなしでテスト実行可能**にすること（レイアウト・パース・描画・HTML 生成ロジックの回帰テストを自動化するため）。

### 性能・メモリ規約
- 巨大ファイルは常に「可視領域 ± 1 画面分」の仮想化で処理する（全行を常駐させない）。
- 起動は **2 段階フォントロード＋画像ワーカー遅延起動**を維持し、テキスト主体の起動 **50ms 以内**（実測 44〜48ms）を退行させない。
- 画像（アニメーション画像含む） / 数式 / Mermaid 図のキャッシュは**共通 LRU、上限 10MB**（バイト数ベースで管理）。
- シンタックスハイライト定義は初回表示時に遅延ロードし、起動パスに載せない。
- `cargo build --release` では `lto = "thin"`, `strip = true`, `codegen-units = 1` を基本とする。
- リモート画像取得（Desktop: `ureq` + 10MB 共通 LRU、Android: `/remote-media/` アプリ内プロキシ + 10MB LRU、`load_remote_images` 既定 ON）は必ず SSRF 防御（DNS ピン留め・非グローバル IP 遮断・リダイレクト検証・サイズ/画素上限・SVG サニタイズ）を通すこと。
- 外部リンクは `http://` / `https://` / `mailto:` / `file://` および RFC 3986 カスタムスキーム（`vscode://` / `obsidian://` / `tel:` 等）を受け渡し可とし、`javascript:` / `vbscript:` / `data:` / `blob:` / `about:` / `srcdoc:` 等の危険スキーム・制御文字は遮断すること。

## 4. サブエージェント・モデル運用ルール

- モデル選定・委譲・コンテキストフリーレビューの既定はグローバル `dotagents` に従う（ここでは重複記載しない）。
- **Pro モデルは使用禁止**（リミット消費が大きいため）。

## 5. 引継ぎメモ（`.handoff/session.md`）

- 作業状態・性能計測ログ・次のアクションはグローバル `handoff` スキルに従い `.handoff/session.md` へ上書き保存する（150 行 / 6,000 文字以内）。
- `.handoff/` と `.reports/` は `.git/info/exclude` のみで除外し、`.gitignore` への追記やステージ・コミットは行わない。
- ルート直下に一時メモ（`HANDOFF.md` / `TEMP.md` 等）を置かない。追跡ドキュメントは `docs/` 配下に配置する。

## 6. コミット規約

- コミットメッセージは `phase: 変更内容` 形式（例: `phase1: 仮想スクロール対応レイアウトを実装`）。
- 1 コミット = 1 つのまとまった変更（レビュー単位と揃える）。
