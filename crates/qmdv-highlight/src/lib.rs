//! qmdv-highlight: lazy-loaded syntax highlighting for code blocks and code files.
//!
//! Phase 3 will add `syntect`-based highlighting with lazy syntax-set loading.
//! This crate must stay window-free and testable without a display.

#[cfg(test)]
mod tests {
    #[test]
    fn highlight_module_smoke() {
        assert_eq!(2 + 2, 4);
    }
}
