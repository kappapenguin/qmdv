# qmdv 開発手順 (AGENTS.md)

> **qmdv** = Quick Markdown Viewer。Markdown / コードを閲覧に特化した Rust 製マルチプラットフォームビューア。
> このファイルは全サブエージェント共通の開発規約・手順です。**作業を始める前に必ず読むこと。**

## 1. プロジェクト概要と要件

出典: `idea.md`

| 要件 | 目標値 / 内容 |
| --- | --- |
| 機能 | マルチウィンドウ / タブ / GitHub 互換 GFM / ディレクトリツリー / コード閲覧 |
| 編集 | なし（閲覧特化・読み取り専用） |
| 起動時間 | テキスト主体で **0.1 秒以内**（画像など重いバイナリの読み込みは初回描画後に非同期で行うため対象外） |
| RAM | **50MB 以内**（開発目標 45MB 以下） |
| 対応機能 | GFM 一式 + GitHub 拡張 HTML + 画像 + LaTeX 数式 + Mermaid 図（Markdown/HTML/画像/コード/数式フォールバック/Mermaid フォールバックは Pure Rust。LaTeX は KaTeX 0.19.1、Mermaid は mermaid.js 12.4.0 を固定同梱し OS WebView で実行） |
| 言語 / 対応OS | Rust / **実機対応: Windows・Android**（macOS・Linux は将来対応しやすい OS 非依存コア構造を維持） |
| Android 方針 | 初期要求の 0.1s / 50MB 制約は対象外。`qmdv-core` / `qmdv-highlight` を JNI (`crates/qmdv-android`) で共用し、`android/`（Kotlin + Gradle + Android WebView + 同梱 Mermaid/KaTeX）で APK をビルド・検証 |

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
# 起動時間とRAM使用量を自己計測（qmdv-app に実装予定）
cargo run --release -- --bench-startup README.md
```
- 計測結果（日時 / 起動時間 ms / RAM MB / 対象ファイル）は必ず `TEMP.md` の「性能計測ログ」に記録する。
- 50MB を超える退行が発生した場合は、そのコミットで修正すること（持ち越さない）。

## 3. アーキテクチャ規約

### Mermaid / KaTeX（外部ブラウザエンジン依存箇所）の扱い（2026-12-01 決定）
- **Mermaid は本家 mermaid.js、LaTeX 数式は本家 KaTeX をデフォルトエンジンとして使用する**（表示意図の再現性を優先）。
  - 本家 `mermaid.min.js`（12.4.0, MIT）と `katex`（0.19.1, MIT: JS/CSS/woff2 フォント一式）を**バージョン固定で同梱**し（CDN・ネットワーク不使用）、OS のブラウザエンジン（Windows: WebView2 / macOS: WKWebView / Linux: WebKitGTK。`wry` crate 経由）の**単一共用 WebView** で実行する。
  - **バイナリサイズ最適化**: 同梱 JS/CSS アセットは gzip 圧縮してバイナリへ埋め込む（Mermaid 5.49MB → 1.59MB 相当）。
  - Mermaid は SVG 生成 → 既存 `resvg` でラスタライズ、KaTeX は WebView 内で描画・PNG 化 → `image` で RGBA 化し、いずれも既存の共通 LRU（10MB）にキャッシュする。
  - WebView は **Mermaid 図または数式が存在するときのみ遅延初期化**する（通常の Markdown / コード閲覧の起動 0.1s・RAM 50MB には影響させない）。
  - WebView ランタイム不在・描画失敗時は、それぞれ Pure Rust の `qmdv-mermaid` / `qmdv-math`（さらに失敗時はコード/TeX 表示）へ段階的にフォールバックする。
  - **性能要件の例外**: Mermaid / KaTeX など外部エンジン依存箇所のメモリ・初回描画時間は 50MB / 0.1s の対象外とする（それ以外の通常閲覧は従来どおり厳守）。
  - **バージョン固定**: 同梱バージョンは `assets/mermaid/VERSION` および `assets/katex/VERSION` に記録し、自動更新は行わない。

### Workspace 構成
```text
qmdv/
├── AGENTS.md                  # 本ファイル
├── README.md                  # 利用者向けドキュメント（機能・ビルド・ショートカット）
├── LICENSE                    # MIT + 同梱 Mermaid/KaTeX の著作権表示
├── TEMP.md                    # 引継ぎメモ（セッション間の進捗・決定事項）
├── Cargo.toml                 # Workspace 定義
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
- 画像 / 数式 / Mermaid 図のキャッシュは**共通 LRU、上限 10MB**（バイト数ベースで管理）。
- シンタックスハイライト定義は初回表示時に遅延ロードし、起動パスに載せない。
- `cargo build --release` では `lto = "thin"`, `strip = true`, `codegen-units = 1` を基本とする。

## 4. サブエージェント・モデル運用ルール（Google API 使用量の最小化）

### 基本方針
- 実装は **`opencode-go/deepseek-v4.1-flash` のみ**を使用する。
- **`opencode-go/deepseek-v4-pro` は使用禁止**（リミット消費が大きいため）。
- Google API（`google/*`）は**マイルストーンのレビュー時のみ** `google/gemini-4-neon` を使用する。
- レビューはタスク単位ではなく**フェーズ / 機能まとまり単位でバッチ実行**し、呼び出し回数を最小化する。

### モデル分担表
| 作業 | サブエージェント | モデル |
| --- | --- | --- |
| 実装・機能開発・バグ修正・テスト修正・探索・調査・ドキュメント更新（すべて） | `general` / `explore` | `opencode-go/deepseek-v4.1-flash` |
| **設計レビュー・コードレビュー・品質ゲート（限定）** | `general` | `google/gemini-4-neon` |

### 運用ルール（リミット節約）
- 難易度にかかわらず Pro は使わない。Flash で完結させる（タスクを小さく分割して渡す）。
- 探索系は `explore` + Flash を使う。
- レビュー依頼時は対象ファイルの一覧と変更意図をまとめ、1 回で完結させる。

## 5. TEMP.md 引継ぎルール

- 作業開始時: 必ず `TEMP.md` を読んでから着手する。
- セッション終了前 / フェーズ区切り: 進捗・次のアクション・計測結果・ブロッカーを `TEMP.md` に追記する。
- `TEMP.md` は一時的な引継ぎメモであり、プロジェクトの完成後は整理して削除してよい。

## 6. コミット規約

- コミットメッセージは `phase: 変更内容` 形式（例: `phase1: 仮想スクロール対応レイアウトを実装`）。
- 1 コミット = 1 つのまとまった変更（レビュー単位と揃える）。
