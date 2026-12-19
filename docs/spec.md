# qmdv — Quick Markdown Viewer 仕様

> qmdv の確定仕様。実装上の規約・手順は [`AGENTS.md`](../AGENTS.md)（リポジトリに含まれる）を参照。

## 1. コンセプト

Markdown とコードの**閲覧に特化した**、Rust 製の軽量ビューア。本文の編集機能は持たず（GFM タスクリストのチェックボックス切替のみ元ファイルへ安全に書き戻し可能）、
起動の速さ・省メモリ・GitHub 互換の表示品質を最優先する。基本はローカル・オフラインで動作し、リモート画像は設定（`load_remote_images`、既定 ON・SSRF 防御付き）で切替可能。

- 本文は読み取り専用。GFM タスクリストのチェックボックス（`- [ ]` / `- [x]`）のみクリック/タップでトグルし、元ファイルへ安全に書き戻す（Desktop / Android 共通、BOM・改行コード保持、外部変更時の位置ズレ検証付き）。
- マルチウィンドウ / タブ / ディレクトリツリー / 目次 / 検索 / 画像ビューア（全形式・アニメーション・リモート画像対応）を備える。
- Windows と Android を実機対応。macOS / Linux は OS 非依存コアにより将来対応可能。

## 2. 対応プラットフォーム

| 対象 | 状態 |
| --- | --- |
| **Windows** | 実機対応・リリース検証済み（`qmdv.exe`） |
| **Android** | 実機対応（`crates/qmdv-android` + `android/`、APK ビルド検証済み） |
| macOS / Linux | 将来対応しやすいよう OS 非依存コアを維持（未検証・サポート対象外） |

- Android は初期要求の 50ms / 50MB 制約を適用しない（モバイル向けに UX を優先）。
- コア（`qmdv-core` / `qmdv-highlight` / `qmdv-math` / `qmdv-mermaid` / `qmdv-render`）はウィンドウ非依存で、
  Android では JNI 経由で共用する。
- ツールチェーン: Rust Edition 2024（1.85 以上）。Android は JDK 17 / Gradle 8.14（wrapper）/ AGP 8.13 / Kotlin 2.2 / Android SDK 35（minSdk 26）。

## 3. 表示仕様

### 3.1 Markdown（GitHub 互換 GFM）

- 見出し・段落・強調（太字/斜体）・打ち消し線・インラインコード・リンク・画像
- 順序付き/順序なしリスト・ネストリスト・タスクリスト（チェックボックスはクリック/タップでトグルし、BOM・改行コード保持・外部変更時の位置ズレ検証付きで元ファイルへ安全に書き戻し可能。Desktop / Android 共通）
- 引用・コードブロック・水平線
- テーブル（列揃え `:---` / `:---:` / `---:`、セル内インライン記法、折り返し／横スクロール切替（既定は横スクロール）、GitHub 風罫線）
- 脚注（参照 + 文書末尾の定義セクション）
- GitHub Alerts（`[!NOTE]` / `[!TIP]` / `[!IMPORTANT]` / `[!WARNING]` / `[!CAUTION]`）
- 見出しアンカー（slug、重複時 `-1`, `-2`）と内部リンク遷移
- 目次（TOC）アウトライン表示

### 3.2 GitHub 拡張 HTML

- `<details>/<summary>`（折りたたみ・開閉状態保持・ネスト対応）
- `<kbd>`、`<sup>/<sub>`、`<br>`、`<hr>`、`<p align>` / `<center>`、`<h1>..<h6>`
- インライン `<b>/<strong>/<i>/<em>/<code>/<s>/<del>/<a>`
- `<script>/<style>/<iframe>` 等は非表示。未知タグは無害にテキスト表示

### 3.3 数式（KaTeX）

- インライン `$...$` / ディスプレイ `$$...$$` / ```` ```math ```` / ```` ```latex ```` フェンス
- **本家 KaTeX 0.19.1 をバージョン固定で同梱**し、OS WebView で描画（完全オフライン）
- **デスクトップ**: WebView 不在・失敗時は Pure Rust `qmdv-math` へフォールバック
- **Android**: 同梱 KaTeX を WebView で実行する。Pure Rust フォールバックは行わず、失敗時は TeX ソースを表示する

### 3.4 Mermaid

- **本家 mermaid.js 12.4.0 をバージョン固定で同梱**し、OS WebView で SVG を生成する（完全オフライン）
- **デスクトップ**: 生成した SVG を既存のラスタライザで描画する。WebView 不在・失敗時は Pure Rust `qmdv-mermaid` へフォールバック
- **Android**: 同梱 mermaid.js を WebView で実行して SVG 表示する。Pure Rust フォールバックは行わず、失敗時は Mermaid ソースを表示する
- 対応図種は本家が全対応。デスクトップの Pure Rust フォールバックは flowchart・sequence・state・pie・class・ER・gantt の基本に対応

### 3.5 画像

- **対応形式**: PNG / JPEG / WebP / GIF / APNG / SVG / BMP / ICO / CUR / TIFF / TGA / QOI / PNM / HDR / EXR / DDS / AVIF / HEIC / HEIF 等を幅広くサポート
- **単体画像ビューア（デスクトップ / Android）**: 上記対応形式をタブで開いて表示する
  - **デスクトップ**: Pure-Rust `image` + `resvg` を基本とし、未対応形式（AVIF / HEIC 等）は遅延共有 WebView2 へフォールバック。GIF / アニメーション WebP / APNG のアニメーション再生に対応（10MB 共通 LRU 上限内）。ウィンドウにフィット（小さい画像は原寸維持）。`Ctrl++` / `Ctrl+-` / `Ctrl+0` で 25〜800% ズーム、ホイール / ドラッグでパン。透明部分はチェッカーボード表示し、右下に元寸法とズーム率を表示
  - **Android**: WebView ネイティブ表示（アニメーション再生含む）＋非ネイティブ形式（HEIC / TIFF 等）は `ImageDecoder` / `BitmapFactory` で PNG トランスコード配信。画面フィット表示。タップまたはボタンで実寸 / フィット切替、ピンチズーム・パン、チェッカーボード、フッターにファイル名・寸法・サイズを表示
- **Markdown 内画像**
  - **デスクトップ**: 文書ディレクトリ基準の相対パスを解決して描画する。`http://` / `https://` リモート画像は `ureq` + 10MB 共通 LRU で取得・表示（`load_remote_images` 既定 ON・SSRF 防御付き）。`data:` 等はプレースホルダ
  - **Android**: SAF ツリー内の相対パスを文書フォルダ基準で解決し、`/local-media/<token>` 経由でストリーム表示する（非ネイティブ形式は PNG トランスコード配信）。`http://` / `https://` リモート画像は `/remote-media/` アプリ内プロキシ + 10MB LRU で取得・表示（`load_remote_images` 既定 ON・SSRF 防御付き）。解決できない画像・ツリー外パス・`data:` 等はプレースホルダ（`[画像: alt]` 相当）へフォールバックする。ローカル相対パスの URI スキーム・絶対パス・ツリー外への `..` は拒否する
- **リモート画像の SSRF 防御（Desktop / Android 共通）**: DNS ピン留め・非グローバル IP 遮断・リダイレクト検証・サイズ/画素上限・SVG サニタイズを適用する
- デスクトップは初回描画後に非同期デコード（画像ワーカー遅延起動・並列数制限あり）。デスクトップの画像（アニメーション含む）・数式・Mermaid は**共通 10MB LRU**、Android はリモート画像 **10MB LRU** およびローカルメディアトークン上限 256 件の LRU で管理する

### 3.6 コード閲覧

- 拡張子による自動判定（Markdown / コード / 画像 / エラー）
- 行番号ガター、遅延ロード型シンタックスハイライト（`syntect` / Pure Rust）
- **既定は横スクロール**。折り返しトグル（デスクトップ `Alt+Z` / 設定 `wrap_lines`、Android 表示設定 `word_wrap`）でコード・表の折り返しを切替
- **タブ幅設定**: コード表示・Markdown コードブロックのタブ幅設定 `tab_width`（既定 `4`、範囲 1〜16、UI で `2` / `4` / `8` 切替可能。Desktop / Android 共通）
- 等幅セルグリッド整合: デスクトップは罫線・全角 CJK を 1 / 2 セルのグリッドへスナップし、ASCII アート（AA）図の桁ずれを防ぐ。Android も非 ASCII を 1ch / 2ch の固定セル幅で描画する
- 巨大ファイルは可視行のみ整形する仮想スクロール
- コードブロックのヘッダーにファイル名と言語を表示し、アイコンのコピーボタンで全体をコピー

## 4. 閲覧 UI 仕様

> **プラットフォーム**: 4.1〜4.3・4.5〜4.8 は特に断りがない限り**デスクトップ版**の仕様。Android 版は下部の 6 ボタン操作バー（ナビ / 開く / 最近 / 検索 / 表示 / タブ）とボトムシートで操作し、テーマはシステム / ライト / ダーク / AMOLED、文字サイズは 80〜200%、起動モードと JSON 設定は持たない。タブ一覧・ツリー・目次・最近（ディレクトリ別グループ表示）はボトムシートで表示する。ライトテーマはデスクトップ / Android とも `#f6f7f9` を基底とするソフトな配色。

### 4.1 ウィンドウ・タブ（デスクトップ）

- **マルチウィンドウ**（単一プロセス・複数ウィンドウ、`Fonts` / LRU を共有）
- タブバー（タイトル・閉じる・更新マーカー `●`）
- タブ操作: 新規・閉じる・切替・番号指定・ファイルおよび**ディレクトリ**のドラッグ＆ドロップ（ディレクトリはサイドバーのツリーとして開き、直下の `README.md` を自動オープン・履歴記録）・中クリックで閉じる
- **すべての操作を GUI から実行可能**（ショートカットは補助）

### 4.2 ツールバー（デスクトップ）

- ボタンは **ファイルを開く / フォルダを開く / 最近のアクセス / ウィンドウ複製 / 設定** の 5 つだけ
- 「最近のアクセス」ボタン（`Ctrl+H`）は最近のアクセスビューをトグルする
- アイコンは Lucide 1.85.0（`assets/icons/`、ISC）の SVG を使用
- ボタンのホバーで、機能名とショートカットをツールチップ表示

### 4.3 サイドバー（ドロワー）（デスクトップ）

- フォルダ未選択でも、Markdown タブが開いていればサイドバーを開ける（目次を表示。「ファイル」タブは「フォルダを開いていません」を表示）。フォルダも Markdown タブもないときは、サイドバー・スプリッタ・開閉ボタンをすべて非表示
- 開閉ボタンは開閉状態にかかわらず**タブバー左端**に表示する（開: `PanelLeftClose` / 閉: `PanelLeftOpen`）。「**ファイル / 目次**」ストリップは全幅を 2 分割して使う
- 閉じているとき: タブバー左端の開くボタンで開く（フォルダ未選択なら目次モードで開く）
- `Ctrl+Shift+B` はツリー／目次を切替。閉じているときは目次モードで開く
- ドロワー上部で「ファイル（ツリー）」「目次（アウトライン）」を切替
- ディレクトリツリー: 遅延読み込み・展開/折りたたみ・リサイズ可能スプリッタ
- スプリッタのドラッグ中は水平リサイズ（↔）カーソルを表示
- **デスクトップ**: 隠しファイル表示は設定 `show_hidden_files`（既定 ON）。ON では `.env` / `.github` / `.vscode` 等のドットファイル・ドットディレクトリを表示し、`.git` / `.gradle` / `node_modules` / `target` / `__pycache__` 等の重いビルド・キャッシュディレクトリは常に非表示。未対応バイナリ形式（実行ファイル・書庫・メディア・フォント・DB・未対応画像等）は表示しない。サポート対象画像（PNG / JPEG / WebP / GIF / APNG / SVG / BMP / ICO / CUR / TIFF / TGA / QOI / PNM / HDR / EXR / DDS / AVIF / HEIC / HEIF 等）、未知拡張子、拡張子なしのテキストファイルは表示する。設定変更はツリーへ即時反映する
- **Android**: SAF が返す一覧を表示する。隠しファイル表示（`SharedPreferences` の `show_hidden_files`、既定 ON）を OFF にすると `.` 接頭辞のエントリを除外する。重いディレクトリの自動除外は行わない。未対応バイナリは開いた時点で表示不可と案内し、サポート対象画像は単体画像ビューアで開く
- 目次: 見出しレベルでインデント表示、クリックで該当位置へスクロール。スクロール中は現在の章を目次でハイライトし、本文上部にもフローティング表示する（設定 `chapter_badge`、既定 ON）。ピルは現在の章の見出しがビューポート上端より上にスクロールされたときだけ表示し、クリックはピルが受け止めて下の本文へ透過しない
- スクロールモーション: ホイール / ↑↓ を距離に応じて **約 7px/ms・90〜280ms** の ease-out で補間する（大きなジャンプは 280ms で頭打ち）。高精度トラックパッドの `PixelDelta` は OS の慣性をそのまま使うため即時。PageUp/PageDown・Home/End・目次・検索・スクロールバーのジャンプも即時（設定 `smooth_scroll`、既定 ON）

### 4.4 検索・選択（デスクトップ / Android）

- 文書内検索（インクリメンタル、一致ハイライト、IME 対応）
- 大文字小文字区別（`Aa`）・単語単位（`ab`）・正規表現（`.*`）トグルに対応（構文エラー表示・ReDoS 対策付き）
- 検索バーに **前の一致 / 次の一致 / 閉じる** の GUI ボタンと一致数表示
- テキスト選択・コピー（`Ctrl+A` / `Ctrl+C`）
  - **元 Markdown ソースコピー**: Markdown 表示で範囲選択してコピーすると、選択範囲に対応する**元の Markdown 記法**（`## 見出し`・`**太字**`・`- [ ] タスク`・`[text](url)` 等）をそのままコピー（未マップ領域やコード表示は従来どおり表示テキストをコピー）
  - ドラッグ選択。スクロール（ホイール／端までドラッグ）しても選択を保持し、文書座標で追従（デスクトップ）
  - `Shift+クリック` で直前のアンカーから拡張（デスクトップ）
  - ダブルクリックで単語、トリプルクリックで行を選択（デスクトップ）
  - 選択ハイライトは行ごとに連続した矩形で描画（継ぎ目の線を出さない）

### 4.5 スクロールバー（デスクトップ）

- 本文右端に**オーバーレイ型スクロールバー**
- 通常時は非表示、右端ホバー時・スクロール中・ドラッグ中に表示
- **クリック**でジャンプ、**ドラッグ**で移動

### 4.6 自動スクロール（デスクトップ）

- 本文の中ボタンを**長押ししたまま移動**すると自動スクロール。離すと停止
- 短い中クリックは従来どおり自動スクロールのトグル（クリック / `Esc` で停止）
- タブの中クリックはタブを閉じる

### 4.7 右クリックメニュー（デスクトップ）

本文またはタブ上で右クリックするとコンテキストメニューを表示する。

- **コピー**（テキスト選択時のみ有効）
- **このタブ以外のタブを閉じる**
- **すべてのタブを閉じる**
  - `startup_mode = recent` では「最近のアクセス」へ戻る（ウェルカムタブは開かない）
  - `startup_mode = empty` ではウェルカムタブを開き直す
- メニュー外クリック / `Esc` / スクロールで閉じる

### 4.8 テーマ・ズーム（デスクトップ）

- テーマ: **システム追従 / ライト / ダーク / カスタム**。標準ライトテーマは `#f6f7f9` を基底とするソフトな配色
- ズーム: 0.5〜3.0 倍（文字サイズ設定とは独立）
- **Android** のテーマはシステム / ライト / ダーク / AMOLED の 4 択で、ライトは `#f6f7f9` 基底のソフトな配色。ズームは文字サイズ 80〜200% のみ（カスタムテーマ・独立ズームはない）

## 5. 起動・最近のアクセス

### 5.1 起動方法（デスクトップ）

- `qmdv <file>`: 指定ファイルを開く
- `qmdv <dir>` / `qmdv .`: 指定ディレクトリをツリーに載せて起動（`README.md` があれば開く）
- `qmdv a.md b.md`: 複数ファイルをタブで開く
- `qmdv`（引数なし）: `startup_mode` に従う
- 起動後も GUI から任意の**ファイル/フォルダ**を開ける
- Windows ではコンソール（ターミナル）を占有しない。`--bench-startup` / `--help` / `--version` の出力は利用可能

### 5.2 起動モード（デスクトップ）

| モード | 動作 |
| --- | --- |
| `recent`（既定） | 引数なし起動で「最近のアクセス」を表示し、最近開いたファイル・フォルダをディレクトリ別にグループ表示して選べる（グループ見出しのクリックでそのフォルダを開く）。**ウェルカムタブは作成せず、タブバーは空のまま** |
| `empty` | 引数なし起動ではツリーを表示せず、ウェルカムタブを開く |

- `recent` で最近のファイルを選ぶと、そのファイル 1 つだけがタブで開く。
- `recent` で最近のフォルダを選ぶとツリーを開き、`README.md` があればそれを開く。なければ本文は空のまま「左のツリーからファイルを選択してください」と表示する。
- `recent` の状態からツールバー / ショートカット / ドラッグ＆ドロップでファイルやフォルダを開いた場合も、ウェルカムタブは残らない。
- 「最近のアクセス」ビューは、ツールバーの「最近のアクセス」ボタンまたは `Ctrl+H` でいつでもトグル表示できる。
- 最近のアクセス一覧はディレクトリ別にグループ表示し、グループ内は新しい順に並べる。
- 起動モードは設定パネル、または `settings.json` の `startup_mode` で変更する。
- ファイル / フォルダを引数で指定した場合は、起動モードより引数を優先する。
- 最近のアクセス履歴は Windows `%APPDATA%\qmdv\recent.json`、Unix `~/.config/qmdv/recent.json` に保存する。
  履歴ファイルを削除するとリセットされる。設定パネルの「キャッシュと履歴を削除」でも履歴をリセットできる（設定とタブは保持）。
- **Android** は起動モード / JSON 設定を持たず、SAF の「最近」一覧（ディレクトリ別グループ表示。下部バーの「最近」ボタンからボトムシートを直接開ける）・ファイルピッカー・ツリー・外部の `ACTION_VIEW` から開く。セッション保存ファイルは **`session.json` のみ**に統一し、読込エラー・不正バージョン時は削除して空の `session.json` を自動再作成する。起動時のウェルカムタブは、それが唯一のタブのときにファイルを開くと置き換えられる（残らない）。

### 5.3 ファイル更新

- **自動リロード**: 開いているファイルの変更を監視し、保存時に自動再読み込み
  - Windows: `notify` による監視（デバウンス・リトライ・ハッシュ比較）
  - Android: SAF 制約のため、手動リロードで更新を反映
- 非アクティブタブの更新はタブにマーカー表示

## 6. 設定（JSON・デスクトップ）

- 保存先: Windows `%APPDATA%\qmdv\settings.json`、Unix `~/.config/qmdv/settings.json`
- 不在・破損時は既定値へフォールバック。外部エディタでの編集は自動で再読み込み（ホットリロード）
- **GUI 設定パネル**から変更可能（即時反映・自動保存）
- Android は JSON 設定ではなく `SharedPreferences` にテーマ・本文幅（`page_width`: 自動 / 中央 / 固定幅 880px 横スクロール、既定 `auto`）・単一改行で改行（`hard_breaks`、既定 `false`）・文字サイズ・タブ幅（`tab_width`: `2` / `4` / `8`、既定 `4`）・コード／表の折り返し（`word_wrap`、既定 `false` = 横スクロール）・リモート画像読込（`load_remote_images`、既定 `true`）・隠しファイル表示（`show_hidden_files`、既定 `true`）・スリープ防止・バー隠蔽・章バッジを保存する。セッション保存は `session.json` のみに統一する（読込エラー・不正バージョン時は削除して空の `session.json` を自動再作成）

### 6.1 設定項目

| キー | 型 | 既定値 | 説明 |
| --- | --- | --- | --- |
| `theme` | string | `"system"` | `system` / `light` / `dark` / `custom` |
| `startup_mode` | string | `"recent"` | `recent`（最近のアクセス）/ `empty`（空で起動） |
| `custom_theme.base` | string | `"dark"` | カスタムテーマの基底（`light` / `dark`） |
| `custom_theme.colors` | object | `{}` | `#RRGGBB` でテーマ色を上書き（`background`, `text`, `heading`, `link`, `code_bg`, `sidebar_bg`, `tab_bar_bg` 等） |
| `scroll_lines` | number | `3.0` | ホイール 1 ノッチあたりのスクロール行数。範囲 0.5〜15.0 |
| `autoscroll_speed` | number | `2.0` | 中ボタンオートスクロールの速度倍率。範囲 0.5〜4.0 |
| `font_size` | number | `16.0` | 基準文字サイズ（px）。範囲 10.0〜32.0 |
| `font_weight` | number | `400` | 本文の文字太さ（100〜900）。太字は +300 相当 |
| `chapter_badge` | boolean | `true` | 現在の章の見出しがビューポート上端より上にスクロールされたとき、本文上部にフローティングピルを表示する（クリックは下の本文へ透過しない） |
| `smooth_scroll` | boolean | `true` | ホイール / ↑↓ のスクロールを約 7px/ms・90〜280ms の ease-out で補間する。大きなジャンプは 280ms で頭打ち。高精度トラックパッドの `PixelDelta`・PageUp/PageDown・目次・検索・スクロールバーのジャンプは即時 |
| `show_hidden_files` | boolean | `true` | ディレクトリツリーにドットファイル / ドットディレクトリを表示する（`.git` / `.gradle` / `node_modules` / `target` / `__pycache__` は常に非表示） |
| `wrap_lines` | boolean | `false` | コード・表を折り返す。`false` は横スクロール。既存タブと新規タブの既定値に反映（デスクトップ） |
| `tab_width` | number | `4` | コード表示・Markdown コードブロックのタブ幅（1〜16、UI で `2` / `4` / `8` 切替可能、Desktop / Android 共通） |
| `page_width` | string | `"auto"` | 本文幅モード: `auto`（画面幅フィット）/ `readable`（最大 880px 中央寄せ）/ `fixed_scroll`（880px 固定幅＋横スクロール） |
| `hard_breaks` | boolean | `false` | 単一改行をそのまま改行として表示する（`false` は CommonMark 標準） |
| `load_remote_images` | boolean | `true` | `http://` / `https://` リモート画像の取得・表示を許可する（SSRF 防御付き、Desktop / Android 共通） |
| `shortcuts` | object | 既定表 | コマンド ID → キー割当（例: `"open_file": "Ctrl+O"`, `"open_recent": "Ctrl+H"`） |

### 6.2 ショートカット（初期値）

| コマンド | 既定キー |
| --- | --- |
| open_file | Ctrl+O |
| open_folder | Ctrl+Shift+O |
| open_recent（最近のアクセス） | Ctrl+H |
| new_tab | Ctrl+T |
| close_tab | Ctrl+W |
| new_window（ウィンドウ複製） | Ctrl+N |
| next_tab / prev_tab | Ctrl+Tab / Ctrl+Shift+Tab |
| search | Ctrl+F |
| find_next / find_prev | F3 / Shift+F3 |
| copy / select_all | Ctrl+C / Ctrl+A |
| toggle_theme | Alt+T |
| zoom_in / zoom_out / zoom_reset | Ctrl++ / Ctrl+- / Ctrl+0 |
| toggle_sidebar | Ctrl+B |
| toggle_outline | Ctrl+Shift+B |
| toggle_wrap（コード・表の折り返し） | Alt+Z |
| settings | Ctrl+, |

- 設定パネルの「ショートカット」欄で、コマンドをクリック → 次に押したキーを割当（`Esc` でキャンセル）。
- 重複割当は警告を表示して後勝ち。
- macOS では `Ctrl` の代わりに `Cmd` も受け付ける。

## 7. 性能要件

| 項目 | 目標 |
| --- | --- |
| 起動時間 | テキスト主体で **50ms（0.05秒）以内**（2 段階起動フォントロード＋画像ワーカー遅延起動により実測 44〜48ms。画像等のバイナリ読込は初回描画後に非同期） |
| RAM | **50MB 以内**（開発目標 45MB 以下） |
| キャッシュ | 画像（アニメーション含む）・数式・Mermaid 共通 **10MB LRU**（Android リモート画像も 10MB LRU） |
| 例外 | Mermaid / KaTeX / 未対応画像形式（AVIF / HEIC 等）の WebView フォールバックなど外部エンジン依存箇所のメモリ・初回描画時間は上記対象外 |

## 8. アーキテクチャ（Rust Workspace）

```text
qmdv/
├── docs/                   # 仕様書（spec.md）
├── assets/                 # mermaid 12.4.0 / katex 0.19.1 / icons（Lucide 1.85.0）
├── android/                # Android アプリ（Kotlin + Gradle + WebView）
└── crates/
    ├── qmdv-core/          # OS非依存: GFM/HTML/数式/Mermaid AST、タブ、ツリー、検索、設定
    ├── qmdv-highlight/     # 遅延ロード型シンタックスハイライト（syntect）
    ├── qmdv-math/          # Pure Rust LaTeX（KaTeX フォールバック）
    ├── qmdv-mermaid/       # Pure Rust Mermaid（mermaid.js フォールバック）
    ├── qmdv-render/        # 仮想スクロール・レイアウト・描画（tiny-skia + cosmic-text）
    ├── qmdv-android/       # Android 用 HTML レンダラ + JNI
    └── qmdv-app/           # デスクトップ本体（winit + softbuffer + wry）
```

- 依存方向は `qmdv-app` → `qmdv-render` → `qmdv-core`。逆依存は禁止。
- ウィンドウ非依存クレートはヘッドレステスト可能にする。
- OS 固有 API は境界層（`winit` / `wry` / `bench.rs` / JNI）に限定。
- 同梱 JS / CSS は gzip 圧縮してバイナリへ埋め込み、Mermaid / KaTeX / Pure Rust 未対応画像形式（AVIF / HEIC 等）を使用するときだけ WebView を遅延初期化する。

## 9. セキュリティ

- Markdown / HTML / 数式 / Mermaid 由来の文字列は厳格にエスケープ
- 外部リンクは `http://` / `https://` / `mailto:` に加え、`file://` および RFC 3986 カスタムスキーム（`vscode://` / `obsidian://` / `tel:` 等）も OS へ受け渡し可能。`javascript:` / `vbscript:` / `data:` / `blob:` / `about:` / `srcdoc:` 等の危険スキーム・制御文字は引き続き遮断
- WebView は厳格 CSP・ナビゲーション遮断・ダウンロード拒否・外部リソース直接参照禁止
- リモート画像（`http://` / `https://`）は設定 `load_remote_images`（既定 ON）で切替可能。Desktop は `ureq` + 10MB 共通 LRU、Android は `/remote-media/` アプリ内プロキシ + 10MB LRU を通し、SSRF 防御（DNS ピン留め・非グローバル IP 遮断・リダイレクト検証・サイズ/画素上限・SVG サニタイズ）を適用
- タスクリストのチェックボックス書き戻しは BOM・改行コードを保持し、外部変更時の位置ズレ検証に通過したときのみ元ファイルへ反映
- 検索の正規表現は構文エラー表示と ReDoS 対策を適用

## 10. 配布

- リポジトリ: https://github.com/kappapenguin/qmdv
- OSS ライセンス: MIT
- 同梱アセット: Mermaid 12.4.0（MIT）、KaTeX 0.19.1（MIT）、Lucide 1.85.0（ISC）
- ツールチェーン: Rust Edition 2024（1.85 以上）、Android は JDK 17 / Gradle 8.14（wrapper）/ AGP 8.13 / Kotlin 2.2 / Android SDK 35（minSdk 26 / targetSdk 35）
- ビルド:
  - Windows: `cargo build --profile release-dist -p qmdv-app`（配布物は `target\release-dist\qmdv.exe`。通常の release は `cargo build --release -p qmdv-app`）
  - Android: `.\android\build-android.ps1`（成果物 `android\app\build\outputs\apk\debug\app-debug.apk`）
- ビルド済みバイナリは `dist/` に配置（`qmdv.exe` / `qmdv-android-0.1.1.apk` / `SHA256SUMS.txt`）。Android 配布 APK は `.\android\build-android.ps1 -Release` の R8 最適化 release ビルド（debug 鍵で署名）。

## 11. Android のテスト

- Rust 側（core / highlight / HTML レンダラ）:
  ```powershell
  cargo test --workspace
  ```
- JVM / Robolectric テスト（エミュレータ不要）:
  ```powershell
  .\android\gradlew.bat -p android testDebugUnitTest
  ```
- 実機 / エミュレータの instrumented テスト:
  ```powershell
  .\android\gradlew.bat -p android connectedDebugAndroidTest
  ```
- テストスクリプト:
  ```powershell
  .\android\test-android.ps1                 # JVM / Robolectric テスト
  .\android\test-android.ps1 -Instrumented   # エミュレータを起動して instrumented テスト
  .\android\test-android.ps1 -All            # 両方
  ```

  スクリプトは `JAVA_HOME` / `ANDROID_HOME` を既定の SDK 配置から補完し、必要ならシステムイメージと AVD を作成します。
