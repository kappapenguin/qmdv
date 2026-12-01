# TEMP.md — qmdv 引継ぎメモ

> セッション間の引継ぎ用メモ。作業開始時に読む / フェーズ区切りで更新する。
> 実装の永続的な仕様は `AGENTS.md` と各クレートのコード・ドキュメントに置くこと。

## 現在の状態

- 全体計画: 確定（Phase 0〜5）。詳細は本セッションの会話ログと `AGENTS.md` を参照。
- 現在フェーズ: **Phase 2a（マルチウィンドウ・タブ・自動リロード）完了 → Phase 2b 待ち**

## 全体進捗チェックリスト

- [x] Phase 0: 基盤セットアップ（AGENTS.md / TEMP.md / git init / Cargo Workspace 6クレート / ビルドテストパイプライン）
- [x] Phase 1: MVP ビューア（単一ウィンドウ、GFM 基本描画、仮想スクロール、--bench-startup 計測）
- [x] Phase 1.5: Phase 1 設計レビュー指摘の修正（Critical 4 / Major 7 / Minor 8）
- [x] Phase 2a: マルチウィンドウ・タブ・自動リロード（`Ctrl+Shift+N`/`Ctrl+T`/`Ctrl+O`/`Ctrl+W`/`Ctrl+Tab`/`Ctrl+1..9`、`notify` 監視、タブバー）
- [ ] Phase 2b: ディレクトリツリー・検索・テキスト選択コピー・テーマ・ズーム
- [ ] Phase 3: コード閲覧 + GFM/HTML/画像の GitHub 互換フル対応
- [ ] Phase 4: LaTeX 数式 + Mermaid 図（Pure Rust）
- [ ] Phase 5: 性能最適化 + マルチプラットフォーム仕上げ + 最終レビュー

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
  - `qmdv-app`: `ApplicationHandler` で複数 `WindowId` を管理（`HashMap<WindowId, WindowState>`）。ウィンドウごとに `TabSet` とタブ別 `Renderer` を保持し、`Fonts` はプロセスで 1 インスタンス共有。`notify` 8 で親ディレクトリを監視（単一 watcher + `EventLoopProxy`）、アクティブタブは即再読込・非アクティブは `●` マーカー。失敗時は 250ms×2 回リトライ。`rfd` 0.18 のネイティブファイルダイアログ。
  - ショートカット: `Ctrl+Shift+N`（新ウィンドウ＝アクティブファイルを開き直す）/ `Ctrl+T` / `Ctrl+O` / `Ctrl+W`（最後のタブでウィンドウ終了）/ `Ctrl+Tab`・`Ctrl+Shift+Tab` / `Ctrl+1..9`。D&D（`DroppedFile`）でタブ追加。全ウィンドウ終了でプロセス終了。
  - `fixtures/sample2.md`（テーブル・タスクリスト・引用/アラート・コード・ネストリスト・日本語段落）を追加。
  - テスト **47 件 → 68 件**（core 45 / render 20 / 他 3）。`build / test / clippy -D warnings / fmt` クリーン。起動計測はテキスト初回 72.0〜94.1ms / RAM 25.8〜25.9MB で目標内。`qmdv fixtures/sample.md` の 3 秒生存、および起動中のファイル書換え後も生存することを確認。

## 次に着手すべきタスク（優先順）

1. **Phase 2b: ディレクトリツリー・検索・テキスト選択コピー・テーマ・ズーム**（担当: `general` + Flash）
   - 2a の `TabSet` / `WindowState` / タブバー UI 基盤を流用。ディレクトリツリーはサイドパネルとして `WindowState` に追加し、選択でタブを開く。
   - テキスト選択は `Fragment.byte_range` と `Glyph.x/y/w` を使った行内ヒットテスト + 選択ハイライト描画（`Renderer::render_in` の clip と併用）。
   - テーマ切替は `Theme` を差し替えて全ウィンドウの `tab_style`・Renderer 高さキャッシュを再構築。
2. Phase 3: コード閲覧 + GFM/HTML/画像の GitHub 互換フル対応
3. Phase 4: LaTeX 数式 + Mermaid 図（Pure Rust）
4. Phase 5: 性能最適化 + マルチプラットフォーム仕上げ + 最終レビュー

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

- 目標「テキスト初回描画 < 100ms」「RAM < 50MB」は達成（Phase 2a: テキスト 72.0〜94.1ms、RAM 25.8〜25.9MB）。
- フォント DB スキャンを含むためテキスト初回フレームは環境負荷で 100ms を超えることがある（実測最大 138ms / 実行直後の 1 回）。設計上の起動パス（背景初回）は 25〜53ms。

## 設計上の決定事項

- GUI 構成: カスタム軽量描画（`winit` + `softbuffer` + `tiny-skia` + `cosmic-text`）。保守性・マルチプラットフォーム性を損なわないよう OS 依存コードを禁止し、描画ロジックはヘッドレステスト可能なクレートに分離。
- メモリ予算: 合計 ≦ 45MB 目標（上限 50MB）。画像/数式/Mermaid キャッシュは共通 LRU 上限 10MB。
- モデル運用: 実装は **`opencode-go/deepseek-v4.1-flash` のみ**、レビューのみ `google/gemini-4-neon`。**`opencode-go/deepseek-v4-pro` は使用禁止**。※ Phase 1 の実装サブエージェントのみ本ルール確定前に Pro で起動済み。
- タブ/ウィンドウ状態: 論理状態は `qmdv-core::tabs::TabSet`（ウィンドウ非依存・ヘッドレステスト可能）。`qmdv-app` は `WindowId -> WindowState` のマップを持ち、`WindowState` が `TabSet` とタブ別 `Renderer` を所有する。`Fonts` は `App` が 1 つだけ持ち全ウィンドウへ借用渡しする。
- 自動リロード: `notify::RecommendedWatcher` を 1 本だけ生成し、開いているファイルの親ディレクトリ（非再帰）を監視。イベントは `EventLoopProxy<UserEvent>` で UI スレッドへ送り、ハッシュ比較で無変更を無視。編集ソフトの一時ファイルリネーム対策として 250ms 間隔で最大 2 回再読込をリトライ。`ControlFlow::WaitUntil` はリトライ待ちにのみ使用。
- タブバー UI: 幾何計算・ヒットテストは `qmdv-render::tabs`（フォント不要）、描画は `draw_tab_bar` が文書と同じグリフキャッシュを使用。本文は `Renderer::render_in(origin, clip)` でタブバー下に描画し、背景は描画側で全ピクセルを塗ってからタブバーを上書きする。

## 既知の課題・ブロッカー

- テーブルは MVP では「セルを `|` で連結したテキスト」として簡易表示（整列表示は Phase 3。ヘッダ/ボディは AST 上で分離済み）。
- フォント走査は初回フレーム後に遅延する。`--bench-startup` は「背景初回フレーム」と「テキスト初回描画」を両方計測する。計測ウィンドウは OS の `RedrawRequested` 都合で可視（2 フレームで自動終了）。
- 引用内テキスト色は本文と同色（引用バーのみ描画）。muted 色は Phase 2 のテーマ対応で。
- DPI スケーリングは論理解像度で描画→ニアレスト拡大。サブピクセル精度のネイティブスケール描画は Phase 5。
- インラインコードの背景ボックス・画像・数式・Mermaid・フットノートは未対応（Phase 3/4）。インライン HTML はテキストとして保持・表示。
- **Phase 2a の既知 TODO**:
  - タブのドラッグ＆ドロップによる切り離し（別ウィンドウ化）・ウィンドウ間のタブ移動は未実装。`Ctrl+Shift+N` がアクティブファイルを新ウィンドウで開き直す代替（Phase 5）。
  - `notify` が利用できない環境では自動リロードが無効（mtime ポーリングへのフォールバックは未実装）。watcher 生成失敗は stderr にログ出力。
  - タブが多い場合は右端でクリップ（横スクロール・タブ幅の動的縮小は未実装）。タブバーのホバー/押下アニメーションなし。
  - タブバーの高さ・フォントサイズは固定（34px / 13px）。テーマ・ズーム対応時に `TabBarStyle` を再計算する必要あり。
  - `Ctrl+O` のファイルダイアログは同期呼び出し（表示中はイベントループが止まる）。
  - 新規ウィンドウの位置・サイズは常に既定値（1000x800）。ウィンドウ位置の記憶は Phase 5。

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
- `Fragment.byte_range`: 選択/検索ハイライトの描画は未接続（フィールドのみ）。
- 引用内テキスト色 `theme.quote_text` は未使用（本文色のまま）。
