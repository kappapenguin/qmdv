//! qmdv-math: pure-Rust LaTeX math parser and layout engine.
//!
//! The crate stays window-free and has no dependency on the renderer. It
//! parses a TeX subset into an owned AST ([`ast`]), lays the AST out with a
//! pluggable [`layout::TextMeasurer`] and returns positioned items that the
//! renderer rasterizes with `cosmic-text` + `tiny-skia`.
//!
//! Error handling is intentionally total: [`parser::parse`] returns
//! [`parser::MathError`] instead of panicking, and unknown commands are kept
//! as visible text so a malformed formula never crashes the viewer.

pub mod ast;
pub mod layout;
pub mod parser;

pub use ast::{big_op_text, AccentKind, Expr, MathStyle, Symbol};
pub use layout::{
    layout, layout_inline, layout_with_style, ApproxMeasurer, Item, LayoutStyle, MathBox,
    TextMeasurer, TextMetrics,
};
pub use parser::{parse, MathError};
