# qmdv — Quick Markdown Viewer

<p align="center">
  <img src="assets/brand/logo.svg" alt="qmdv logo" width="96" height="96">
</p>

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Android-success.svg)](#platforms)

**Markdown とコードの「閲覧」に特化した、Rust 製の高速・軽量ビューア。**
本文の編集機能は持たず（GFM タスクリストのチェックボックス切替のみ元ファイルへ安全に書き戻し可能）、起動の速さ・省メモリ・GitHub 互換の表示品質を優先しています。Mermaid も数式も完全オフラインで動作します。

> A fast, lightweight Markdown viewer written in Rust (read-only except task list checkbox toggles).
> GitHub-flavored rendering, Mermaid and LaTeX support — offline by default with optional SSRF-safe remote images.

> [!IMPORTANT]
> **これは個人プロジェクトです。** 作者は必要なときにのみ手を入れ、PR・Issue への返信やサポートは行いません。
> 内容は十分に検証されていないため、利用は自己責任でお願いします。
> MIT ライセンスの下、フォーク・改変・再配布は自由です。

---

## Highlights

- ⚡ **起動 50ms 以内**（テキスト主体。2 段階起動フォントロード＋画像ワーカー遅延起動により実測 44〜48ms。画像などは初回描画後に非同期デコード）
- 🪶 **RAM 50MB 以内**（実測 25〜40MB。図・数式・WebView2 画像フォールバック利用時を除く）
- 🐙 **GitHub 互換 GFM** — テーブル / タスクリスト（チェックボックスのみクリック/タップでトグルし元ファイルへ安全に書き戻し可）/ 脚注 / GitHub Alerts / `<details>` / 見出しアンカー
- 📐 **KaTeX 0.19.1 同梱** — 数式を本家品質で完全オフライン描画
- 🧜 **mermaid.js 12.4.0 同梱** — flowchart / sequence / state / class / ER / pie / gantt
- 💻 **コード閲覧** — 行番号・遅延ハイライト・既定は横スクロール（折り返しトグル）・タブ幅設定 `tab_width`（既定 `4`、`2` / `4` / `8`）・AA 図のセルグリッド整合・巨大ファイル仮想化
- 🖼 **画像全形式・アニメーション・リモート画像** — PNG / JPEG / WebP / GIF / APNG / SVG / BMP / ICO / CUR / TIFF / TGA / QOI / PNM / HDR / EXR / DDS / AVIF / HEIC / HEIF 等をデスクトップ / Android で表示。GIF / アニメーション WebP / APNG 再生対応（10MB 共通 LRU）。`http://` / `https://` リモート画像対応（`load_remote_images` 既定 ON・SSRF 防御付き）
- 🗂 **マルチウィンドウ / タブ / ディレクトリツリー（隠しファイル表示 既定 ON・ディレクトリ D&D 対応） / 目次 / 検索（`Aa` / `ab` / `.*`） / 元 Markdown ソースコピー / テーマ / ズーム**
- 🕘 **最近のアクセス** — ディレクトリ別グループ表示。専用ボタンから直接開ける
- 🎨 **ソフトなライトテーマ** — `#f6f7f9` を基底にした目に優しい配色（システム追従 / ライト / ダーク / カスタム）
- 🖱 **GUI で完結** — 5 ボタンのツールバー、サイドバー開閉、検索の前/次ボタン、ツールチップ
- 🇯🇵 **日本語優先のフォント選択**（Yu Gothic UI / Meiryo / Noto Sans CJK JP を優先）
- 🔒 **セキュリティ配慮** — Mermaid / KaTeX は完全オフライン同梱。リモート画像は SSRF 防御付き（DNS ピン留め・非グローバル IP 遮断・リダイレクト検証・サイズ/画素上限・SVG サニタイズ、`load_remote_images` で OFF 可）。外部リンクは `http(s)` / `mailto:` / `file://` / カスタムスキーム（`vscode://` / `obsidian://` / `tel:` 等）に対応し、`javascript:` / `vbscript:` / `data:` / `blob:` / `about:` / `srcdoc:` 等や制御文字は遮断

---

## Install

### Windows（ビルド済み）

[`dist/qmdv.exe`](dist/qmdv.exe) をダウンロードし、任意のフォルダに置いて実行します。**インストーラは不要**です。

- コード署名はありません。SmartScreen の警告が出た場合は「詳細情報」→「実行」を選んでください。
- Mermaid / KaTeX の描画には WebView2 を使用します（Windows 11 は標準搭載）。無い場合も Pure Rust 実装へフォールバックして起動・閲覧できます。
- 設定は `%APPDATA%\qmdv\settings.json` に保存されます（exe と同じフォルダには書き込みません）。

PATH に追加する場合（PowerShell・現在のユーザー）:

```powershell
$dest = "$env:LOCALAPPDATA\Programs\qmdv"
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item .\qmdv.exe $dest
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
[Environment]::SetEnvironmentVariable("Path", "$userPath;$dest", "User")
```

ターミナルを開き直すと `qmdv README.md` で起動できます。`.md` の関連付けはエクスプローラの「プログラムから開く」から変更できます。

### Windows（ソースから）

Rust 1.85+（Edition 2024）が必要です。

```powershell
git clone https://github.com/kappapenguin/qmdv.git
cd qmdv
cargo build --profile release-dist -p qmdv-app
.\target\release-dist\qmdv.exe
```

`cargo install --path crates/qmdv-app` で PATH の通った場所に入れることもできます。

### Android

ビルド済み APK（arm64-v8a・R8 最適化 release ビルド、debug 鍵で署名）:

```powershell
adb install -r dist\qmdv-android-0.1.1.apk
```

端末側で「提供元不明のアプリ」のインストールを許可してください。

ソースからビルドする場合の前提: JDK 17 / Android SDK 35 / NDK / `cargo-ndk` / Rust target `aarch64-linux-android`（Gradle 8.14 wrapper・AGP 8.13.2・Kotlin 2.2.21 を同梱）。

```powershell
.\android\build-android.ps1            # debug APK
.\android\build-android.ps1 -Release   # R8 最適化 release APK
```

---

## Usage

```powershell
qmdv                      # 引数なし（起動モードに従う。既定は「最近のアクセス」）
qmdv README.md            # ファイルを開く
qmdv docs                 # フォルダをツリーに表示（README.md があれば開く）
qmdv a.md b.md            # 複数ファイルをタブで開く
qmdv .                    # カレントディレクトリをツリーに表示
qmdv --bench-startup README.md   # 起動時間と RAM を計測して終了
qmdv --bench-steady README.md    # 起動後に 2.5 秒待って定常 RAM も計測
qmdv --help / --version   # 使い方 / バージョンを表示
```

### GUI 操作

| 場所 | 操作 |
| --- | --- |
| ツールバー | **ファイルを開く / フォルダを開く / 最近のアクセス / ウィンドウ複製 / 設定**。ホバーで機能名とショートカットを表示 |
| 最近のアクセス | ツールバーの「最近のアクセス」ボタンまたは `Ctrl+H` で表示切替。ディレクトリ別のグループ見出しクリックでそのフォルダを開く |
| サイドバー | Markdown タブがあるとき、またはフォルダ選択時に表示。開閉ボタンはタブバー左端 |
| サイドバー | ディレクトリツリー（遅延展開・隠しファイル表示は既定 ON、設定で切替）と見出しアウトラインを切替。スプリッタのドラッグで幅変更 |
| 検索バー | 前 / 次 / 閉じるボタンと一致数表示。大文字小文字区別（`Aa`）・単語単位（`ab`）・正規表現（`.*`、構文エラー表示・ReDoS 対策付き）トグル。`Enter` / `Shift+Enter`、`F3` / `Shift+F3` でも移動 |
| コードブロック | ヘッダーにファイル名と言語、コピーボタン。タブ幅 `tab_width`（既定 `4`、`2` / `4` / `8`）に対応 |
| 画像タブ | フィット表示（小さい画像は原寸維持）、`Ctrl++` / `Ctrl+-` / `Ctrl+0` でズーム、ホイール / ドラッグでパン。透明部分はチェッカーボード表示。GIF / アニメーション WebP / APNG 再生対応 |
| 本文 | ドラッグで選択。`Shift+クリック` で拡張、ダブルクリックで単語、トリプルクリックで行。Markdown 表示での範囲選択コピーは元の Markdown 記法（`## 見出し`・`**太字**`・`- [ ] タスク`・`[text](url)` 等）をそのままコピー（未マップ領域・コード表示は表示テキスト）。GFM タスクリストのチェックボックスはクリックでトグルし元ファイルへ安全に書き戻し（BOM・改行保持、外部変更時の位置ズレ検証付き） |
| 本文右端 | ホバーで表示されるスクロールバー（クリックでジャンプ、ドラッグで移動） |
| 右クリック | コピー / このタブ以外を閉じる / すべてのタブを閉じる |
| 中ボタン | 長押し＋移動で自動スクロール（短いクリックはトグルのみ） |
| タブ | クリックで切替、`×` または中クリックで閉じる、ファイルおよび**ディレクトリ**のドラッグ＆ドロップでオープン（ディレクトリはツリー表示・直下の `README.md` 自動オープン・履歴記録） |

### 起動モード

引数なしで起動したときの表示は `startup_mode` で決まります（引数でファイル / フォルダを指定した場合はそちらが優先）。

| モード | 動作 |
| --- | --- |
| `recent`（既定） | 「最近のアクセス」からファイル・フォルダを選んで開く（ディレクトリ別にグループ表示、ウェルカムタブは作成しない） |
| `empty` | 何も開かずウェルカムタブを表示し、明示的にフォルダを開くまでツリーを表示しない |

`recent` でフォルダを選ぶとツリーを開き、`README.md` があればそれを、なければ空本文を表示します。すべてのタブを閉じると `recent` は「最近のアクセス」へ、`empty` はウェルカムタブへ戻ります。

履歴は `%APPDATA%\qmdv\recent.json`（Unix: `~/.config/qmdv/recent.json`）に保存され、削除するとリセットされます。

### キーボードショートカット

初期値です。設定パネルで変更できます。

| キー | 動作 |
| --- | --- |
| `Ctrl+O` | ファイルを開く |
| `Ctrl+Shift+O` | フォルダを開く |
| `Ctrl+H` | 最近のアクセス表示切替 |
| `Ctrl+N` | ウィンドウ複製 |
| `Ctrl+T` / `Ctrl+W` | 新しいタブ / タブを閉じる |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 次のタブ / 前のタブ |
| `Ctrl+1` … `Ctrl+9` | 番号指定でタブ切替 |
| `Ctrl+F` | 文書内検索 |
| `F3` / `Shift+F3` | 次 / 前の一致 |
| `Ctrl+A` / `Ctrl+C` | 全選択 / コピー |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | ズームイン / アウト / リセット |
| `Ctrl+B` | サイドバー（ドロワー）開閉 |
| `Ctrl+Shift+B` | ツリー ⇔ 目次（閉じているときは目次を開く） |
| `Alt+T` | テーマ切替（ライト ⇔ ダーク。システム追従は解除） |
| `Alt+Z` | コード・表の折り返し切替（既定は横スクロール） |
| `Ctrl+,` | 設定パネル |
| `Shift+ホイール` / `Shift+←→` | コード・表の横スクロール |

### Android

- 画像全形式対応（PNG / JPEG / WebP / GIF / APNG / SVG / BMP / ICO / CUR / TIFF / TGA / QOI / PNM / HDR / EXR / DDS / AVIF / HEIC / HEIF 等）。WebView ネイティブ表示（アニメーション再生含む）＋非ネイティブ形式（HEIC / TIFF 等）は `ImageDecoder` / `BitmapFactory` で PNG トランスコード配信。タップで実寸 / フィット切替、ピンチズーム・パン、フッターに寸法とサイズを表示
- Markdown 内の相対パス画像は SAF ツリー内から文書フォルダ基準で解決して表示し、解決できない場合はプレースホルダへフォールバック。`http://` / `https://` リモート画像は `/remote-media/` アプリ内プロキシ＋10MB LRU で表示（`load_remote_images` 既定 ON・SSRF 防御付き）
- GFM タスクリストのチェックボックスをタップでトグルし元ファイルへ安全に書き戻し（BOM・改行コード保持、外部変更時の位置ズレ検証付き）
- 検索は大文字小文字区別（`Aa`）・単語単位（`ab`）・正規表現（`.*`、構文エラー表示・ReDoS 対策付き）に対応。Markdown 選択コピーは元の Markdown 記法をそのままコピー
- 隠しファイル表示（既定 ON）、タブ幅 `tab_width`（既定 `4`、`2` / `4` / `8`）、コード・表は既定で横スクロール（表示設定の折り返しトグルで切替）、AA 図のセル幅整合
- 下部 6 ボタンバー（ナビ / 開く / 最近 / 検索 / 表示 / タブ）。「最近」ボタンから最近のアクセスを直接開き、ディレクトリ別にグループ表示
- ライトテーマは `#f6f7f9` を基底とするソフトな配色（テーマはシステム / ライト / ダーク / AMOLED）
- セッション保存ファイルは `session.json` のみに統一し、読込エラー・不正バージョン時は削除して空の `session.json` を自動再作成

---

## Settings

設定は JSON で管理されます（GUI 設定パネルからも変更可能・即時保存）。

- Windows: `%APPDATA%\qmdv\settings.json`
- Unix: `~/.config/qmdv/settings.json`

```json
{
  "theme": "system",
  "startup_mode": "recent",
  "scroll_lines": 3.0,
  "autoscroll_speed": 2.0,
  "font_size": 16.0,
  "font_weight": 400,
  "chapter_badge": true,
  "smooth_scroll": true,
  "show_hidden_files": true,
  "wrap_lines": false,
  "tab_width": 4,
  "page_width": "auto",
  "hard_breaks": false,
  "load_remote_images": true,
  "shortcuts": {
    "open_file": "Ctrl+O",
    "open_folder": "Ctrl+Shift+O",
    "open_recent": "Ctrl+H",
    "new_tab": "Ctrl+T",
    "close_tab": "Ctrl+W",
    "new_window": "Ctrl+N",
    "search": "Ctrl+F",
    "toggle_theme": "Alt+T",
    "toggle_sidebar": "Ctrl+B",
    "toggle_outline": "Ctrl+Shift+B",
    "toggle_wrap": "Alt+Z",
    "settings": "Ctrl+,"
  }
}
```

| キー | 既定値 | 説明 |
| --- | --- | --- |
| `theme` | `"system"` | `system` / `light` / `dark` / `custom` |
| `startup_mode` | `"recent"` | `recent`（最近のアクセス）/ `empty`（空で起動） |
| `scroll_lines` | `3.0` | ホイール 1 ノッチあたりの行数（0.5〜15.0） |
| `autoscroll_speed` | `2.0` | 中ボタンオートスクロールの速度倍率（0.5〜4.0） |
| `font_size` | `16.0` | 基準文字サイズ px（10.0〜32.0） |
| `font_weight` | `400` | 本文の太さ（100〜900） |
| `chapter_badge` | `true` | 現在の章を本文上部にフローティング表示（デスクトップ） |
| `smooth_scroll` | `true` | ホイール / ↑↓ を距離に応じてイージング（90〜280ms）。PageUp/PageDown は即時 |
| `show_hidden_files` | `true` | ディレクトリツリーに隠しファイル（`.` 接頭辞）を表示。`.git` / `.gradle` / `node_modules` / `target` / `__pycache__` は常に非表示 |
| `wrap_lines` | `false` | コード・表を折り返す。`false` は横スクロール（既存タブと新規タブに反映） |
| `tab_width` | `4` | コード表示・Markdown コードブロックのタブ幅（1〜16、UI で `2` / `4` / `8` 切替可能、Desktop / Android 共通） |
| `page_width` | `"auto"` | 本文幅モード: `auto`（画面幅に合わせる）/ `readable`（最大 880px 中央寄せ）/ `fixed_scroll`（880px 固定幅＋横スクロール） |
| `hard_breaks` | `false` | 単一改行をそのまま改行として表示する（`false` は CommonMark 標準のスペース扱い） |
| `load_remote_images` | `true` | `http://` / `https://` リモート画像の取得・表示を許可する（SSRF 防御付き、Desktop / Android 共通） |
| `shortcuts` | 上記 | コマンド ID → キー割当（`open_recent` の既定は `Ctrl+H`） |
| `custom_theme` | — | `base`（`light` / `dark`）と `colors`（`#RRGGBB`）で配色を上書き |

- `settings.json` を外部エディタで保存すると自動で再読み込みされます。設定パネルの「ショートカット」欄で再割当でき、重複した割当は警告を表示して新しい割当を優先します。
- 設定パネルの **「キャッシュと履歴を削除」** で、画像・数式・Mermaid の 10MB LRU、グリフ、レイアウト、ハイライト、チャンク AST、WebView2 プロファイル、最近のアクセス履歴を削除します（設定と開いているタブは保持）。
- Android 版は SharedPreferences にテーマ（システム / ライト（`#f6f7f9` 基底） / ダーク / AMOLED 純黒）・本文幅（`page_width`: 自動 / 中央 / 固定幅 880px 横スクロール、既定は `auto` 自動）・単一改行で改行する（`hard_breaks`、既定 OFF）・文字サイズ・タブ幅（`tab_width`: `2` / `4` / `8`、既定 `4`）・コード／表の折り返し（`word_wrap`、既定 OFF = 横スクロール）・リモート画像読込（`load_remote_images`、既定 ON）・隠しファイル表示（`show_hidden_files`、既定 ON）・スリープ防止・バー隠蔽・章バッジを保存します。セッション保存は `session.json` のみに統一し、読込エラー・不正バージョン時は削除して空の `session.json` を自動再作成します。下部の 6 ボタン操作バー（ナビ / 開く / 最近 / 検索 / 表示 / タブ）とボトムシート（目次 / フォルダ / 最近（ディレクトリ別グループ）、タブ一覧、表示設定）で片手操作でき、Android 15 の予測型バックに対応します。

---

## Performance

Windows 11 / Ryzen 環境での実測例（`--bench-startup`、リリースビルド）:

| 対象 | 起動（テキスト初回描画） | RAM |
| --- | --- | --- |
| 通常の Markdown | 約 44〜48 ms | 約 24.7 MB（Private 約 7.8 MB） |
| 数式入り Markdown | 約 48〜54 ms | 約 26 MB |
| Mermaid 入り Markdown | 約 51〜58 ms | 約 27 MB |
| ハイライト/WebView 利用時（親プロセス） | — | 約 35〜40 MB |
| 1MB の Markdown（AST 描画） | 約 110〜125 ms | 約 37〜43 MB |
| 2MB の Markdown（チャンク描画） | 約 98〜112 ms | 約 31.5〜31.9 MB |
| 8MB の Markdown（チャンク描画） | 約 175〜218 ms | 約 44.2〜44.4 MB |

2 段階起動フォントロード＋画像ワーカー遅延起動により、テキスト主体の起動 **50ms 以内**（実測 44〜48ms）を達成しています。
16MiB を超える Markdown と巨大コードファイルは、仮想化コードビュー（約 30〜46 MB）で表示します。
リリースバイナリは約 **10.9 MiB**（Mermaid 12.4.0 と KaTeX 0.19.1 のアセットを含む）。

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

- Mermaid と KaTeX は**バージョン固定で同梱**し（`assets/`）、OS の WebView（WebView2 / WKWebView / WebKitGTK）で描画します。Pure Rust 未対応画像形式（AVIF / HEIC 等）も遅延共有 WebView2 でフォールバック描画します。Mermaid / KaTeX は CDN・ネットワークに一切アクセスしません。
- リモート画像（`http://` / `https://`）は Desktop で `ureq` + 10MB 共通 LRU、Android で `/remote-media/` アプリ内プロキシ + 10MB LRU 経由で取得し、SSRF 防御を適用します（`load_remote_images` 既定 ON）。
- 画像（アニメーション含む）・数式・Mermaid のキャッシュは共通の **10MB LRU**。
- 詳細な仕様は [`docs/spec.md`](docs/spec.md) を参照してください。

---

## Platforms

| Platform | Status |
| --- | --- |
| Windows 10/11 | ✅ 実機検証済み |
| Android 8.0+ (API 26+) | ✅ APK ビルド検証済み（実機はお使いの端末で確認してください） |
| macOS / Linux | 🧩 OS 非依存コアにより対応可能（未検証・サポート対象外） |

---

## License

MIT License. See [LICENSE](LICENSE).

一式に同梱している第三者アセット:

- [Mermaid](https://github.com/mermaid-js/mermaid) 12.4.0 — MIT
- [KaTeX](https://katex.org/) 0.19.1 — MIT
- [Lucide](https://lucide.dev/)（lucide-static）1.85.0 — ISC（`assets/icons/` の SVG）
