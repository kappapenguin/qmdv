# qmdv — Quick Markdown Viewer 仕様

> qmdv の確定仕様。実装上の規約・手順は [`AGENTS.md`](AGENTS.md)（リポジトリに含まれる）を参照。

## 1. コンセプト

Markdown とコードの**閲覧に特化した**、Rust 製の軽量ビューア。編集機能はあえて持たず、
起動の速さ・省メモリ・GitHub 互換の表示品質を最優先する。完全ローカル・オフラインで動作する。

- 読み取り専用。ファイルを書き換えない。
- マルチウィンドウ / タブ / ディレクトリツリー / 目次 / 検索を備える。
- Windows と Android を実機対応。macOS / Linux は OS 非依存コアにより将来対応可能。

## 2. 対応プラットフォーム

| 対象 | 状態 |
| --- | --- |
| **Windows** | 実機対応・リリース検証済み（`qmdv.exe`） |
| **Android** | 実機対応（`crates/qmdv-android` + `android/`、APK ビルド検証済み） |
| macOS / Linux | 将来対応しやすいよう OS 非依存コアを維持（未検証・サポート対象外） |

- Android は初期要求の 0.1s / 50MB 制約を適用しない（モバイル向けに UX を優先）。
- コア（`qmdv-core` / `qmdv-highlight` / `qmdv-math` / `qmdv-mermaid` / `qmdv-render`）はウィンドウ非依存で、
  Android では JNI 経由で共用する。

## 3. 表示仕様

### 3.1 Markdown（GitHub 互換 GFM）

- 見出し・段落・強調（太字/斜体）・打ち消し線・インラインコード・リンク・画像
- 順序付き/順序なしリスト・ネストリスト・タスクリスト（チェックボックス）
- 引用・コードブロック・水平線
- テーブル（列揃え `:---` / `:---:` / `---:`、セル内インライン記法、折り返し、GitHub 風罫線）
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
- WebView 不在・失敗時は Pure Rust `qmdv-math` へフォールバック

### 3.4 Mermaid

- **本家 mermaid.js 12.4.0 をバージョン固定で同梱**し、OS WebView で SVG 生成 → ラスタライズ（完全オフライン）
- WebView 不在・失敗時は Pure Rust `qmdv-mermaid` へフォールバック
- 対応図種は本家が全対応。Pure Rust は flowchart・sequence・state・pie・class・ER・gantt の基本に対応

### 3.5 画像

- PNG / JPEG / WebP / GIF（先頭フレーム） / SVG
- 相対パスは文書ディレクトリ基準。リモート URL・`data:` は原則プレースホルダ
- 初回描画後に非同期デコード（並列数制限あり）。画像・数式・Mermaid は**共通 10MB LRU** でキャッシュ

### 3.6 コード閲覧

- 拡張子による自動判定（Markdown / コード / エラー）
- 行番号ガター、遅延ロード型シンタックスハイライト（`syntect` / Pure Rust）
- 折り返し ON/OFF 切替、横スクロール（折り返し OFF 時）
- 巨大ファイルは可視行のみ整形する仮想スクロール
- コードブロックのヘッダーにファイル名と言語を表示し、アイコンのコピーボタンで全体をコピー

## 4. 閲覧 UI 仕様

### 4.1 ウィンドウ・タブ

- **マルチウィンドウ**（単一プロセス・複数ウィンドウ、`Fonts` / LRU を共有）
- タブバー（タイトル・閉じる・更新マーカー `●`）
- タブ操作: 新規・閉じる・切替・番号指定・ドラッグ＆ドロップでファイルオープン・中クリックで閉じる
- **すべての操作を GUI から実行可能**（ショートカットは補助）

### 4.2 ツールバー

- ボタンは **ファイルを開く / フォルダを開く / ウィンドウ複製 / 設定** の 4 つだけ
- アイコンは Lucide 1.85.0（`assets/icons/`、ISC）の SVG を使用
- ボタンのホバーで、機能名とショートカットをツールチップ表示

### 4.3 サイドバー（ドロワー）

- フォルダ未選択でも、Markdown タブが開いていればサイドバーを開ける（目次を表示。「ファイル」タブは「フォルダを開いていません」を表示）。フォルダも Markdown タブもないときは、サイドバー・スプリッタ・開閉ボタンをすべて非表示
- 開いているとき: 「**ファイル / 目次**」ストリップ右端の閉じるボタンで閉じる
- 閉じているとき: タブバー左端の開くボタンで開く（フォルダ未選択なら目次モードで開く）
- `Ctrl+Shift+B` はツリー／目次を切替。閉じているときは目次モードで開く
- ドロワー上部で「ファイル（ツリー）」「目次（アウトライン）」を切替
- ディレクトリツリー: 遅延読み込み・展開/折りたたみ・リサイズ可能スプリッタ
- スプリッタのドラッグ中は水平リサイズ（↔）カーソルを表示
- **バイナリ形式（画像・実行ファイル・書庫・メディア・フォント・DB 等）、隠しファイル、`.git` / `node_modules` / `target` 等はツリーに表示しない**。未知拡張子や拡張子なしのテキストファイルは表示する
- 目次: 見出しレベルでインデント表示、クリックで該当位置へスクロール。スクロール中は現在の章を目次でハイライトし、本文上部にもフローティング表示する（設定で ON/OFF、既定 ON）
- スクロールモーション: ホイール / ↑↓ を距離に応じて 90〜280ms の ease-out で補間する（PageUp/PageDown は即時、設定で ON/OFF、既定 ON）

### 4.4 検索・選択

- 文書内検索（インクリメンタル、一致ハイライト、IME 対応）
- 検索バーに **前の一致 / 次の一致 / 閉じる** の GUI ボタンと一致数表示
- テキスト選択・コピー（`Ctrl+A` / `Ctrl+C`）
  - ドラッグ選択。スクロール（ホイール／端までドラッグ）しても選択を保持し、文書座標で追従
  - `Shift+クリック` で直前のアンカーから拡張
  - ダブルクリックで単語、トリプルクリックで行を選択
  - 選択ハイライトは行ごとに連続した矩形で描画（継ぎ目の線を出さない）

### 4.5 スクロールバー

- 本文右端に**オーバーレイ型スクロールバー**
- 通常時は非表示、右端ホバー時・スクロール中・ドラッグ中に表示
- **クリック**でジャンプ、**ドラッグ**で移動

### 4.6 自動スクロール

- 本文の中ボタンを**長押ししたまま移動**すると自動スクロール。離すと停止
- 短い中クリックは従来どおり自動スクロールのトグル（クリック / `Esc` で停止）
- タブの中クリックはタブを閉じる

### 4.7 右クリックメニュー

本文またはタブ上で右クリックするとコンテキストメニューを表示する。

- **コピー**（テキスト選択時のみ有効）
- **このタブ以外のタブを閉じる**
- **すべてのタブを閉じる**
- メニュー外クリック / `Esc` / スクロールで閉じる

### 4.8 テーマ・ズーム

- テーマ: **システム追従 / ライト / ダーク / カスタム**
- ズーム: 0.5〜3.0 倍（文字サイズ設定とは独立）

## 5. 起動・最近のアクセス

### 5.1 起動方法

- `qmdv <file>`: 指定ファイルを開く
- `qmdv <dir>` / `qmdv .`: 指定ディレクトリをツリーに載せて起動（`README.md` があれば開く）
- `qmdv a.md b.md`: 複数ファイルをタブで開く
- `qmdv`（引数なし）: `startup_mode` に従う
- 起動後も GUI から任意の**ファイル/フォルダ**を開ける
- Windows ではコンソール（ターミナル）を占有しない。`--bench-startup` / `--help` / `--version` の出力は利用可能

### 5.2 起動モード

| モード | 動作 |
| --- | --- |
| `recent`（既定） | 引数なし起動で「最近のアクセス」を表示し、最近開いたファイル・フォルダを選べる |
| `empty` | 引数なし起動ではツリーを表示せず、ユーザーが明示的にフォルダを開くまで空の状態にする |

- 起動モードは設定パネル、または `settings.json` の `startup_mode` で変更する。
- ファイル / フォルダを引数で指定した場合は、起動モードより引数を優先する。
- 最近のアクセス履歴は Windows `%APPDATA%\qmdv\recent.json`、Unix `~/.config/qmdv/recent.json` に保存する。
  履歴ファイルを削除するとリセットされる。

### 5.3 ファイル更新

- **自動リロード**: 開いているファイルの変更を監視し、保存時に自動再読み込み
  - Windows: `notify` による監視（デバウンス・リトライ・ハッシュ比較）
  - Android: SAF 制約のため、手動リロードで更新を反映
- 非アクティブタブの更新はタブにマーカー表示

## 6. 設定（JSON）

- 保存先: Windows `%APPDATA%\qmdv\settings.json`、Unix `~/.config/qmdv/settings.json`
- 不在・破損時は既定値へフォールバック。外部エディタでの編集は自動で再読み込み（ホットリロード）
- **GUI 設定パネル**から変更可能（即時反映・自動保存）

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
| `shortcuts` | object | 既定表 | コマンド ID → キー割当（例: `"open_file": "Ctrl+O"`） |

### 6.2 ショートカット（初期値）

| コマンド | 既定キー |
| --- | --- |
| open_file | Ctrl+O |
| open_folder | Ctrl+Shift+O |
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
| toggle_wrap | Alt+Z |
| settings | Ctrl+, |

- 設定パネルの「ショートカット」欄で、コマンドをクリック → 次に押したキーを割当（`Esc` でキャンセル）。
- 重複割当は警告を表示して後勝ち。
- macOS では `Ctrl` の代わりに `Cmd` も受け付ける。

## 7. 性能要件

| 項目 | 目標 |
| --- | --- |
| 起動時間 | テキスト主体で **0.1 秒以内**（画像等のバイナリ読込は初回描画後に非同期） |
| RAM | **50MB 以内**（開発目標 45MB 以下） |
| キャッシュ | 画像・数式・Mermaid 共通 **10MB LRU** |
| 例外 | Mermaid / KaTeX など外部エンジン依存箇所のメモリ・初回描画時間は上記対象外 |

## 8. アーキテクチャ（Rust Workspace）

```text
qmdv/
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
- 同梱 JS / CSS は gzip 圧縮してバイナリへ埋め込み、Mermaid / KaTeX を使用するときだけ WebView を遅延初期化する。

## 9. セキュリティ

- Markdown / HTML / 数式 / Mermaid 由来の文字列は厳格にエスケープ
- リンクは `http(s)` / `mailto:` のみ外部ブラウザで開き、`javascript:` / `file:` / UNC 等は拒否
- WebView は厳格 CSP・ナビゲーション遮断・ダウンロード拒否・外部リソース参照禁止
- ネットワークアクセスなし（リモート画像は取得しない）

## 10. 配布

- リポジトリ: https://github.com/kappapenguin/qmdv
- OSS ライセンス: MIT
- 同梱アセット: Mermaid 12.4.0（MIT）、KaTeX 0.19.1（MIT）、Lucide 1.85.0（ISC）
- ビルド:
  - Windows: `cargo build --release -p qmdv-app`（成果物 `target\release\qmdv.exe`）
  - Android: `.\android\build-android.ps1`（成果物 `android\app\build\outputs\apk\debug\app-debug.apk`）
- ビルド済みバイナリは `dist/` に配置（`qmdv.exe` / `qmdv-android-0.1.0.apk` / `SHA256SUMS.txt`）。Android 配布 APK は `.\android\build-android.ps1 -Release` の R8 最適化 release ビルド（debug 鍵で署名）。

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
