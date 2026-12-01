//! qmdv-render: headless-testable layout & drawing engine for qmdv.
//!
//! Phase 1 will add the virtual-scrolling document layout and the
//! `tiny-skia` + `cosmic-text` drawing engine. This crate must remain
//! window-free (rendering into offscreen pixels) so layout and drawing logic
//! can be regression-tested without a display.

#[cfg(test)]
mod tests {
    #[test]
    fn render_module_smoke() {
        assert_eq!(2 + 2, 4);
    }
}
