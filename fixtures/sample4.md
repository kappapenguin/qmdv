# Phase 3b-2 フィクスチャ

画像・HTML タグの描画確認用ドキュメントです。

## 画像

自然サイズの PNG（16×16）:

![サンプル PNG](assets/sample.png)

幅と高さを指定した HTML 画像:

<img src="assets/sample.png" alt="幅指定 PNG" width="120" height="80">

SVG（ラスタライズ表示）:

![サンプル SVG](assets/sample.svg)

存在しないファイル（エラープレースホルダ）:

![欠損画像](assets/missing.png)

リモート URL（ネットワークアクセス禁止のためプレースホルダ）:

![リモート画像](https://example.com/remote.png)

## details / summary

<details>
<summary>クリックで開く（初期状態は閉じている）</summary>

- 中身は **Markdown** として再パースされる
- `inline code` と [リンク](sample.md) も使える
- ネストした details:

<details>
<summary>内側の details</summary>

内側の本文です。

</details>

</details>

<details open>
<summary>最初から開いている details</summary>

この段落は最初から表示されています。

</details>

## インライン HTML

キー操作: <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>N</kbd>

上付き: E = mc<sup>2</sup> / 下付き: H<sub>2</sub>O

改行: 一行目<br>二行目<br/>三行目

スタイル: <b>太字</b>、<i>斜体</i>、<s>打ち消し</s>、<code>コード</code>、<a href="https://example.com">外部リンク</a>

安全でないタグ（非表示）: <script>alert("x")</script><style>body{display:none}</style>

未知のタグ: <custom-box>そのままテキスト表示</custom-box>

## 整列

<p align="center">中央寄せの段落</p>

<p align="right">右寄せの段落</p>

<div align="center">

div で囲んだ **中央寄せ** の Markdown。

</div>

<center>center タグの中央寄せ</center>

## HTML 見出しとテーブル

<h3>HTML の h3 見出し</h3>

| 項目 | 値 | 備考 |
| :-- | :-: | --: |
| 画像 | PNG / JPEG / WebP / GIF / SVG | 非同期デコード |
| キャッシュ | 共通 LRU | 10MB |
| HTML | details / kbd / sup / sub | GitHub 互換 |

---

以上。
