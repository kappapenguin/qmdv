# qmdv へようこそ

**qmdv**（Quick Markdown Viewer）は、Markdown とコードを読むためだけに作られた
軽量なビューアです。このアプリは **読み取り専用** で、ファイルを書き換えません。

> [!NOTE]
> Mermaid と KaTeX はアプリに同梱されたオフライン版で描画されます。
> 表示のためにネットワークへアクセスすることはありません。

## できること

- タブごとにスクロール位置・アウトライン・検索語を保持
- SAF（ストレージアクセスフレームワーク）のフォルダをツリー表示
- 見出しアウトラインからワンタップでジャンプ
- ドキュメント内検索（前 / 次の一致へ移動）
- GitHub 風の Light / Dark テーマ（ツールバーのボタンで切替）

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

```mermaid
sequenceDiagram
    participant U as ユーザー
    participant A as qmdv
    participant R as Rust
    U->>A: ファイルを開く
    A->>R: renderMarkdownJson()
    R-->>A: { html, toc }
    A-->>U: オフライン表示
```

### 引用とアラート

> [!TIP]
> ツールバーの＋ボタン、または「ファイルを開く」から Markdown / コードを追加できます。

> [!WARNING]
> このアプリは閲覧専用です。編集内容を保存する機能はありません。

<details>
<summary>GitHub 互換 HTML の例</summary>

- `<kbd>` キー表示: <kbd>Ctrl</kbd> + <kbd>F</kbd>
- 上付き・下付き: E = mc<sup>2</sup>、H<sub>2</sub>O
- `details` / `summary` はこのように折りたたまれます

</details>

## 使い方

1. 右上のメニューから **「フォルダを開く（ツリー）」** を選ぶ
2. フォルダ内の `.md` やコードファイルをタップして新しいタブで開く
3. ドロワーの **「アウトライン」** で見出し一覧に切り替える
4. 虫めがねアイコンでドキュメント内検索

脚注の例です[^1]。

[^1]: 脚注は参照リンクと末尾の定義セクションに自動で変換されます。

---

*Happy reading!*
