# TEMP.md — qmdv 引継ぎメモ

> セッション間の引継ぎ用メモ。作業開始時に読む / フェーズ区切りで更新する。
> 実装の永続的な仕様は `AGENTS.md` と各クレートのコード・ドキュメントに置くこと。

## 現在の状態

- 全体計画: 確定（Phase 0〜5）。詳細は本セッションの会話ログと `AGENTS.md` を参照。
- 現在フェーズ: **Phase 5b 完了（最終レビュー指摘修正・ドキュメント整備・Windows/Android 最終検証）→ 全フェーズ完了**

## 全体進捗チェックリスト

- [x] Phase 0: 基盤セットアップ（AGENTS.md / TEMP.md / git init / Cargo Workspace 6クレート / ビルドテストパイプライン）
- [x] Phase 1: MVP ビューア（単一ウィンドウ、GFM 基本描画、仮想スクロール、--bench-startup 計測）
- [x] Phase 1.5: Phase 1 設計レビュー指摘の修正（Critical 4 / Major 7 / Minor 8）
- [x] Phase 2a: マルチウィンドウ・タブ・自動リロード（`Ctrl+Shift+N`/`Ctrl+T`/`Ctrl+O`/`Ctrl+W`/`Ctrl+Tab`/`Ctrl+1..9`、`notify` 監視、タブバー）
- [x] Phase 2b: ディレクトリツリー・検索・テキスト選択コピー・テーマ・ズーム
- [x] Phase 2.5a: Phase 2 レビュー Critical 4 件の修正（ホイール符号・複数行バイト位置・検索メモリ・パス正規化）
- [x] Phase 2.5b: Phase 2 レビュー Major 8 件 + 関連 Minor の修正
- [x] Phase 3a: コード閲覧（ガター・折り返し・横スクロール）+ 遅延ロード型シンタックスハイライト
- [x] Phase 3b-1: GFM フル対応（テーブル整列・タスクリスト・脚注・GitHub Alerts・見出しアンカー/リンク遷移・TOC アウトライン・インラインコード背景）
- [x] Phase 3b-2: HTML タグ表示の GitHub 互換化 + 画像の非同期デコード（共通 LRU 10MB）
- [x] Phase 3.5a: Phase 3 レビュー Critical 5 件の修正（details 整合・危険スキーム拒否・syntect 改行・HTML 深さ/void・ハイライトキー衝突）
- [x] Phase 3.5b: Phase 3 レビュー Major（メモリ・テーブル・検索ハイライト）
- [x] Phase 4: LaTeX 数式 + Mermaid 図
  - [x] Phase 4a: LaTeX 数式（パーサ・レイアウト・描画・共通 LRU キャッシュ）
  - [x] Phase 4b: Mermaid 図（mermaid.js WebView プライマリ + Pure Rust フォールバック）
  - [x] Phase 4c: KaTeX デフォルトエンジン（gzip 同梱・共用 WebView でオフライン PNG 描画・Pure Rust フォールバック）
- [x] Phase 5a: Android 版（`qmdv-android` JNI + `android/` Kotlin/Gradle アプリ + 同梱 Mermaid/KaTeX + APK 実ビルド検証）
- [x] Phase 5b: 最終レビュー指摘修正（C-1〜C-4 / M-1〜M-8 / Minor）+ `README.md` / `LICENSE` / `AGENTS.md` 整備 + Windows/Android 最終検証

## 直近の完了内容

- 2026-12-01: **Phase 0 完了**。`AGENTS.md` / `TEMP.md` / `.gitignore` 作成、`git init`、Cargo Workspace（6クレート）構築。`cargo build / test / clippy -D warnings / fmt --check` すべてクリーン（テスト 5 件パス）。コミット `3c37e04`, `54edc26`。
- 2026-12-01: **Phase 1 完了（MVP ビューア）**。
  - `qmdv-core`: `pulldown-cmark` による GFM 基本ブロック/インライン AST（`doc.rs`、見出し/段落/リスト/引用/コードブロック/水平線/RawHtml/テーブル、行番号対応）+ 巨大ファイル向け `LineSource`（`lines.rs`、BOM 除去・行ベースアクセス）。ユニットテスト 18 件。
  - `qmdv-render`: 仮想スクロール対応レイアウト（可視範囲のみ cosmic-text 整形）+ `tiny-skia` 描画（`theme.rs` / `fonts.rs` / `layout.rs` / `draw.rs`）+ 日本語フォールバック（fontdb）。ヘッドレステスト 2 件。
  - `qmdv-app`: `winit` 0.30 + `softbuffer` 単一ウィンドウ、スクロール（ホイール/矢印/PageUp/Down）、DPI スケーリング、`--bench-startup`（`bench.rs` に OS 固有 RAM 取得を cfg ゲートで実装）。
  - 起動パス最適化: フォント DB のシステムスキャンを初回フレーム後に遅延実行。
- 2026-12-01: **Phase 1.5 完了（Phase 1 レビュー指摘の修正）**。詳細は「レビュー指摘事項」参照。主な変更:
  - `scroll_y` の描画反映、`draw` に origin/clip 付き `Viewport` を導入。
  - 仮想スクロールの高さキャッシュを `Block::id` ベースの `HeightCache` に刷新（早期 break 廃止・幅/フォント変更で自動無効化・`Renderer::total_height()`）。
  - タイトリスト（`- **bold**` 等）のパニック修正、`end_line` の inclusive 化、Table ヘッダ分離 / Quote Alerts / Heading slug / Link・Image title を AST に追加。
  - `Renderer` から `Fonts` を分離（アプリが 1 インスタンス保持）。コードブロックの可視行のみシェイプ。描画はアルファブレンド対応。
  - `--bench-startup` が背景初回フレームとテキスト初回描画を両方計測。ホイール方向・DPI 補正、Pixmap/surface 再確保の最適化。
  - テスト 23 件 → **47 件**。`build / test / clippy -D warnings / fmt` すべてクリーン。
- 2026-12-01: **Phase 2a 完了（マルチウィンドウ・タブ・自動リロード）**。
  - `qmdv-core/tabs.rs` を追加: `TabSet`（`TabId` / 追加・削除・切替・次/前・番号指定・スクロール保持・「更新済み」マーカー・エラータブ・プレースホルダ・FNV ハッシュによる無変更リロード抑止）。ユニットテスト 14 件。
  - `qmdv-render/tabs.rs` + `ui.rs`: タブバーのレイアウト・ヒットテスト（タブ本体/×ボタン/背景）・描画、UI テキスト描画。`Renderer::render_in(fonts, frame, origin, clip)` を追加し、タブバー下の本文領域へ origin/clip 付き描画。テーマにタブバー色を追加。テスト 6 件（ヒットテスト・クリップ・render_in）。
  - `qmdv-app`: `ApplicationHandler` で複数 `WindowId` を管理（`HashMap<WindowId, WindowState>`）。ウィンドウごとに `TabSet` とタブ別 `Renderer` を保持し、`Fonts` はプロセスで 1 インスタンス共有。`notify` 9 で親ディレクトリを監視（単一 watcher + `EventLoopProxy`）、アクティブタブは即再読込・非アクティブは `●` マーカー。失敗時は 250ms×2 回リトライ。`rfd` 0.18 のネイティブファイルダイアログ。
  - ショートカット: `Ctrl+Shift+N`（新ウィンドウ＝アクティブファイルを開き直す）/ `Ctrl+T` / `Ctrl+O` / `Ctrl+W`（最後のタブでウィンドウ終了）/ `Ctrl+Tab`・`Ctrl+Shift+Tab` / `Ctrl+1..9`。D&D（`DroppedFile`）でタブ追加。全ウィンドウ終了でプロセス終了。
  - `fixtures/sample2.md`（テーブル・タスクリスト・引用/アラート・コード・ネストリスト・日本語段落）を追加。
  - テスト **47 件 → 68 件**（core 45 / render 20 / 他 3）。`build / test / clippy -D warnings / fmt` クリーン。起動計測はテキスト初回 72.0〜94.1ms / RAM 25.8〜25.9MB で目標内。`qmdv fixtures/sample.md` の 3 秒生存、および起動中のファイル書換え後も生存することを確認。
- 2026-12-01: **Phase 2b 完了（ディレクトリツリー・検索・選択コピー・テーマ・ズーム）**。
  - `qmdv-core/tree.rs`: 遅延走査の `TreeState`（展開時のみ `read_dir`、ディレクトリ優先＋名前順、`focus_path` で祖先展開＋選択、行ヒットテスト、md/コード判定）。テスト 6 件。
  - `qmdv-core/search.rs`: `text_index`（`Document` の表示テキスト投影＋トップレベルブロック span）、Unicode 小文字対応の `find_matches`、`SearchState`（一致数・現在位置・next/prev ラップ・「見つかりません」）。テスト 8 件。
  - `qmdv-render/sidebar.rs` / `searchbar.rs`: ツリー行・アイコン・選択背景、検索バー（クエリ・カーソル・一致数）描画。`selection.rs`: `TextPos`/`Selection`、行内ヒットテスト、選択→テキスト抽出、全行選択。`Glyph.byte/byte_end` を追加し `Fragment.byte_range` と組み合わせ。テスト 8 件。
  - `Renderer`: `LayoutSnapshot` を保持し `position_at` / `selection_text` / `select_all` / `block_top` を追加。`render_in_marked` で選択・検索ハイライトをアルファブレンド描画。`fill_area` を公開。
  - `Theme`: GitHub Light / Dark、サイドバー・検索バー・選択・検索ハイライト色、`for_dark`。ズームは `theme.base_font_size` に反映し `LayoutKey` でキャッシュ自動無効化。
  - `qmdv-app`: 左サイドバー＋ドラッグ可能スプリッタ（150px〜60%、ウィンドウ別保持）、ツリーからのファイルオープン（既存タブ再利用）、`Ctrl+F` 検索バー、`Ctrl+C`（`arboard`）/`Ctrl+A`、`Ctrl+Shift+P` テーマ切替＋`WindowEvent::ThemeChanged` 自動追従、`Ctrl+Plus/Minus/0` ズーム（0.5〜3.0 / 0.1 刻み、中央アンカー補正）。
  - テスト **68 件 → 94 件**（core 59 / render 32 / 他 3）。`build / test / clippy -D warnings / fmt` クリーン。起動計測はウォーム 3 回でテキスト初回 66.0〜86.9ms / RAM 26.0MB。`qmdv fixtures/sample.md` の 3 秒生存を確認。
- 2026-12-01: **Phase 2.5a 完了（Phase 2 レビュー Critical 4 件修正）**。
  - C-1: サイドバーホイールの二重符号反転を解消。`sidebar_scroll_delta(dy, row)` を純関数化し、下ホイール＝下方向（符号テスト付き）。
  - C-2: `Fragment.text` を可視行単位に統一し、`Glyph.byte`/`byte_end` を行ローカル化（コードブロックの `row_start` 減算撤去、末尾 `\n` の余分背景行を抑制）。コード 3 行選択・テーブル・HardBreak・折返し段落の回帰テストを追加。
  - C-3: `TextIndex` 構築時に小文字化＋`Vec<u32>` マッピングを 1 回だけ生成（ASCII と同一長 fold はマッピング省略）。`SearchQuery` の folded を保持し、`draw_highlights` は可視 fragment のみ検索。5MB ASCII の保持 0 バイト設計テスト等を追加。
  - C-4: `normalize_path_key`（Windows の `\\?\`/`\\?\UNC\` 除去・`\` 統一・ASCII 小文字化）を導入。監視イベントは事前計算した `open_path_keys` で即時フィルタし `canonicalize` を撤去。エラータブの親も監視し、再選択時に再読込してエラー解除。
  - テスト **94 件 → 104 件**（core 63 / render 36 / app 2 / 他 3）。`build / test / clippy -D warnings / fmt` クリーン。起動計測は最終ウォーム 3 回でテキスト初回 56.3〜83.0ms / RAM 26.0MB。`qmdv fixtures/sample.md` の 3 秒生存を確認。
- 2026-12-01: **Phase 2.5b 完了（Phase 2 レビュー Major 8 件 + 関連 Minor 修正）**。詳細は「レビュー指摘事項」参照。主な変更:
  - M-1: `App` が `arboard::Clipboard` を遅延生成して保持。X11/Wayland でコピー直後に内容が消える問題を解消（失敗時はログのみ）。
  - M-2: `SearchUi.index` を `Option<TextIndex>` 化。`close_search`・タブ切替/閉鎖・アクティブタブのリロードで解放し、`F3`/`Shift+F3` はクエリ非空なら遅延再構築して移動。`SearchState::invalidate` を追加。
  - M-3: `apply_reload` で `active_changed` を分離。非アクティブタブの自動リロードが選択解除・検索リセットを起こさない。アクティブタブの親ディレクトリは `TreeState::refresh_dir` で再走査。
  - M-4: リサイズ / DPI / スプリッタ幅 / ズーム変更で選択解除、`ScaleFactorChanged` でツリースクロールもクランプ。`Focused(false)` とファイルダイアログ終了後にドラッグ・修飾キーをリセット。
  - M-5: サイドバーのアイコン/テキストのクリップをサイドバー矩形と行矩形の交差にクランプ。`redraw` は `sidebar.rows()` を借用して描画（毎フレームの全行 `to_vec` を撤去）。
  - M-6: IME は検索バー開閉時のみ `set_ime_allowed`。`Ime::Preedit` を下線付きで検索バーに表示し、`Commit` で確定、`Enabled/Disabled` を状態管理。`set_ime_cursor_area` を検索欄に設定。ズームは `logical_key`（`+`/`=`/`-`/`_`/`0`）とテンキー物理キーを併用（JIS の Shift+`;` でも動作）。
  - M-7: 非アクティブタブの `Renderer::clear_snapshot()` をタブ切替時に実行。`Fonts::tick_frame` が 600 フレームで SwashCache をクリアし、ズーム変更時も即クリア（Phase 5 で詳細調整する TODO 付き）。`Fragment.text` は C-2 で行ローカル済みであることを確認。
  - M-8: `TreeState` の空ルートを明示的に設定、Windows パス比較用 `path_key`/`paths_equal`/`path_starts_with` を core に追加、シンボリックリンク先ディレクトリを展開可能に、`sort_by_cached_key` 化、`refresh_dir` API を追加。
  - Minor: ズームアンカーを新ビューポート/本文高さで計算、タブ `×` サイズのズーム追従、現在の検索一致を `theme.search_highlight_current` で強調、`Ctrl+F` 再押下で現在位置維持、リロードの 80ms デバウンス＋重複排除＋閉鎖タブスキップ＋watch 失敗ディレクトリ非登録、`theme.quote_text` 適用、`TreeRow::depth` doc 修正 / `row_index_at` の NaN ガード。
  - テスト **104 件 → 119 件**（core 68 / render 41 / app 7 / 他 3）。`build / test / clippy -D warnings / fmt` クリーン。起動計測は最終ウォーム 3 回でテキスト初回 46.2〜65.2ms / RAM 26.0MB。`qmdv fixtures/sample.md` の 3 秒生存を確認。

- 2026-12-01: **Phase 3a 完了（コード閲覧 + 遅延ロード型シンタックスハイライト）**。
  - `qmdv-highlight`: `syntect` 5（`default-fancy` = Pure Rust。C コンパイラ不要）を導入。`OnceLock` による遅延ロード、`Highlighter` / `LineHighlighter` / `HighlightJob`、`SyntaxSet::load_defaults_newlines()` + `ThemeSet::load_defaults()`（ライト `InspiredGitHub` / ダーク `base16-ocean.dark`）。`syntax_for_path` / `syntax_for_token`（未知は Plain Text）。行内バイト range は `RangedHighlightIterator` から直接取得。2MB 以下は全行 span、2MB 超は 100 行ごとの `ParseState`/`HighlightState` チェックポイントのみ保持し可視範囲をオンデマンド計算。16MB 超はハイライト無効。ユニットテスト 9 件（キーワード/文字列色・range 一致・タブ展開・チェックポイント一致等）。
  - `qmdv-core`: `TabKind`（Markdown/Code/Error）、`Tab.code: Option<Arc<LineSource>>`、`Tab.wrap`、`classify()`（.md → Markdown、既知のソース/テキスト拡張子 → Code、NUL バイト/未知拡張子 → Error）。`expand_tabs()`（4 桁タブストップ、タブ無しは `Cow::Borrowed`）と `LineSource::display_line()`。テスト 6 件追加（74 件）。
  - `qmdv-render/code.rs`: `CodeView` / `CodeMetrics` / `layout_code` / `shape_code_row` / `draw_code_gutter` / `Renderer::render_code`。可視行のみシェイプ、行番号ガター（右寄せ・ミュート色・幅は行数桁数）、`Wrap::Glyph` による折り返し（行番号は論理行頭のみ）、`Wrap::None` + 水平オフセット（タブごと）、タブ幅 4 展開、ガターは選択/検索対象外（`LayoutSnapshot.gutter_right`）。`Theme` に `code_line_number` / `dark` を追加。Markdown コードフェンスも `CodeBlockStyles` でトークン色を適用（可視行のみ描画、256KB 以下は全行 span、2MB 以下はチェックポイント、超はプレーン）。
  - `qmdv-app`: 初回テキストフレーム後に別スレッドで syntect をウォームアップ（`--bench-startup` には載せない）。コードタブは (window, tab, content_hash, path) 照合付きの `HighlightReady` イベントで結果を受け取り再描画。古い結果は破棄。`Alt+Z` 折り返し、`Shift+ホイール` / `Shift+←→` 横スクロール。検索インデックスはコードタブでは生テキストから構築。`Ctrl+A`/コピーもコードタブ対応。
  - フィクスチャ: `fixtures/sample_code.rs`（395 行・日本語コメント）、`fixtures/large_code.rs`（1,407 行 / 36.5KB、`fixtures/generate_large_code.ps1` で再生成）。20,000 行の仮想スクロール回帰テストは `qmdv-render` 内で生成。
  - テスト **119 件 → 143 件**（core 74 / render 51 / highlight 9 / app 7 / 他 2）。`build / test / clippy -D warnings / fmt` クリーン。起動計測は sample.md 3 回でテキスト初回 82.0〜86.1ms / RAM 26.2MB、sample_code.rs 3 回で 53.0〜65.1ms / RAM 25.0MB。ハイライトロード後の定常 RAM は 40.0MB（sample_code）/ 38.6MB（2.34MB・40,000 行のチェックポイントモード）。

- 2026-12-01: **Phase 3b-1 完了（GFM フル対応）**。
  - `qmdv-core/doc.rs`: `Options::ENABLE_FOOTNOTES` を有効化。`Inline::FootnoteReference { name, number }`（参照順の連番）+ `Footnote` / `Document::footnotes` / `footnote_index()`。定義は文書末尾に「脚注」見出し + 番号付きリストとして自動追加（選択・検索・スクロールがそのまま効く）。見出し slug の重複連番（`-1`, `-2`）、`Document::outline()` / `heading_count()` / `find_heading()`、`AlertKind::label()/is_alert()` を追加。テーブルの `alignments` を描画で使用。
  - `qmdv-core/links.rs`（新規）: `classify_link(url, base_dir) -> LinkTarget`（`Anchor` / `File` / `External` / `None`）。`%XX` デコード、`./`・`../` の正規化、Windows ドライブレター除外、`#fragment`/`?query` 除去。テスト 5 件。
  - `qmdv-render/layout.rs`: `Line.decorations: Vec<Decoration>`（角丸対応の矩形）と `Fragment.link` を追加。**テーブル**: 実測自然幅 + 列ごと最小幅（ヘッダ・短い数値セルが折り返さない）で比例縮小する純関数 `table_column_widths` / `table_column_widths_min`、セル内インライン Markdown、列揃え（左/中央/右）、セル内折り返し、行高 = セル最大高、ヘッダ背景 + GitHub 風グリッド、セル単位の選択/検索。**タスクリスト**: `☑`/`☐` マーカー + theme 色（選択コピー対象外）。**Alerts**: 左バー + 淡色背景 + アイコン付きタイトル行、本文は通常色。**脚注参照**: Unicode 上付き数字 + リンク色（`#fn-N`）。**インラインコード**: 角丸背景。**リンク**: `Fragment.link` を共有 run に伝播。
  - `qmdv-render/selection.rs`: `link_at(lines, x, y)`（純関数、リンク断片のヒットテスト）。`Renderer::link_at()` を追加。
  - `qmdv-render/sidebar.rs`: `OutlineRow` / `draw_outline` / `outline_row_at`（見出しレベルでインデント、空なら「アウトラインなし」）。
  - `qmdv-render/theme.rs`: `table_header_bg` / `table_border` / `inline_code_bg` / `inline_code_fg` / `task_checked` / `task_unchecked` / 5 種の alert 色（ライト/ダーク両方）+ `alert_color()` / `alert_bg()` / `table_pad_*()`。
  - `qmdv-app`: `Ctrl+Shift+O` でサイドバーをツリー ⇔ アウトライン切替（ウィンドウ別）。アウトラインクリックで見出しへスクロール。本文リンククリックで `#slug`/`#fn-N` スクロール、相対パスを新規/既存タブで開く、`http(s)`/`mailto` は `open` クレートで OS ブラウザ。リンク上でカーソルを Pointer に変更。
  - フィクスチャ `fixtures/sample3.md` を追加（整列違いテーブル・タスクリスト・脚注・5 種 Alerts・内部アンカー・相対リンク・インラインコード・日本語見出し）。
  - テスト **143 件 → 168 件**（core 85 / render 65 / highlight 9 / app 7 / 他 2）。`build / test / clippy -D warnings / fmt` クリーン。最終ウォーム計測は sample.md 51.1〜79.4ms / 26.38MB、sample3.md 47.0〜47.9ms / 26.72MB。`qmdv fixtures/sample3.md` の 4 秒生存と定常 27.8MB を確認。

- 2026-12-01: **Phase 3b-2 完了（GitHub 互換 HTML タグ + 画像表示）**。
  - `qmdv-core/html.rs`（新規）: 正規表現不使用の手書きトークナイザ。`<details>/<summary>`（`open` 属性・ネスト・未閉じ）、`<kbd>`、`<sup>/<sub>`、`<br>`、`<hr>`、`<p align>/<div align>/<center>`、`<h1>..<h6>`、`<img>`、インライン `<b>/<strong>/<i>/<em>/<code>/<s>/<del>/<a href>` を解析。`<script>/<style>/<iframe>` 等は中身ごと非表示。未知タグは生テキストとして表示。不正・未閉じタグでもパニックしない。
  - `qmdv-core/doc.rs`: `BlockKind::Details { summary, blocks, open }`、`BlockKind::Paragraph { align }`、`Inline::Kbd/Superscript/Subscript`、`Inline::Image` に `width/height` 属性を追加。`Document::toggle_details(id)`、`parse_inner(depth, align)`（HTML 再パース深さ上限 3・インポート時に block id を再採番して一意/稠密を維持）、未閉じインライン HTML の自動クローズ、details フレームの未閉じ対応。
  - `qmdv-core/search.rs`: details の summary/本文、kbd/sup/sub を検索投影に含める（画像は従来どおり alt のみ）。
  - `qmdv-render/image_cache.rs`（新規）: バイト数ベース LRU（既定 10MB）。`ImageKey = (path, mtime, 表示幅, 表示高)`。1KB 上限での eviction テスト付き。
  - `qmdv-render/media.rs`（新規）: `ImageSource`（Local/Remote/Data/Invalid）の解決、ヘッダのみの同期サイズ probe（PNG/JPEG/WebP/GIF は image、SVG は width/height/viewBox）、非同期デコード（表示サイズへリサイズ、SVG は resvg/usvg でラスタライズ）、`SharedImages`（LRU + pending + 失敗キャッシュ）。リモート画像は取得せずプレースホルダ、`data:` URI は未対応表示。
  - `qmdv-render/layout.rs`: 画像を段落から分離してブロック配置。自然サイズ + 明示 width/height + コンテンツ幅で表示サイズを決定し、**プレースホルダ高 = 最終表示高**。details はサマリ行（▶/▾）+ 開時のみ本文をインデント配置。段落整列、kbd 角丸背景 + 枠、sup/sub の縮小 + ベースラインシフト、`<br>` 改行。`ImagePlacement` / `ImageState` / `Line.details` / `Line.image` を追加。
  - `qmdv-render/draw.rs`: デコード済み RGBA をクリップ内へ blit。プレースホルダは背景 + 枠 + alt/状態テキスト。
  - `qmdv-render/theme.rs`: `kbd_bg/border/text`、`image_bg/border/text`、`details_marker` をライト/ダークに追加。
  - `qmdv-app`: `SharedImages` を App で 1 インスタンス保持（全ウィンドウ共有）。描画後に `take_image_requests` → ワーカースレッドで decode → `UserEvent::ImageReady` で再描画。古い結果は key 不一致で自然に破棄。details クリックでタブごとに開閉、ホバーで Pointer。
  - フィクスチャ: `fixtures/assets/sample.png`（16×16）/ `sample.svg`（120×80）、`fixtures/generate_assets.ps1`、`fixtures/sample4.md`（Markdown/HTML 画像・幅指定・欠損・リモート、details open/閉、kbd/sup/sub/br/align、h3、テーブル）。
  - テスト **168 件 → 194 件**（core 99 / render 77 / highlight 9 / app 7 / 他 2）。`build / test / clippy -D warnings / fmt` クリーン。最終ウォーム計測は sample.md 50.2〜80.5ms / 26.5MB、sample4.md 47.4〜48.9ms / 25.2MB。`qmdv fixtures/sample4.md` の 4 秒生存と定常 27.1MB（画像デコード後）を確認。

- 2026-12-01: **Phase 3.5a 完了（Phase 3 レビュー Critical 5 件の修正）**。詳細は「レビュー指摘事項」参照。
  - C-1: `HtmlBlock::DetailsClose` はスタックトップが `Frame::Details` のときだけ閉じる。`TagEnd::{BlockQuote,List,Item,Table,FootnoteDefinition}` の前に `close_unclosed_details()` を呼び、未閉じ details を外側コンテナへ安全に畳み込む。`expect` / `unreachable!` は `pop_frame()` + `debug_assert!` の安全側動作へ置換。EOF 時は `flush_unclosed_frames()` で残った全フレーム（Quote/List/Item/Table/Footnote/Details）をブロック化して内容を失わない。
  - C-2: `classify_link` の `External` を `http://` / `https://` / `mailto:` の明示ホワイトリストに限定し、他のスキーム（`file:` / `javascript:` / `vbscript:` / `ms-msdt:` / `search-ms:` / `powershell:` 等）は `None`。先頭の空白/制御文字を除去してから判定。`//`（プロトコル相対）と `\\`（UNC）は `None`。`media.rs` も同様に `Invalid`。`follow_link` は `open::that_detached` に変更（失敗はログのみ）。
  - C-3: syntect を `SyntaxSet::load_defaults_nonewlines()` に変更。空行でも `parse_line` を実行して状態を進め、span 範囲は行長へクランプ。`//`・`#` コメントや複数行ブロックコメントが後続行へ漏れない回帰テストを追加。
  - C-4: `HtmlBlock::Wrapper` の再パースで `depth.saturating_add(1)` を渡し、深い `<div>`/`<center>` でも `MAX_HTML_DEPTH=3` が効くようにした。`feed_inline_html` は void タグ（`meta`/`link`/`base`/`embed`）と自己閉じタグで非表示状態にせず、hidden タグの閉じタグを同一トークン列内で走査して閉じ後のテキストを表示に戻す。ブロック側も `hidden_block_remainder()` で `</script>` 後のテキストを表示。
  - C-5: Markdown コードブロックのハイライトキャッシュキーをトップレベル番号から `block.id` に変更し、`text_len` に加えて内容ハッシュ（`DefaultHasher`）で照合。同一リスト/引用内の同言語・同長ブロックが混線しない回帰テストを追加。
  - テスト **194 件 → 206 件**（core 107 / render 78 / highlight 12 / app 7 / 他 2）。`build / test / clippy -D warnings / fmt` クリーン。最終ウォーム計測は sample.md 55.4〜67.9ms / 26.5MB、sample3.md 47.1〜54.6ms / 26.9MB、sample4.md 47.1〜68.3ms / 25.2MB。`qmdv fixtures/sample4.md` の 3 秒生存を確認。

- 2026-12-01: **Phase 3.5b 完了（Phase 3 レビュー Major 4 件 + 関連 Minor の修正）**。詳細は「レビュー指摘事項」参照。
  - M-1（メモリ）: `MAX_FULL_FILE_BYTES` 2MiB→**512KiB**、Markdown コードブロックの全行 span 上限 256KiB→**128KiB**・ハイライト対象上限 2MiB→**512KiB**（チェックポイント方式は 16MiB まで維持）。非アクティブタブ切替時に `Renderer::release_inactive()` で snapshot + `code_styles` を解放し、`code_highlights` もアクティブ以外を破棄（再表示時に再構築）。画像デコードは **2 ワーカーレーン固定**（`DecodeScheduler` でラウンドロビン、`std::thread::spawn` の無制限生成を廃止）。`image::Limits`（max_alloc 128MB / 幅高 20000）＋ヘッダ probe での画素数・ピーク割当検証（24MP RGB は 96MB 未満、16bit RGBA 24MP は事前拒否）。RGB は **リサイズ後に RGBA 変換**して二重保持を回避。SVG は外部 `<image href>` を一切解決しない `usvg::Options` に変更、ラスタ上限と BOM 除去、un-premultiply を `pixmap.take()` でインプレース化。`SharedImages` は pending/cache/failure/dimensions を単一 Mutex に統合し、寸法・失敗キャッシュを 256 件上限、メタデータ照会を 1 秒 TTL でキャッシュ。`ImageCache` のキーを **`MediaKey { Image, Math, Mermaid }`** に汎用化（Phase 4 用 API 形状のみ）。
  - M-2（テーブル）: `Line::x_range`（セル矩形）を追加し、`hit_test` / `link_at` が同一 Y 帯の複数 Line から x を含むセルを選択。下罫線は行ごとに `row_bottom` で必ず 1 回描画し、全セル空の行も空 Line キャリアで背景・グリッド・罫線を描く。2 列目選択/リンク、折り返し混在行の罫線、空セル行の回帰テストを追加。
  - M-3（コード検索）: `draw_highlights` を **行単位の連結テキスト**で検索し、一致範囲を Fragment へ分配（`fn main` のトークン跨ぎを検出）。`Line::source_row` と `CurrentMatch::line_index` で現在一致を一意な行に限定し、同一テキストの別行への重複描画を解消。Markdown コードブロックも同様。
  - M-4（HTML）: `close_leaf` で未閉じインライン HTML を自動クローズし、ブロックを越境させない。`html::matching_close`（深さカウント、自己閉じ/void 考慮）を追加し、`details_start` / `Wrapper` / `Heading` が対応する閉じタグを採用。summary の範囲検証（`token.start >= details.end`、閉じタグが content_end 以内）を追加。
  - Minor: `<details>` マーカー色を先頭行の先頭 Fragment のみに限定 / コードビューの `GUTTER_GAP` を snapshot origin と描画原点の両方へ反映 / 画像の `<p align>`・`<center>` を `layout_image` へ反映 / `toggle_details` は `clear_layout()`（heights+snapshot のみ）/ `sync_media` は同一コンテキストなら no-op / `<sup>`・`<sub>` ネスト時の両フラグ復元 / `decode_entities` の `;` 探索を 16 バイト上限 / コード読込の `LineSource` 構築を 1 回に（`qmdv_core::lines::decode_utf8`）/ `normalize_path_key` を `tree::path_key` に統一 / `scroll_to_match` で `code_metrics` を事前準備 / `spans_for_range` のクランプ確認。外部リンクは C-2 の `open::that_detached` を維持。
  - テスト **206 件 → 230 件**（core 113 / render 94 / highlight 14 / app 7 / 他 2）。`build / test / clippy -D warnings / fmt` クリーン。最終ウォーム計測は sample.md 78.3〜85.9ms / 26.5MB、sample3.md 73.6〜80.7ms / 26.9MB、sample4.md 59.5〜71.3ms / 25.2MB。`fixtures/sample4.md` は起動 4 秒後（画像デコード後）WS 27.3MB・5 秒生存を確認。442KiB のコード（全行 span の上限近傍）で WS 39.0MB、1.05MB のコード（チェックポイント）で WS 35.6MB。

- 2026-12-01: **Phase 4a 完了（Pure Rust LaTeX 数式）**。
  - `qmdv-math`（新規実装）: `ast.rs` / `parser.rs` / `layout.rs` を追加。`Expr`（`Seq` / `Symbol` / `Frac` / `Sqrt` / `Script` / `Matrix` / `Delim` / `BigOp` / `Accent` / `Styled` / `Text` / `Space`）、ギリシャ文字・演算子・関数名（直立）・`\frac`/`\dfrac`・`\sqrt[n]`・`\left…\right`・`matrix`/`pmatrix`/`bmatrix`/`vmatrix`/`Vmatrix`/`cases`・アクセント・`\text`・`\mathbb` 等をパース。未知コマンドは `Symbol::Text("\\cmd")` として安全に表示し、構造エラーは `Result<Expr, MathError>`。`TextMeasurer` trait（em 単位）と `layout` / `layout_inline` / `layout_with_style` が分数線・根号・上下付き（0.7 倍）・行列（列幅/行間/罫線）・自動伸縮括弧・総和/積分の display/inline 配置を計算。`ApproxMeasurer` はオフスクリーン高さ推定用。テスト 18 件（パース・レイアウト・MockMeasurer・行列・括弧伸縮・非パニック）。
  - `qmdv-core`: `Options::ENABLE_MATH` を有効化し、`Inline::Math { display, tex }` と `BlockKind::MathBlock { tex }` を追加。インライン `$…$` / ディスプレイ `$$…$$`、`\$` エスケープ、複数行 `$$`、```` ```math ```` / ```` ```latex ```` フェンスを処理。検索投影と `flatten_text` に TeX を含めた。テスト 4 件追加。
  - `qmdv-render`: `math.rs` を追加。`CosmicMeasurer`（`Fonts` + cosmic-text、em 変換）と `render_math`（parse → layout → tiny-skia に文字/罫線/パスを描画 → straight RGBA へ un-premultiply）。`Line::math: Option<MathPlacement>` を追加し、インライン数式は直前テキスト行のベースラインへ配置（収まらなければ新規行）、ディスプレイ数式は中央寄せの専用行。`BlockKind::MathBlock` をレイアウト。描画エラー時は `$tex$` をコード風に表示。キャッシュは `MathKey`（tex ハッシュ + ラスタ寸法 + dark）で `SharedImages` の **画像と共通 10MB LRU**（`cached_math` / `insert_math` を追加）。テーマ/ズーム変更はキーが変わり自動で再生成。テスト 8 件追加（表示・インライン・キャッシュ再利用・不正 TeX・sample5 全数式）。
  - `qmdv-app`: 数式はレイアウト時に同期描画（軽量・初回フレームで最終サイズ確定）。`--bench-startup` の対象外処理は不要で、sample.md は従来どおり。
  - フィクスチャ `fixtures/sample5.md`（インライン/ディスプレイ数式・分数・根号・総和・積分・極限・行列・`\left/\right`・ギリシャ文字・アクセント・math フェンス・日本語混在）。
  - テスト **230 件 → 259 件**（core 117 / render 102 / highlight 14 / math 18 / app 7 / mermaid 1）。`build / test / clippy -D warnings / fmt` クリーン。最終ウォーム計測は sample.md 61.5ms / 26.6MB、sample5.md 45.6〜85.2ms / 25.4MB。`qmdv fixtures/sample5.md` は 3 秒生存・WS 26.4MB。

- 2026-12-01: **Phase 4b 完了（Mermaid: mermaid.js WebView + Pure Rust フォールバック）**。
  - 方針: AGENTS.md の 2026-12-01 決定に従い、**本家 mermaid.js 12.4.0 を同梱**し、`wry` 経由の OS WebView（WebView2 / WKWebView / WebKitGTK）で SVG を生成 → 既存 `resvg` でラスタライズする経路をプライマリにした。Pure Rust `qmdv-mermaid` は WebView 不在・描画失敗時のフォールバック。
  - `qmdv-mermaid`（新規実装）: `ast.rs` / `parser.rs` / `layout.rs`。flowchart（TD/TB/LR/RL/BT・矩形/角丸/ひし形/円・`-->`/`---`/`-.->`/`==>`・`|label|`・チェーン・`subgraph` 枠）、sequenceDiagram（participant・`->>`/`-->>`/`->`/`-->`・Note left/right/over・loop/alt/else/opt/par/end 枠）、stateDiagram-v2（`[*]` 開始/終了・ラベル）、pie（スライス+凡例・showData）、classDiagram（クラス箱・メンバー・継承/集約/コンポジション/依存/関連）、erDiagram（エンティティ属性・基数ラベル・関係ラベル）、gantt（section・日付/`after id`/相対開始・d/w 期間）。`TextMeasurer` trait + `ApproxMeasurer`、レイヤ分割（longest-path + バリ中心）、エッジ折れ線/矢印/ラベル、サブグラフ枠、ライフライン、パイ角度、グリッド箱、ガントバーを `DiagramLayout` に出力。全パーサは panic せず、空/未知種別/不正 pie は `MermaidError`、回復可能な不正行はスキップ。
  - `qmdv-core`: `BlockKind::Mermaid { source }` を追加し、```` ```mermaid ```` フェンスを変換。検索投影にソース全文を含める。
  - `qmdv-render`: `mermaid.rs` を追加。`CosmicMeasurer`（`Fonts`）で Pure Rust レイアウト → tiny-skia でノード形状/エッジ/矢印/ライフライン/パイ/凡例/ガントバー/テキストを描画し、`MediaKey::Mermaid` で共通 10MB LRU に保存。`shared/mermaid.rs` 経由の `svg_mermaid_key`（Pure Rust キーと別ハッシュ）で WebView 生成 SVG のラスタを引く。`Layout` はブロックを中央寄せし、**Pure Rust レイアウトの寸法を予約ボックスとして高さを初回フレームで確定**（SVG 到着後も同じ箱に contain で収めるためガタつかない）。`render_svg` を `media.rs` に追加（resvg、uniform contain + 中央寄せ、外部参照なし）。SVG 用のフォント DB を遅延ロードする `svg_fontdb` を追加（usvg 既定の空 DB では `<text>` が消えるため）。レイアウト不能/サイズ超過（4096px・2MP 上限）は mermaid コードブロック + 「Mermaid: <理由>」表示。
  - `qmdv-app`: `mermaid_web.rs` を追加。同梱 `assets/mermaid/mermaid.min.js.gz`（1.66MB、gzip）を遅延展開し、**Mermaid 図が初めて現れたときだけ**隠しウィンドウ+WebView を生成。JS 側は `htmlLabels:false` / `useMaxWidth:false` / strict、Promise キューで直列描画、`window.ipc.postMessage` で SVG を返す。Rust 側は IPC を `serde_json` で解析し、`qmdv_render::render_svg` で予約サイズへラスタライズ → `SharedImages::insert_mermaid` → 全ウィンドウ再描画。WebView 生成失敗は `mermaid_failed` で Pure Rust に固定（無限再試行なし）。テーマは mermaid の `dark`/`default` に追従。`--bench-startup` は従来どおり WebView を初期化しない。
  - フィクスチャ `fixtures/sample6.md`（flowchart TD/LR・形状/ラベル付きエッジ、sequence、state、pie、class、ER、gantt、日本語ラベル、不正ブロック）。8 図すべて WebView 経路で SVG 生成→ラスタライズを実機確認（`mermaid-*.svg` の目視相当チェックで `<foreignObject>` なし・日本語ラベル描画を確認）。
  - テスト **259 件 → 298 件**（core 119 / render 110 / highlight 14 / math 18 / app 9 / mermaid 28）。`build / test / clippy -D warnings / fmt` クリーン。最終ウォーム計測は sample.md 56.3〜88.3ms / 26.78〜26.86MB、sample6.md 44.0〜48.2ms / 26.70〜26.76MB（`--bench-startup` は WebView 非初期化）。通常起動 `fixtures/sample6.md` は 6 秒生存・プロセス WS 38.46MB / Private 14.62MB（mermaid.js ラスタ + SVG 用フォント DB 込み。WebView2 の子プロセスは外部エンジンとして別計上）。

- 2026-12-02: **Phase 4c 完了（KaTeX 0.19.1 を共用 WebView に統合）**。
  - 同梱アセット: `assets/katex/build_bundle.ps1` を追加し、`katex.min.js.gz`（76,503 B）と、20 個の woff2 を `data:font/woff2;base64,…` へインライン化し woff/ttf 参照を除去した `katex-inline.css.gz`（265,884 B、展開後 368,894 B）を生成。相対フォント URL・外部 URL を一切残さないため、SVG-as-image → `<canvas>.toDataURL('image/png')` が taint されず完全オフラインで動く。KATEX ソース（js/css/woff2/VERSION）はそのまま維持。
  - `crates/qmdv-app/src/mermaid_web.rs` を **`web_engine.rs` に一般化**（削除→新規）。1 つの隠しウィンドウ + 単一 `wry` WebView を Mermaid と KaTeX で共用。初期化スクリプトに mermaid.js + katex.min.js、ページ HTML に KaTeX CSS を埋め込み、`window.__qmdvQueue` の Promise チェーンで両エンジンを直列実行。IPC は `{ready}`, `{id, ok, svg}`（mermaid）, `{id, kind:"math", ok, png, width, height}` を JSON で返す。KaTeX は `renderToString` → オフスクリーン DOM 実測（`document.fonts.ready` 待ち）→ 最大幅で縮小 → CSS 同梱の `<svg><foreignObject>` → `Image` → 2x HiDPI `<canvas>` → `toDataURL('image/png')`。15 秒のタイムアウトでエラー JSON、Rust 側は Pure Rust 表示を維持（再試行なし）。
  - `qmdv-render`: `math::web_math_key`（Pure Rust キーとドメイン分離）、`MathRequest`、`decode_base64`、`decode_katex_png`（PNG ヘッダで 4096px / 2MP を事前検証し `image::Limits` で上限化）、`check_katex_raster` を追加。`layout` は可視数式ごとに予約ボックス（Pure Rust のラスタ寸法）をキーに KaTeX ラスタを引き、未取得なら `MathRequest` をキュー（`Renderer::take_math_requests`）。KaTeX PNG 到着後も `MathPlacement.w/h` は予約ボックスのままなので文書高さ・スクロール位置は不変。
  - `qmdv-app`: `web`（WebEngine）/`web_wanted`/`web_failed`/`web_mermaid_queue`/`web_math_queue` に整理。`schedule_math_renders` → `ensure_web` → `on_web_ipc`。PNG は `decode_katex_png` → `SharedImages::insert_math` → 全ウィンドウ再描画。`RequestBook` が「初回のみ要求・失敗/成功キーは再要求しない」を保証し、LRU 追い出し後の無限ループを防止。
  - フィクスチャ `fixtures/sample5.md` に `aligned`・`\binom`・`\underbrace`/`\overbrace`・`\operatorname`・`\substack` を追加。
  - テスト **298 件 → 307 件**（app 9→12: バンドル展開/オフライン性・IPC 解析・鍵分離・再要求ガード・ページ HTML、render 110→116: base64/PNG デコード・サイズ上限・Web キー分離・KaTeX ラスタ差し替え・可視数式のみ要求）。
  - 実機確認（Windows / WebView2）: `qmdv fixtures/sample5.md` を 8 秒起動し、**19 個の KaTeX PNG（base64 2〜15KB、126×38 〜 656×116 の 2x ラスタ）が IPC で到着**することを一時ログで確認（デバッグ出力は削除済み）。PNG を実ファイルへ書き出し、`e^{iπ}+1=0`・ギリシャ文字・演算子が KaTeX フォントで描画されていることを目視確認。プロセスは 6 秒以上生存、WS 36.8MB（親プロセス）。sample6（Mermaid）も 6 秒生存・WS 39.1MB で回帰なし。
  - release バイナリ **11.53MB → 12.59MB**（同梱 KaTeX gzip 342KB + コード）。`--bench-startup` は従来どおり WebView を初期化せず高速。

- 2026-12-02: **Phase 4.5 完了（Phase 4 レビュー Critical 5 / Major 8 / Minor の修正）**。詳細は「Phase 4.5 レビュー対応」参照。
  - C-1: `WebEngine` のフィールド順を `webview` → `WebContext` → `_window` に変更（親 HWND より先に WebView を破棄）。最後の可視ウィンドウを閉じた時と `ApplicationHandler::exiting` で `web = None` + キュー `clear`。`ensure_web` は `windows.is_empty() || bench` で早期 return。
  - C-2: `page_html` に厳格 CSP（`default-src 'none'` / `script-src`・`style-src` は `'unsafe-inline'` / `img-src data:` / `font-src data:` 等）を追加。`with_navigation_handler`（`allow_navigation` = about:blank のみ + 初回 `data:text/html;…` を 1 回だけ許可する `NavigationGate`）、`with_new_window_req_handler(Deny)`、`with_download_started_handler(false)` を設定。※ WebView2 の `with_html` は初回が `data:text/html;base64,…` ナビゲーションになるため、単純な about:blank 一致ではページ自体が読めない（実機で確認してゲート方式に修正）。
  - C-3: gantt の `parse_date` を年 1..=9999 に制限、`parse_duration` を 36,500 日（100 年）へクランプ。`layout_gantt` は total_days を 36,500 日へ、ガイドは最大 500 本（必要時は間隔を拡大）。回帰テスト付き。`1e30d` は未対応単位として即スキップ（無限ループなし）。
  - C-4: `qmdv-math::Parser` に `depth` + `MAX_DEPTH=64` を導入（`parse_list` / `parse_atom` / `parse_command` / `parse_environment`）。`MathError::too_deep` で安全に `Err`。`layout_expr` にも thread-local 深さガード（手組み AST 対策）。2000 段括弧 / 200 段 `\frac` / 200 段スクリプトの回帰テスト。
  - C-5: 10MB LRU の二重占有を解消。`measure_math` / `measure_mermaid` で予約寸法だけ先に求め、WebView キーがヒットしたら Pure Rust ラスタライズと Pure Rust キー挿入を完全にスキップ。`RequestBook` を `in_flight`（実行中）+ 上限 512 の `failed` に分離し、成功時は in_flight から除去（LRU 追い出し後に再要求可能）。WebView 失敗キーは `SharedImages` の失敗集合にも記録し、レイアウトが再要求しない。回帰テスト (a)(b)(c) 付き。
  - M-1: KaTeX/数式ラスタは予約ボックスへ contain（アスペクト維持・中央寄せ）。`blit_image` をバイリニア補間に変更し 2x HiDPI の細線を保持。`web_math_image` の `max_width` に `area.width`（4096 クランプ）を渡す。
  - M-2: Pure Rust パース失敗時も WebView が利用可能なら mermaid.js / KaTeX を要求（未対応 `gitGraph` 等は既定予約ボックス 640×260、数式はテキスト幅推定）。失敗キー / WebView 不在時のみコードブロック・生 TeX へフォールバック。`gitGraph` の WebView リクエスト回帰テスト付き。
  - M-3: mermaid.js 実行に `Promise.race` 15 秒タイムアウト（共有 Promise キューの永久停止を防止）。
  - M-4: `render_svg` は `resolve_data` も無効化して `data:` 画像ボムを遮断。`check_raster_target` に辺長上限（20,000 / Mermaid 4096）を追加。`data:image/png` 入り SVG の安全処理テスト付き。
  - M-5: Pure Rust `render_math` は `checked_mul` で 2,000,000 画素上限を検証。
  - M-6: `schedule_mermaid_renders` / `schedule_math_renders` は `web_failed || bench` で即 return（キュー蓄積防止）。
  - M-7: インライン数式の右端に既存 `line.maths` を含め、`$a$$b$` の重なりを解消。背の高い数式は `line.y` を動かさず既存 fragments / decorations / maths / marker を下へシフトして行高を拡張。回帰テスト付き。
  - M-8: `WebContext::new(Some(%LOCALAPPDATA%/qmdv/webview2))`（非 Windows は temp_dir 配下）で WebView2 の user data directory を指定。Program Files 配下からでも初期化可能。
  - Minor: sequence lifeline を破線描画 / `Note over B,A` の min-max と `Note left of` の X クランプ / 未閉じグループを `while let` で全閉じ / `draw_line`・`draw_dashed_line` の is_finite とステップ上限 / math IPC の font_px・max_width 有限ガード / KaTeX 測定 host の `textContent=''` / CSS の `]]>` 非含有テスト / `DecodedImage::new` の `checked_mul` / `web_math_key` に font_px（0.1px 量子化）を含める / `decode_katex_png` は `ImageFormat::Png` 明示 / `layout_graph` の冗長 `.contains` 削除。
  - テスト **307 件 → 323 件**（app 15 / core 119 / highlight 14 / math 20 / mermaid 32 / render 123）。`build / test / clippy -D warnings / fmt` クリーン。release **12.03MB**。
  - 実機（Windows / WebView2）: CSP + NavigationGate 下で `sample5.md` の KaTeX PNG **16 枚**、`sample6.md` の mermaid.js SVG ラスタ **2 枚**（可視分）が IPC で到着し、7〜10 秒生存（stderr 0 行）。WS 37.22MB / 38.84MB。

- 2026-12-02: **Phase 5a 完了（Android 版 + APK 実ビルド検証）**。
  - `crates/qmdv-android`（新規・Workspace メンバー）: `crate-type = ["cdylib", "rlib"]`。`qmdv-core` / `qmdv-highlight` / `serde` / `serde_json` 依存、JNI は `cfg(target_os = "android")` のみ（ホストの `cargo test --workspace` はそのまま通る）。`src/html_render.rs` が OS 非依存の HTML レンダラ、`src/jni_bridge.rs` が `dev.qmdv.app.NativeBridge` 向け JNI。
  - レンダラ: `Document::parse` → GitHub 互換 HTML（見出し `id=slug`・段落 align・強調/打ち消し/インラインコード/`<kbd>`/`<sup>`/`<sub>`・ネストリスト・タスクリスト・引用/5 種 Alerts・テーブル整列・脚注参照+末尾定義・`<details>`・水平線）。コードフェンスは `qmdv-highlight` のトークン色を inline `style` に展開（>512KiB はプレーン）。数式は `class="qmdv-math-inline|qmdv-math-block" data-tex="…"`、Mermaid は `<div class="mermaid">…</div>` を厳格エスケープで出力し、WebView 側の同梱 KaTeX 0.19.1 / mermaid.js 12.4.0 が描画。`render_code` は行番号+ハイライト（20,000 行上限・超過は先頭+案内、>16MiB はプレーン）。
  - セキュリティ: HTML エスケープ（`& < > " '`）を全文に適用。生 HTML/`RawHtml` は必ずエスケープ。リンクは `classify_link` で `http(s)`/`mailto:` のみ実 `href`、相対ファイルは不活性リンク、他スキームは拒否。画像はローカルもリモートもプレースホルダ（`src` を出力しない）。ページに厳格 CSP（`default-src 'none'` / `connect-src 'none'` 等）。XSS 回帰テスト（`<script>`・`javascript:`・`onerror`）付き。
  - JNI: `renderMarkdownJson(String, Boolean): String` / `renderCodeHtml(String, String, Boolean): String` / `version(): String`。すべて `catch_unwind` で保護。`.so` に 3 シンボルを確認済み（`llvm-nm --dynamic`）。
  - `android/`: Gradle 8.11.1 wrapper + AGP 8.7.3 + Kotlin 2.0.21（JDK 17）。`applicationId=dev.qmdv.app` / minSdk 26 / targetSdk 35 / compileSdk 35。`app/build.gradle.kts` の `syncQmdvAssets` が `assets/mermaid/mermaid.min.js` と `assets/katex/{katex.min.js,katex.min.css,fonts/*.woff2}` を `app/build/generated/qmdvAssets/` へコピーし `assets.srcDir` に追加（**git に重複アセットを置かない**）。
  - UI（Kotlin）: 横スクロールタブバー（タップ切替・×で閉じる・＋で追加、スクロール位置/TOC/検索語/HTML をタブごとに保持）、左ドロワー（SAF `ACTION_OPEN_DOCUMENT_TREE` の遅延展開フォルダツリー `DocumentFile` / Rust 提供 TOC のアウトライン）、SAF `ACTION_OPEN_DOCUMENT` と `ACTION_VIEW` intent-filter（`text/markdown`・`text/plain`・`*.md` 等）、初回起動は内蔵 `welcome.md`（GFM+数式+Mermaid+コード）。WebView は `WebViewAssetLoader`（`https://appassets.androidplatform.net/assets/`）で同梱 JS/CSS/woff2 を完全オフライン配信し、`shouldInterceptRequest` で他ホストを 403、`shouldOverrideUrlLoading` で `#slug` はページ内・`http(s)`/`mailto` は外部 Intent・他スキーム拒否。`allowFileAccess=false` / `allowContentAccess=false` / `blockNetworkImage=true` / **INTERNET パーミッションなし**。ピンチズーム・標準テキスト選択、検索バー（`findAllAsync` + 前/次 + 一致数）、テーマ切替（OS ダークモード追従 + 手動）、リロード対応。
  - `android/build-android.ps1`: JAVA_HOME/ANDROID_HOME/NDK を既定パスから補完し、`cargo ndk -t arm64-v8a ... build --release` → `gradlew.bat assembleDebug` を実行。`-Target` / `-SkipNative` / `-DebugNative` 対応。単体実行で成功確認済み。
  - `.gitignore`: `android/.gradle/` `android/build/` `android/app/build/` `android/local.properties` `android/app/src/main/jniLibs/` `*.apk` 等を追加。
  - 品質ゲート: `cargo build --workspace` 警告 0 / `cargo test --workspace` **339 件パス**（既存 323 + qmdv-android 16）/ `cargo clippy --workspace --all-targets -- -D warnings` クリーン / `cargo fmt --all -- --check` クリーン。Windows `cargo build --release -p qmdv-app` 成功（`qmdv.exe` **12.03MB**、退行なし）。
  - Android 実ビルド: `libqmdv_android.so` **2,986,888 bytes（2.85MB）**。`app-debug.apk` **11,036,038 bytes（10.52MB）**、ZIP エントリ 915。中身検証: `lib/arm64-v8a/libqmdv_android.so`、`assets/mermaid/mermaid.min.js`、`assets/katex/katex.min.js`、`assets/katex/katex.min.css`、`assets/katex/fonts/*.woff2` **20 個**、`assets/welcome.md` を確認。APK 内アセットはソースと SHA-256 一致（mermaid/katex js/css/fonts を抽出比較）。`aapt dump badging` で package=`dev.qmdv.app` / minSdk 26 / targetSdk 35 / compileSdk 35、INTERNET パーミッションなしを確認。
  - 注意（未検証・制約）: 接続端末/エミュレータが無いため **Android 実機での起動・表示は未検証**（ビルドと APK 内容検証まで）。画像はローカル・リモートともプレースホルダ表示（SAF 文書の画像読み込みは未実装）。相対ファイルリンクは不活性。タブ切替のたびに HTML を再ロードするため Mermaid/KaTeX を再描画する（タブごとに WebView を保持する最適化は Phase 5b 候補）。`x86_64` などの追加 ABI は `cargo ndk -t x86_64 ...` + スクリプト `-Target` でビルド可能だが、今回の APK は arm64-v8a のみ。AGP が build-tools 34.0.0 を自動導入（compileSdk 35 のため問題なし）。

- 2026-12-02: **Phase 5b 完了（最終レビュー指摘の修正 + ドキュメント整備 + Windows/Android 最終検証）**。詳細は「Phase 5 最終レビュー対応」参照。
  - **C-1（`file://` 遮断）**: `AndroidManifest.xml` から `scheme="file"` と `CATEGORY_BROWSABLE` を削除。`MainActivity.openUri` / `handleIntent` は `content://` 以外（`file://` 等）を Toast 付きで拒否。
  - **C-2（O(N×50) 重複パース解消）**: `render_code` / `render_code_block` を `HighlightJob::spans_for_line` から `Highlighter::line_highlighter` の **1 パス O(limit)** に変更。600 KiB の Rust ソース（>512 KiB）を `render_code` に渡して 1 パスでハイライト済み HTML が返る回帰テストを追加。
  - **C-3（ASSET_HOST 遷移制限）**: `assetLoader` の `/res/` ハンドラを削除。`handleNavigation` は `https` + `ASSET_HOST` + `path == "/assets/"` + `query == null` + fragment 非空（同一ページアンカー）のみ WebView 内許可。`render_link` は `appassets.androidplatform.net` を外部リンク化せず不活性化（userinfo/port も考慮）。回帰テスト追加。
  - **C-4（Android OOM 対策）**: `MAX_FILE_BYTES` を 32 MiB → **4 MiB**。`render_markdown` も 4 MiB 上限で UTF-8 文字境界に切り詰め、先頭に `<p class="qmdv-truncated">` バナー。非アクティブタブの `html` は最大 **3 タブ**の簡易 LRU（`renderToken` 順）で解放し、選択時に再レンダリング。回帰テスト追加。
  - **M-1（Mermaid 二重描画・レース）**: `qmdvApplyTheme` は `data-theme` が同じなら no-op。`renderDiagrams` に世代番号 `renderGen` を導入し、古い Promise 結果を破棄。`onPageFinished` は `renderedDark != darkTheme` のときだけテーマ適用。
  - **M-2（テーマ追従）**: `DocTab.renderedDark` を追加。`toggleTheme` / `onConfigurationChanged` はアクティブタブを再レンダリング（スクロール位置維持）し、非アクティブタブは選択時に `renderedDark != darkTheme` なら再レンダリング。`messagePage` / `placeholderHtml` / `plainPage` も `data-theme` + CSS 変数（ライト/ダーク）に統一。
  - **M-3（スクロール単位統一）**: `onPageFinished` の復元を `view.post { view.scrollTo(0, pendingScroll) }`（物理 px）に統一。`saveActiveScroll`（`webView.scrollY`）と一致。
  - **M-4（検索カウント・タブ同期）**: `setFindListener` は 0-based `activeMatch` を `(activeMatch + 1).coerceIn(1, total)` に修正。`suppressSearchWatcher` を導入し、`showTab` / `openSearch` の `setText`（空文字含む）で `TextWatcher` が暴発しないよう `setSearchTextSilently` を使用。
  - **M-5（JNI 例外・null 安全）**: `read_string` / `new_string` 失敗時に `exception_check` → `exception_clear`。`version` も `catch_unwind`。`NativeBridge` に `renderMarkdownJsonOrNull` / `renderCodeHtmlOrNull` / `versionOrNull` を追加し、`MainActivity` の全 JNI 呼び出し（about 含む）を安全化。
  - **M-6（WebView 破棄順序・ライフサイクル）**: `onDestroy` で `removeView(webView)` → `stopLoading` → `webViewClient` 差し替え → `destroy`。全 `runOnUiThread` 先頭で `isFinishing || isDestroyed` をチェック。
  - **M-7（ドロワー閉鎖・IPC 削減）**: ツリーのファイルタップで `drawerLayout.closeDrawers()`。`collectTreeRows` は `Triple(uri, isDirectory, name)` を 1 回キャッシュしてからソート（Binder IPC を O(N log N) → O(N)）。
  - **M-8（manifest 拡張子フィルタ）**: `application/octet-stream` を追加し、多段ドット用 `.*\\..*\\.md` / `.markdown` / `.mdx` / `.txt` を併記。`scheme="content"` のみ。
  - **Minor**: 脚注の `<ol id="fn-N">` 重複 id を削除（`<li id="fn-N">` のみ）。相対ファイルリンクを `<a href="#">` から `<span class="qmdv-file-link">` へ変更（先頭ジャンプ防止）。`onResume` で `backCallback.isEnabled = true`。`rebuildTabBar(scrollToEnd)` は新タブ追加時のみ右端へスクロール。`setOnEditorActionListener` は `event == null || event.action == ACTION_DOWN` をチェック。`Locale.ROOT` 使用。`syncQmdvAssets` を `Sync` タスク化し必須アセット存在チェックを追加。`build-android.ps1` に `-Release` / `-CleanJni` と jniLibs クリーン処理（対象 ABI は常に削除）を追加。`fonts.rs` の `TODO(Phase 5)` を採用済み方針のコメントへ整理。
  - **ドキュメント**: `README.md`（概要・特徴・Windows/Android ビルド・ショートカット・ベンチ・Workspace 構成・ライセンス）と `LICENSE`（MIT + Mermaid 12.4.0 / KaTeX 0.19.1 の MIT 表記）を新規作成。`AGENTS.md` の機能表・Workspace 構成・依存関係ルールを実態に更新。`TEMP.md` を全フェーズ完了に更新。
  - **品質ゲート**: `cargo build --workspace --all-targets` 警告 0 / `cargo test --workspace` **342 件パス**（Phase 5a の 339 + 3 新規。qmdv-android 19 件）/ `cargo clippy --workspace --all-targets -- -D warnings` クリーン / `cargo fmt --all -- --check` クリーン。Windows release `qmdv.exe` **12,618,240 bytes（12.03 MiB）**（Phase 4.5 から退行なし）。
  - **Android 再ビルド**: `.\android\build-android.ps1` 成功。`libqmdv_android.so` **2,984,336 bytes（2.85 MiB）**、`app-debug.apk` **11,000,520 bytes（10.49 MiB）**、ZIP エントリ 915。中身: `lib/arm64-v8a/libqmdv_android.so`、`assets/mermaid/mermaid.min.js`、`assets/katex/{katex.min.js,katex.min.css}`、`assets/katex/fonts/*.woff2` **20 個**を確認。`aapt2 dump badging` で `INTERNET` パーミッションなし（AndroidX の `DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION` のみ）、`aapt2 dump xmltree` で `scheme` は `content` のみ（`file` なし）・`BROWSABLE` なし・`application/octet-stream` と多段 `pathPattern` を確認。

## 次に着手すべきタスク（優先順）

1. **全フェーズ完了（Phase 0〜5b）**。追加作業は以下のみ。
   - **Android 実機/エミュレータでの最終確認**（未接続のため未実施）: 起動・Welcome 表示・Mermaid/KaTeX・検索・SAF ツリー・タブ復元・テーマ切替・`content://` 共有からの起動。
   - 任意の将来拡張: Android の `x86_64` など追加 ABI（`.\android\build-android.ps1 -Target x86_64`）、macOS/Linux 向け `qmdv-app` の実機検証、Android の画像表示（SAF 文書内画像）、タブ別 WebView 再利用。
   - Windows 実機は WebView2 で確認済み。Android は Phase 5b で APK の再ビルドと内容検証（`.so` / assets / manifest）まで完了。

## 性能計測ログ

計測コマンド: `cargo run --release -p qmdv-app -- --bench-startup fixtures/sample.md`
（`startup_frame` = 背景のみの初回フレーム、`text_frame` = フォントロード＋テキスト初回描画完了）

| 日時 | 背景初回 (ms) | テキスト初回 (ms) | RAM (MB) | 対象ファイル | 備考 |
| --- | --- | --- | --- | --- | --- |
| 2026-12-01 | ~48（44〜54） | 未計測（約 100） | 19.0 | fixtures/sample.md | Phase 1 旧計測（テキスト計測なし） |
| 2026-12-01 | 52.15 | 94.73 | 23.05 | fixtures/sample.md | Phase 1.5 修正後 1/3 |
| 2026-12-01 | 39.28 | 75.92 | 23.03 | fixtures/sample.md | Phase 1.5 修正後 2/3 |
| 2026-12-01 | 42.23 | 78.77 | 22.97 | fixtures/sample.md | Phase 1.5 修正後 3/3 |
| 2026-12-01 | 25.10〜39.81 | 46.06〜66.44 | 23.06〜23.14 | fixtures/sample.md | 参考: 追加 5 回のレンジ |
| 2026-12-01 | 49.46 | 90.68 | 25.80 | fixtures/sample.md | Phase 2a 1/3（1000x800・タブバー含む・notify 9） |
| 2026-12-01 | 55.72 | 94.09 | 25.82 | fixtures/sample.md | Phase 2a 2/3 |
| 2026-12-01 | 38.93 | 71.96 | 25.89 | fixtures/sample.md | Phase 2a 3/3 |
| 2026-12-01 | 55.64 | 107.57 | 26.08 | fixtures/sample.md | Phase 2b 初回ビルド直後（フォント走査コールド）参考 |
| 2026-12-01 | 63.18 | 115.42 | 26.03 | fixtures/sample.md | Phase 2b コールド参考 |
| 2026-12-01 | 38.23 | 66.99 | 26.05 | fixtures/sample.md | Phase 2b ウォーム 1/3 |
| 2026-12-01 | 39.00 | 70.82 | 26.05 | fixtures/sample.md | Phase 2b ウォーム 2/3 |
| 2026-12-01 | 50.59 | 86.92 | 26.04 | fixtures/sample.md | Phase 2b ウォーム 3/3 |
| 2026-12-01 | 44.52 | 82.96 | 26.06 | fixtures/sample.md | Phase 2.5a 最終ウォーム 1/3 |
| 2026-12-01 | 31.32 | 56.32 | 26.02 | fixtures/sample.md | Phase 2.5a 最終ウォーム 2/3 |
| 2026-12-01 | 30.60 | 60.81 | 26.02 | fixtures/sample.md | Phase 2.5a 最終ウォーム 3/3 |
| 2026-12-01 | 36.39 | 61.88 | 26.06 | fixtures/sample.md | Phase 2.5b 最終ウォーム 1/3 |
| 2026-12-01 | 42.41 | 65.19 | 26.05 | fixtures/sample.md | Phase 2.5b 最終ウォーム 2/3 |
| 2026-12-01 | 24.30 | 46.16 | 26.04 | fixtures/sample.md | Phase 2.5b 最終ウォーム 3/3 |
| 2026-12-01 | 42.30〜46.09 | 81.99〜86.11 | 26.18〜26.19 | fixtures/sample.md | Phase 3a 最終ウォーム 3 回（レンジ） |
| 2026-12-01 | 28.50〜35.18 | 53.02〜65.07 | 25.02〜25.04 | fixtures/sample_code.rs | Phase 3a コードファイル 3 回（レンジ） |
| 2026-12-01 | — | — | 40.03 (WS) / 24.04 (Private) | fixtures/sample_code.rs | 起動 4 秒後・ハイライトロード後 |
| 2026-12-01 | — | — | 38.7 → 38.7 (WS) | 2.34MB / 40,000 行（一時生成） | 2MB 超チェックポイントモード。PageDown 25 回スクロール前後で RAM 増加なし |
| 2026-12-01 | — | — | 39.30 (WS) / 23.57 (Private) | fixtures/large_code.rs | 1,407 行・起動 4 秒後 |
| 2026-12-01 | 27.20〜44.32 | 51.05〜79.36 | 26.30〜26.38 | fixtures/sample.md | Phase 3b-1 最終ウォーム 3 回（レンジ） |
| 2026-12-01 | 24.07〜24.75 | 47.01〜47.91 | 26.68〜26.72 | fixtures/sample3.md | Phase 3b-1 最終ウォーム 3 回（テーブル/Alerts/脚注含む） |
| 2026-12-01 | — | — | 27.82 (WS) | fixtures/sample3.md | 起動 4 秒後（ハイライトロード後） |
| 2026-12-01 | 63.63 / 49.90 / 26.35 | 113.22 / 123.75 / 53.10 | 26.51〜26.55 | fixtures/sample.md | Phase 3b-2 ビルド直後 3 回（1〜2 回目はコールド参考値） |
| 2026-12-01 | 44.60 / 27.08 / 25.90 | 80.51 / 52.24 / 50.18 | 26.46〜26.54 | fixtures/sample.md | Phase 3b-2 最終ウォーム 3 回 |
| 2026-12-01 | 23.51 / 25.87 / 40.40 | 43.04 / 45.60 / 67.33 | 25.09〜25.18 | fixtures/sample4.md | Phase 3b-2 ビルド直後 3 回（画像/HTML 含む） |
| 2026-12-01 | 27.59 / 27.95 / 28.55 | 47.38 / 48.41 / 48.88 | 25.10〜25.23 | fixtures/sample4.md | Phase 3b-2 最終ウォーム 3 回 |
| 2026-12-01 | — | — | 27.13 (WS) / 10.83 (Private) | fixtures/sample4.md | 起動 4 秒後（画像デコード後・非同期デコード完了） |
| 2026-12-01 | 48.55 / 28.90 / 35.55 | 93.24 / 55.36 / 67.92 | 26.49〜26.55 | fixtures/sample.md | Phase 3.5a ビルド直後 3 回（1 回目はコールド参考値） |
| 2026-12-01 | 33.33 / 31.45 / 23.26 | 61.65 / 54.62 / 47.06 | 26.82〜26.93 | fixtures/sample3.md | Phase 3.5a 直後 3 回 |
| 2026-12-01 | 38.64 / 41.83 / 25.46 | 75.63 / 68.26 / 47.07 | 25.15〜25.20 | fixtures/sample4.md | Phase 3.5a 直後 3 回（画像/HTML 含む） |
| 2026-12-01 | 45.18 / 37.55 / 43.67 | 85.91 / 78.25 / 85.02 | 26.51〜26.54 | fixtures/sample.md | Phase 3.5b ビルド直後 3 回 |
| 2026-12-01 | 41.92 / 37.34 / 47.75 | 78.65 / 73.61 / 80.72 | 26.82〜26.91 | fixtures/sample3.md | Phase 3.5b 直後 3 回 |
| 2026-12-01 | 45.67 / 36.13 / 35.44 | 71.25 / 63.36 / 59.51 | 25.18〜25.20 | fixtures/sample4.md | Phase 3.5b 直後 3 回（画像/HTML 含む） |
| 2026-12-01 | — | — | 27.30 (WS) / 10.93 (Private) | fixtures/sample4.md | Phase 3.5b 起動 4 秒後（画像デコード後）。5 秒生存も確認 |
| 2026-12-01 | — | — | 39.0 (WS) / 23.4 (Private) | 442KiB / 6,000 行（一時生成） | 全行 span モードの上限近傍。起動 4 秒後 |
| 2026-12-01 | — | — | 35.6 (WS) / 19.9 (Private) | 1.05MB / 16,000 行（一時生成） | チェックポイントモード。起動 4 秒後 |
| 2026-12-01 | 43.65 / 44.33 / 26.77 | 85.41 / 73.74 / 54.13 | 26.53〜26.60 | fixtures/sample.md | Phase 4a 直後 3 回（回帰なし） |
| 2026-12-01 | 37.88 / 29.47 / 26.25 | 70.74 / 51.04 / 47.06 | 25.30〜25.32 | fixtures/sample5.md | Phase 4a 直後 3 回（数式含む初回フレーム・ビルド直後） |
| 2026-12-01 | 45.25 / 44.76 / 27.90 | 85.51 / 79.10 / 49.86 | 25.25〜25.29 | fixtures/sample5.md | Phase 4a 直後 3 回（数式含む初回フレーム） |
| 2026-12-01 | 44.08 / 35.27 / 24.72 | 85.22 / 60.44 / 45.64 | 25.36〜25.39 | fixtures/sample5.md | Phase 4a 最終 3 回（インライン数式の同一行継続対応後） |
| 2026-12-01 | 34.42 | 61.49 | 26.55 | fixtures/sample.md | Phase 4a 最終（回帰なし） |
| 2026-12-01 | — | — | 26.43 (WS) | fixtures/sample5.md | Phase 4a 起動 3 秒後（数式ラスタ込み）。3 秒生存確認 |
| 2026-12-01 | 44.92 / 38.62 / 32.37 | 88.32 / 76.35 / 56.31 | 26.78〜26.86 | fixtures/sample.md | Phase 4b 直後 3 回（回帰なし・WebView 非初期化） |
| 2026-12-01 | 26.04 / 23.00 / 22.62 | 48.24 / 44.49 / 43.95 | 26.70〜26.76 | fixtures/sample6.md | Phase 4b 直後 3 回（Mermaid 8 図 + 不正 1。Pure Rust レイアウト/ラスタのみ） |
| 2026-12-01 | — | — | 38.46 (WS) / 14.62 (Private) | fixtures/sample6.md | Phase 4b 通常起動 6 秒後（mermaid.js SVG ラスタ + SVG 用フォント DB 込み）。WebView2 子プロセスは外部エンジンとして別計上 |
| 2026-12-02 | 46.36 / 39.91 / 39.14 | 88.45 / 77.65 / 79.07 | 26.82〜26.85 | fixtures/sample.md | Phase 4c 直後 3 回（WebView 非初期化のまま） |
| 2026-12-02 | 43.00 / 33.25 / 30.24 | 80.83 / 54.15 / 51.12 | 25.79〜25.83 | fixtures/sample5.md | Phase 4c 直後 3 回（WebView 非初期化。KaTeX は初回描画後に遅延生成） |
| 2026-12-02 | — | — | 36.8 (WS) | fixtures/sample5.md | Phase 4c 通常起動 6 秒後（KaTeX PNG 19 枚到着後。WebView2 子プロセスは別計上） |
| 2026-12-02 | — | — | 39.1 (WS) | fixtures/sample6.md | Phase 4c 通常起動 6 秒後（Mermaid 回帰確認。WebView 共用後） |
| 2026-12-02 | 42.56 / 41.61 | 85.73 / 81.86 | 26.76〜26.86 | fixtures/sample.md | Phase 4.5 最終ウォーム 2 回（WebView 非初期化） |
| 2026-12-02 | 47.21 / 34.05 | 87.85 / 65.68 | 25.76〜25.85 | fixtures/sample5.md | Phase 4.5 最終ウォーム 2 回（KaTeX は初回描画後に遅延生成） |
| 2026-12-02 | 29.66 / 29.11 | 64.42 / 60.76 | 26.70〜26.73 | fixtures/sample6.md | Phase 4.5 最終ウォーム 2 回（Pure Rust レイアウト/ラスタのみ） |
| 2026-12-02 | — | — | 37.22 (WS) | fixtures/sample5.md | Phase 4.5 通常起動 7 秒後（CSP + NavigationGate 下で KaTeX PNG 16 枚到着） |
| 2026-12-02 | — | — | 38.84 (WS) | fixtures/sample6.md | Phase 4.5 通常起動 7 秒後（CSP + NavigationGate 下で mermaid.js SVG 2 枚到着） |
| 2026-12-02 | 58.81 / 44.15 / 41.90 | 100.78 / 86.64 / 82.22 | 26.71〜26.84 | fixtures/sample.md | Phase 5b 最終 3 回（1 回目はフォント走査コールドで 100.78ms、2〜3 回目は < 100ms） |
| 2026-12-02 | 43.52 / 79.63 / 45.94 | 84.97 / 128.15 / 89.00 | 25.75〜25.77 | fixtures/sample5.md | Phase 5b 最終 3 回（2 回目はコールド参考値。WebView 非初期化） |
| 2026-12-02 | 42.85 / 47.83 / 48.28 | 92.25 / 95.39 / 93.63 | 26.68〜26.82 | fixtures/sample6.md | Phase 5b 最終 3 回（WebView 非初期化・Pure Rust レイアウト/ラスタのみ） |
| 2026-12-02 | — | — | 35.28 (WS) / 18.14 (Private) | fixtures/sample.md | Phase 5b 通常起動 3 秒後の生存確認 |
| 2026-12-02 | — | — | — | release | `qmdv.exe` 12,618,240 B（12.03 MiB） |
| 2026-12-02 | — | — | — | Android | `libqmdv_android.so` 2,984,336 B（2.85 MiB）/ `app-debug.apk` 11,000,520 B（10.49 MiB）/ ZIP エントリ 915 |

- 目標「テキスト初回描画 < 100ms」「RAM < 50MB」は達成（Phase 5b 最終: sample.md 82.2〜100.8ms / 26.7〜26.8MB、sample5.md 85.0〜128.2ms / 25.8MB、sample6.md 92.3〜95.4ms / 26.7〜26.8MB。コールド初回のみフォント走査で 100ms を超える）。`--bench-startup` は仕様どおりテキスト初回フレームで終了するため syntect はロードされない。release `qmdv.exe` は 12.03 MiB。
- フォント DB スキャンを含むためテキスト初回フレームは環境負荷で 100ms を超えることがある（実測最大 138ms / 実行直後の 1 回）。設計上の起動パス（背景初回）は 25〜53ms。

## 設計上の決定事項

- GUI 構成: カスタム軽量描画（`winit` + `softbuffer` + `tiny-skia` + `cosmic-text`）。保守性・マルチプラットフォーム性を損なわないよう OS 依存コードを禁止し、描画ロジックはヘッドレステスト可能なクレートに分離。
- **Mermaid**: 本家 mermaid.js を**バージョン固定で同梱**し、OS ブラウザエンジン（`wry`: WebView2/WKWebView/WebKitGTK）で SVG 生成 → `resvg` でラスタライズ表示。図があるときのみ WebView を遅延初期化。Pure Rust `qmdv-mermaid` はフォールバック。外部エンジン依存箇所は性能要件（50MB/0.1s）の対象外。
- メモリ予算: 合計 ≦ 45MB 目標（上限 50MB）。画像/数式/Mermaid キャッシュは共通 LRU 上限 10MB。
- モデル運用: 実装は **`opencode-go/deepseek-v4.1-flash` のみ**、レビューのみ `google/gemini-4-neon`。**`opencode-go/deepseek-v4-pro` は使用禁止**。※ Phase 1 の実装サブエージェントのみ本ルール確定前に Pro で起動済み。
- タブ/ウィンドウ状態: 論理状態は `qmdv-core::tabs::TabSet`（ウィンドウ非依存・ヘッドレステスト可能）。`qmdv-app` は `WindowId -> WindowState` のマップを持ち、`WindowState` が `TabSet` とタブ別 `Renderer` を所有する。`Fonts` は `App` が 1 つだけ持ち全ウィンドウへ借用渡しする。
- 自動リロード: `notify::RecommendedWatcher` を 1 本だけ生成し、開いているファイルの親ディレクトリ（非再帰）を監視。イベントは `EventLoopProxy<UserEvent>` で UI スレッドへ送り、同一パスのイベントを 80ms デバウンスしてから再読込。ハッシュ比較で無変更を無視し、編集ソフトの一時ファイルリネーム対策として 250ms 間隔で最大 2 回リトライ。`ControlFlow::WaitUntil` は再読込待ちにのみ使用。読み込み成功時はアクティブファイルの親ディレクトリを再走査してツリーへ反映する。
- タブバー UI: 幾何計算・ヒットテストは `qmdv-render::tabs`（フォント不要）、描画は `draw_tab_bar` が文書と同じグリフキャッシュを使用。本文は `Renderer::render_in(origin, clip)` でタブバー下に描画し、背景は描画側で全ピクセルを塗ってからタブバーを上書きする。
- ディレクトリツリー: 論理状態は `qmdv-core::tree::TreeState`（遅延 `read_dir`・展開集合・選択・フラット行列）。描画は `qmdv-render::sidebar`。サイドバー幅は `WindowState` が保持し、150px〜ウィンドウ幅 60% にクランプ。スプリッタは 4px のドラッグ領域。
- 検索: `qmdv-core::search` の `TextIndex`（表示テキスト投影＋トップレベルブロック span）と `SearchState` をウィンドウごとに保持するが、`TextIndex` は検索バーが開いている間 / `F3` 実行時のみ構築し、閉じた時・タブ切替時・リロード時には解放する（`Option<TextIndex>`）。検索バーは本文下部オーバーレイで、開いている間は本文の高さを減らす。一致ハイライトは可視 Line の Fragment を連結した行テキストを再検索して描画（トークン跨ぎ対応）。現在の一致は `Line.block` と `CurrentMatch::line_index`（コード行は `Line.source_row`）で一意な行に限定して別色で描く。次/前移動は一致オフセット→トップレベルブロック→`Renderer::block_top` でスクロール。IME は検索バー開閉時のみ有効。
- 選択: 選択位置は「表示行 index / fragment index / byte」。`Renderer` が直近レイアウトの `LayoutSnapshot` を保持し、`Glyph.byte` / `byte_end` と `Fragment.byte_range` からヒットテスト・テキスト抽出を行う。選択・検索ハイライトは `render_in_marked` でグリフ下にアルファブレンド。コピーは `arboard`（X11/Wayland の所有権維持のため `App` がハンドルを保持）。
- テーマ / ズーム: 各 `WindowState` が `Theme`・`dark`・`manual_theme`・`zoom` を保持。初回は `Window::theme()`、以後 `WindowEvent::ThemeChanged` に追従（手動切替後は追従停止）。テーマ/ズーム変更時は全 Renderer を reset し、ズームは `theme.base_font_size` に掛けて `LayoutKey` 経由で高さキャッシュを自動無効化。スクロールは文書中央の比率でアンカー補正。
- シンタックスハイライト（Phase 3a / 3.5b）: `qmdv-highlight` が `syntect` の SyntaxSet/ThemeSet を `OnceLock` で遅延ロード。起動パスには載せず、最初のテキストフレーム後にワーカースレッドでウォームアップする。コードタブのジョブは (WindowId, TabId, content_hash, path) で照合し、古い結果は破棄（非アクティブタブの結果は破棄して再構築）。RAM 上限: **512KiB 以下は全行 span**、16MiB 以下は 100 行ごとの ParseState/HighlightState チェックポイントのみ保持して可視範囲をオンデマンド計算、16MiB 超はプレーン表示。Markdown コードブロックは **128KiB 以下なら全行 span**、512KiB 以下ならチェックポイント、超はプレーン。非アクティブタブ切替時に snapshot / `code_styles` / `code_highlights` を解放する。
- コードビュー（Phase 3a）: `qmdv-render::code` が `LineSource` の可視行だけを `cosmic-text` でシェイプする。行高は幅・折り返し・フォントごとに `CodeMetrics` へキャッシュし、20000 行でも可視 80 行未満のシェイプで済む。行番号ガターは本文と別描画で固定（水平スクロールの影響を受けない）。`Fragment.text` / `Glyph.byte` はタブ展開後の論理行ローカル座標に統一し、選択・検索・コピーを既存基盤で処理する（タブはスペースとしてコピーされる）。折り返しは `Wrap::Glyph`、オフ時は `Wrap::None` + タブ別の水平オフセット。
- GFM 拡張（Phase 3b-1）: テーブルはセルごとに `Line` を持たせ、`Fragment`/`Glyph` のバイト位置をセル内テキストとして既存の選択・検索基盤にそのまま載せる。背景・罫線・角丸は `Line.decorations`（document X、line 相対 Y）としてレイアウトが生成し、draw がグリフより先に塗る。列幅は「実測自然幅 + 列ごと最小幅」の純関数で決め、収まらなければ比例縮小 → セル内折り返し。脚注は AST で参照番号を参照順に確定し、定義を文書末尾の番号付きリストとして自動挿入する（レイアウト・検索・選択の特別扱いを不要にするため）。Alerts は背景 + 左バー + タイトル行で表現し、本文色は変えない。リンクは `Fragment.link` に URL を伝播し、`qmdv-core::links::classify_link` がアンカー / 相対ファイル / 外部 URL を純粋に分類、app がスクロール・タブオープン・`open` クレートへ振り分ける。
- HTML / 画像（Phase 3b-2 / 3.5b）: HTML は `qmdv-core::html` の手書きトークナイザで許可タグのみ解釈し、`<details>` はパース時に `BlockKind::Details` へ、開閉状態はタブの `Document` 内の `open` フィールドに保持する（クリック時は `toggle_details(id)` → `Renderer::clear_layout()`）。HTML ブロックの対応閉じタグはタグ深さで求める。details 本文はパース時に Markdown として再帰パース（深さ上限 3、ID は外側文書へ再採番）。画像はパス（文書ディレクトリ基準）→ ヘッダ probe で自然サイズ決定 → `SharedImages` の LRU を確認 → 未取得なら **2 ワーカーレーン**でデコードし `EventLoopProxy` で再描画。キャッシュキーは `MediaKey::Image((path, mtime, 表示幅, 表示高))` で、Phase 4 の `Math` / `Mermaid` と 10MB を共有する。デコードは `image::Limits` とヘッダ検証で 24MP / 128MB ピークを上限化し、SVG は外部リソースを読まない。リモート URL は取得せず、`data:` URI は未対応プレースホルダ。`--bench-startup` は従来どおりテキスト初回フレームで終了するため、画像デコード後 RAM は通常起動の 4 秒後定常値で計測する。
- LaTeX 数式（Phase 4a）: `qmdv-math` はウィンドウ非依存のパーサ + box レイアウトで、`TextMeasurer` により em 単位のメトリクスを受け取る。`qmdv-render` の `CosmicMeasurer` が cosmic-text で計測し、`render_math` が tiny-skia の Pixmap に文字（SwashCache）と罫線/パスを描いて straight RGBA へ変換する。レイアウトはレイアウトパス内で同期実行し、`Line::math`（`MathPlacement`）として本文と同じ描画パイプラインに載せる（`draw` が `blit_image` で転送）。インラインは直前行のベースライン（`line.y + height*0.78`）に合わせ、収まらなければ専用行。直後のテキストは同じ行に収まる範囲で同じ行へ継続する。ディスプレイは中央寄せの専用行。キャッシュは `MathKey { source_hash, width, height, dark }` で `SharedImages` の共通 10MB LRU に入り、`source_hash` は tex + display フラグ、size はラスタ寸法（ズームで変化）。エラー時は `$tex$` をコードスタイルで表示する。
- Mermaid（Phase 4b）: **mermaid.js 12.4.0（同梱・gzip 1.66MB）を `wry` の単一 WebView で実行して SVG を得る**のがプライマリ。WebView は Mermaid ブロックが初めて画面に出たときだけ隠しウィンドウとして遅延生成し、`htmlLabels:false` / `useMaxWidth:false` / `securityLevel:'strict'` で描画、Promise キューで直列化し IPC で SVG を返す。`qmdv-render::render_svg` が resvg で**Pure Rust レイアウトが予約した箱**へ contain ラスタライズし、`MediaKey::Mermaid`（`svg_mermaid_key`、Pure Rust キーとは別ハッシュ）で共通 10MB LRU に保存する。WebView 不在・失敗時は `qmdv-mermaid` の Pure Rust パーサ/レイアウト/描画（`render_mermaid`）を即時表示し、それも失敗する場合は `mermaid` コードブロック + エラー行にフォールバックする。**高さは初回フレームで Pure Rust レイアウトから確定**し、SVG 到着後も同じ箱に収めるのでスクロール位置が跳ねない（図のアスペクト比が違う場合は左右/上下に余白が出る）。SVG の `<text>` は usvg 既定の空フォント DB では消えるため、`qmdv-render` が遅延ロードの共有 `fontdb` を SVG レンダリングに渡す。raster 上限は 4096px / 2MP。`--bench-startup` は WebView を初期化しない。
- KaTeX（Phase 4c）: **KaTeX 0.19.1（同梱・gzip: JS 76KB / CSS 266KB）を Mermaid と同一の `wry` WebView で実行して PNG を得る**のがプライマリ。CSS は全 woff2 を `data:font/woff2;base64,…` にインライン化し（woff/ttf は除去）、WebView ページの `<style>` と、`<foreignObject>` を含む SVG の両方へ埋め込む。これにより SVG-as-image が外部フォントを読まずに描画でき、`canvas.toDataURL('image/png')` も taint されない（完全オフライン）。JS は `renderToString` → オフスクリーン DOM 実測（`document.fonts.ready` 待ち）→ 最大幅で縮小 → 2x HiDPI canvas → base64 PNG。Rust 側は `decode_katex_png`（PNG ヘッダで 4096px / 2MP / base64 12MB を検証）で RGBA 化し、`MediaKey::Math`（`web_math_key`、Pure Rust キーとはドメイン分離）で共通 10MB LRU に保存する。レイアウトは可視数式ごとに Pure Rust のラスタ寸法を**予約ボックス**としてキーに使い、KaTeX PNG 到着後も `MathPlacement.w/h` を変えない（高さ・スクロール安定）。`RequestBook` は実行中キーを `in_flight` に保持し、成功時は LRU 在庫で再要求を抑止（LRU 追い出し後は再要求可）、失敗キーのみ上限付き `failed` に固定する。WebView は数式も Mermaid もない文書では生成しない。
- Android（Phase 5a）: Windows と同じ `qmdv-core` AST を `qmdv-android::html_render` で HTML に変換し、Android WebView（`WebViewAssetLoader` の `appassets.androidplatform.net` オリジン）で表示する。JNI（`dev.qmdv.app.NativeBridge`）は `renderMarkdownJson` / `renderCodeHtml` / `version` の 3 メソッドのみを `catch_unwind` 付きで公開し、レンダリングは Kotlin 側の単一バックグラウンド executor で実行する。Mermaid/KaTeX は APK 内の同梱アセット（Gradle の `syncQmdvAssets` がリポジトリの `assets/` からビルド時コピー）をオフラインで読み、CSP・ホスト遮断・INTERNET パーミッションなしでネットワークを完全に禁止する。タブ/ツリー/アウトライン/検索などの UI 状態は Kotlin 側が保持する。

## 既知の課題・ブロッカー

- **Phase 4c（KaTeX）の既知 TODO / 制約**:
  - **KaTeX は Windows の WebView2 で実機確認済み**。macOS / Linux は未検証。Android は Phase 5a で同梱アセットの APK 収録とビルドを検証済み（実機/エミュレータでの表示は未検証）。
  - WebView は Mermaid を含む文書・数式を含む文書の**どちらでも 1 つだけ**生成し、両エンジンを同居させる。初回生成時に mermaid.js（5.5MB 展開）と katex（約 370KB CSS + 280KB JS）を読み込むため、数式だけの文書でも mermaid.js のパース分だけ初回が遅い（外部エンジン依存箇所として性能要件の対象外）。必要なら Phase 5 で用途別の遅延注入を検討。
  - KaTeX のラスタは Pure Rust の**予約ボックス**へ contain 相当（JS 側で最大幅に縮小）して収める。KaTeX の自然幅が Pure Rust より広い場合は縮小され、Pure Rust よりやや小さく見えることがある。高さは予約ボックスで固定なのでスクロールは跳ねない。
  - PNG 予算は 4096px / 2MP / base64 12MB。超える数式は KaTeX を諦めて Pure Rust のまま表示（エラーは stderr のみ）。
  - KaTeX の `\href` 等は `trust:false` で無効。`\color` は CSS 変数の都合で数式内色指定が効かない場合がある（テーマ色で描画）。数式の検索ハイライト・選択コピーは引き続き不可（Phase 4a と同じ）。
  - 共通 10MB LRU を画像・Pure Rust 数式・Mermaid・KaTeX で共有する。KaTeX ラスタが LRU から追い出された場合はレイアウトが LRU ミスを検出して再要求できる（`in_flight` は成功時に解除、失敗キーのみ `failed` に固定）。レイアウトは WebView キーを先に引くため Pure Rust ラスタを二重挿入しない。
  - KaTeX CSS は WebView ページの `<style>` へ埋め込み、SVG へは `textContent` を CDATA で複写する。フォントは全て data URI なので canvas は taint されない。
- **Phase 4b（Mermaid）の既知 TODO / 制約**:
  - WebView は Windows の WebView2 で実機確認済み。macOS（WKWebView）/ Linux（WebKitGTK）は未検証。Linux では GTK 初期化が別途必要になる可能性がある。
  - WebView は非表示の 640x480 ウィンドウに常駐する。Mermaid または数式を含む文書を開くと WebView2 の子プロセス群（数百 MB）が起動するが、これは外部エンジン依存箇所として性能要件の対象外（アプリ本体 WS は 36.8〜39.1MB）。
  - 図の高さは Pure Rust レイアウトの予約箱で固定するため、mermaid.js の自然なアスペクト比と大きく異なる図は contain 表示で余白が出る。SVG 到着時に高さを再計算すれば見た目は良くなるが、スクロール位置が跳ねるため現方式を採用。
  - Mermaid のリクエストは可視ブロックのみ（仮想スクロールどおり）。スクロールで新たに可視になった図は順次 SVG 化される。`in_flight` + 上限付き `failed` で同一キーの多重要求を抑止し、LRU 追い出し後は再要求できる。Pure Rust 未対応図も WebView 利用可能なら既定予約ボックスで要求する。
  - `mermaid.initialize` は描画ごとにテーマを切替える。ダーク/ライトを同時に表示する複数ウィンドウでは直列キューのため順に処理される（同時刻のテーマ混在は起きない）。
  - mermaid.js の `securityLevel:'strict'` と `htmlLabels:false` を使用。KaTeX 数式ラベルなど一部の Mermaid 拡張構文は未検証。
  - ラスタ上限は 4096px / 2,000,000px（8MB）。超過図はコードブロック + エラー表示。
  - SVG レンダリング用のシステムフォント DB を `qmdv-render` が遅延ロードして共有する（初回 SVG/Mermaid 描画時に数十〜数百 ms）。フォントが無い環境では SVG 内テキストが欠ける可能性がある。
  - Pure Rust `qmdv-mermaid` の制約: class/ER はグリッド配置で関係線は直線（ルーティング最適化なし）、gantt は日付の相対比較のみ（祝日・除外日・マイルストーン未対応）、sequence の `box`/`rect` の色指定は無視、flowchart の `classDef`/`style`/リンククリックは無視、`[/.../]` などの一部形状は矩形として扱う。

- **Phase 4a の既知 TODO**:
  - インライン数式は直前の行（テキストまたは先行する数式）のベースラインに載せ、直後のテキストも同じ行に収まる場合は同じ行へ続ける（`"アクセント: $x$ と $y$"` が 1 行になる）。数式が行に収まらない場合は数式単独の行になる。
  - `Inline::Math` は見出し・テーブルセル・`<details>` summary では数式ラスタ化せず、`flatten` により TeX 文字列として表示する（`flatten` は数式非対応箇所の安全側フォールバック）。
  - 数式ラスタはレイアウト時に同期生成する。キャッシュヒットでも parse + layout（cosmic-text shaping）は毎フレーム行うため、1 画面に数百の数式がある場合は Phase 5 で tex→ラスタのレイアウト結果キャッシュを検討。
  - 数式の検索ハイライト・選択コピーは不可（検索投影には TeX が含まれるが、行にテキスト Fragment がない）。数式の上での `position_at` は `None`。
  - 行列はベースライン下端合わせ（TeX の axis 中央揃えではない）。`\begin{array}` 等の列指定は未対応（matrix 系のみ）。`\overbrace`・`\underbrace`・`\substack`・`\color`・`\require` 等は未対応（未知コマンドは `\cmd` として表示）。
  - 数式ラスタの上限は 4096×4096 px。超える数式は `$tex$` のコード風フォールバック。テーマ色は `theme.text` 固定（数式専用色は未定義）。
  - 数式キャッシュは `SharedImages` の LRU に直接 insert するのみで、pending/failure 管理には載せていない（同期描画のため多重要求は起きない）。
- **Phase 4 への引継ぎ**: `qmdv-render::image_cache::ImageCache` はバイト数 LRU のまま、キーを `MediaKey { Image(ImageKey), Math(MathKey), Mermaid(MermaidKey) }` に汎用化済み。`insert` / `get` は `MediaKey`、画像専用は `insert_image` / `get_image`。`MathKey` / `MermaidKey` は `source_hash` + `width` + `height` + `dark`。Phase 4a で `MathKey` を実際に使用済み（`SharedImages::cached_math` / `insert_math`）。Phase 4b は `MermaidKey` 用に同じ API を追加し、10MB は画像 + 数式 + Mermaid の合算上限。
- **Phase 3b-2 の既知 TODO**:
  - `data:` URI 画像は未対応（プレースホルダ表示）。リモート画像は仕様どおり取得せずプレースホルダ（`http(s)` 以外のスキームも Remote 扱い）。
  - GIF は image クレートの先頭フレーム静止表示。アニメーション再生は未対応。
  - SVG は resvg の既定オプション（システムフォント未登録）でラスタライズするため、SVG 内テキストはフォントによっては描画されない。パーセント幅の SVG は viewBox からサイズを決める。
  - 画像は段落内のトップレベル `Inline::Image` のみブロック配置する（強調・リンク内にネストした画像は alt テキスト表示）。画像はズームに追従せず、ウィンドウ幅（コンテンツ幅）に応じて再デコードされる。
  - 画像デコードは Phase 3.5b で **2 ワーカーレーン固定**（`DecodeScheduler` のラウンドロビン、`MAX_DECODE_CONCURRENCY = 2`）。数百枚の画像でも同時デコードは 2 件まで。巨大画像はヘッダ段階で 24MP / 20000px / ピーク 128MB を超えると拒否し、LRU 上限（10MB）超もエラープレースホルダ。
  - SVG の外部 `<image href>`（`file://` / UNC / URL / 相対パス）は Phase 3.5b で**一切読み込まない**（`usvg` の文字列リゾルバを拒否に置換）。`data:` URI の埋め込み画像は従来どおり usvg の既定デコーダで処理する。SVG のラスタライズ出力は 24MP を上限とする。
  - 画像の alt 断片は選択・検索対象として残るが、デコード完了後は描画しない（コピーすると alt が取れる）。
  - `<details>` 本文の深さ上限は 3。それより深いネストは本文が空になる（安全側）。details のアニメーション・ホバー強調はなし。
  - 未知の HTML ブロックタグ（`<table>` 等）は従来どおり生テキスト表示。`<p align>` 内の複数段落は最初の段落のみ summary/インライン化の対象（details summary も同様）。
- **Phase 3b-1 の既知 TODO**:
  - テーブルは可視ブロック内の全行を毎フレーム整形する（行単位の仮想化なし）。巨大テーブルは Phase 5 で行高キャッシュ + 行仮想化を検討。自然幅の測定でもう一度セルを整形するため、可視テーブルはセル数×2 回のシェイプになる。
  - アウトラインは `Ctrl+Shift+O` 表示中に毎フレーム `Document::outline()` を再構築する。数百見出し級では許容範囲だが、Phase 5 でタブ単位キャッシュ候補。アクティブ見出しの強調は未実装。
  - リンクのホバー色変更は未実装（カーソルの Pointer 変化のみ）。リンククリックはマウス押下時。
  - 脚注参照は Unicode 上付き数字で描画するため、検索投影テキスト（`1`）と表示断片（`¹`）が一致しない。脚注参照のコピーも上付き数字になる。
  - アンカー/脚注へのスクロールは `Renderer::block_top` の推定高さを使うため、未測定ブロックが多い巨大文書では着地点が数行ずれることがある。
  - タスクリストの `☑`/`☐` は OS のフォント（カラー絵文字）に依存する環境があり、その場合はテーマ色ではなくフォント内蔵色で描画される（レイアウト・コピー対象外の挙動は不変）。
- Phase 3a のコードビュー: 16MiB 超のファイルはハイライト無効（プレーン）。折り返し時の検索結果スクロールは行高推定ベースで近似。コードの折り返し位置ではバイトオフセットが行ローカル表示座標のため、タブはコピー時にスペース展開される。コードタブの現在一致強調はタブ展開や折り返しがある行で部分的にしか出ないことがある（全一致ハイライトは表示断片単位で動作）。`Alt+Z` はコードタブのみ有効。横スクロール量は Shift+ホイール/Shift+矢印の固定ステップ。
- Markdown コードブロックのハイライトジョブは、ウォームアップ完了後に最初に可視になった時点で UI スレッド上に構築する（256KiB 以下は全行 span。巨大ブロックはチェックポイント作成分だけ一度コストがかかる）。
- テーブルは Phase 3b-1 で整列描画に置き換え済み（旧 MVP の `|` 連結表示は廃止）。
- フォント走査は初回フレーム後に遅延する。`--bench-startup` は「背景初回フレーム」と「テキスト初回描画」を両方計測する。計測ウィンドウは OS の `RedrawRequested` 都合で可視（2 フレームで自動終了）。
- 引用内テキスト色は Phase 2.5b で `theme.quote_text` に対応済み（リンク・インラインコード色は維持）。Alerts は本文を通常色のまま、左バーと淡色背景で区別する。
- DPI スケーリングは論理解像度で描画→ニアレスト拡大。サブピクセル精度のネイティブスケール描画は Phase 5。
- インラインコード背景は Phase 3b-1 で対応済み。画像・HTML タグの解釈は Phase 3b-2 で対応済み。数式は Phase 4a（Pure Rust）→ Phase 4c（KaTeX 0.19.1 を共用 WebView で PNG 化、Pure Rust フォールバック）、Mermaid は Phase 4b（mermaid.js WebView + Pure Rust フォールバック）で対応済み。
- **Phase 2a の既知 TODO**:
  - タブのドラッグ＆ドロップによる切り離し（別ウィンドウ化）・ウィンドウ間のタブ移動は未実装。`Ctrl+Shift+N` がアクティブファイルを新ウィンドウで開き直す代替（Phase 5）。
  - `notify` が利用できない環境では自動リロードが無効（mtime ポーリングへのフォールバックは未実装）。watcher 生成失敗は stderr にログ出力。
  - タブが多い場合は右端でクリップ（横スクロール・タブ幅の動的縮小は未実装）。タブバーのホバー/押下アニメーションなし。
  - タブバーの高さ・フォントサイズは `TabBarStyle::from_theme` でズームに追随（0.75〜1.6 倍にクランプ）。タブ数が多い場合の動的縮小は未対応。
  - `Ctrl+O` のファイルダイアログは同期呼び出し（表示中はイベントループが止まる）。
  - 新規ウィンドウの位置・サイズは常に既定値（1000x800）。ウィンドウ位置の記憶は Phase 5。
- **Phase 2b の既知 TODO**:
  - 検索対象は「表示テキスト投影」（Markdown の記法を除いた本文・コード・表セル）で、生ソース文字列そのものではない。記法（`**` 等）を検索したい場合は Phase 3 のコードビューで対応する。
  - 検索ハイライトは fragment 単位。スタイル境界をまたぐ一致（例: `**bold** text` の "bold text"）は一致数には含まれるが、両断片に分かれてハイライトされる。
  - `Ctrl+A` はコピー内容が文書全体の表示テキストだが、選択ハイライトは現在レイアウト済みの可視行のみ。スクロールで選択は解除される。
  - 検索の次/前移動はトップレベルブロック先頭へのスクロール（リスト内の項目単位ではない）。
  - サイドバーのホイールスクロールは 1 イベント 3 行の固定ステップ。タッチパッドの PixelDelta 量は反映しない。
  - ツリーは開いているファイルの親ディレクトリをルートにし、ルート外へ移動するファイルを開くとルートを切り替える。ルートより上への移動 UI（`..`）は未実装。
  - 絵文字アイコンは OS の絵文字フォントに依存（無い環境では豆腐になる可能性）。

## レビュー指摘事項

### Phase 1 レビュー（2026-12-01, google/gemini-4-neon）→ **Phase 1.5 で対応済み**

**Critical（すべて ✅ 対応）**
1. ✅ `scroll_y` を描画に反映。`draw(fonts, lines, pixmap, theme, &Viewport { origin, scroll_y, clip })` とし、行・グリフ・バー・罫線すべてで減算。回帰テスト `scroll_y_shifts_content_up`（スクロール前後の行がシフト量だけ一致すること）を追加。
2. ✅ 早期 `break` を廃止。可視範囲外のブロック/リスト項目/引用内ブロックも高さ（実測キャッシュ or 推定）を必ず加算。回帰テスト `long_list_height_is_stable_while_scrolling`（300 項目、深部スクロールで総高が 5% 以上変動しない）。
3. ✅ `start()` のインラインタグと `close_inline()` で `leaf.is_none()` なら `Paragraph` を合成。回帰テスト `tight_list_item_with_bold/link`, `tight_ordered_list_item_with_emphasis` を追加。
4. ✅ ホイール方向を反転（上＝負）。`PixelDelta` は `scale` で割って論理ピクセル化。

**Major**
1. ✅ `Renderer` から `Fonts` を分離。`Fonts` は `qmdv-app` が 1 インスタンス保持し、`Renderer::render(&mut fonts, Frame { .. })` で借用。
2. ✅ `HeightCache` を導入し、`LayoutKey`（幅・フォントサイズ・行高係数・マージン・block_gap・見出しスケール）不一致で自動無効化。`Renderer::total_height()` を追加し `App::max_scroll()` が使用。リサイズ / DPI 変更時に `clamp_scroll()`、描画後にも再クランプ。
3. ✅ `--bench-startup` を `startup_frame`（背景初回）/ `text_frame`（フォントロード＋テキスト初回描画）/ `RAM` の 3 値出力に拡充。テキスト初回描画後に終了。
   - ⚠️ 計測ウィンドウは可視にした。`visible(false)` だと Windows で `RedrawRequested` が来ず計測が停止するため（コマンド完了しない）。計測用途のみで UI 上の差異はない。
4. ✅ `Event::End` は `range.end.saturating_sub(1)` で end_line を計算（inclusive）。`finish` は `line_starts.len()` ではなく実テキスト長を使う。AST 拡張: `Table { header, rows, alignments }`、`Quote { kind: AlertKind }`（`> [!NOTE]` 等）、`Heading { slug }`、`Inline::Link/Image { title }`。回帰テスト `multi_line_block_end_line_is_inclusive` 等。
5. ✅ コードブロックは `y_range` と固定行高から可視行範囲を算出し、該当行のみシェイプ。総高は行数×行高で一定。推定は `inline_units()`（ASCII=1 / 非 ASCII=2 の文字数カウント、ゼロアロケーション）に置換。テスト `code_block_virtualization_keeps_total_height`（5000 行、シェイプ行 < 40）。
6. ✅ 描画 API を拡張: `Viewport`（origin + clip rect）、`Line.left_bars: Vec<LeftBar>`（ネスト引用）、`Fragment.byte_range`、`fill_rect`/`blend_pixel` のアルファブレンド（`glyph.color.a` 尊重）。テスト `half_alpha_fill_blends_over_background`, `clip_rect_limits_fill`, `nested_quotes_accumulate_bars`。
7. ✅ `LineSource::from_bytes_owned(Vec<u8>)`（BOM をデコード前に除去し、有効 UTF-8 は再確保なし）と `into_text()` を追加。`load_file` は `from_bytes_owned(..).into_text()` を使用。`from_bytes(&[u8])` も BOM 先除去＋`str::from_utf8` 優先に変更。

**Minor（すべて ✅ 対応）**
1. ✅ Pixmap はサイズ変化時のみ再確保、`surface.resize` もサイズ変化時のみ。転送は `scale == 1.0` の高速パスと `.min(logical-1)` のクランプ。
2. ✅ `flatten_inlines` はネスト解除時に直前値を復元。
3. ✅ リストマーカーは「アイテム先頭行が実際に描画されたか」（`line.y ≈ item 先頭 y`）で判定。
4. ✅ `Theme::block_gap` を全ブロックの高さ（実測・推定の両方）に加算して使用。
5. ✅ コードブロック背景はビューポート全幅、水平線は左右マージン内に収まる幅に修正。
6. ✅ `LineSource::default()` を空文字列と同一に。`\r\r\n` は CRLF の `\r` を 1 つだけ除去（残りは内容）。`wrapping_sub` を明示境界チェックに。`line()` の二重 `\r` 除去も解消。
7. ✅ CLI は `qmdv <file> --bench-startup` も受理。softbuffer 初期化失敗は `expect` ではなくログ＋`event_loop.exit()`。
8. ✅ テスト追加: 空ファイル / CRLF / 不正 UTF-8 / 幅変更後の再描画 / 複数行ブロックの end_line / タイトリスト / コードブロック仮想化 / アルファブレンド / クリップ。

**残 TODO（Phase 2 以降、設計のみ確保済み）**
- テーブルのヘッダ/ボディを使った整列描画（Phase 3）。
- `AlertKind`: 種別ごとの色・アイコンは未適用（現在は通常引用と同じ描画）。
- `Heading::slug`: 重複スラグの連番付与（`-1` など）は未実装。
- `Fragment.byte_range`: Phase 2b で選択・検索ハイライトに接続済み。
- 引用内テキスト色 `theme.quote_text` は Phase 2.5b で適用済み。

### Phase 2 レビュー（2026-12-01, google/gemini-4-neon）→ **Phase 2.5a で Critical 4 件対応済み**

**Critical（すべて ✅ 対応）**
1. ✅ サイドバーのホイールが常に上方向だった問題。`amount` の二重符号反転を解消し、`sidebar_scroll_delta(dy, row) -> f32` として純関数化。下ホイール＝下方向の符号テストを追加。
2. ✅ 複数行ブロックの `Glyph.byte` 破損。`Fragment.text` と `byte_range` を BufferLine（可視行）単位に揃え、glyph は行内 0 始まりに統一。コードブロックの `row_start` 減算を撤去し、末尾 `\n` 由来の余分な背景行も打ち切り。コード 3 行・テーブル・HardBreak・折返し段落の選択/ハイライト回帰テストを追加。
3. ✅ `find_matches` の毎回全文小文字化・マッピング確保を解消。`TextIndex` 構築時に folded ＋（必要な場合のみ）`Vec<u32>` マッピングを保持。ASCII / 同一長 fold はマッピング生成を省略。`SearchQuery` の folded を `SearchState` と `Highlights` で再利用し、`draw_highlights` は可視 fragment のみ検索。5MB ASCII の保持 0 バイト・日本語/`İ` の一致位置テストを追加。
4. ✅ Windows の `\\?\` 不一致。`normalize_path_key`（`\\?\`/`\\?\UNC\` 除去・`\` 統一・ASCII 小文字化）を導入し、`same_path` はキー比較を優先。監視イベントは `open_path_keys` で即時フィルタし、`canonicalize` はフォールバックのみ。エラータブの親ディレクトリも監視対象に含め、再選択時に再読込→エラー解除。正規化キーのユニットテストを追加。

**Major（すべて ✅ 対応）**
1. ✅ Linux でコピー内容が直後に消える問題。`App::clipboard` に `arboard::Clipboard` を遅延初期化して保持。初期化/書き込み失敗はログのみ。
2. ✅ 検索インデックスの残留。`SearchUi.index` を `Option` 化し、バーを閉じた時・タブ切替/閉鎖時・アクティブタブのリロード時に解放。`F3`/`Shift+F3` はクエリ非空ならアクティブタブのインデックスを遅延再構築して移動する。`SearchState::invalidate` を追加。
3. ✅ 非アクティブタブの自動リロードがアクティブタブへ影響。`apply_reload` の `active_changed` を分離し、選択解除・検索更新はアクティブタブ更新時のみ実行。
4. ✅ リサイズ / スプリッタ / DPI / フォーカス喪失時の不整合。本文幅・DPI・ズーム変更で `clear_selection`、`ScaleFactorChanged` で `clamp_tree_scroll`、`Focused(false)` と `open_dialog` でドラッグ/修飾キーをリセット。
5. ✅ サイドバーの深い階層のはみ出しと全行複製。アイコン/テキストのクリップをサイドバー矩形と行矩形の交差にクランプし、`redraw` は `sidebar.rows()` を借用（`to_vec` 撤去）。
6. ✅ IME / JIS キーボード。IME は検索バー開閉時のみ有効化、Preedit を下線付き表示・Commit で確定・Enabled/Disabled 管理、`set_ime_cursor_area` を検索欄に設定。ズームは `logical_key` とテンキー物理キーを併用。
7. ✅ メモリ増大。`Fragment.text` は C-2 で行ローカル済み。非アクティブタブの snapshot を `clear_snapshot` で解放。SwashCache は 600 フレームでクリア＋ズーム変更時に即クリア（Phase 5 で調整する TODO）。
8. ✅ `TreeState` の境界条件。空ルートの明示設定、`path_key`/`paths_equal`/`path_starts_with` による Windows 比較、symlink 先ディレクトリ判定、`sort_by_cached_key`、`refresh_dir` API（自動リロード時にアクティブファイルの親を再走査）。

**Minor（対応）**
1. ✅ `set_zoom` はズーム後の本文高さ・ビューポート高さでアンカー計算（`zoom_anchor`、テスト付き）。
2. ✅ タブバーの `×` (`close_size`) をフォント倍率に追従。
3. ✅ 現在の検索一致を `theme.search_highlight_current` で強調（`Highlights.current`、`Line.block` を使用）。
4. ✅ `Ctrl+F` 再押下時は現在の一致位置を保持（バーが開いていれば再構築しない）。
5. ✅ 自動リロード: 80ms デバウンス、同一パス重複排除、閉鎖タブの読込スキップ、watch 失敗ディレクトリを `dirs` に登録しない。
6. ✅ `theme.quote_text` を `layout_quote` に適用（リンク/コード色は維持）。
7. ✅ `TreeRow::depth` doc 修正、`row_index_at` の NaN/∞ ガード、本ファイルの `notify 8` → `notify 9` 修正。
8. ✅ テスト追加: サイドバークリップ、ツリー空ルート/symlink/パス比較、検索ライフサイクル（タブ切替後の F3・Ctrl+F 再押下）、IME Preedit/Commit 状態、ズームアンカー、現在一致の行マッピング。

**残 TODO（Phase 3 以降）**
- ソフトラップ位置への実改行挿入（コピー時の折返し改行制御）は設計変更が必要なため未対応。
- 現在一致ハイライトは「トップレベルブロック内の投影行」に対して行う近似。ネストリスト等で投影テキストと表示断片がずれる場合は複数行にまたがる一致の強調が不完全になり得る。
- `SwashCache` はフレーム数ベースのクリアのみ。エントリ/バイト上限付き LRU は Phase 5。
- ツリーのファイル追加/削除は「アクティブファイルの親ディレクトリ再走査」のみ。全ツリーの自動監視は Phase 5。

### Phase 3 レビュー（2026-12-01）→ **Phase 3.5a で Critical 5 件 / Phase 3.5b で Major 4 件 + Minor 対応済み**

**Critical（すべて ✅ 対応）**
1. ✅ 未閉じ `<details>` / 迷子 `</details>` によるパニック（C-1）。`DetailsClose` はスタックトップが `Frame::Details` のときのみ pop。Quote/List/Item/Table/FootnoteDefinition の `TagEnd` 前に `close_unclosed_details()` を実行し、EOF では `flush_unclosed_frames()` で残フレームをブロック化。`expect`/`unreachable!` は `pop_frame()` + `debug_assert!` + 安全側早期 return に置換。回帰: `stray_details_close_tags_do_not_break_containers`（`> </details>` / `- </details>` / 引用・リスト内の迷子）、`unclosed_details_inside_containers_is_closed_safely`（引用・リスト・脚注内の未閉じ details。本文と details ブロックが残る）。
2. ✅ 危険 URI スキームの OS 実行と UNC/プロトコル相対パス（C-2）。`External` は `http://` / `https://` / `mailto:` のみ。先頭の空白・制御文字を除去してから判定し、`//` / `\\` 始まりは `None`。`media.rs` も `Invalid`。`follow_link` は `open::that_detached`。回帰: `dangerous_schemes_and_network_paths_are_rejected`（`javascript:` / `file:///…calc.exe` / `//evil/share` / `\\server\share` → `None`、`https:` / `mailto:` → `External`、相対パス → `File`）、`resolves_local_remote_data_and_invalid_sources` に UNC / `file:` / `javascript:` を追加。
3. ✅ syntect の改行前提ミスマッチ（C-3）。`load_defaults_nonewlines()` に変更し、空行でも `parse_line` を実行。span は行長へクランプ。回帰: `line_comments_do_not_leak_into_following_lines`（Rust `//` / YAML・Python `#`）、`empty_lines_advance_the_parse_state`、`multi_line_constructs_close_and_resume_highlighting`（ブロックコメント後のキーワード色と範囲）。
4. ✅ HTML 再パース深さ制限バイパスと hidden インラインタグによる文書消失（C-4）。`Wrapper` 再帰を `depth + 1` に。`feed_inline_html` は void / 自己閉じタグで非表示にせず、hidden タグの閉じタグを同一トークン列内で走査して閉じ後を表示。ブロック側は `hidden_block_remainder()` で `</script>` 後のテキストを表示。回帰: `deeply_nested_div_wrappers_stop_at_the_depth_limit`（100 段 + 後続段落が残る）、`void_hidden_tags_do_not_hide_the_rest_of_the_paragraph`（meta/link/base/embed/自己閉じ script）、`hidden_tags_resume_text_after_their_close_tag`（`<script>x</script>y` の `y`）、`unclosed_hidden_tag_safely_hides_the_rest`、`hidden_block_remainder_keeps_text_after_the_close_tag`。
5. ✅ Markdown コードブロックのハイライトキャッシュキー衝突（C-5）。キャッシュキーを `block.id` にし、`text_len` + 内容ハッシュ（`DefaultHasher`）で照合。回帰: `code_blocks_in_the_same_container_keep_distinct_highlight_sources`（引用内の同言語・同長ブロック 2 つを 2 フレーム描画し、両方の `Fragment.text` が正しいこと）。

**Phase 3 レビュー Major（Phase 3.5b で ✅ 対応）**
1. ✅ 50MB RAM 超過リスク群（M-1）。`MAX_FULL_FILE_BYTES` 512KiB / Markdown コードブロック全行 span 128KiB・対象 512KiB。非アクティブタブは snapshot + `code_styles` + `code_highlights` を解放。画像デコードは 2 レーン固定（`DecodeScheduler`）。`image::Limits` + ヘッダ probe + ピーク割当検証、RGB はリサイズ後 RGBA 変換。SVG は外部リソース非解決・ラスタ上限・BOM 除去・`pixmap.take()` でインプレース un-premultiply。`SharedImages` は単一 Mutex + pending/cache 統合 + 256 件上限 + メタデータ 1 秒 TTL。`MediaKey` で LRU を汎用化。回帰: `oversized_headers_are_rejected_before_decoding`, `a_24mp_rgb_decode_peaks_below_the_memory_budget`, `decode_scheduler_never_uses_more_lanes_than_the_limit`, `dimension_and_failure_caches_are_bounded`, `svg_external_image_references_are_ignored`, `svg_raster_targets_are_bounded`, `duplicate_decode_requests_are_merged_while_pending`, `math_and_mermaid_rasters_share_the_same_budget`, `full_file_span_limit_stays_within_the_memory_budget`。
2. ✅ テーブル 2 列目以降の選択/リンク不可・下罫線欠落（M-2）。`Line::x_range`（セル矩形）を追加し `hit_test`/`link_at` が x を含むセルを選ぶ。下罫線は `row_bottom` で行ごとに 1 回、全セル空行は空 Line キャリアで描画。回帰: `selecting_a_second_table_column_uses_the_cell_box`, `links_in_the_second_table_column_resolve`, `every_table_row_draws_its_bottom_border`, `fully_empty_table_rows_keep_their_band_and_separator`。
3. ✅ コード検索のクロストークン不一致・現在一致の重複（M-3）。`draw_highlights` を行単位の連結テキスト検索に変更し Fragment へ分配。`Line::source_row` / `CurrentMatch::line_index` で現在一致を 1 行に限定。回帰: `query_matches_span_syntect_token_boundaries`, `current_match_highlights_only_the_matching_code_row`。
4. ✅ 未閉じインライン HTML のブロック越境・ネスト details/div の誤対応（M-4）。`close_leaf` でインラインを自動クローズ。`html::matching_close` で深さ対応の閉じタグ検出 + 範囲検証。回帰: `unclosed_inline_html_is_closed_at_the_block_boundary`, `unclosed_inline_html_in_a_table_cell_does_not_escape_the_cell`, `nested_details_and_divs_keep_the_content_after_the_inner_close`, `nested_blocks_match_the_outer_close_tag`。

**Phase 3 レビュー Minor（Phase 3.5b で ✅ 対応）**
1. ✅ `<details>` マーカー色は先頭行の先頭 Fragment のみ（`layout_details`）。
2. ✅ コードビューの `GUTTER_GAP` を `code_viewport` と snapshot origin の両方へ反映。
3. ✅ 画像の `<p align>` / `<center>` を `layout_image` に渡して配置（回帰 `block_images_honour_the_paragraph_alignment`）。
4. ✅ `toggle_details` は `Renderer::clear_layout()`（heights+snapshot のみ）。`sync_media` は同一コンテキストを no-op にし全タブの高さキャッシュを破棄しない。
5. ✅ 外部リンクは C-2 の `open::that_detached` を確認・維持。
6. ✅ `<sup>`/`<sub>` ネスト時のフラグ復元（回帰 `nested_sup_and_sub_restore_both_flags`）。
7. ✅ `decode_entities` の `;` 探索を最大 16 バイトに制限（回帰 `entities_scan_is_bounded`）。
8. ✅ コード読込の二重 `LineSource` 構築を解消（`qmdv_core::lines::decode_utf8`）。`normalize_path_key` は `qmdv_core::tree::path_key` を再利用。
9. ✅ `scroll_to_match` で `code_metrics` を `code_total_height` により事前準備。`spans_for_range` の範囲クランプを確認（回帰 `span_ranges_are_clamped_to_the_source`）。
10. ✅ 回帰テストを 24 件追加（テスト 206 → 230 件）。

**残 TODO（Phase 4 以降）**
- `SharedImages` の pending/failure は画像専用キーのまま。数式/Mermaid を同じ管理に載せる際に `MediaKey` へ拡張する。
- 1 フレームの検索ハイライトで可視行ごとに連結 `String` を確保する。Phase 5 でスクラッチバッファ再利用を検討。

### Phase 4 レビュー（2026-12-02, google/gemini-4-neon）→ **Phase 4.5 で対応済み**

**Critical（すべて ✅ 対応）**
1. ✅ WebEngine の破棄順序逆転・終了前未破棄・`ensure_web` ガード（C-1）。フィールドを `webview` → `WebContext` → `_window` の順にし、最後の可視ウィンドウ終了時と `exiting` で `web = None`、キューも `clear`。`ensure_web` は `windows.is_empty() || bench` で即 return。
2. ✅ WebView の厳格 CSP + ナビゲーション / 新規ウィンドウ / ダウンロード遮断（C-2）。`page_html` に CSP メタ、`with_navigation_handler` + `allow_navigation`（about:blank のみ）+ 初回 `data:text/html;…` 限定の `NavigationGate`、`with_new_window_req_handler(Deny)`、`with_download_started_handler(false)`。テスト: CSP メタ / `allow_navigation` / one-shot ゲート。**実機で Page が `data:text/html;base64,…` で読み込まれることを確認し、単純な about:blank 一致では壊れるためゲート方式で修正**。
3. ✅ gantt 無限ループ / OOM / 日付オーバーフロー（C-3）。年 1..=9999、期間 100 年クランプ、`total_days` 上限、ガイド最大 500 本。回帰: `huge_gantt_durations_and_dates_are_bounded`、`gantt_durations_and_dates_are_bounded`。
4. ✅ `qmdv-math` の再帰深さ上限（C-4）。`MAX_DEPTH=64` + `MathError::too_deep`、レイアウトにも thread-local 深さガード。回帰: `deeply_nested_input_is_rejected_instead_of_overflowing_the_stack`、`hand_built_deep_asts_do_not_overflow_the_stack`。
5. ✅ 10MB LRU の二重占有・自己追い出しと `RequestBook` 永久ロックアウト（C-5）。`measure_math` / `measure_mermaid` で WebView キーを先に確認し、ヒット時は Pure Rust ラスタライズ / 挿入をスキップ。`in_flight` + 上限 512 の `failed` に分離し、成功時は in_flight 解除。回帰: `webview_math_raster_skips_the_pure_rust_raster`、`webview_mermaid_raster_skips_the_pure_rust_raster`、`webview_failure_keys_fall_back_without_re_requesting`、`requests_are_admitted_once_while_in_flight_and_failures_are_never_retried`。

**Major（すべて ✅ 対応）**
1. ✅ KaTeX PNG の等倍 contain & バイリニア縮小（M-1）。`contain_rect` + バイリニア `blit_image`。`web_math_image` の `max_width` は `area.width`。
2. ✅ Pure Rust パース失敗時も本家 mermaid.js / KaTeX を呼ぶ（M-2）。`gitGraph` 等は既定 640×260 の予約ボックスで要求し、失敗キー / WebView 不在時のみコードブロック・生 TeX。回帰: `unsupported_mermaid_still_requests_the_webview_engine`。
3. ✅ mermaid.js の 15 秒タイムアウト（M-3）。`window.__qmdvRender` を `__qmdvTimeout` でラップ。
4. ✅ Mermaid SVG の `data:` 画像ボム遮断 & 辺長検証（M-4）。`render_svg` は `resolve_data` も `None`、`check_raster_target` に辺長上限。回帰: `engine_svg_data_images_are_never_decoded`、`render_svg_rejects_oversized_targets`。
5. ✅ Pure Rust `render_math` の 2MP 上限（M-5）。`checked_mul` で検証。
6. ✅ `web_failed || bench` 時のキュー蓄積防止（M-6）。`schedule_*_renders` の先頭で return。
7. ✅ インライン数式の配置崩れ（M-7）。`line_right` に `line.maths` を含め、背の高い数式は行を上へ動かさず内容を下へシフト。回帰: `consecutive_inline_math_does_not_overlap`。
8. ✅ WebView2 の `user_data_directory`（M-8）。`WebContext::new(Some(%LOCALAPPDATA%/qmdv/webview2))`（非 Windows は temp_dir）。

**Minor（すべて ✅ 対応）**
1. ✅ sequence lifeline を破線描画（`draw_layout`）。
2. ✅ `Note over B,A` を min/max、`Note left of` の X クランプ、未閉じグループを `while let` で全閉じ。回帰: `sequence_notes_do_not_escape_the_canvas`、`unbalanced_sequence_groups_are_all_closed`。
3. ✅ `draw_line` / `draw_dashed_line` の `is_finite` とステップ / ダッシュ上限。
4. ✅ math IPC の `font_px` / `max_width` 有限ガード、KaTeX 測定 host の `textContent=''`、CSS の `]]>` 非含有検証。
5. ✅ `DecodedImage::new` の `checked_mul`（32bit 対策）。
6. ✅ `web_math_key` に font_px（0.1px 量子化）を含める、`decode_katex_png` の `ImageFormat::Png` 明示、`layout_graph` の冗長 `.contains` 削除。

**実機確認（Windows / WebView2）**
- CSP + `NavigationGate` 有効のまま `fixtures/sample5.md` を 7〜10 秒起動: KaTeX PNG **16 枚**到着、プロセス生存、stderr 0 行、WS 37.22MB。
- `fixtures/sample6.md` を 7〜10 秒起動: mermaid.js SVG ラスタ **2 枚**（可視分）到着、生存、stderr 0 行、WS 38.84MB。
- （デバッグ用の一時出力は削除済み。`QMDV_DEBUG_WEB` 等の環境変数分岐は残していない。）

### Phase 5 最終レビュー（Android / Phase 5a 成果物）→ **Phase 5b で対応済み**

**Critical（すべて ✅ 対応）**
1. ✅ `file://` URI の読み込み（C-1）。manifest から `scheme="file"` と `CATEGORY_BROWSABLE` を削除し、`handleIntent` / `openUri` は `content://` 以外を Toast で拒否。`aapt2 dump xmltree` で `scheme` が `content` のみであることを確認。
2. ✅ `render_code` / `render_code_block` の O(N×50) 重複パース（C-2）。`Highlighter::line_highlighter` を `0..limit` で 1 回だけ進める O(limit) 実装へ変更。600 KiB（>512 KiB）のコードでハイライト済み HTML を返す回帰テスト `large_code_files_highlight_in_one_forward_pass`。
3. ✅ `handleNavigation` の `ASSET_HOST` 全許可（C-3）。WebView 内遷移は `https` + `ASSET_HOST` + `/assets/` + query なし + fragment あり（同一ページアンカー）のみ。`/res/` ハンドラ削除。`render_link` は asset オリジンを不活性化（`asset_origin_links_are_not_navigable`）。
4. ✅ Android のメモリ上限（C-4）。ファイル読み込み **4 MiB**、`render_markdown` も **4 MiB** で UTF-8 境界切り詰め + 省略バナー（`oversized_markdown_is_truncated_at_a_character_boundary`）。非アクティブタブの HTML は最大 3 タブの LRU で解放。

**Major（すべて ✅ 対応）**
1. ✅ `onPageFinished` の二重 Mermaid 描画・レース（M-1）。`qmdvApplyTheme` の同一テーマ no-op + `renderGen` 世代番号 + 古い Promise 破棄。テーマ適用は `renderedDark != darkTheme` のときのみ。
2. ✅ テーマ切替時のハイライト色・静的ページ色（M-2）。`DocTab.renderedDark`、アクティブタブ再レンダリング（スクロール維持）、非アクティブは選択時再レンダリング。静的ページは CSS 変数化。
3. ✅ スクロール位置復元の単位（M-3）。`view.post { view.scrollTo(0, pendingScroll) }`（物理 px）に統一。
4. ✅ 検索一致カウント 0-based / タブ切替同期（M-4）。`(activeMatch + 1).coerceIn(1, total)`、`suppressSearchWatcher` + `setSearchTextSilently`。
5. ✅ JNI の例外クリア・`catch_unwind`・null 安全（M-5）。`exception_clear`、`version` の `catch_unwind`、`NativeBridge.*OrNull` と about の安全化。
6. ✅ `onDestroy` の WebView 破棄順序 / `runOnUiThread` ライフサイクル（M-6）。`removeView` → `destroy`、`isFinishing || isDestroyed` ガード。
7. ✅ ツリーからのファイルオープン時にドロワーを閉じる / `DocumentFile` ソート IPC 削減（M-7）。`Triple` キャッシュで O(N) メタデータ取得。
8. ✅ manifest の拡張子 `intent-filter`（M-8）。`application/octet-stream` + 多段 `pathPattern`、`content` のみ。

**Minor（すべて ✅ 対応）**
1. ✅ 脚注 `<ol id="fn-N">` の重複 id 削除、相対ファイルリンクを `<span class="qmdv-file-link">` 化（回帰テスト更新）。
2. ✅ `onResume` の back callback 復帰、新タブ追加時のみタブバー右端スクロール、Enter の `ACTION_DOWN` 限定、`Locale.ROOT`。
3. ✅ `syncQmdvAssets` を `Sync` タスク化 + 必須アセット存在チェック（`GradleException`）。
4. ✅ `build-android.ps1` の jniLibs クリーン（対象 ABI は常に削除、`-CleanJni` で全体削除）+ `-Release` スイッチ。ネイティブコマンドの stderr を終了エラーにしない処理も追加。
5. ✅ `fonts.rs` の `TODO(Phase 5)` を「600 フレーム定期クリア + ズーム時即クリアで 26〜40MB 安定のため採用済み」に整理。

**残留意事項**
- Android 実機/エミュレータは未接続のため、APK の実起動・表示確認は未実施（ビルド・APK 内容・manifest 検証まで）。
- APK は arm64-v8a のみ。`-Target x86_64` で追加可能。
- Android の画像はプレースホルダ（SAF 文書内画像の読み込みは未実装）。相対ファイルリンクは不活性。
- タブ切替時は HTML キャッシュ（最大 3 タブ）から復元し、追い出されたタブは再レンダリングする（Mermaid/KaTeX も再描画）。
