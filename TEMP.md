# TEMP.md — qmdv 引継ぎメモ

> セッション間の引継ぎ用メモ。作業開始時に読む / フェーズ区切りで更新する。
> 実装の永続的な仕様は `AGENTS.md` と各クレートのコード・ドキュメントに置くこと。

## 現在の状態

- 全体計画: 確定（Phase 0〜5）。詳細は本セッションの会話ログと `AGENTS.md` を参照。
- 現在フェーズ: **Phase 0 完了 → Phase 1（MVP ビューア）着手**

## 全体進捗チェックリスト

- [x] Phase 0: 基盤セットアップ（AGENTS.md / TEMP.md / git init / Cargo Workspace 6クレート / ビルドテストパイプライン）
- [ ] Phase 1: MVP ビューア（単一ウィンドウ、GFM 基本描画、仮想スクロール、--bench-startup 計測）
- [ ] Phase 2: マルチウィンドウ・タブ・ディレクトリツリー・検索・自動リロード・テーマ・ズーム
- [ ] Phase 3: コード閲覧 + GFM/HTML/画像の GitHub 互換フル対応
- [ ] Phase 4: LaTeX 数式 + Mermaid 図（Pure Rust）
- [ ] Phase 5: 性能最適化 + マルチプラットフォーム仕上げ + 最終レビュー

## 直近の完了内容

- 2026-12-01: **Phase 0 完了**。`AGENTS.md` / `TEMP.md` / `.gitignore` 作成、`git init`、Cargo Workspace（6クレート）構築。`cargo build / test / clippy -D warnings / fmt --check` すべてクリーン（テスト 5 件パス）。コミット `3c37e04`, `54edc26`。

## 次に着手すべきタスク（優先順）

1. **Phase 1: MVP ビューア**（担当: `general` + `opencode-go/deepseek-v4-pro`）
   - `qmdv-core`: `pulldown-cmark` による GFM 基本ブロック/インラインモデル
   - `qmdv-render`: 仮想スクロール対応レイアウト + `tiny-skia` + `cosmic-text` 描画
   - `qmdv-app`: 単一ウィンドウ（`winit` + `softbuffer`）、スクロール、DPI、`--bench-startup`
   - マイルストーン: 起動 < 0.1s・RAM < 30MB 実測 → `google/gemini-4-neon` レビュー
2. Phase 2: マルチウィンドウ・タブ・ディレクトリツリー・検索・自動リロード・テーマ・ズーム
3. Phase 3: コード閲覧 + GFM/HTML/画像の GitHub 互換フル対応
4. Phase 4: LaTeX 数式 + Mermaid 図（Pure Rust）
5. Phase 5: 性能最適化 + マルチプラットフォーム仕上げ + 最終レビュー

## 性能計測ログ

| 日時 | 起動時間 (ms) | RAM (MB) | 対象ファイル | 備考 |
| --- | --- | --- | --- | --- |
| （未計測） | - | - | - | Phase 1 で `--bench-startup` 実装後に計測開始 |

## 設計上の決定事項

- GUI 構成: カスタム軽量描画（`winit` + `softbuffer` + `tiny-skia` + `cosmic-text`）。保守性・マルチプラットフォーム性を損なわないよう OS 依存コードを禁止し、描画ロジックはヘッドレステスト可能なクレートに分離。
- メモリ予算: 合計 ≦ 45MB 目標（上限 50MB）。画像/数式/Mermaid キャッシュは共通 LRU 上限 10MB。
- モデル運用: 実装は **`opencode-go/deepseek-v4.1-flash` 主軸**（リミット節約）。Pro は複雑なアルゴリズム・アーキテクチャ判断に限定。レビューのみ `google/gemini-4-neon`。※ Phase 1 の実装サブエージェントのみ本ルール確定前に Pro で起動済み。

## 既知の課題・ブロッカー

- （なし）

## レビュー指摘事項

- （Phase 1 マイルストーンで 1 回目レビュー予定）
