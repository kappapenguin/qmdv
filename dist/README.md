# dist/ — ビルド済みバイナリ

このフォルダには、そのままダウンロードして使えるビルド済みバイナリを置いています。インストーラは不要です。

| ファイル | 対象 | 備考 |
| --- | --- | --- |
| `qmdv.exe` | Windows 10/11 (x64) | 単体で実行可能。Mermaid / KaTeX は WebView2 を使用（無い場合は Pure Rust フォールバック） |
| `qmdv-android-0.1.1.apk` | Android 8.0+ (arm64-v8a) | R8 最適化 release ビルド。debug 鍵で署名（リモート画像は SSRF 防御付きプロキシ経由・設定で無効化可） |

## 使い方

- **Windows**: `qmdv.exe` を任意のフォルダに置いて実行します。
- **Android**: USB デバッグを有効にした端末で `adb install -r qmdv-android-0.1.1.apk` を実行するか、端末に転送してインストールします（「提供元不明のアプリ」の許可が必要）。

ツールバーは **ファイルを開く / フォルダを開く / 最近のアクセス / ウィンドウ複製 / 設定** の 5 ボタンです。サイドバーは「ファイル / 目次」ストリップ右端のボタンで閉じ、閉じた後はタブバー左端のボタンで開きます。ショートカットは README を参照してください。

## 注意

- バイナリは**コード署名されていません**。Windows の SmartScreen 警告が出る場合は「詳細情報」→「実行」を選択してください。
- 設定は `%APPDATA%\qmdv\settings.json`、最近のアクセス履歴は `%APPDATA%\qmdv\recent.json`（Windows）/ `~/.config/qmdv/`（Unix）に保存されます。exe と同じフォルダには何も書き込みません。
- これらはビルド時点のスナップショットです。最新のソースからビルドする手順はリポジトリ直下の `README.md` を参照してください。

## ライセンス

qmdv 本体は MIT ライセンスです。同梱アセット: Mermaid 12.4.0（MIT）、KaTeX 0.19.1（MIT）、Lucide 1.85.0（ISC）。

## 検証用ハッシュ

ビルドごとに `SHA256SUMS.txt` を更新しています（Windows は `certutil -hashfile <file> SHA256`、Unix は `sha256sum -c` で確認できます）。
