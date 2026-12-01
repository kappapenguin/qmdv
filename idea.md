# qmdv — Quick Markdown Viewer 仕様

> このファイルは qmdv の**確定仕様**である。初期メモ（原案）と、その後の開発で追加・決定された仕様をすべて統合している。
> 実装上の規約・手順は別途 `AGENTS.md`（公開リポジトリには含めない）を参照。

## 1. コンセプト

Markdown とコードの**閲覧に特化した**、Rust 製の軽量ビューア。編集機能はあえて持たず、
起動の速さ・省メモリ・GitHub 互換の表示品質を最優先する。完全ローカル・オフラインで動作する。

## 2. 基本要件（原案）

- マルチウィンドウ
- タブ
- GitHub 互換（GFM）
- ディレクトリツリー
- 編集はなしで「見る」ことに特化
- 0.1 秒以内の起動（テキスト主体）
- 50MB RAM 以内
- コードも閲覧できる
- Rust
- マルチプラットフォーム

## 3. 対応プラットフォーム

| 対象 | 状態 |
| --- | --- |
| **Windows** | 実機対応・リリース検証済み（`qmdv.exe`） |
| **Android** | 実機対応（`crates/qmdv-android` + `android/`、APK ビルド検証済み） |
| macOS / Linux | 将来対応しやすいよう OS 非依存コアを維持（実機検証対象外） |

- Android は初期要求の 0.1s / 50MB 制約を適用しない（モバイル向けに UX を優先）。
- コア（`qmdv-core` / `qmdv-highlight` / `qmdv-math` / `qmdv-mermaid` / `qmdv-render`）はウィンドウ非依存で、
  Android では JNI 経由で共用する。

## 4. 表示仕様

### 4.1 Markdown（GitHub 互換 GFM）
- 見出し・段落・強調（太字/斜体）・打ち消し線・インラインコード・リンク・画像
- 順序付き/順序なしリスト・ネストリスト・タスクリスト（チェックボックス）
- 引用・コードブロック・水平線
- テーブル（列揃え `:---` / `:---:` / `---:`、セル内インライン記法、折り返し、GitHub 風罫線）
- 脚注（参照 + 文書末尾の定義セクション）
- GitHub Alerts（`[!NOTE]` / `[!TIP]` / `[!IMPORTANT]` / `[!WARNING]` / `[!CAUTION]`）
- 見出しアンカー（slug、重複時 `-1`, `-2`）と内部リンク遷移
- 目次（TOC）アウトライン表示

### 4.2 GitHub 拡張 HTML
- `<details>/<summary>`（折りたたみ・開閉状態保持・ネスト対応）
- `<kbd>`、`<sup>/<sub>`、`<br>`、`<hr>`、`<p align>` / `<center>`、`<h1>..<h6>`
- インライン `<b>/<strong>/<i>/<em>/<code>/<s>/<del>/<a>`
- `<script>/<style>/<iframe>` 等は非表示（安全側）
- 未知タグは無害にテキスト表示

### 4.3 数式（KaTeX）
- インライン `$...$` / ディスプレイ `$$...$$` / ```` ```math ```` / ```` ```latex ```` フェンス
- **本家 KaTeX 0.19.1 をバージョン固定で同梱**し、OS WebView で描画（完全オフライン）
- WebView 不在・失敗時は Pure Rust `qmdv-math` へフォールバック（分数・根号・上下付き・行列・総和/積分・ギリシャ文字等）

### 4.4 Mermaid
- **本家 mermaid.js 12.4.0 をバージョン固定で同梱**し、OS WebView で SVG 生成 → ラスタライズ（完全オフライン）
- WebView 不在・失敗時は Pure Rust `qmdv-mermaid` へフォールバック
- 対応図種（本家が全対応 / Pure Rust は flowchart・sequence・state・pie・class・ER・gantt の基本）

### 4.5 画像
- PNG / JPEG / WebP / GIF（先頭フレーム） / SVG
- 相対パスは文書ディレクトリ基準。リモート URL・`data:` は原則プレースホルダ
- 初回描画後に非同期デコード（並列数制限あり）。画像・数式・Mermaid は**共通 10MB LRU** でキャッシュ

### 4.6 コード閲覧
- 拡張子による自動判定（Markdown / コード / エラー）
- 行番号ガター、遅延ロード型シンタックスハイライト（`syntect` / Pure Rust）
- 折り返し ON/OFF 切替、横スクロール（折り返し OFF 時）
- 巨大ファイルは可視行のみ整形する仮想スクロール

## 5. 閲覧 UI 仕様

### 5.1 ウィンドウ・タブ
- **マルチウィンドウ**（単一プロセス・複数ウィンドウ、`Fonts` / LRU を共有）
- タブバー（タイトル・閉じる・更新マーカー `●`）
- タブ操作: 新規・閉じる・切替・番号指定・ドラッグ＆ドロップでファイルオープン
- **すべての操作を GUI から実行可能**（左記のショートカットは補助）

### 5.2 ドロワー（サイドバー）
- 左ドロワーは GUI ボタンで開閉可能
- ドロワー上部に「**ファイル（ツリー）**」「**目次（アウトライン）**」の切替タブを常設
- ディレクトリツリー: 遅延読み込み・展開/折りたたみ・リサイズ可能スプリッタ
- **バイナリ形式（画像・実行ファイル・書庫・メディア・フォント・DB 等）、隠しファイル、`.git` / `node_modules` / `target` 等はツリーに表示しない**。未知拡張子や拡張子なしのテキストファイルは表示する。
- 目次: 見出しレベルでインデント表示、クリックで該当位置へスクロール

### 5.3 スクロールバー
- 本文右端に**オーバーレイ型スクロールバー**
- 通常時は非表示、右端ホバー時・スクロール中・ドラッグ中に表示
- **クリック**でジャンプ、**ドラッグ**で移動

### 5.4 右クリックメニュー
- 本文またはタブ上で右クリックするとコンテキストメニューを表示
  - **コピー**（テキスト選択時のみ有効）
  - **このタブ以外のタブを閉じる**
  - **すべてのタブを閉じる**
- メニュー外クリック / `Esc` / スクロールで閉じる

### 5.5 検索・選択
- 文書内検索（インクリメンタル、一致ハイライト、前/次移動、一致数表示、IME 対応）
- テキスト選択・コピー（ドラッグ、`Ctrl+A` / `Ctrl+C`）

### 5.6 テーマ・ズーム
- テーマ: **システム追従 / ライト / ダーク / カスタム**
- ズーム: 0.5〜3.0 倍（文字サイズ設定とは独立）

### 5.7 ファイル操作・更新
- 起動方法:
  - `qmdv <file>`: 指定ファイルを開く
  - `qmdv <dir>` / `qmdv .`: 指定ディレクトリをツリーに載せて起動
  - `qmdv`（引数なし）: カレントディレクトリをツリーに載せ、ウェルカム画面を表示
- 起動後も GUI から任意の**ファイル/フォルダ**を開ける
- **自動リロード**: 開いているファイルの変更を監視し、保存時に自動再読み込み
  - Windows: `notify` による監視（デバウンス・リトライ・ハッシュ比較）
  - Android: SAF 制約のため、手動リロードで更新を反映
- 非アクティブタブの更新はタブにマーカー表示

### 5.8 起動のバックグラウンド化
- Windows では **コンソール（ターミナル）を占有しない**ように起動する（エクスプローラ起動で黒い窓を出さない）
- `--bench-startup` / `--help` / `--version` などの CLI 出力は従来どおり利用可能

## 6. 設定（JSON）

- 保存先: Windows `%APPDATA%\qmdv\settings.json`、Unix `~/.config/qmdv/settings.json`
- 不在・破損時は既定値へフォールバック。外部エディタでの編集は自動で再読み込み（ホットリロード）
- **GUI 設定パネル**から変更可能（即時反映・自動保存）

### 6.1 設定項目

| キー | 型 | 既定値 | 説明 |
| --- | --- | --- | --- |
| `theme` | string | `"system"` | `system` / `light` / `dark` / `custom` |
| `custom_theme.base` | string | `"dark"` | カスタムテーマの基底（`light` / `dark`） |
| `custom_theme.colors` | object | `{}` | `#RRGGBB` でテーマ色を上書き（`background`, `text`, `heading`, `link`, `code_bg`, `sidebar_bg`, `tab_bar_bg` 等） |
| `scroll_lines` | number | `3.0` | ホイール 1 ノッチあたりのスクロール行数（従来の 3 倍）。範囲 0.5〜15.0 |
| `font_size` | number | `16.0` | 基準文字サイズ（px）。範囲 10.0〜32.0 |
| `font_weight` | number | `400` | 本文の文字太さ（100〜900）。太字は +300 相当 |
| `shortcuts` | object | 既定表 | コマンド ID → キー割当（例: `"open_file": "Ctrl+O"`） |

### 6.2 ショートカット（初期値）

| コマンド | 既定キー |
| --- | --- |
| open_file | Ctrl+O |
| open_folder | Ctrl+Shift+K |
| new_tab | Ctrl+T |
| close_tab | Ctrl+W |
| new_window | Ctrl+Shift+N |
| next_tab / prev_tab | Ctrl+Tab / Ctrl+Shift+Tab |
| search | Ctrl+F |
| find_next / find_prev | F3 / Shift+F3 |
| copy / select_all | Ctrl+C / Ctrl+A |
| toggle_theme | Ctrl+Shift+P |
| zoom_in / zoom_out / zoom_reset | Ctrl++ / Ctrl+- / Ctrl+0 |
| toggle_sidebar | Ctrl+B |
| toggle_outline | Ctrl+Shift+O |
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
├── assets/                 # mermaid 12.4.0 / katex 0.19.1（固定同梱・gzip）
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

- 依存方向は `qmdv-app` → `qmdv-render` → `qmdv-core`。逆依存禁止。
- ウィンドウ非依存クレートはヘッドレステスト可能にする。
- OS 固有 API は境界層（`winit` / `wry` / `bench.rs` / JNI）に限定。

## 9. セキュリティ

- Markdown / HTML / 数式 / Mermaid 由来の文字列は厳格にエスケープ
- リンクは `http(s)` / `mailto:` のみ外部ブラウザで開き、`javascript:` / `file:` / UNC 等は拒否
- WebView は厳格 CSP・ナビゲーション遮断・ダウンロード拒否・外部リソース参照禁止
- ネットワークアクセスなし（リモート画像は取得しない）

## 10. 配布

- リポジトリ: https://github.com/kappapenguin/qmdv
- OSS ライセンス: MIT（同梱 Mermaid 12.4.0 / KaTeX 0.19.1 も MIT）
- ビルド:
  - Windows: `cargo build --release -p qmdv-app`
  - Android: `android/build-android.ps1`
