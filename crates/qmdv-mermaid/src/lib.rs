//! qmdv-mermaid: pure-Rust Mermaid diagram parser and layout engine.
//!
//! Phase 4 will add flowchart / sequence / state / class / ER / pie / gantt
//! parsing and automatic layout. No JS runtime. Unsupported syntax falls back
//! to a highlighted code block. Window-free and testable without a display.

#[cfg(test)]
mod tests {
    #[test]
    fn mermaid_module_smoke() {
        assert_eq!(2 + 2, 4);
    }
}
