# qmdv へようこそ

**qmdv**（Quick Markdown Viewer）は、Markdown とコードを読むためだけに作られた
軽量なビューアです。**読み取り専用**で、ファイルを書き換えません。

> [!NOTE]
> Mermaid と KaTeX はアプリに同梱されたオフライン版で描画されます。
> 表示のためにネットワークへアクセスすることはありません。

## 主な機能

- タブごとにスクロール位置・アウトライン・検索語を保持
- SAF（ストレージアクセスフレームワーク）のフォルダをツリー表示
- 見出しアウトラインからワンタップでジャンプ
- 検索バーの**前 / 次 / 閉じる**ボタンと一致数表示
- コードブロックのヘッダーにファイル名と言語、アイコンのコピーボタン
- GitHub 風の Light / Dark テーマ

## 画面の使い方

- **デスクトップ版**のツールバーは「ファイルを開く / フォルダを開く / ウィンドウ複製 / 設定」の 4 ボタン。
  ホバーすると機能名とショートカットが表示されます。
- **デスクトップ版**のサイドバーは、開いているときは「ファイル / 目次」右端の閉じるボタン、閉じた後はタブバー左端のボタンで開閉します。
  フォルダを開いていない間は表示されません。
- **Android 版**では、右上のメニューから「ファイルを開く」「フォルダを開く（ツリー）」を選び、
  左上の `≡` でツリー / アウトラインを開きます。
- デスクトップ版の引数なし起動は、既定で「最近のアクセス」を表示します（設定で空の画面にも変更可）。
- デスクトップ版のテキスト選択は、ドラッグ／`Shift+クリック`拡張／ダブルクリック単語／トリプルクリック行に対応しています。

### タスクリスト

- [x] GitHub 互換 GFM
- [x] 数式（KaTeX 0.19.1）
- [x] Mermaid 図（mermaid.js 12.4.0）
- [ ] あなたの Markdown を開いて読む

### テーブル

| 機能 | エンジン | オフライン |
| :--- | :------: | ---------: |
| Markdown | `qmdv-core` (Rust) | はい |
| シンタックスハイライト | `qmdv-highlight` (syntect) | はい |
| 数式 | KaTeX 0.19.1 | はい |
| 図 | mermaid.js 12.4.0 | はい |

### コード

```rust
fn main() {
    let title = "qmdv";
    println!("{title}: 軽量 Markdown ビューア");
}
```

```kotlin
textView.setOnClickListener {
    openDocumentLauncher.launch(arrayOf("*/*"))
}
```

### 数式

インライン: $e^{i\pi} + 1 = 0$、$\sum_{k=1}^{n} k = \frac{n(n+1)}{2}$

$$
\frac{1}{\sqrt{2\pi\sigma^2}} \exp\left(-\frac{(x-\mu)^2}{2\sigma^2}\right)
$$

### Mermaid

```mermaid
flowchart LR
    A[Markdown] --> B{Rust}
    B -->|GFM| C[HTML]
    B -->|数式| D[KaTeX]
    B -->|図| E[mermaid.js]
    C --> F[Android WebView]
    D --> F
    E --> F
```

### 引用とアラート

> [!TIP]
> ツールバーまたはメニューの「ファイルを開く」から Markdown / コードを追加できます。

> [!WARNING]
> このアプリは閲覧専用です。編集内容を保存する機能はありません。

<details>
<summary>GitHub 互換 HTML の例</summary>

- `<kbd>` キー表示: <kbd>Ctrl</kbd> + <kbd>F</kbd>
- 上付き・下付き: E = mc<sup>2</sup>、H<sub>2</sub>O
- `details` / `summary` はこのように折りたたまれます

</details>

脚注の例です[^1]。

[^1]: 脚注は参照リンクと末尾の定義セクションに自動で変換されます。

---

*Happy reading!*
