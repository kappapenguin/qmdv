# Mermaid 図のサンプル

Phase 4b の表示確認用フィクスチャ。flowchart / sequence / state / pie / class / ER / gantt と、
不正な Mermaid ブロックのフォールバックを含む。

## フローチャート（TD・形状・ラベル付きエッジ）

```mermaid
flowchart TD
    Start([開始]) --> Check{入力は有効?}
    Check -->|はい| Process[処理を実行]
    Check -->|いいえ| Error[/エラー表示/]
    Process --> Save[(保存)]
    Save --> End((終了))
    Error --> End
    subgraph 検証グループ
        Check
        Process
    end
```

## フローチャート（LR・チェーン・点線・太線）

```mermaid
graph LR
    A[受付] --> B[審査] --> C[承認]
    A -.-> D[差し戻し]
    D ==> B
    C --> E((完了))
```

## シーケンス図

```mermaid
sequenceDiagram
    participant U as ユーザー
    participant A as アプリ
    participant S as サーバー
    U->>A: ファイルを開く
    A->>S: コンテンツ要求
    S-->>A: Markdown を返却
    Note right of A: ローカルで解析
    alt 図が含まれる
        A->>S: mermaid.js を要求
        S-->>A: SVG
    else 図がない
        A->>A: そのまま描画
    end
    loop スクロールごと
        A->>A: 可視範囲のみ整形
    end
    A-->>U: 画面に表示
```

## 状態遷移図

```mermaid
stateDiagram-v2
    [*] --> 待機
    待機 --> 読み込み : ファイルを開く
    読み込み --> 表示 : 解析完了
    読み込み --> エラー : 解析失敗
    表示 --> 待機 : 閉じる
    エラー --> 待機 : 再試行
    表示 --> [*]
```

## パイチャート

```mermaid
pie title 描画時間の内訳
    "レイアウト" : 40
    "ラスタライズ" : 35
    "フォント整形" : 20
    "その他" : 5
```

## クラス図

```mermaid
classDiagram
    class Document {
        +Vec~Block~ blocks
        +parse(text) Document
    }
    class Block {
        +usize id
        +BlockKind kind
    }
    class Renderer {
        +render(frame) f32
    }
    Document *-- Block : contains
    Renderer --> Document : reads
    Renderer --> Theme : uses
```

## ER 図

```mermaid
erDiagram
    CUSTOMER {
        string name
        string email
    }
    ORDER {
        int id
        date created_at
    }
    LINE_ITEM {
        int quantity
    }
    CUSTOMER ||--o{ ORDER : places
    ORDER ||--|{ LINE_ITEM : contains
```

## ガントチャート

```mermaid
gantt
    title qmdv 開発計画
    dateFormat YYYY-MM-DD
    section 設計
    要件定義 :req, 2024-01-01, 5d
    基本設計 :after req, 7d
    section 実装
    コア実装 : 2024-01-15, 10d
    レンダリング : 2024-01-22, 12d
    section 検証
    性能計測 : 2024-02-05, 4d
```

## 不正な Mermaid（フォールバック確認）

```mermaid
thisIsNotADiagram
    ??? --> !!!
```

上はパースに失敗するため、シンタックスハイライト付きコードブロックとエラーメッセージで表示される。
