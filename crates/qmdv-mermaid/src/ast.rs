//! Diagram AST shared by the parser and the layout engine.
//!
//! The model deliberately mirrors Mermaid's *semantics* (nodes, transitions,
//! participants, slices, …) rather than its syntax tree: the layout engine only
//! needs counts, labels and connectivity, and the renderer only needs the
//! geometry produced by [`crate::layout`].

/// Flow direction of a graph-like diagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    TopDown,
    BottomUp,
    LeftRight,
    RightLeft,
}

impl Direction {
    /// Parse `TD` / `TB` / `LR` / `RL` / `BT` (case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_uppercase().as_str() {
            "TD" | "TB" => Some(Self::TopDown),
            "BT" => Some(Self::BottomUp),
            "LR" => Some(Self::LeftRight),
            "RL" => Some(Self::RightLeft),
            _ => None,
        }
    }

    /// Whether layers advance horizontally.
    pub fn horizontal(self) -> bool {
        matches!(self, Self::LeftRight | Self::RightLeft)
    }

    /// Whether layers are mirrored along the main axis.
    pub fn mirrored(self) -> bool {
        matches!(self, Self::BottomUp | Self::RightLeft)
    }
}

/// Node outline shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeShape {
    #[default]
    Rect,
    /// Rounded rectangle (`A(text)`).
    Round,
    /// Diamond / decision (`A{text}`).
    Diamond,
    /// Circle (`A((text))`, `[*]` terminals).
    Circle,
}

/// Arrow / line style of an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EdgeStyle {
    /// Draw an arrow head at the target.
    pub arrow: bool,
    /// Dashed line (`-.->`).
    pub dotted: bool,
    /// Thicker line (`==>`).
    pub thick: bool,
}

impl EdgeStyle {
    pub fn new(arrow: bool, dotted: bool, thick: bool) -> Self {
        Self {
            arrow,
            dotted,
            thick,
        }
    }
}

/// A flowchart / state node.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: NodeShape,
    /// Index into [`Flowchart::subgraphs`] when the node is inside one.
    pub group: Option<usize>,
}

impl FlowNode {
    pub fn new(id: impl Into<String>, label: impl Into<String>, shape: NodeShape) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            shape,
            group: None,
        }
    }
}

/// A directed (or undirected) connection between two nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowEdge {
    pub from: usize,
    pub to: usize,
    pub label: Option<String>,
    pub style: EdgeStyle,
}

/// A `subgraph … end` group.
#[derive(Debug, Clone, PartialEq)]
pub struct Subgraph {
    pub title: String,
}

/// `flowchart` / `graph`.
#[derive(Debug, Clone, PartialEq)]
pub struct Flowchart {
    pub direction: Direction,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub subgraphs: Vec<Subgraph>,
}

/// `stateDiagram-v2` (shares the graph geometry of a flowchart).
#[derive(Debug, Clone, PartialEq)]
pub struct StateChart {
    pub direction: Direction,
    pub states: Vec<FlowNode>,
    pub transitions: Vec<FlowEdge>,
}

/// One sequence-diagram participant.
#[derive(Debug, Clone, PartialEq)]
pub struct Participant {
    pub id: String,
    pub label: String,
}

/// Arrow style of a sequence message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageStyle {
    /// `->>` solid with arrow.
    SolidArrow,
    /// `-->>` dotted with arrow.
    DottedArrow,
    /// `->` solid without arrow.
    SolidLine,
    /// `-->` dotted without arrow.
    DottedLine,
}

impl MessageStyle {
    pub fn dotted(self) -> bool {
        matches!(self, Self::DottedArrow | Self::DottedLine)
    }

    pub fn arrow(self) -> bool {
        matches!(self, Self::SolidArrow | Self::DottedArrow)
    }
}

/// A message between two participants.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub from: usize,
    pub to: usize,
    pub text: String,
    pub style: MessageStyle,
}

/// Placement of a note relative to participants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotePosition {
    Left,
    Right,
    Over,
}

/// A `Note left of A: …` annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    /// First and last participant the note spans (`from == to` for `over A`).
    pub from: usize,
    pub to: usize,
    pub text: String,
    pub position: NotePosition,
}

/// Grouping frame kind (`loop`, `alt`, `opt`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    Loop,
    Alt,
    Opt,
    Par,
    Critical,
    Break,
    Rect,
}

impl GroupKind {
    pub fn parse(keyword: &str) -> Option<Self> {
        match keyword.to_ascii_lowercase().as_str() {
            "loop" => Some(Self::Loop),
            "alt" => Some(Self::Alt),
            "opt" => Some(Self::Opt),
            "par" => Some(Self::Par),
            "critical" => Some(Self::Critical),
            "break" => Some(Self::Break),
            "rect" => Some(Self::Rect),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Loop => "loop",
            Self::Alt => "alt",
            Self::Opt => "opt",
            Self::Par => "par",
            Self::Critical => "critical",
            Self::Break => "break",
            Self::Rect => "rect",
        }
    }
}

/// Ordered sequence-diagram event.
#[derive(Debug, Clone, PartialEq)]
pub enum SeqEvent {
    Message(Message),
    Note(Note),
    GroupStart { kind: GroupKind, label: String },
    GroupElse { label: String },
    GroupEnd,
}

/// `sequenceDiagram`.
#[derive(Debug, Clone, PartialEq)]
pub struct SequenceDiagram {
    pub participants: Vec<Participant>,
    pub events: Vec<SeqEvent>,
}

/// One pie slice.
#[derive(Debug, Clone, PartialEq)]
pub struct PieSlice {
    pub label: String,
    pub value: f64,
}

/// `pie`.
#[derive(Debug, Clone, PartialEq)]
pub struct PieChart {
    pub title: Option<String>,
    pub slices: Vec<PieSlice>,
    pub show_data: bool,
}

impl PieChart {
    pub fn total(&self) -> f64 {
        self.slices
            .iter()
            .map(|slice| slice.value.max(0.0))
            .sum::<f64>()
    }
}

/// A UML class box.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassBox {
    pub name: String,
    pub members: Vec<String>,
}

/// UML relation kind (affects the line style only in the basic renderer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationKind {
    Inheritance,
    Composition,
    Aggregation,
    Association,
    Dependency,
}

/// A class relation.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassRelation {
    pub from: usize,
    pub to: usize,
    pub label: Option<String>,
    pub kind: RelationKind,
}

/// `classDiagram`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassDiagram {
    pub classes: Vec<ClassBox>,
    pub relations: Vec<ClassRelation>,
}

/// An ER entity.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub name: String,
    pub attributes: Vec<String>,
}

/// An ER relationship (`CUSTOMER ||--o{ ORDER : places`).
#[derive(Debug, Clone, PartialEq)]
pub struct ErRelation {
    pub from: usize,
    pub to: usize,
    pub label: Option<String>,
    pub left_cardinality: String,
    pub right_cardinality: String,
}

/// `erDiagram`.
#[derive(Debug, Clone, PartialEq)]
pub struct ErDiagram {
    pub entities: Vec<Entity>,
    pub relations: Vec<ErRelation>,
}

/// A Gantt task (days are relative to the project start).
#[derive(Debug, Clone, PartialEq)]
pub struct GanttTask {
    pub name: String,
    /// Section index (`None` before the first `section`).
    pub section: Option<usize>,
    pub start_day: f32,
    pub duration_days: f32,
}

/// `gantt`.
#[derive(Debug, Clone, PartialEq)]
pub struct GanttChart {
    pub title: Option<String>,
    pub sections: Vec<String>,
    pub tasks: Vec<GanttTask>,
}

/// A parsed Mermaid diagram.
#[derive(Debug, Clone, PartialEq)]
pub enum Diagram {
    Flowchart(Flowchart),
    Sequence(SequenceDiagram),
    State(StateChart),
    Pie(PieChart),
    Class(ClassDiagram),
    Er(ErDiagram),
    Gantt(GanttChart),
}

impl Diagram {
    /// Short name of the diagram kind (used in fallback messages / tests).
    pub fn kind_name(&self) -> &'static str {
        match self {
            Diagram::Flowchart(_) => "flowchart",
            Diagram::Sequence(_) => "sequenceDiagram",
            Diagram::State(_) => "stateDiagram",
            Diagram::Pie(_) => "pie",
            Diagram::Class(_) => "classDiagram",
            Diagram::Er(_) => "erDiagram",
            Diagram::Gantt(_) => "gantt",
        }
    }
}
