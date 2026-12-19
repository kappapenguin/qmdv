//! Recursive-descent LaTeX math parser.
//!
//! The parser is deliberately forgiving: unknown commands become plain text
//! symbols instead of failing, so a document can never make the viewer panic.
//! Structural problems (an unclosed group, a `\left` without `\right`, …) are
//! reported through [`MathError`] and the renderer falls back to showing the
//! raw TeX.

use std::fmt;

use crate::ast::{AccentKind, Expr, MathStyle, Symbol};

/// A parse error with the character offset where it was detected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathError {
    pub message: String,
    pub position: usize,
}

impl MathError {
    fn new(message: impl Into<String>, position: usize) -> Self {
        Self {
            message: message.into(),
            position,
        }
    }

    /// Nested groups/commands exceeded [`MAX_DEPTH`].
    pub fn too_deep(position: usize) -> Self {
        Self::new("expression nesting is too deep", position)
    }

    /// Whether this error is the recursion-depth guard.
    pub fn is_too_deep(&self) -> bool {
        self.message == "expression nesting is too deep"
    }
}

impl fmt::Display for MathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at character {})", self.message, self.position)
    }
}

impl std::error::Error for MathError {}

/// Parse one LaTeX math expression.
pub fn parse(input: &str) -> Result<Expr, MathError> {
    let mut parser = Parser::new(input);
    let expr = parser.parse_list(Stop::None)?;
    parser.skip_whitespace();
    if !parser.at_end() {
        return Err(MathError::new("unexpected trailing input", parser.pos));
    }
    Ok(expr)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    None,
    Brace,
    Bracket,
    Right,
    Matrix,
}

/// Maximum recursion depth of the parser (and, consequently, of the AST).
/// Deeply nested input is rejected instead of overflowing the stack.
pub const MAX_DEPTH: usize = 64;

struct Parser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn new(input: &str) -> Self {
        Self {
            chars: input.chars().collect(),
            pos: 0,
            depth: 0,
        }
    }

    /// Enter one recursion level, or fail once [`MAX_DEPTH`] is exceeded.
    fn enter(&mut self) -> Result<(), MathError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            Err(MathError::too_deep(self.pos))
        } else {
            Ok(())
        }
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn at_end(&self) -> bool {
        self.pos >= self.chars.len()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(ch) if ch.is_whitespace()) {
            self.pos += 1;
        }
    }

    fn expect_char(&mut self, expected: char) -> Result<(), MathError> {
        self.skip_whitespace();
        match self.bump() {
            Some(ch) if ch == expected => Ok(()),
            Some(ch) => Err(MathError::new(
                format!("expected `{expected}`, found `{ch}`"),
                self.pos.saturating_sub(1),
            )),
            None => Err(MathError::new(
                format!("expected `{expected}`, found end of input"),
                self.pos,
            )),
        }
    }

    /// True when the next token is `\name` (and the name does not continue).
    fn command_ahead(&self, name: &str) -> bool {
        if self.peek() != Some('\\') {
            return false;
        }
        let mut index = self.pos + 1;
        for expected in name.chars() {
            if self.chars.get(index) != Some(&expected) {
                return false;
            }
            index += 1;
        }
        let last_is_letter = name
            .chars()
            .last()
            .is_some_and(|ch| ch.is_ascii_alphabetic());
        !matches!(self.chars.get(index), Some(ch) if last_is_letter && ch.is_ascii_alphabetic())
    }

    fn consume_command(&mut self, name: &str) {
        // backslash + command name
        self.pos += 1 + name.chars().count();
    }

    fn starts_linebreak(&self) -> bool {
        self.peek() == Some('\\') && self.peek_at(1) == Some('\\')
    }

    fn at_stop(&self, stop: Stop) -> bool {
        if self.at_end() {
            return true;
        }
        match stop {
            Stop::None => false,
            Stop::Brace => self.peek() == Some('}'),
            Stop::Bracket => self.peek() == Some(']'),
            Stop::Right => self.command_ahead("right"),
            Stop::Matrix => {
                self.peek() == Some('&') || self.starts_linebreak() || self.command_ahead("end")
            }
        }
    }

    fn parse_list(&mut self, stop: Stop) -> Result<Expr, MathError> {
        self.enter()?;
        let result = self.parse_list_inner(stop);
        self.leave();
        result
    }

    fn parse_list_inner(&mut self, stop: Stop) -> Result<Expr, MathError> {
        let mut items: Vec<Expr> = Vec::new();
        loop {
            self.skip_whitespace();
            if self.at_stop(stop) {
                break;
            }
            if self.starts_linebreak() {
                // Math-mode line breaks outside a matrix are visual no-ops.
                self.pos += 2;
                continue;
            }
            if stop != Stop::Matrix && self.peek() == Some('&') {
                self.pos += 1;
                items.push(Expr::Symbol(Symbol::Char('&')));
                continue;
            }
            let atom = self.parse_scripted()?;
            items.push(atom);
        }
        Ok(Expr::sequence(items))
    }

    fn parse_scripted(&mut self) -> Result<Expr, MathError> {
        let base = self.parse_atom()?;
        let mut sub: Option<Expr> = None;
        let mut sup: Option<Expr> = None;
        loop {
            self.skip_whitespace();
            match self.peek() {
                Some('^') => {
                    self.pos += 1;
                    let argument = self.parse_argument()?;
                    sup = Some(merge(sup.take(), argument));
                }
                Some('_') => {
                    self.pos += 1;
                    let argument = self.parse_argument()?;
                    sub = Some(merge(sub.take(), argument));
                }
                Some('\'') => {
                    self.pos += 1;
                    sup = Some(merge(sup.take(), Expr::Symbol(Symbol::Char('\u{2032}'))));
                }
                _ => break,
            }
        }
        if sub.is_none() && sup.is_none() {
            return Ok(base);
        }
        Ok(attach_scripts(base, sub, sup))
    }

    fn parse_argument(&mut self) -> Result<Expr, MathError> {
        self.skip_whitespace();
        if self.peek() == Some('{') {
            self.pos += 1;
            let inner = self.parse_list(Stop::Brace)?;
            self.expect_char('}')?;
            Ok(inner)
        } else {
            self.parse_atom()
        }
    }

    fn parse_atom(&mut self) -> Result<Expr, MathError> {
        self.enter()?;
        let result = self.parse_atom_inner();
        self.leave();
        result
    }

    fn parse_atom_inner(&mut self) -> Result<Expr, MathError> {
        self.skip_whitespace();
        let position = self.pos;
        let Some(ch) = self.bump() else {
            return Err(MathError::new("unexpected end of input", position));
        };
        match ch {
            '{' => {
                let inner = self.parse_list(Stop::Brace)?;
                self.expect_char('}')?;
                Ok(inner)
            }
            '}' => Ok(Expr::Symbol(Symbol::Char('}'))),
            '\\' => {
                self.pos -= 1;
                self.parse_command()
            }
            '^' | '_' => Err(MathError::new("script without a base", position)),
            '~' => Ok(Expr::Space(0.25)),
            '\'' => Ok(Expr::Symbol(Symbol::Char('\u{2032}'))),
            _ => Ok(Expr::Symbol(Symbol::Char(ch))),
        }
    }

    fn read_command_name(&mut self) -> String {
        let mut name = String::new();
        if self.peek() != Some('\\') {
            return name;
        }
        self.pos += 1;
        match self.peek() {
            Some(ch) if ch.is_ascii_alphabetic() => {
                while let Some(ch) = self.peek() {
                    if ch.is_ascii_alphabetic() {
                        name.push(ch);
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
            }
            Some(ch) => {
                name.push(ch);
                self.pos += 1;
            }
            None => {}
        }
        name
    }

    fn parse_command(&mut self) -> Result<Expr, MathError> {
        self.enter()?;
        let result = self.parse_command_inner();
        self.leave();
        result
    }

    fn parse_command_inner(&mut self) -> Result<Expr, MathError> {
        let start = self.pos;
        let name = self.read_command_name();
        let command = name.as_str();

        if let Some(ch) = symbol_command(command) {
            return Ok(Expr::Symbol(Symbol::Char(ch)));
        }
        if let Some(op) = big_operator(command) {
            return Ok(Expr::BigOp {
                op,
                lower: None,
                upper: None,
            });
        }
        if is_function_name(command) {
            return Ok(Expr::Seq(vec![
                Expr::Styled {
                    style: MathStyle::Roman,
                    body: Box::new(Expr::Text(command.to_owned())),
                },
                Expr::Space(0.166),
            ]));
        }

        match command {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_argument()?;
                let den = self.parse_argument()?;
                Ok(Expr::Frac {
                    num: Box::new(num),
                    den: Box::new(den),
                })
            }
            "sqrt" => {
                self.skip_whitespace();
                let index = if self.peek() == Some('[') {
                    self.pos += 1;
                    let index = self.parse_list(Stop::Bracket)?;
                    self.expect_char(']')?;
                    Some(Box::new(index))
                } else {
                    None
                };
                let body = self.parse_argument()?;
                Ok(Expr::Sqrt {
                    index,
                    body: Box::new(body),
                })
            }
            "left" => {
                let left = self.parse_delimiter()?;
                let body = self.parse_list(Stop::Right)?;
                if !self.command_ahead("right") {
                    return Err(MathError::new(
                        "`\\left` without a matching `\\right`",
                        start,
                    ));
                }
                self.consume_command("right");
                let right = self.parse_delimiter()?;
                Ok(Expr::Delim {
                    left,
                    right,
                    body: Box::new(body),
                })
            }
            "begin" => {
                let env = self.read_raw_group()?;
                self.parse_environment(env)
            }
            "end" => {
                // A stray `\end` becomes visible text rather than an error.
                Ok(Expr::Symbol(Symbol::Text("\\end".to_owned())))
            }
            "text" | "textrm" | "textnormal" => Ok(Expr::Text(self.read_raw_group()?)),
            "operatorname" => Ok(Expr::Styled {
                style: MathStyle::Roman,
                body: Box::new(Expr::Text(self.read_raw_group()?)),
            }),
            "textbf" | "mathbf" | "bm" => self.styled_argument(MathStyle::Bold),
            "textit" | "mathit" => self.styled_argument(MathStyle::Italic),
            "mathrm" | "mathnormal" | "mathbb" | "mathcal" | "mathfrak" | "mathsf" | "mathtt" => {
                self.styled_argument(MathStyle::Roman)
            }
            "overline" => self.accent(AccentKind::Overline),
            "bar" => self.accent(AccentKind::Bar),
            "hat" | "widehat" => self.accent(AccentKind::Hat),
            "vec" => self.accent(AccentKind::Vec),
            "tilde" | "widetilde" => self.accent(AccentKind::Tilde),
            "dot" => self.accent(AccentKind::Dot),
            "ddot" => self.accent(AccentKind::Ddot),
            "phantom" | "hphantom" | "vphantom" => {
                let _ = self.parse_argument()?;
                Ok(Expr::Space(0.5))
            }
            "not" => Ok(Expr::Symbol(Symbol::Char('\u{0338}'))),
            "quad" => Ok(Expr::Space(1.0)),
            "qquad" => Ok(Expr::Space(2.0)),
            "enspace" => Ok(Expr::Space(0.5)),
            "thinspace" => Ok(Expr::Space(0.166)),
            "medspace" => Ok(Expr::Space(0.222)),
            "thickspace" => Ok(Expr::Space(0.277)),
            "negthinspace" => Ok(Expr::Space(-0.166)),
            " " | "\u{00a0}" | "nobreakspace" => Ok(Expr::Space(0.25)),
            "," => Ok(Expr::Space(0.166)),
            ";" => Ok(Expr::Space(0.277)),
            ":" | ">" => Ok(Expr::Space(0.222)),
            "!" => Ok(Expr::Space(-0.166)),
            "\\" | "newline" | "cr" => Ok(Expr::Space(0.0)),
            "displaystyle" | "textstyle" | "scriptstyle" | "scriptscriptstyle" | "limits"
            | "nolimits" => Ok(Expr::Seq(Vec::new())),
            "{" => Ok(Expr::Symbol(Symbol::Char('{'))),
            "}" => Ok(Expr::Symbol(Symbol::Char('}'))),
            "%" => Ok(Expr::Symbol(Symbol::Char('%'))),
            "$" => Ok(Expr::Symbol(Symbol::Char('$'))),
            "&" => Ok(Expr::Symbol(Symbol::Char('&'))),
            "#" => Ok(Expr::Symbol(Symbol::Char('#'))),
            "_" => Ok(Expr::Symbol(Symbol::Char('_'))),
            "|" => Ok(Expr::Symbol(Symbol::Char('\u{2016}'))),
            _ => Ok(Expr::Symbol(Symbol::Text(format!("\\{name}")))),
        }
    }

    fn styled_argument(&mut self, style: MathStyle) -> Result<Expr, MathError> {
        let body = self.parse_argument()?;
        Ok(Expr::Styled {
            style,
            body: Box::new(body),
        })
    }

    fn accent(&mut self, kind: AccentKind) -> Result<Expr, MathError> {
        let body = self.parse_argument()?;
        Ok(Expr::Accent {
            kind,
            body: Box::new(body),
        })
    }

    fn read_raw_group(&mut self) -> Result<String, MathError> {
        self.skip_whitespace();
        if self.peek() != Some('{') {
            return Err(MathError::new("expected `{`", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        let mut depth = 1usize;
        while let Some(ch) = self.bump() {
            match ch {
                '{' => {
                    depth += 1;
                    out.push(ch);
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                    out.push(ch);
                }
                '\\' => {
                    if let Some(escaped) = self.bump() {
                        match escaped {
                            '\\' | '{' | '}' | '%' | '$' | '&' | '#' | '_' => out.push(escaped),
                            ' ' => out.push(' '),
                            other => {
                                out.push('\\');
                                out.push(other);
                            }
                        }
                    }
                }
                _ => out.push(ch),
            }
        }
        Err(MathError::new("unclosed group in text", self.pos))
    }

    fn parse_delimiter(&mut self) -> Result<String, MathError> {
        self.skip_whitespace();
        match self.peek() {
            None => Err(MathError::new("missing delimiter", self.pos)),
            Some('.') => {
                self.pos += 1;
                Ok(String::new())
            }
            Some('\\') => {
                let name = self.read_command_name();
                Ok(match name.as_str() {
                    "{" => "{".to_owned(),
                    "}" => "}".to_owned(),
                    "|" => "\u{2016}".to_owned(),
                    "langle" => "\u{27e8}".to_owned(),
                    "rangle" => "\u{27e9}".to_owned(),
                    "lceil" => "\u{2308}".to_owned(),
                    "rceil" => "\u{2309}".to_owned(),
                    "lfloor" => "\u{230a}".to_owned(),
                    "rfloor" => "\u{230b}".to_owned(),
                    "vert" => "|".to_owned(),
                    "Vert" => "\u{2016}".to_owned(),
                    "backslash" => "\\".to_owned(),
                    other => format!("\\{other}"),
                })
            }
            Some(ch) => {
                self.pos += 1;
                Ok(ch.to_string())
            }
        }
    }

    fn parse_environment(&mut self, env: String) -> Result<Expr, MathError> {
        self.enter()?;
        let result = self.parse_environment_inner(env);
        self.leave();
        result
    }

    fn parse_environment_inner(&mut self, env: String) -> Result<Expr, MathError> {
        let mut rows: Vec<Vec<Vec<Expr>>> = Vec::new();
        let mut row: Vec<Vec<Expr>> = Vec::new();
        loop {
            let cell = self.parse_list(Stop::Matrix)?;
            row.push(sequence_to_vec(cell));
            self.skip_whitespace();
            if self.peek() == Some('&') {
                self.pos += 1;
                continue;
            }
            if self.starts_linebreak() {
                self.pos += 2;
                rows.push(std::mem::take(&mut row));
                continue;
            }
            if self.command_ahead("end") {
                self.consume_command("end");
                let name = self.read_raw_group()?;
                if name != env {
                    // Mismatched environment names are tolerated; the content
                    // is kept and the closing name only affects styling.
                    let _ = name;
                }
                rows.push(std::mem::take(&mut row));
                break;
            }
            // Missing `\end` / unknown token: keep what was parsed and stop so
            // the parser can never loop forever on malformed input.
            rows.push(std::mem::take(&mut row));
            break;
        }
        if rows.last().is_some_and(|row| row.is_empty()) && rows.len() > 1 {
            rows.pop();
        }
        if rows.is_empty() {
            rows.push(vec![Vec::new()]);
        }
        Ok(Expr::Matrix { env, rows })
    }
}

fn sequence_to_vec(expr: Expr) -> Vec<Expr> {
    match expr {
        Expr::Seq(items) => items,
        other => vec![other],
    }
}

fn merge(previous: Option<Expr>, next: Expr) -> Expr {
    match previous {
        Some(previous) => Expr::Seq(vec![previous, next]),
        None => next,
    }
}

fn attach_scripts(base: Expr, sub: Option<Expr>, sup: Option<Expr>) -> Expr {
    match base {
        Expr::BigOp { op, lower, upper } => Expr::BigOp {
            op,
            lower: merge_option(lower.map(|boxed| *boxed), sub).map(Box::new),
            upper: merge_option(upper.map(|boxed| *boxed), sup).map(Box::new),
        },
        other => Expr::Script {
            base: Box::new(other),
            sub: sub.map(Box::new),
            sup: sup.map(Box::new),
        },
    }
}

fn merge_option(previous: Option<Expr>, next: Option<Expr>) -> Option<Expr> {
    match (previous, next) {
        (Some(previous), Some(next)) => Some(merge(Some(previous), next)),
        (Some(previous), None) => Some(previous),
        (None, next) => next,
    }
}

fn symbol_command(name: &str) -> Option<char> {
    let greek = match name {
        "alpha" => 'α',
        "beta" => 'β',
        "gamma" => 'γ',
        "delta" => 'δ',
        "epsilon" => 'ϵ',
        "varepsilon" => 'ε',
        "zeta" => 'ζ',
        "eta" => 'η',
        "theta" => 'θ',
        "vartheta" => 'ϑ',
        "iota" => 'ι',
        "kappa" => 'κ',
        "varkappa" => 'ϰ',
        "lambda" => 'λ',
        "mu" => 'μ',
        "nu" => 'ν',
        "xi" => 'ξ',
        "omicron" => 'ο',
        "pi" => 'π',
        "varpi" => 'ϖ',
        "rho" => 'ρ',
        "varrho" => 'ϱ',
        "sigma" => 'σ',
        "varsigma" => 'ς',
        "tau" => 'τ',
        "upsilon" => 'υ',
        "phi" => 'ϕ',
        "varphi" => 'φ',
        "chi" => 'χ',
        "psi" => 'ψ',
        "omega" => 'ω',
        "Gamma" => 'Γ',
        "Delta" => 'Δ',
        "Theta" => 'Θ',
        "Lambda" => 'Λ',
        "Xi" => 'Ξ',
        "Pi" => 'Π',
        "Sigma" => 'Σ',
        "Upsilon" => 'Υ',
        "Phi" => 'Φ',
        "Psi" => 'Ψ',
        "Omega" => 'Ω',
        _ => return operator_command(name),
    };
    Some(greek)
}

fn operator_command(name: &str) -> Option<char> {
    Some(match name {
        "times" => '×',
        "div" => '÷',
        "cdot" | "centerdot" => '·',
        "pm" => '±',
        "mp" => '∓',
        "leq" | "le" => '≤',
        "geq" | "ge" => '≥',
        "neq" | "ne" => '≠',
        "approx" => '≈',
        "equiv" => '≡',
        "sim" => '∼',
        "simeq" => '≃',
        "cong" => '≅',
        "propto" => '∝',
        "in" => '∈',
        "notin" => '∉',
        "ni" => '∋',
        "subset" => '⊂',
        "supset" => '⊃',
        "subseteq" => '⊆',
        "supseteq" => '⊇',
        "cup" => '∪',
        "cap" => '∩',
        "setminus" => '∖',
        "emptyset" | "varnothing" => '∅',
        "to" | "rightarrow" => '→',
        "leftarrow" => '←',
        "Rightarrow" => '⇒',
        "Leftarrow" => '⇐',
        "leftrightarrow" => '↔',
        "Leftrightarrow" => '⇔',
        "mapsto" => '↦',
        "uparrow" => '↑',
        "downarrow" => '↓',
        "infty" => '∞',
        "partial" => '∂',
        "nabla" => '∇',
        "forall" => '∀',
        "exists" => '∃',
        "nexists" => '∄',
        "neg" | "lnot" => '¬',
        "land" | "wedge" => '∧',
        "lor" | "vee" => '∨',
        "oplus" => '⊕',
        "otimes" => '⊗',
        "ast" => '∗',
        "star" => '⋆',
        "circ" => '∘',
        "bullet" => '•',
        "ldots" | "dots" | "dotsc" => '…',
        "cdots" => '⋯',
        "vdots" => '⋮',
        "ddots" => '⋱',
        "prime" => '′',
        "angle" => '∠',
        "perp" => '⊥',
        "parallel" => '∥',
        "mid" => '∣',
        "vert" => '|',
        "Vert" => '‖',
        "langle" => '⟨',
        "rangle" => '⟩',
        "lceil" => '⌈',
        "rceil" => '⌉',
        "lfloor" => '⌊',
        "rfloor" => '⌋',
        "backslash" => '\\',
        "hbar" => 'ℏ',
        "ell" => 'ℓ',
        "Re" => 'ℜ',
        "Im" => 'ℑ',
        "aleph" => 'ℵ',
        "checkmark" => '✓',
        "square" => '□',
        "triangle" => '△',
        "clubsuit" => '♣',
        "diamondsuit" => '♢',
        "heartsuit" => '♡',
        "spadesuit" => '♠',
        _ => return None,
    })
}

fn big_operator(name: &str) -> Option<char> {
    Some(match name {
        "sum" => '∑',
        "prod" => '∏',
        "coprod" => '∐',
        "int" => '∫',
        "iint" => '∬',
        "iiint" => '∭',
        "oint" => '∮',
        "bigcup" => '⋃',
        "bigcap" => '⋂',
        "bigoplus" => '⨁',
        "bigotimes" => '⨂',
        "lim" => 'L',
        "max" => 'M',
        "min" => 'N',
        "sup" => 'S',
        "inf" => 'I',
        _ => return None,
    })
}

fn is_function_name(name: &str) -> bool {
    matches!(
        name,
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "coth"
            | "log"
            | "ln"
            | "lg"
            | "exp"
            | "det"
            | "dim"
            | "ker"
            | "hom"
            | "arg"
            | "deg"
            | "gcd"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_greek_letters_and_operators() {
        let expr = parse(r"\alpha + \beta \leq \infty").expect("parse");
        assert_eq!(expr.to_plain_text(), "α+β≤∞");
        let Expr::Seq(items) = expr else {
            panic!("expected sequence");
        };
        assert!(
            items
                .iter()
                .any(|item| matches!(item, Expr::Symbol(Symbol::Char('α'))))
        );
    }

    #[test]
    fn parses_fractions_roots_and_scripts() {
        let expr = parse(r"\frac{1}{2} + x^{2} + \sqrt[3]{y}").expect("parse");
        let Expr::Seq(items) = &expr else {
            panic!("expected sequence");
        };
        assert!(items.iter().any(|item| matches!(item, Expr::Frac { .. })));
        assert!(items.iter().any(|item| matches!(item, Expr::Script { .. })));
        assert!(
            items
                .iter()
                .any(|item| matches!(item, Expr::Sqrt { index: Some(_), .. }))
        );
        assert_eq!(expr.to_plain_text(), "1/2+x^2+sqrt(3,y)");
    }

    #[test]
    fn sums_keep_their_limits_on_the_operator() {
        let expr = parse(r"\sum_{i=0}^{n} i").expect("parse");
        let Expr::Seq(items) = &expr else {
            panic!("expected sequence");
        };
        let Expr::BigOp { op, lower, upper } = &items[0] else {
            panic!("expected big operator: {:?}", items[0]);
        };
        assert_eq!(*op, '∑');
        assert!(lower.is_some() && upper.is_some());
    }

    #[test]
    fn parses_left_right_and_matrices() {
        let expr = parse(r"\left( \frac{a}{b} \right)").expect("parse");
        assert!(matches!(expr, Expr::Delim { .. }));
        let expr = parse(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}").expect("parse");
        let Expr::Matrix { env, rows } = expr else {
            panic!("expected matrix");
        };
        assert_eq!(env, "pmatrix");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[1].len(), 2);
    }

    #[test]
    fn parses_text_accents_and_unknown_commands_safely() {
        let expr = parse(r"\hat{x} \text{ hello } \unknowncmd").expect("parse");
        let text = expr.to_plain_text();
        assert!(text.starts_with('x'));
        assert!(text.contains(" hello "));
        assert!(text.contains("\\unknowncmd"));
        assert!(parse(r"\begin{cases} x & x>0 \\ 0 & \text{else} \end{cases}").is_ok());
    }

    #[test]
    fn errors_are_reported_for_unbalanced_constructs() {
        assert!(parse(r"\frac{1}{2").is_err());
        assert!(parse(r"\left( x").is_err());
        // Malformed input never panics.
        for input in ["", "{", "}", "^", "_", r"\sqrt[", r"\begin{", r"\end{x}"] {
            let _ = parse(input);
        }
    }

    #[test]
    fn plain_symbols_and_spacing_parse() {
        let expr = parse("a b\\,c").expect("parse");
        assert_eq!(expr.to_plain_text(), "ab c");
    }

    #[test]
    fn nested_groups_and_double_scripts_are_parsed() {
        let expr = parse("x^{a_{i}}").expect("parse");
        let Expr::Script { sup: Some(sup), .. } = expr else {
            panic!("expected script");
        };
        assert!(matches!(*sup, Expr::Script { .. }));
    }

    #[test]
    fn deeply_nested_input_is_rejected_instead_of_overflowing_the_stack() {
        let braces = format!("{}x{}", "{".repeat(2_000), "}".repeat(2_000));
        let error = parse(&braces).expect_err("2000 nested braces must be rejected");
        assert!(error.is_too_deep(), "unexpected error: {error}");

        let mut frac = String::new();
        for _ in 0..200 {
            frac.push_str("\\frac{");
        }
        frac.push('x');
        for _ in 0..200 {
            frac.push_str("}{y}");
        }
        assert!(parse(&frac).is_err(), "200-deep \\frac must be rejected");

        let mut scripts = String::from("x");
        for _ in 0..200 {
            scripts.push_str("^{x");
        }
        scripts.push_str(&"}".repeat(200));
        assert!(
            parse(&scripts).is_err(),
            "200-deep scripts must be rejected"
        );
    }
}
