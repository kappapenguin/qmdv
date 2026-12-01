# LaTeX 数式サンプル（Phase 4a）

インライン数式は本文と同じ行のベースラインに揃います。オイラーの等式 $e^{i\pi} + 1 = 0$ は有名です。

ギリシャ文字 $\alpha, \beta, \gamma, \Delta, \Omega$ と演算子 $\times, \pm, \leq, \geq, \neq, \approx, \to, \infty$ も表示できます。

分数と根号: $\frac{a+b}{2}$ と $\sqrt{x^2 + y^2}$、$n$ 乗根 $\sqrt[3]{8} = 2$。

## ディスプレイ数式

$$
e^{i\pi} + 1 = 0
$$

$$
\frac{1}{2} + \frac{3}{4} = \frac{5}{4}
$$

$$
\sqrt{a^2 + b^2} = c
$$

$$
\sum_{i=1}^{n} i = \frac{n(n+1)}{2}, \qquad \prod_{k=1}^{n} k = n!
$$

$$
\int_{0}^{1} x^2 \, dx = \frac{1}{3}, \qquad \lim_{x \to 0} \frac{\sin x}{x} = 1
$$

$$
\left( \frac{a}{b} \right) \left[ \frac{c}{d} \right] \left\{ \frac{e}{f} \right\}
$$

$$
\begin{pmatrix} a & b \\ c & d \end{pmatrix}
\quad
\begin{bmatrix} 1 & 0 \\ 0 & 1 \end{bmatrix}
\quad
\begin{vmatrix} x & y \\ z & w \end{vmatrix}
$$

$$
f(x) = \begin{cases} x^2 & x \geq 0 \\ -x & x < 0 \end{cases}
$$

## 本家 KaTeX ならではの表現（Phase 4c）

$$
\begin{aligned}
(a+b)^2 &= a^2 + 2ab + b^2 \\
(a-b)^2 &= a^2 - 2ab + b^2 \\
a^2 - b^2 &= (a+b)(a-b)
\end{aligned}
$$

$$
\binom{n}{k} = \frac{n!}{k!\,(n-k)!}, \qquad
\underbrace{a + b + \cdots + z}_{26\ \text{文字}}
$$

$$
\operatorname{sinc}(x) = \frac{\sin x}{x}, \qquad
\sum_{\substack{1 \le i \le n \\ i \ne j}} a_i b_j
$$

$$
\overbrace{x + y}^{\text{和}} \quad \text{と} \quad
\underbrace{u \times v}_{\text{積}} \quad \text{の組み合わせ}
$$

アクセント: $\hat{x}$, $\bar{y}$, $\vec{v}$, $\tilde{z}$。

## 数式コードフェンス

```math
\frac{\partial f}{\partial x} = \lim_{h \to 0} \frac{f(x+h) - f(x)}{h}
```

```latex
\nabla \cdot \vec{E} = \frac{\rho}{\varepsilon_0}
```

## 日本語との混在

日本語の文章中に $\sum_{i=0}^{n} a_i$ や $\int_0^\infty e^{-x} dx$ を埋め込んでも、行の高さは数式に合わせて確保されます。

- リスト項目内の数式: $a^2 + b^2 = c^2$
- ベクトル: $\vec{a} \cdot \vec{b} = |\vec{a}||\vec{b}|\cos\theta$

通常のテキストは数式の前後で折り返されます。以上でサンプルは終わりです。
