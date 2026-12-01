# qmdv — Quick Markdown Viewer

Markdown とコードの**閲覧に特化した**、Rust 製の軽量マルチプラットフォームビューアです。
編集機能はあえて持たず、起動の速さと省メモリを最優先にしています。

- **起動 0.1 秒以内**（テキスト主体。画像などの重いバイナリは初回描画後に非同期デコード）
- **RAM 50MB 以内**（開発目標 45MB 以下。実測はおおむね 25〜40MB）
- **GitHub 互換 GFM**（テーブル整列・タスクリスト・脚注・GitHub Alerts・見出しアンカー・TOC）
- **Mermaid 12.4.0 / KaTeX 0.19.1 を完全オフライン同梱**（CDN・ネットワーク不要）
- **コード閲覧**（行番号・遅延ロード型シンタックスハイライト・折り返し・横スクロール）
- **マルチウィンドウ / タブ / ディレクトリツリー / アウトライン / 検索 / テーマ / ズーム**
- **実機対応: Windows・Android**（macOS / Linux は OS 非依存コアを維持し将来対応可能）

---

## 1. 特徴

### 表示

| 機能 | 内容 |
| --- | --- |
| GFM | 見出し・段落・強調・打ち消し・リンク・画像・リスト・タスクリスト・引用・コード・水平線・テーブル（列揃え）・脚注 |
| GitHub 拡張 HTML | `<details>/<summary>`、`<kbd>`、`<sup>/<sub>`、`<br>`、`<hr>`、`<p align>`、`<center>`、`<h1>..<h6>`、`<img>`、許可されたインライン装飾 |
| Alerts | `> [!NOTE]` / `TIP` / `IMPORTANT` / `WARNING` / `CAUTION` |
| 数式 | インライン `$…$`・ディスプレイ `$$…$$`・`math` フェンス。**KaTeX 0.19.1**（同梱）を OS WebView で PNG 化。失敗時は Pure Rust の `qmdv-math` にフォールバック |
| Mermaid | `flowchart` / `sequenceDiagram` / `stateDiagram-v2` / `pie` / `classDiagram` / `erDiagram` / `gantt`。**mermaid.js 12.4.0**（同梱）を OS WebView で SVG 化 → `resvg` でラスタライズ。失敗時は Pure Rust の `qmdv-mermaid` にフォールバック |
| 画像 | PNG / JPEG / WebP / GIF / SVG。初回描画後に**2 ワーカー**で非同期デコード。画像・数式・Mermaid は共通 **10MB LRU** |
| コード | 行番号ガター、`syntect` による遅延ロード型ハイライト、`Alt+Z` 折り返し、`Shift+ホイール` / `Shift+←→` 横スクロール |

Mermaid と KaTeX はバージョン固定でリポジトリに同梱し（`assets/mermaid`, `assets/katex`）、
ネットワークへは一切アクセスしません。Windows では WebView2、macOS では WKWebView、
Linux では WebKitGTK を `wry` 経由で利用します（WebView は図・数式が現れたときだけ遅延初期化）。

### 閲覧 UI

- マルチウィンドウ（`Ctrl+Shift+N`）とタブ（`Ctrl+T` / `Ctrl+W` / `Ctrl+Tab` / `Ctrl+1..9`）
- 左サイドバー: ディレクトリツリー（遅延読み込み）と見出しアウトライン（`Ctrl+Shift+O` で切替）
- 文書内検索（`Ctrl+F`、`F3` / `Shift+F3`、現在一致を強調）
- テキスト選択とコピー（`Ctrl+A` / `Ctrl+C`）
- テーマ（GitHub Light / Dark、OS 設定への自動追従、`Ctrl+Shift+P` で手動切替）
- ズーム（`Ctrl++` / `Ctrl+-` / `Ctrl+0`、0.5〜3.0 倍）
- ファイル変更の自動リロード（`notify`、80ms デバウンス、非アクティブタブは `●` 表示）

---

## 2. Windows: ビルドと実行

前提: Rust stable（1.80 以上）。Windows では WebView2 ランタイム（Windows 11 は標準搭載）が必要です。

```powershell
# 開発ビルド
cargo build --workspace

# リリースビルド（lto=thin / strip / codegen-units=1）
cargo build --release -p qmdv-app

# 起動（1 ファイルを開く。追加のファイルは起動後に Ctrl+O / ツリー / D&D）
target\release\qmdv.exe fixtures\sample.md
```

### 主なキーボードショートカット

| キー | 動作 |
| --- | --- |
| `Ctrl+O` | ファイルを開く |
| `Ctrl+T` | 新しいタブ |
| `Ctrl+W` | アクティブタブを閉じる（最後のタブでウィンドウ終了） |
| `Ctrl+Shift+N` | 新しいウィンドウ（アクティブファイルを開き直す） |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 次 / 前のタブ |
| `Ctrl+1` … `Ctrl+9` | 番号指定でタブ切替 |
| `Ctrl+F` | 文書内検索 |
| `F3` / `Shift+F3` | 次 / 前の一致へ |
| `Esc` | 検索を閉じる / 選択解除 |
| `Ctrl+A` / `Ctrl+C` | 全選択 / コピー |
| `Ctrl+Shift+P` | ライト / ダークテーマ切替 |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | ズームイン / アウト / リセット |
| `Ctrl+Shift+O` | サイドバーをツリー ⇔ アウトライン切替 |
| `Alt+Z` | コードタブの折り返し切替 |
| `Shift+ホイール` / `Shift+←→` | コードの横スクロール |
| `←↑↓→` / `PageUp` / `PageDown` / `Home` / `End` | スクロール |

### 性能計測

```powershell
target\release\qmdv.exe --bench-startup fixtures\sample.md
```

`startup_frame`（背景のみの初回フレーム）/ `text_frame`（フォントロード＋テキスト初回描画）/
`RAM` を出力して終了します。計測時は WebView（Mermaid / KaTeX）を初期化しません。

```powershell
# 品質ゲート
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

---

## 3. Android: ビルド

### 前提環境

| 項目 | 既定値（未設定時に自動補完） |
| --- | --- |
| JDK 17 | `%LOCALAPPDATA%\Android\jdk-17` |
| Android SDK | `%LOCALAPPDATA%\Android\Sdk` |
| Android NDK | `%ANDROID_HOME%\ndk\<最新>`（例: `27.3.13750724`） |
| cargo-ndk | `cargo install cargo-ndk` 済みであること |

`JAVA_HOME` / `ANDROID_HOME` / `ANDROID_NDK_HOME` が設定済みならそれが優先されます。

```powershell
# ネイティブ (.so) を arm64-v8a 向けにクロスコンパイルし、debug APK を生成
.\android\build-android.ps1

# 追加 ABI
.\android\build-android.ps1 -Target x86_64

# リリース APK / jniLibs のクリーンビルド
.\android\build-android.ps1 -Release -CleanJni
```

生成物:

- `android\app\src\main\jniLibs\arm64-v8a\libqmdv_android.so`（git 管理外）
- `android\app\build\outputs\apk\debug\app-debug.apk`（`-Release` 時は `...\release\app-release.apk`、git 管理外）

APK には `assets/mermaid/mermaid.min.js`、`assets/katex/katex.min.js`・`katex.min.css`・
`fonts/*.woff2`（20 個）が Gradle の `syncQmdvAssets`（`Sync` タスク）で同梱されます。
INTERNET パーミッションは宣言せず、WebView は `WebViewAssetLoader` のローカルオリジン
（`https://appassets.androidplatform.net/assets/`）以外を 403 で遮断します。
ファイルは SAF の `content://` のみ受け付け、`file://` は manifest と実行時の両方で拒否します。

### Android 側の機能と制約

- タブ / 左ドロワー（SAF フォルダツリー・Rust 提供 TOC）/ 検索 / テーマ / リロード
- 入力は `4 MiB` まで（Markdown は Rust 側でも 4 MiB で安全に切り詰め、先頭に省略バナー）。
  非アクティブタブの HTML は最大 3 タブ分だけ保持し、それ以上は選択時に再レンダリング
- 画像はプレースホルダ表示（SAF 文書内の画像読み込みは未実装）
- 端末・エミュレータでの表示確認は各環境で行ってください（CI では APK ビルドと内容検証まで）

---

## 4. Workspace 構成

```text
qmdv/
├── Cargo.toml                 # Workspace 定義（7 クレート）
├── AGENTS.md                  # 開発規約・手順
├── TEMP.md                    # フェーズ進捗・性能計測ログ
├── assets/
│   ├── mermaid/               # mermaid.min.js(.gz) + VERSION（12.4.0 固定）
│   └── katex/                 # katex.min.js/.css, fonts/*.woff2, VERSION（0.19.1 固定）
├── crates/
│   ├── qmdv-core/             # OS 非依存: Markdown AST / GFM / HTML / ツリー / 検索 / タブ状態
│   ├── qmdv-highlight/        # syntect による遅延ロード型シンタックスハイライト
│   ├── qmdv-math/             # Pure Rust LaTeX パーサ & レイアウト（KaTeX フォールバック）
│   ├── qmdv-mermaid/          # Pure Rust Mermaid パーサ & レイアウト（mermaid.js フォールバック）
│   ├── qmdv-render/           # 仮想スクロール・レイアウト・描画（tiny-skia + cosmic-text）
│   ├── qmdv-app/              # Windows/デスクトップ本体（winit + softbuffer + wry）
│   └── qmdv-android/          # Android 用 HTML レンダラ + JNI ブリッジ（cdylib / rlib）
├── android/                   # Kotlin + Gradle アプリ（WebView / SAF / 同梱アセット）
└── fixtures/                  # 動作確認用 Markdown / コード / 画像
```

### 依存関係とマルチプラットフォーム方針

- 依存方向は `qmdv-app` → (`qmdv-render` → `qmdv-core`)。
  `qmdv-highlight` / `qmdv-math` / `qmdv-mermaid` / `qmdv-android` は `qmdv-core` を参照できます。
- `qmdv-core` / `qmdv-highlight` / `qmdv-math` / `qmdv-mermaid` / `qmdv-render` / `qmdv-android` は
  **ウィンドウなしでテスト可能**（レイアウト・パース・HTML 生成の回帰テストを自動化）。
- OS 固有 API は `winit` / `wry` / JNI 層に閉じ込めます。例外は性能計測用の RAM 取得
  （`qmdv-app/src/bench.rs`）のみです。
- Windows 実装と Android 実装は同じ `qmdv-core` AST を共有します。Android は
  `qmdv-android::html_render` で GitHub 互換 HTML を生成し、WebView で表示します。
  macOS / Linux は `qmdv-app` + `qmdv-render` の OS 非依存部分をそのまま利用できる構造です。

---

## 5. ライセンス

qmdv 本体は **MIT License**（[`LICENSE`](LICENSE)）です。

同梱サードパーティ:

- **Mermaid 12.4.0** — MIT License, Copyright (c) 2014-2024 Knut Sveidqvist and Mermaid contributors
- **KaTeX 0.19.1** — MIT License, Copyright (c) 2013-2024 Khan Academy and KaTeX contributors

詳細な著作権表示・ライセンス本文は [`LICENSE`](LICENSE) を参照してください。
