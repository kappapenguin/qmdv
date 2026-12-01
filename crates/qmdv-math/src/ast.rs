//! Math AST shared by the parser and the layout engine.
//!
//! The tree is deliberately small and owned so it can be built once per
//! formula and laid out with a pluggable text measurer. Coordinates in the
//! layout (`crate::layout`) are relative to the formula baseline, with Y
//! growing downwards.

use std::fmt;

/// Text shape used when measuring a symbol or a styled group.
///
/// `Normal` is the parser's default; layout turns alphabetic symbols into
/// italic automatically (like TeX math mode does), while `Text` always stays
/// upright.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MathStyle {
    #[default]
    Normal,
    Bold,
    Italic,
    Roman,
    Text,
}

impl MathStyle {
    /// Whether glyphs in this style should be slanted.
    pub fn is_italic(self) -> bool {
        matches!(self, MathStyle::Italic)
    }

    /// Whether glyphs in this style should be bold.
    pub fn is_bold(self) -> bool {
        matches!(self, MathStyle::Bold)
    }
}

/// A symbol produced by the parser.
///
/// Single characters cover Greek letters, operators and plain math letters;
/// multi-character text is used for function names and unknown commands so a
/// document can never make the renderer panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Symbol {
    Char(char),
    Text(String),
}

impl Symbol {
    pub fn text(&self) -> String {
        match self {
            Symbol::Char(c) => c.to_string(),
            Symbol::Text(text) => text.clone(),
        }
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Symbol::Char(c) => write!(f, "{c}"),
            Symbol::Text(text) => write!(f, "{text}"),
        }
    }
}

/// Accent decorations (`\hat`, `\bar`, `\vec`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccentKind {
    Hat,
    Bar,
    Vec,
    Tilde,
    Dot,
    Ddot,
    Overline,
}

impl AccentKind {
    /// Glyph drawn above the body (rules handle `Bar` / `Overline`).
    pub fn glyph(self) -> &'static str {
        match self {
            AccentKind::Hat => "\u{02c6}",
            AccentKind::Bar | AccentKind::Overline => "",
            AccentKind::Vec => "\u{2192}",
            AccentKind::Tilde => "\u{02dc}",
            AccentKind::Dot => "\u{02d9}",
            AccentKind::Ddot => "\u{00a8}",
        }
    }
}

/// A parsed math expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// A horizontal sequence of expressions (also used for empty groups).
    Seq(Vec<Expr>),
    /// A single symbol.
    Symbol(Symbol),
    /// `\frac{num}{den}` / `\dfrac` / `\tfrac`.
    Frac { num: Box<Expr>, den: Box<Expr> },
    /// `\sqrt{body}` or `\sqrt[index]{body}`.
    Sqrt {
        index: Option<Box<Expr>>,
        body: Box<Expr>,
    },
    /// Sub/superscript. Big operators keep their limits in [`Expr::BigOp`]
    /// instead, so this only carries ordinary bases.
    Script {
        base: Box<Expr>,
        sub: Option<Box<Expr>>,
        sup: Option<Box<Expr>>,
    },
    /// A `matrix` / `pmatrix` / `bmatrix` / `vmatrix` / `cases` environment.
    /// Rows contain cells, each cell contains a sequence of expressions.
    Matrix {
        env: String,
        rows: Vec<Vec<Vec<Expr>>>,
    },
    /// `\left…\right` with automatically stretched delimiters.
    Delim {
        left: String,
        right: String,
        body: Box<Expr>,
    },
    /// `\sum`, `\int`, `\lim`, … with optional limits.
    BigOp {
        op: char,
        lower: Option<Box<Expr>>,
        upper: Option<Box<Expr>>,
    },
    /// `\hat{…}`, `\bar{…}`, `\vec{…}`, `\tilde{…}`, …
    Accent { kind: AccentKind, body: Box<Expr> },
    /// `\mathbf{…}`, `\mathrm{…}`, `\text{…}` style wrappers.
    Styled { style: MathStyle, body: Box<Expr> },
    /// `\text{…}` content (kept upright, spaces preserved).
    Text(String),
    /// Explicit horizontal space (`\,`, `\;`, `\quad`, …) in em units.
    Space(f32),
}

impl Expr {
    /// Convenience constructor for a sequence, flattening nested sequences.
    pub fn sequence(mut items: Vec<Expr>) -> Expr {
        if items.len() == 1 {
            items.pop().unwrap_or_else(|| Expr::Seq(Vec::new()))
        } else {
            Expr::Seq(items)
        }
    }

    /// Append a child to a sequence (helper used by the parser).
    pub fn push(&mut self, child: Expr) {
        match self {
            Expr::Seq(items) => items.push(child),
            other => {
                let previous = std::mem::replace(other, Expr::Seq(Vec::new()));
                if let Expr::Seq(items) = other {
                    items.push(previous);
                    items.push(child);
                }
            }
        }
    }

    /// Plain-text projection used by search indexing / diagnostics.
    ///
    /// Fractions become `num/den`, roots `sqrt(body)`, scripts `base_sub^sup`
    /// and matrices join cells with spaces and rows with `;`.
    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        self.write_plain(&mut out);
        out
    }

    fn write_plain(&self, out: &mut String) {
        match self {
            Expr::Seq(items) => {
                for item in items {
                    item.write_plain(out);
                }
            }
            Expr::Symbol(symbol) => out.push_str(&symbol.text()),
            Expr::Frac { num, den } => {
                num.write_plain(out);
                out.push('/');
                den.write_plain(out);
            }
            Expr::Sqrt { index, body } => {
                out.push_str("sqrt(");
                if let Some(index) = index {
                    index.write_plain(out);
                    out.push(',');
                }
                body.write_plain(out);
                out.push(')');
            }
            Expr::Script { base, sub, sup } => {
                base.write_plain(out);
                if let Some(sub) = sub {
                    out.push('_');
                    sub.write_plain(out);
                }
                if let Some(sup) = sup {
                    out.push('^');
                    sup.write_plain(out);
                }
            }
            Expr::Matrix { rows, .. } => {
                for (r, row) in rows.iter().enumerate() {
                    if r > 0 {
                        out.push_str("; ");
                    }
                    for (c, cell) in row.iter().enumerate() {
                        if c > 0 {
                            out.push(' ');
                        }
                        for expr in cell {
                            expr.write_plain(out);
                        }
                    }
                }
            }
            Expr::Delim { left, body, right } => {
                out.push_str(left);
                body.write_plain(out);
                out.push_str(right);
            }
            Expr::BigOp { op, lower, upper } => {
                out.push_str(big_op_text(*op));
                if let Some(lower) = lower {
                    out.push('_');
                    lower.write_plain(out);
                }
                if let Some(upper) = upper {
                    out.push('^');
                    upper.write_plain(out);
                }
            }
            Expr::Accent { body, .. } => body.write_plain(out),
            Expr::Styled { body, .. } => body.write_plain(out),
            Expr::Text(text) => out.push_str(text),
            Expr::Space(factor) => {
                if *factor > 0.0 {
                    out.push(' ');
                }
            }
        }
    }
}

/// Display text of a big operator (sentinel characters for named operators).
pub fn big_op_text(op: char) -> &'static str {
    match op {
        'L' => "lim",
        'M' => "max",
        'N' => "min",
        'S' => "sup",
        'I' => "inf",
        '\u{2211}' => "\u{2211}",
        '\u{222b}' => "\u{222b}",
        '\u{222c}' => "\u{222c}",
        '\u{222d}' => "\u{222d}",
        '\u{222e}' => "\u{222e}",
        '\u{220f}' => "\u{220f}",
        '\u{2210}' => "\u{2210}",
        '\u{22c3}' => "\u{22c3}",
        '\u{22c2}' => "\u{22c2}",
        '\u{2a01}' => "\u{2a01}",
        '\u{2a02}' => "\u{2a02}",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_projection_covers_the_ast() {
        let expr = Expr::Seq(vec![
            Expr::Symbol(Symbol::Char('x')),
            Expr::Script {
                base: Box::new(Expr::Symbol(Symbol::Char('a'))),
                sub: Some(Box::new(Expr::Symbol(Symbol::Char('i')))),
                sup: Some(Box::new(Expr::Symbol(Symbol::Char('2')))),
            },
            Expr::Frac {
                num: Box::new(Expr::Symbol(Symbol::Char('1'))),
                den: Box::new(Expr::Symbol(Symbol::Char('2'))),
            },
            Expr::Text(" ok".to_owned()),
        ]);
        assert_eq!(expr.to_plain_text(), "xa_i^21/2 ok");
    }

    #[test]
    fn big_operator_names_are_looked_up() {
        assert_eq!(big_op_text('L'), "lim");
        assert_eq!(big_op_text('\u{2211}'), "\u{2211}");
        assert_eq!(big_op_text('?'), "");
    }
}
