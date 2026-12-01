//! qmdv-math: pure-Rust LaTeX math parser and layout engine.
//!
//! Phase 4 will add the parser (fractions, roots, scripts, matrices, greek
//! letters, operators) and box-based layout. No external processes, no JS.
//! This crate must stay window-free and testable without a display.

#[cfg(test)]
mod tests {
    #[test]
    fn math_module_smoke() {
        assert_eq!(2 + 2, 4);
    }
}
