# TEMP.md — qmdv 引継ぎメモ

> セッション間の引継ぎ用メモ。作業開始時に読む / フェーズ区切りで更新する。
> 実装の永続的な仕様は `AGENTS.md` と各クレートのコード・ドキュメントに置くこと。

## 現在の状態

- 全体計画: 確定（Phase 0〜5）。詳細は本セッションの会話ログと `AGENTS.md` を参照。
- 現在フェーズ: **Phase 0 完了 → Phase 1（MVP ビューア）完了**

## 全体進捗チェックリスト

- [x] Phase 0: 基盤セットアップ（AGENTS.md / TEMP.md / git init / Cargo Workspace 6クレート / ビルドテストパイプライン）
- [x] Phase 1: MVP ビューア（単一ウィンドウ、GFM 基本描画、仮想スクロール、--bench-startup 計測）
- [ ] Phase 2: マルチウィンドウ・タブ・ディレクトリツリー・検索・自動リロード・テーマ・ズーム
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

## 次に着手すべきタスク（優先順）

1. **Phase 2: マルチウィンドウ・タブ・ディレクトリツリー・検索・自動リロード・テーマ・ズーム**（担当: `general` + Flash）
   - Phase 1 の成果物（`Document` / `Renderer` / `Fonts`）を流用。複数ドキュメントのタブ管理は `qmdv-core` に状態モデルを追加。
2. Phase 3: コード閲覧 + GFM/HTML/画像の GitHub 互換フル対応
3. Phase 4: LaTeX 数式 + Mermaid 図（Pure Rust）
4. Phase 5: 性能最適化 + マルチプラットフォーム仕上げ + 最終レビュー

## 性能計測ログ

| 日時 | 起動時間 (ms) | RAM (MB) | 対象ファイル | 備考 |
| --- | --- | --- | --- | --- |
| 2026-12-01 | ~48（実測 44〜54） | 19.0 | fixtures/sample.md | 初回フレーム。フォント走査は初回フレーム後に遅延（テキスト表示まで約 100ms） |

## 設計上の決定事項

- GUI 構成: カスタム軽量描画（`winit` + `softbuffer` + `tiny-skia` + `cosmic-text`）。保守性・マルチプラットフォーム性を損なわないよう OS 依存コードを禁止し、描画ロジックはヘッドレステスト可能なクレートに分離。
- メモリ予算: 合計 ≦ 45MB 目標（上限 50MB）。画像/数式/Mermaid キャッシュは共通 LRU 上限 10MB。
- モデル運用: 実装は **`opencode-go/deepseek-v4.1-flash` 主軸**（リミット節約）。Pro は複雑なアルゴリズム・アーキテクチャ判断に限定。レビューのみ `google/gemini-4-neon`。※ Phase 1 の実装サブエージェントのみ本ルール確定前に Pro で起動済み。

## 既知の課題・ブロッカー

- テーブルは MVP では「セルを `|` で連結したテキスト」として簡易表示（整列表示は Phase 3）。
- フォント走査を初回フレーム後に遅延するため、`--bench-startup` は背景のみの初回フレームを計測（テキスト表示完了は約 100ms 後）。必要なら「テキスト表示完了」計測モードを別途追加。
- 引用内テキスト色は本文と同色（引用バーのみ描画）。muted 色は Phase 2 のテーマ対応で。
- DPI スケーリングは論理解像度で描画→ニアレスト拡大。サブピクセル精度のネイティブスケール描画は Phase 5。
- インラインコードの背景ボックス・画像・数式・Mermaid・フットノートは未対応（Phase 3/4）。インライン HTML はテキストとして保持・表示。

## レビュー指摘事項

- （Phase 1 マイルストーンで 1 回目レビュー予定）
