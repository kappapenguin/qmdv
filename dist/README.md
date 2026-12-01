# dist/ — ビルド済みバイナリ

このフォルダには、リポジトリから直接ダウンロードして使えるビルド済みバイナリを置いています。
インストーラは不要です。

| ファイル | 対象 | 備考 |
| --- | --- | --- |
| `qmdv.exe` | Windows 10/11 (x64) | 単体で実行可能。Mermaid / KaTeX には WebView2 ランタイムを使用（無い場合は Pure Rust フォールバック） |
| `qmdv-android-0.1.0-debug.apk` | Android 8.0+ (arm64-v8a) | debug 署名。端末に転送してインストール（提供元不明アプリの許可が必要）。完全オフライン（INTERNET 権限なし） |

## 注意

- バイナリは**コード署名されていません**。Windows の SmartScreen 警告が出る場合は「詳細情報」→「実行」を選択してください。
- 設定は `%APPDATA%\qmdv\settings.json`（Windows）/ `~/.config/qmdv/settings.json`（Unix）に保存されます。exe と同じフォルダには何も書き込みません。
- これらはビルド時点のスナップショットです。最新のソースからビルドする手順はリポジトリ直下の `README.md` を参照してください。

## 検証用ハッシュ

ビルドごとに `SHA256SUMS.txt` を更新しています（`certutil -hashfile <file> SHA256` または `sha256sum -c` で確認できます）。
