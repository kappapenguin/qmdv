//! qmdv-mermaid: pure-Rust Mermaid diagram parser and layout engine.
//!
//! Supported diagrams (basic but functional):
//!
//! * `flowchart` / `graph` (TD/TB/LR/RL/BT, node shapes, labelled edges,
//!   chains, `subgraph … end` frames)
//! * `sequenceDiagram` (participants, messages, notes, `loop`/`alt`/`opt`/…)
//! * `stateDiagram-v2` (transitions, labels, start/end markers)
//! * `pie` (slices + legend)
//! * `classDiagram` (class boxes, members, basic relations)
//! * `erDiagram` (entities, attributes, cardinality labels)
//! * `gantt` (sections, tasks, relative dates / durations)
//!
//! The crate is window-free: the caller supplies a [`TextMeasurer`] and gets
//! resolution-independent geometry back. Malformed input never panics; a
//! [`MermaidError`] asks the renderer to fall back to a highlighted code block.

use std::fmt;

pub mod ast;
pub mod layout;
pub mod parser;

pub use crate::ast::*;
pub use crate::layout::{
    layout_diagram, scale_layout, ApproxMeasurer, DiagramLayout, GanttBar, GroupFrame, LayoutEdge,
    LayoutGroup, LayoutNode, LegendItem, Lifeline, PieGeometry, PieSliceGeom, PointF, RectF,
    TextMeasurer, TextRole, TextRun,
};
pub use crate::parser::parse;

/// A recoverable Mermaid parse/layout error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidError {
    message: String,
}

impl MermaidError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for MermaidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MermaidError {}

/// Parse and lay out a Mermaid source in one step.
pub fn layout_source(
    source: &str,
    measurer: &dyn TextMeasurer,
    font_px: f32,
) -> Result<DiagramLayout, MermaidError> {
    let diagram = parse(source)?;
    Ok(layout_diagram(&diagram, measurer, font_px))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockMeasurer;

    impl TextMeasurer for MockMeasurer {
        fn measure(&self, text: &str, size: f32, _bold: bool) -> (f32, f32) {
            (text.chars().count() as f32 * 0.5 * size, size * 1.25)
        }
    }

    const ALL_FIXTURES: &[&str] = &[
        "flowchart TD\nA[開始] --> B{判定}\nB -->|はい| C(処理)\nB -->|いいえ| D((終了))\n",
        "sequenceDiagram\nparticipant A\nparticipant B\nA->>B: hello\nB-->>A: world\n",
        "stateDiagram-v2\n[*] --> Idle\nIdle --> Run : start\nRun --> [*]\n",
        "pie title 割合\n\"A\": 30\n\"B\": 70\n",
        "classDiagram\nclass A {\n+field\n}\nclass B\nA <|-- B\n",
        "erDiagram\nCUSTOMER ||--o{ ORDER : places\n",
        "gantt\ntitle 計画\nsection 設計\nA : 2024-01-01, 5d\n",
    ];

    #[test]
    fn every_supported_kind_parses_and_lays_out() {
        for source in ALL_FIXTURES {
            let diagram = parse(source).unwrap_or_else(|error| panic!("{source}: {error}"));
            let layout = layout_diagram(&diagram, &MockMeasurer, 16.0);
            assert!(layout.width > 0.0, "{} has no width", diagram.kind_name());
            assert!(layout.height > 0.0, "{} has no height", diagram.kind_name());
            assert!(
                !layout.nodes.is_empty() || layout.pie.is_some() || !layout.bars.is_empty(),
                "{} produced no geometry",
                diagram.kind_name()
            );
            assert!(layout.width.is_finite() && layout.height.is_finite());
        }
    }

    #[test]
    fn layout_source_returns_errors_instead_of_panicking() {
        assert!(layout_source("", &MockMeasurer, 16.0).is_err());
        assert!(layout_source("unknownDiagram\nA --> B", &MockMeasurer, 16.0).is_err());
        let error = layout_source("pie\n", &MockMeasurer, 16.0).unwrap_err();
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn every_font_size_produces_finite_geometry() {
        for source in ALL_FIXTURES {
            for size in [8.0f32, 12.0, 16.0, 32.0, 96.0] {
                let layout = layout_source(source, &MockMeasurer, size).expect("layout");
                assert!(layout.width.is_finite() && layout.height.is_finite());
                assert!(layout.width > 0.0 && layout.height > 0.0);
            }
        }
    }
}
