# qmdv — Quick Markdown Viewer

<p align="center">
  <img src="assets/brand/logo.svg" alt="qmdv logo" width="96" height="96">
</p>

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.80%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Android-success.svg)](#platforms)

**Markdown とコードの「閲覧」に特化した、Rust 製の高速・軽量ビューア。**
編集機能はあえて持たず、起動の速さ・省メモリ・GitHub 互換の表示品質を最優先しています。
Mermaid も数式も完全オフラインで動作します。

> A fast, lightweight, read-only Markdown viewer written in Rust.
> GitHub-flavored rendering, Mermaid and LaTeX support — fully offline.

> [!WARNING]
> **個人用に AI に作成させたプロジェクトです。内容は十分に検証されていません。**
> 動作・安全性・ライセンスの適合性などを保証するものではありません。利用は自己責任でお願いします。
> 不具合を見つけた場合は、フォークして修正するか Issue で報告してください。

---

## Highlights

- ⚡ **起動 0.1 秒以内**（テキスト主体。画像などは初回描画後に非同期デコード）
- 🪶 **RAM 50MB 以内**（実測 25〜40MB。図・数式の WebView 利用時を除く）
- 🐙 **GitHub 互換 GFM** — テーブル / タスクリスト / 脚注 / GitHub Alerts / `<details>` / 見出しアンカー
- 📐 **KaTeX 0.19.1 同梱** — 数式を本家品質で完全オフライン描画
- 🧜 **mermaid.js 12.4.0 同梱** — flowchart / sequence / state / class / ER / pie / gantt などを本家品質で描画
- 💻 **コード閲覧** — 行番号・遅延ハイライト・折り返し・横スクロール・巨大ファイル仮想化
- 🎨 **汎用カラーリング** — 未知の拡張子や言語でも文字列・コメント・数値・キーワードを色分け（バイナリ以外は表示）
- 🗂 **マルチウィンドウ / タブ / ディレクトリツリー / 目次 / 検索 / テーマ / ズーム**
- 🖱 **GUI で完結する操作** — ツールバー・ドロワー・スクロールバー・右クリックメニュー・設定パネル
- 🖱 **中クリックで自動スクロール**（ブラウザ風）
- 🇯🇵 **日本語優先のフォント選択**（中国語専用フォントを除外し、Yu Gothic UI / Meiryo / Noto Sans CJK JP を優先）
- 🔒 **完全ローカル** — ネットワークアクセスなし。危険なリンク・URI は拒否

---

## Install

### Windows

前提: Rust stable 1.80+、WebView2 ランタイム（Windows 11 は標準搭載）。

```powershell
git clone https://github.com/kappapenguin/qmdv.git
cd qmdv
cargo build --release -p qmdv-app
.\target\release\qmdv.exe
```

- **インストーラは不要**です。`qmdv.exe` 単体（約 12MB）を任意のフォルダに置いて実行できます。
- Mermaid / KaTeX の描画には WebView2 ランタイムが必要です（Windows 11 は標準搭載）。無い場合でも Pure Rust 実装へフォールバックして起動・閲覧できます。
- 設定は `%APPDATA%\qmdv\settings.json` に保存されます（**exe と同じフォルダには何も書き込みません**）。
- ターミナルを占有せずに起動します（エクスプローラから起動しても黒いコンソール窓は出ません）。

### Android

前提: JDK 17 / Android SDK 35 / NDK / `cargo-ndk` / Rust targets（`aarch64-linux-android`）。

```powershell
.\android\build-android.ps1
# 生成物: android\app\build\outputs\apk\debug\app-debug.apk
```

---

## Usage

```powershell
qmdv                      # カレントディレクトリをツリーに載せて起動（ウェルカム画面）
qmdv README.md            # ファイルを開く
qmdv docs                 # ディレクトリをツリーに載せて起動（README.md があれば開く）
qmdv a.md b.md            # 複数ファイルをタブで開く
qmdv --bench-startup README.md   # 起動時間と RAM を計測して終了
qmdv --help / --version   # 使い方 / バージョンを表示
```

起動後は GUI から、ファイル・フォルダのオープン、新規タブ/ウィンドウ、検索、テーマ、ズーム、
ドロワー（ファイル/目次）、設定などをすべて操作できます。

### GUI 操作

| 場所 | 操作 |
| --- | --- |
| ツールバー | ファイル/フォルダを開く、新規タブ、新規ウィンドウ、検索、テーマ、ズーム、折り返し、設定、ドロワー開閉 |
| ドロワー上部 | 「ファイル」⇔「目次」タブ切替 |
| ドロワー | ディレクトリツリー（遅延展開） / 見出しアウトライン（クリックでジャンプ） |
| 本文右端 | ホバーで表示されるスクロールバー（クリックでジャンプ、ドラッグで移動） |
| 本文/タブの右クリック | コピー / このタブ以外を閉じる / すべてのタブを閉じる |
| 本文の中クリック | 自動スクロール開始（マウス位置で速度調整、クリック/`Esc`で停止） |
| タブの中クリック | そのタブを閉じる |
| タブ | クリックで切替、`×` で閉じる、ファイルのドラッグ＆ドロップでオープン |

### キーボードショートカット（初期値・設定で変更可能）

| キー | 動作 |
| --- | --- |
| `Ctrl+O` | ファイルを開く |
| `Ctrl+Shift+K` | フォルダを開く |
| `Ctrl+T` / `Ctrl+W` | 新しいタブ / タブを閉じる |
| `Ctrl+Shift+N` | 新しいウィンドウ |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 次のタブ / 前のタブ |
| `Ctrl+1` … `Ctrl+9` | 番号指定でタブ切替 |
| `Ctrl+F` | 文書内検索 |
| `F3` / `Shift+F3` | 次 / 前の一致 |
| `Ctrl+A` / `Ctrl+C` | 全選択 / コピー |
| `Ctrl+Shift+P` | テーマ切替（ライト ⇔ ダーク。システム追従は解除） |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | ズームイン / アウト / リセット |
| `Ctrl+B` | ドロワー開閉 |
| `Ctrl+Shift+O` | ツリー ⇔ 目次 |
| `Alt+Z` | コードの折り返し切替 |
| `Ctrl+,` | 設定パネル |
| `Shift+ホイール` / `Shift+←→` | コードの横スクロール |

macOS では `Ctrl` の代わりに `Cmd` も受け付けます。

---

## Settings

設定は JSON で管理されます（GUI 設定パネルからも変更可能・即時保存）。

- Windows: `%APPDATA%\qmdv\settings.json`
- Unix: `~/.config/qmdv/settings.json`

```json
{
  "theme": "dark",
  "custom_theme": {
    "base": "dark",
    "colors": {
      "background": "#101418",
      "text": "#e6edf3",
      "heading": "#ffffff",
      "link": "#58a6ff",
      "code_bg": "#161b22",
      "sidebar_bg": "#0d1117",
      "tab_bar_bg": "#0d1117"
    }
  },
  "scroll_lines": 3.0,
  "font_size": 16.0,
  "font_weight": 400,
  "shortcuts": {
    "open_file": "Ctrl+O",
    "open_folder": "Ctrl+Shift+K",
    "new_tab": "Ctrl+T",
    "close_tab": "Ctrl+W",
    "new_window": "Ctrl+Shift+N",
    "search": "Ctrl+F",
    "toggle_theme": "Ctrl+Shift+P",
    "toggle_sidebar": "Ctrl+B",
    "toggle_outline": "Ctrl+Shift+O",
    "toggle_wrap": "Alt+Z",
    "settings": "Ctrl+,"
  }
}
```

| キー | 既定値 | 説明 |
| --- | --- | --- |
| `theme` | `"system"` | `system` / `light` / `dark` / `custom` |
| `scroll_lines` | `3.0` | ホイール 1 ノッチあたりの行数（0.5〜15.0） |
| `font_size` | `16.0` | 基準文字サイズ px（10.0〜32.0） |
| `font_weight` | `400` | 本文の太さ 100〜900 |
| `shortcuts` | 上記 | コマンド ID → キー割当 |

`settings.json` を外部エディタで編集して保存すると自動で再読み込みされます。
設定パネルの「ショートカット」欄では、コマンドをクリックして次のキーを押すだけで再割当できます（`Esc` でキャンセル）。

### ダウンロード（ビルド済みバイナリ）

リポジトリ内の `dist/` にビルド済みバイナリを同梱しています（ビルド不要で実行できます）。

- **Windows**: [`dist/qmdv.exe`](dist/qmdv.exe) — 単体で実行可能（インストーラ不要）
- **Android**: [`dist/qmdv-android-0.1.0-debug.apk`](dist/qmdv-android-0.1.0-debug.apk) — 端末に転送してインストール（提供元不明アプリの許可が必要）

> バイナリはコード署名されていません。Windows の SmartScreen 警告が出る場合は「詳細情報」→「実行」を選択してください。
> 内容は各ビルド時点のスナップショットです。最新のソースから自分でビルドすることもできます（上記手順）。
重複した割当は警告を表示し、新しい割当を優先します（元のコマンドは未設定になります）。

カスタムテーマの色は `#RRGGBB`（または `#RRGGBBAA`）形式で指定し、`base`（`light` / `dark`）にない色は基底テーマから継承されます。

Android 版は軽量設定として、テーマ（システム / ライト / ダーク）と文字サイズ（WebView の text zoom）を
`SharedPreferences` に保存します（メニューの「文字を大きく / 小さく」「システムテーマに戻す」）。

---

## Performance

Windows 11 / Ryzen 環境での実測例（`--bench-startup`、リリースビルド）:

| 対象 | 起動（テキスト初回描画） | RAM |
| --- | --- | --- |
| 通常の Markdown | 約 47〜82 ms | 約 27 MB |
| 数式入り Markdown | 約 48〜54 ms | 約 26 MB |
| Mermaid 入り Markdown | 約 51〜58 ms | 約 27 MB |
| ハイライト/WebView 利用時（親プロセス） | — | 約 35〜40 MB |

リリースバイナリは約 **12 MB**（Mermaid 12.4.0 と KaTeX 0.19.1 のアセットを含む）。

---

## Architecture

```text
crates/
├── qmdv-core/        # OS非依存: GFM/HTML/数式/Mermaid AST、タブ、ツリー、検索、設定
├── qmdv-highlight/   # syntect による遅延ハイライト
├── qmdv-math/        # Pure Rust LaTeX（KaTeX フォールバック）
├── qmdv-mermaid/     # Pure Rust Mermaid（mermaid.js フォールバック）
├── qmdv-render/      # 仮想スクロール・レイアウト・描画（tiny-skia + cosmic-text）
├── qmdv-android/     # Android 用 HTML レンダラ + JNI
└── qmdv-app/         # デスクトップ本体（winit + softbuffer + wry）
```

- Mermaid と KaTeX は**バージョン固定で同梱**し（`assets/`）、OS の WebView（WebView2 / WKWebView / WebKitGTK）で
  SVG・PNG に描画してから既存のレンダラーで表示します。CDN・ネットワークには一切アクセスしません。
- 画像・数式・Mermaid のキャッシュは共通の **10MB LRU**。
- 設定・開発メモなど詳細仕様は [`idea.md`](idea.md) を参照してください。

---

## Platforms

| Platform | Status |
| --- | --- |
| Windows 10/11 | ✅ 実機検証済み |
| Android 8.0+ (API 26+) | ✅ APK ビルド検証済み（実機はお使いの端末で確認してください） |
| macOS / Linux | 🧩 OS 非依存コアにより対応可能（未検証・コミュニティ歓迎） |

---

## License

MIT License. See [LICENSE](LICENSE).

Bundled third-party assets:

- [Mermaid](https://github.com/mermaid-js/mermaid) 12.4.0 — MIT
- [KaTeX](https://katex.org/) 0.19.1 — MIT

---

## Contributing

コミュニティからの改善は **フォークベース**でお願いします。

1. このリポジトリを Fork する
2. 自分の Fork でブランチを作成して変更する
3. 変更内容を自分の Fork に Push する
4. 元リポジトリへ Pull Request を送る（または Fork をそのまま公開して共有する）

このリポジトリへの直接 Push 権限は付与しない方針です。Issue での不具合報告・提案も歓迎します。
ビルド・テスト手順は [`idea.md`](idea.md) と本 README を参照してください。

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```
