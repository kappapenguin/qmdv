//! Diagram layout: turns a parsed [`Diagram`] into resolution-independent
//! geometry.
//!
//! The engine only needs a [`TextMeasurer`], so it is window-free and can be
//! regression-tested with a deterministic mock. Coordinates are logical pixels;
//! the renderer scales the whole layout by passing a different base font size.

use crate::ast::*;

/// Measures text runs for the layout engine.
pub trait TextMeasurer {
    /// Return `(width, height)` of `text` when rendered at `size` logical
    /// pixels. `height` is the full line height (ascent + descent).
    fn measure(&self, text: &str, size: f32, bold: bool) -> (f32, f32);
}

/// Cheap deterministic measurer for off-screen height estimates.
///
/// ASCII characters are ~0.55 em, everything else ~1.0 em (CJK / emoji).
#[derive(Debug, Clone, Copy, Default)]
pub struct ApproxMeasurer;

impl TextMeasurer for ApproxMeasurer {
    fn measure(&self, text: &str, size: f32, _bold: bool) -> (f32, f32) {
        let mut em = 0.0f32;
        for ch in text.chars() {
            em += if ch.is_ascii() { 0.55 } else { 1.0 };
        }
        (em * size, size * 1.25)
    }
}

/// Axis-aligned rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn center_x(&self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.h * 0.5
    }

    /// Whether `(x, y)` lies inside (inclusive, with a 1px tolerance).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x - 1.0
            && x <= self.right() + 1.0
            && y >= self.y - 1.0
            && y <= self.bottom() + 1.0
    }
}

/// A point on an edge polyline.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

impl PointF {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Semantic text color/style selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRole {
    Node,
    EdgeLabel,
    Title,
    Legend,
    Note,
    Axis,
    Section,
    Member,
    GroupTitle,
}

/// One line of positioned text. `baseline` is the absolute baseline Y.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub x: f32,
    pub baseline: f32,
    pub text: String,
    pub size: f32,
    pub bold: bool,
    pub role: TextRole,
}

/// A positioned node box.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutNode {
    pub rect: RectF,
    pub shape: NodeShape,
    /// Terminal state markers are drawn filled.
    pub filled: bool,
    /// Palette index (gantt sections / pie legend reuse the same palette).
    pub color: usize,
    /// Group index (flowchart subgraph).
    pub group: Option<usize>,
}

/// A connector / guide line.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutEdge {
    pub points: Vec<PointF>,
    pub dashed: bool,
    pub thick: bool,
    pub arrow: bool,
}

/// A group frame (flowchart subgraph or sequence `loop` / `alt` frame).
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutGroup {
    pub rect: RectF,
    /// Dashed border (sequence `else` separators use a line instead).
    pub dashed: bool,
    /// Note styling (sequence notes).
    pub note: bool,
    pub kind: GroupFrame,
}

/// Visual treatment of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupFrame {
    Subgraph,
    Sequence,
    Note,
}

/// A participant lifeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lifeline {
    pub x: f32,
    pub top: f32,
    pub bottom: f32,
}

/// One pie slice (radians, 0 = +X, clockwise in screen coordinates).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PieSliceGeom {
    pub start: f32,
    pub end: f32,
    pub color: usize,
}

/// Pie + legend swatch data.
#[derive(Debug, Clone, PartialEq)]
pub struct PieGeometry {
    pub center: PointF,
    pub radius: f32,
    pub slices: Vec<PieSliceGeom>,
}

/// Legend entry (colored swatch + text run in [`DiagramLayout::texts`]).
#[derive(Debug, Clone, PartialEq)]
pub struct LegendItem {
    pub rect: RectF,
    pub color: usize,
}

/// A gantt bar.
#[derive(Debug, Clone, PartialEq)]
pub struct GanttBar {
    pub rect: RectF,
    pub color: usize,
}

/// Complete diagram geometry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiagramLayout {
    pub width: f32,
    pub height: f32,
    pub nodes: Vec<LayoutNode>,
    pub edges: Vec<LayoutEdge>,
    pub texts: Vec<TextRun>,
    pub groups: Vec<LayoutGroup>,
    pub lifelines: Vec<Lifeline>,
    pub pie: Option<PieGeometry>,
    pub legend: Vec<LegendItem>,
    pub bars: Vec<GanttBar>,
    /// Thin guide lines (gantt axis, sequence `else` separators).
    pub guides: Vec<LayoutEdge>,
}

const PAD: f32 = 16.0;
const NODE_PAD_X: f32 = 14.0;
const NODE_PAD_Y: f32 = 9.0;
const NODE_GAP: f32 = 32.0;
const LAYER_GAP: f32 = 52.0;
const MAX_LABEL_WIDTH: f32 = 250.0;
const TERMINAL_SIZE: f32 = 22.0;

fn line_height(m: &dyn TextMeasurer, size: f32) -> f32 {
    m.measure("Ag", size, false).1.max(size * 1.1)
}

fn text_width(m: &dyn TextMeasurer, text: &str, size: f32, bold: bool) -> f32 {
    m.measure(text, size, bold).0.max(0.0)
}

/// Greedy word/character wrapping. Explicit `\n` are preserved.
fn wrap_lines(
    m: &dyn TextMeasurer,
    text: &str,
    size: f32,
    bold: bool,
    max_width: f32,
) -> Vec<String> {
    let max_width = max_width.max(size * 2.0);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut current = String::new();
        let mut last_space: Option<usize> = None;
        for ch in paragraph.chars() {
            current.push(ch);
            if ch == ' ' {
                last_space = Some(current.len());
            }
            if text_width(m, &current, size, bold) > max_width && current.len() > 1 {
                let split = if let Some(space) = last_space {
                    space
                } else {
                    current.len() - ch.len_utf8()
                };
                let head: String = current[..split].trim_end().to_owned();
                if !head.is_empty() {
                    out.push(head);
                }
                let tail = current[split..].trim_start().to_owned();
                current = tail;
                last_space = None;
                // The tail may itself be too wide; the loop keeps wrapping.
                if current == " " {
                    current.clear();
                }
            }
        }
        let current = current.trim_end().to_owned();
        if !current.is_empty() || out.is_empty() {
            out.push(current);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn push_text_block(
    out: &mut Vec<TextRun>,
    lines: &[String],
    x: f32,
    top: f32,
    line_h: f32,
    size: f32,
    bold: bool,
    role: TextRole,
    centered_in: Option<f32>,
) {
    for (index, line) in lines.iter().enumerate() {
        let width = line.chars().count() as f32 * size * 0.52;
        let line_x = match centered_in {
            Some(total_width) => x + ((total_width - width) * 0.5).max(0.0),
            None => x,
        };
        out.push(TextRun {
            x: line_x,
            baseline: top + index as f32 * line_h + line_h * 0.5 + size * 0.3,
            text: line.clone(),
            size,
            bold,
            role,
        });
    }
}

/// Uniformly scale an entire layout (used by the renderer when a diagram is
/// wider than the viewport). Text sizes are scaled too, so the result looks
/// like a zoomed-out diagram rather than a clipped one.
pub fn scale_layout(layout: &mut DiagramLayout, factor: f32) {
    if !factor.is_finite() || factor <= 0.0 {
        return;
    }
    layout.width *= factor;
    layout.height *= factor;
    for node in &mut layout.nodes {
        node.rect = RectF::new(
            node.rect.x * factor,
            node.rect.y * factor,
            node.rect.w * factor,
            node.rect.h * factor,
        );
    }
    for edge in layout.edges.iter_mut().chain(layout.guides.iter_mut()) {
        for point in &mut edge.points {
            point.x *= factor;
            point.y *= factor;
        }
    }
    for text in &mut layout.texts {
        text.x *= factor;
        text.baseline *= factor;
        text.size *= factor;
    }
    for group in &mut layout.groups {
        group.rect = RectF::new(
            group.rect.x * factor,
            group.rect.y * factor,
            group.rect.w * factor,
            group.rect.h * factor,
        );
    }
    for lifeline in &mut layout.lifelines {
        lifeline.x *= factor;
        lifeline.top *= factor;
        lifeline.bottom *= factor;
    }
    if let Some(pie) = &mut layout.pie {
        pie.center.x *= factor;
        pie.center.y *= factor;
        pie.radius *= factor;
    }
    for item in &mut layout.legend {
        item.rect = RectF::new(
            item.rect.x * factor,
            item.rect.y * factor,
            item.rect.w * factor,
            item.rect.h * factor,
        );
    }
    for bar in &mut layout.bars {
        bar.rect = RectF::new(
            bar.rect.x * factor,
            bar.rect.y * factor,
            bar.rect.w * factor,
            bar.rect.h * factor,
        );
    }
}

/// Lay out a parsed diagram at `font_px` base font size.
pub fn layout_diagram(
    diagram: &Diagram,
    measurer: &dyn TextMeasurer,
    font_px: f32,
) -> DiagramLayout {
    let font = font_px.clamp(8.0, 96.0);
    match diagram {
        Diagram::Flowchart(chart) => layout_graph(
            &chart.nodes,
            &chart.edges,
            chart.direction,
            &chart.subgraphs,
            measurer,
            font,
        ),
        Diagram::State(chart) => layout_graph(
            &chart.states,
            &chart.transitions,
            chart.direction,
            &[],
            measurer,
            font,
        ),
        Diagram::Sequence(chart) => layout_sequence(chart, measurer, font),
        Diagram::Pie(chart) => layout_pie(chart, measurer, font),
        Diagram::Class(chart) => layout_class(chart, measurer, font),
        Diagram::Er(chart) => layout_er(chart, measurer, font),
        Diagram::Gantt(chart) => layout_gantt(chart, measurer, font),
    }
}

// ---------------------------------------------------------------------------
// Graph layout (flowchart / state)
// ---------------------------------------------------------------------------

fn layout_graph(
    nodes: &[FlowNode],
    edges: &[FlowEdge],
    direction: Direction,
    subgraphs: &[Subgraph],
    m: &dyn TextMeasurer,
    font: f32,
) -> DiagramLayout {
    let mut layout = DiagramLayout::default();
    if nodes.is_empty() {
        layout.width = PAD * 2.0;
        layout.height = PAD * 2.0;
        return layout;
    }
    let node_font = font;
    let lh = line_height(m, node_font);
    let count = nodes.len();

    // --- node sizes + wrapped labels ------------------------------------
    let mut labels: Vec<Vec<String>> = Vec::with_capacity(count);
    let mut sizes: Vec<(f32, f32)> = Vec::with_capacity(count);
    for node in nodes {
        if node.shape == NodeShape::Circle && node.label.is_empty() {
            labels.push(Vec::new());
            sizes.push((TERMINAL_SIZE, TERMINAL_SIZE));
            continue;
        }
        let max_width = match node.shape {
            NodeShape::Diamond => MAX_LABEL_WIDTH * 0.62,
            NodeShape::Circle => MAX_LABEL_WIDTH * 0.55,
            _ => MAX_LABEL_WIDTH,
        };
        let lines = wrap_lines(m, &node.label, node_font, false, max_width);
        let width = lines
            .iter()
            .map(|line| text_width(m, line, node_font, false))
            .fold(0.0f32, f32::max);
        let mut w = (width + NODE_PAD_X * 2.0).max(72.0);
        let mut h = (lines.len().max(1) as f32 * lh + NODE_PAD_Y * 2.0).max(38.0);
        match node.shape {
            NodeShape::Diamond => {
                w = (w * 1.4).max(w + 24.0);
                h = (h * 1.45).max(h + 10.0);
            }
            NodeShape::Circle => {
                let side = w.max(h).max(48.0);
                w = side;
                h = side;
            }
            _ => {}
        }
        labels.push(lines);
        sizes.push((w, h));
    }

    // --- longest-path ranks --------------------------------------------
    let mut rank = vec![0usize; count];
    for _ in 0..count {
        let mut changed = false;
        for edge in edges {
            if edge.from == edge.to || edge.from >= count || edge.to >= count {
                continue;
            }
            let target = rank[edge.from].saturating_add(1).min(count - 1);
            if rank[edge.to] < target {
                rank[edge.to] = target;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let layer_count = rank.iter().copied().max().unwrap_or(0) + 1;
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); layer_count];
    for (index, rank) in rank.iter().enumerate() {
        layers[*rank].push(index);
    }

    // --- barycenter ordering within layers ------------------------------
    let mut layer_pos = vec![0usize; count];
    // Indexing is intentional: the barycenter pass reads earlier layers while
    // mutating the current one (`split_at_mut` would only obscure the code).
    #[allow(clippy::needless_range_loop)]
    for layer in 0..layer_count {
        if layer > 0 {
            let mut keys = vec![0.0f32; count];
            for &node in &layers[layer] {
                let mut sum = 0.0f32;
                let mut weight = 0usize;
                for edge in edges {
                    if edge.to == node && edge.from < count && rank[edge.from] < layer {
                        sum += layer_pos[edge.from] as f32;
                        weight += 1;
                    }
                }
                keys[node] = if weight > 0 {
                    sum / weight as f32
                } else {
                    node as f32
                };
            }
            layers[layer].sort_by(|a, b| keys[*a].total_cmp(&keys[*b]).then(a.cmp(b)));
        }
        for (position, node) in layers[layer].iter().enumerate() {
            layer_pos[*node] = position;
        }
    }

    // --- layer geometry -------------------------------------------------
    let horizontal = direction.horizontal();
    let mirrored = direction.mirrored();
    let mut layer_extents = Vec::with_capacity(layer_count);
    let mut layer_spans = Vec::with_capacity(layer_count);
    for layer in &layers {
        let mut extent = 0.0f32;
        let mut span = 0.0f32;
        for (index, &node) in layer.iter().enumerate() {
            let (w, h) = sizes[node];
            extent = extent.max(if horizontal { w } else { h });
            span += if horizontal { h } else { w };
            if index + 1 < layer.len() {
                span += NODE_GAP;
            }
        }
        layer_extents.push(extent);
        layer_spans.push(span);
    }
    let max_span = layer_spans.iter().copied().fold(0.0f32, f32::max);
    let mut main = PAD;
    let mut rects = vec![RectF::default(); count];
    for (layer_index, layer) in layers.iter().enumerate() {
        let mut cross = PAD + (max_span - layer_spans[layer_index]) * 0.5;
        for &node in layer {
            let (w, h) = sizes[node];
            let (x, y) = if horizontal {
                (main + (layer_extents[layer_index] - w) * 0.5, cross)
            } else {
                (cross, main + (layer_extents[layer_index] - h) * 0.5)
            };
            rects[node] = RectF::new(x, y, w, h);
            cross += if horizontal { h } else { w } + NODE_GAP;
        }
        main += layer_extents[layer_index] + LAYER_GAP;
    }
    let content_main = main - LAYER_GAP;
    let content_w = if horizontal {
        content_main
    } else {
        max_span + PAD
    };
    let content_h = if horizontal {
        max_span + PAD
    } else {
        content_main
    };

    // Mirror layers for BT / RL so flow still reads start -> end.
    if mirrored {
        for rect in &mut rects {
            if horizontal {
                rect.x = content_w - rect.x - rect.w;
            } else {
                rect.y = content_h - rect.y - rect.h;
            }
        }
    }

    // --- edges ----------------------------------------------------------
    let max_node_right = rects.iter().map(RectF::right).fold(0.0f32, f32::max);
    let max_node_bottom = rects.iter().map(RectF::bottom).fold(0.0f32, f32::max);
    let channel_right = max_node_right + 18.0;
    let channel_bottom = max_node_bottom + 18.0;
    let mut used_right = content_w;
    let mut used_bottom = content_h;

    for edge in edges {
        let (Some(from), Some(to)) = (rects.get(edge.from), rects.get(edge.to)) else {
            continue;
        };
        let Some(&from_rank) = rank.get(edge.from) else {
            continue;
        };
        let Some(&to_rank) = rank.get(edge.to) else {
            continue;
        };
        let mut points = Vec::new();
        if edge.from == edge.to {
            // Self loop on the right side.
            let x = from.right();
            let y = from.center_y();
            points.extend([
                PointF::new(x, y - 6.0),
                PointF::new(x + 26.0, y - 6.0),
                PointF::new(x + 26.0, y + 12.0),
                PointF::new(x, y + 12.0),
            ]);
            used_right = used_right.max(x + 30.0);
        } else if horizontal {
            let forward = to_rank > from_rank;
            if forward {
                let start = if mirrored {
                    PointF::new(from.x, from.center_y())
                } else {
                    PointF::new(from.right(), from.center_y())
                };
                let end = if mirrored {
                    PointF::new(to.right(), to.center_y())
                } else {
                    PointF::new(to.x, to.center_y())
                };
                let mid = (start.x + end.x) * 0.5;
                points.extend([
                    start,
                    PointF::new(mid, start.y),
                    PointF::new(mid, end.y),
                    end,
                ]);
            } else {
                let start = PointF::new(from.center_x(), from.bottom());
                let end = PointF::new(to.center_x(), to.bottom());
                points.extend([
                    start,
                    PointF::new(start.x, channel_bottom),
                    PointF::new(end.x, channel_bottom),
                    end,
                ]);
                used_bottom = used_bottom.max(channel_bottom);
            }
        } else {
            let forward = to_rank > from_rank;
            if forward {
                let start = if mirrored {
                    PointF::new(from.center_x(), from.y)
                } else {
                    PointF::new(from.center_x(), from.bottom())
                };
                let end = if mirrored {
                    PointF::new(to.center_x(), to.bottom())
                } else {
                    PointF::new(to.center_x(), to.y)
                };
                let mid = (start.y + end.y) * 0.5;
                points.extend([
                    start,
                    PointF::new(start.x, mid),
                    PointF::new(end.x, mid),
                    end,
                ]);
            } else {
                let start = PointF::new(from.right(), from.center_y());
                let end = PointF::new(to.right(), to.center_y());
                points.extend([
                    start,
                    PointF::new(channel_right, start.y),
                    PointF::new(channel_right, end.y),
                    end,
                ]);
                used_right = used_right.max(channel_right);
            }
        }
        if points.len() < 2 {
            continue;
        }
        for point in &points {
            used_right = used_right.max(point.x);
            used_bottom = used_bottom.max(point.y);
        }
        if let Some(label) = edge.label.as_deref().filter(|label| !label.is_empty()) {
            let size = font * 0.8;
            let labels = wrap_lines(m, label, size, false, MAX_LABEL_WIDTH * 0.7);
            let width = labels
                .iter()
                .map(|line| text_width(m, line, size, false))
                .fold(0.0f32, f32::max);
            let mid = polyline_midpoint(&points);
            for (index, line) in labels.iter().enumerate() {
                layout.texts.push(TextRun {
                    x: mid.x - width * 0.5,
                    baseline: mid.y - 5.0 - (labels.len() - 1 - index) as f32 * size * 1.1,
                    text: line.clone(),
                    size,
                    bold: false,
                    role: TextRole::EdgeLabel,
                });
            }
        }
        layout.edges.push(LayoutEdge {
            points,
            dashed: edge.style.dotted,
            thick: edge.style.thick,
            arrow: edge.style.arrow,
        });
    }

    layout.width = used_right + PAD * 0.5;
    layout.height = used_bottom + PAD * 0.5;

    // --- node boxes + labels -------------------------------------------
    for (index, node) in nodes.iter().enumerate() {
        let rect = rects[index];
        layout.nodes.push(LayoutNode {
            rect,
            shape: node.shape,
            filled: node.shape == NodeShape::Circle && node.label.is_empty(),
            color: 0,
            group: node.group,
        });
        let lines = &labels[index];
        if !lines.is_empty() {
            let total_height = lines.len() as f32 * lh;
            let top = rect.y + (rect.h - total_height) * 0.5;
            for (line_index, line) in lines.iter().enumerate() {
                let width = text_width(m, line, node_font, false);
                layout.texts.push(TextRun {
                    x: rect.center_x() - width * 0.5,
                    baseline: top + line_index as f32 * lh + lh * 0.5 + node_font * 0.32,
                    text: line.clone(),
                    size: node_font,
                    bold: false,
                    role: TextRole::Node,
                });
            }
        }
    }

    // --- subgraph frames -------------------------------------------------
    for (group_index, subgraph) in subgraphs.iter().enumerate() {
        let members: Vec<RectF> = nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.group == Some(group_index))
            .map(|(index, _)| rects[index])
            .collect();
        if members.is_empty() {
            continue;
        }
        let x = members.iter().map(|rect| rect.x).fold(f32::MAX, f32::min) - 12.0;
        let right = members.iter().map(RectF::right).fold(0.0f32, f32::max) + 12.0;
        let y = members.iter().map(|rect| rect.y).fold(f32::MAX, f32::min) - (font + 18.0);
        let bottom = members.iter().map(RectF::bottom).fold(0.0f32, f32::max) + 12.0;
        layout.groups.push(LayoutGroup {
            rect: RectF::new(x, y, right - x, bottom - y),
            dashed: false,
            note: false,
            kind: GroupFrame::Subgraph,
        });
        layout.texts.push(TextRun {
            x: x + 8.0,
            baseline: y + font * 0.95,
            text: wrap_lines(m, &subgraph.title, font * 0.9, true, right - x - 16.0)
                .first()
                .cloned()
                .unwrap_or_default(),
            size: font * 0.9,
            bold: true,
            role: TextRole::GroupTitle,
        });
    }

    layout
}

fn polyline_midpoint(points: &[PointF]) -> PointF {
    let mut total = 0.0f32;
    for pair in points.windows(2) {
        total += distance(pair[0], pair[1]);
    }
    let mut remaining = total * 0.5;
    for pair in points.windows(2) {
        let length = distance(pair[0], pair[1]);
        if remaining <= length && length > 0.0 {
            let t = remaining / length;
            return PointF::new(
                pair[0].x + (pair[1].x - pair[0].x) * t,
                pair[0].y + (pair[1].y - pair[0].y) * t,
            );
        }
        remaining -= length;
    }
    *points.last().unwrap_or(&PointF::default())
}

fn distance(a: PointF, b: PointF) -> f32 {
    ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt()
}

// ---------------------------------------------------------------------------
// Sequence diagram
// ---------------------------------------------------------------------------

fn layout_sequence(chart: &SequenceDiagram, m: &dyn TextMeasurer, font: f32) -> DiagramLayout {
    let mut layout = DiagramLayout::default();
    let label_size = font * 0.92;
    let message_size = font * 0.86;
    let note_size = font * 0.85;
    let lh = line_height(m, label_size);
    let participant_count = chart.participants.len();
    if participant_count == 0 {
        layout.width = PAD * 2.0;
        layout.height = PAD * 2.0;
        return layout;
    }

    // Header widths / centers.
    let mut widths = Vec::with_capacity(participant_count);
    let mut labels: Vec<Vec<String>> = Vec::with_capacity(participant_count);
    for participant in &chart.participants {
        let lines = wrap_lines(m, &participant.label, label_size, false, 150.0);
        let width = lines
            .iter()
            .map(|line| text_width(m, line, label_size, false))
            .fold(0.0f32, f32::max)
            + 26.0;
        widths.push(width.max(80.0));
        labels.push(lines);
    }
    let mut centers = Vec::with_capacity(participant_count);
    let mut cursor = PAD;
    let mut header_height = 0.0f32;
    for lines in &labels {
        header_height = header_height.max(lines.len().max(1) as f32 * lh + 16.0);
    }
    for width in &widths {
        centers.push(cursor + width * 0.5);
        cursor += width + 46.0;
    }
    let frame_left = (centers[0] - widths[0] * 0.5 - 8.0).max(2.0);
    let frame_right = centers[participant_count - 1] + widths[participant_count - 1] * 0.5 + 8.0;
    let header_top = PAD;
    let lifeline_top = header_top + header_height;
    let mut y = lifeline_top + 26.0;
    let mut used_right = frame_right;
    let mut used_bottom = y;

    for (index, participant) in chart.participants.iter().enumerate() {
        let width = widths[index];
        let rect = RectF::new(
            centers[index] - width * 0.5,
            header_top,
            width,
            header_height,
        );
        layout.nodes.push(LayoutNode {
            rect,
            shape: NodeShape::Rect,
            filled: false,
            color: index,
            group: None,
        });
        let lines = &labels[index];
        let total = lines.len() as f32 * lh;
        let top = rect.y + (rect.h - total) * 0.5;
        for (line_index, line) in lines.iter().enumerate() {
            let text_width = text_width(m, line, label_size, false);
            layout.texts.push(TextRun {
                x: centers[index] - text_width * 0.5,
                baseline: top + line_index as f32 * lh + lh * 0.5 + label_size * 0.32,
                text: line.clone(),
                size: label_size,
                bold: index == 0,
                role: TextRole::Node,
            });
        }
        let _ = participant;
    }

    let mut frames: Vec<(GroupKind, String, f32, usize)> = Vec::new();
    let mut group_depth = 0usize;
    for event in &chart.events {
        match event {
            SeqEvent::Message(message) => {
                let Some(from) = centers.get(message.from).copied() else {
                    continue;
                };
                let Some(to) = centers.get(message.to).copied() else {
                    continue;
                };
                let text = message.text.as_str();
                if message.from == message.to {
                    let points = vec![
                        PointF::new(from, y),
                        PointF::new(from + 34.0, y),
                        PointF::new(from + 34.0, y + 20.0),
                        PointF::new(from, y + 20.0),
                    ];
                    layout.edges.push(LayoutEdge {
                        points,
                        dashed: message.style.dotted(),
                        thick: false,
                        arrow: message.style.arrow(),
                    });
                    if !text.is_empty() {
                        layout.texts.push(TextRun {
                            x: from + 40.0,
                            baseline: y + 14.0,
                            text: text.to_owned(),
                            size: message_size,
                            bold: false,
                            role: TextRole::EdgeLabel,
                        });
                        used_right =
                            used_right.max(from + 40.0 + text_width(m, text, message_size, false));
                    }
                    y += 34.0;
                } else {
                    layout.edges.push(LayoutEdge {
                        points: vec![PointF::new(from, y), PointF::new(to, y)],
                        dashed: message.style.dotted(),
                        thick: false,
                        arrow: message.style.arrow(),
                    });
                    if !text.is_empty() {
                        let width = text_width(m, text, message_size, false);
                        let mid = (from + to) * 0.5;
                        layout.texts.push(TextRun {
                            x: mid - width * 0.5,
                            baseline: y - 6.0,
                            text: text.to_owned(),
                            size: message_size,
                            bold: false,
                            role: TextRole::EdgeLabel,
                        });
                    }
                    y += 30.0;
                }
            }
            SeqEvent::Note(note) => {
                let Some(from) = centers.get(note.from).copied() else {
                    continue;
                };
                let to = centers.get(note.to).copied().unwrap_or(from);
                let (left, right) = match note.position {
                    NotePosition::Over => {
                        let last = widths.len() - 1;
                        let from_index = note.from.min(last);
                        let to_index = note.to.min(last);
                        (
                            (from - widths[from_index] * 0.5).min(to - widths[to_index] * 0.5),
                            (from + widths[from_index] * 0.5).max(to + widths[to_index] * 0.5),
                        )
                    }
                    NotePosition::Left => {
                        let width = 170.0;
                        // The first participant can sit near x = 0; clamp so a
                        // left note never starts off-canvas.
                        let left = (from - 12.0 - width).max(PAD);
                        (left, left + width)
                    }
                    NotePosition::Right => (from + 12.0, from + 12.0 + 170.0),
                };
                let lines = wrap_lines(m, &note.text, note_size, false, right - left - 16.0);
                let height = lines.len().max(1) as f32 * line_height(m, note_size) + 12.0;
                layout.groups.push(LayoutGroup {
                    rect: RectF::new(left, y - 4.0, right - left, height),
                    dashed: false,
                    note: true,
                    kind: GroupFrame::Note,
                });
                push_text_block(
                    &mut layout.texts,
                    &lines,
                    left + 8.0,
                    y + 2.0,
                    line_height(m, note_size),
                    note_size,
                    false,
                    TextRole::Note,
                    None,
                );
                used_right = used_right.max(right);
                y += height + 8.0;
            }
            SeqEvent::GroupStart { kind, label } => {
                group_depth += 1;
                frames.push((*kind, label.clone(), y, group_depth));
                let title = if label.is_empty() {
                    kind.label().to_owned()
                } else {
                    format!("{} {}", kind.label(), label)
                };
                layout.texts.push(TextRun {
                    x: frame_left + 8.0,
                    baseline: y + font * 0.9,
                    text: title,
                    size: font * 0.82,
                    bold: true,
                    role: TextRole::GroupTitle,
                });
                y += font * 1.1 + 8.0;
            }
            SeqEvent::GroupElse { label } => {
                layout.guides.push(LayoutEdge {
                    points: vec![PointF::new(frame_left, y), PointF::new(frame_right, y)],
                    dashed: true,
                    thick: false,
                    arrow: false,
                });
                if !label.is_empty() {
                    layout.texts.push(TextRun {
                        x: frame_left + 12.0,
                        baseline: y + font * 0.8,
                        text: format!("[{}]", label.trim()),
                        size: font * 0.8,
                        bold: false,
                        role: TextRole::EdgeLabel,
                    });
                }
                y += font * 0.95;
            }
            SeqEvent::GroupEnd => {
                if let Some((kind, label, start, _)) = frames.pop() {
                    group_depth = group_depth.saturating_sub(1);
                    let title = if label.is_empty() {
                        kind.label().to_owned()
                    } else {
                        format!("{} {}", kind.label(), label)
                    };
                    layout.groups.push(LayoutGroup {
                        rect: RectF::new(
                            frame_left,
                            start,
                            frame_right - frame_left,
                            (y + 8.0 - start).max(20.0),
                        ),
                        dashed: false,
                        note: false,
                        kind: GroupFrame::Sequence,
                    });
                    let _ = title;
                }
            }
        }
        used_bottom = y;
    }
    // Close any unbalanced groups so a missing `end` does not hide their
    // frames (nested groups can all be unbalanced at once).
    while let Some((kind, label, start, _)) = frames.pop() {
        let _ = (kind, label);
        group_depth = group_depth.saturating_sub(1);
        layout.groups.push(LayoutGroup {
            rect: RectF::new(
                frame_left,
                start,
                frame_right - frame_left,
                (y + 8.0 - start).max(20.0),
            ),
            dashed: false,
            note: false,
            kind: GroupFrame::Sequence,
        });
    }

    let bottom = used_bottom.max(lifeline_top + 48.0);
    for center in &centers {
        layout.lifelines.push(Lifeline {
            x: *center,
            top: lifeline_top,
            bottom,
        });
    }
    layout.width = used_right.max(frame_right) + PAD;
    layout.height = bottom + PAD * 0.5;
    layout
}

// ---------------------------------------------------------------------------
// Pie chart
// ---------------------------------------------------------------------------

fn layout_pie(chart: &PieChart, m: &dyn TextMeasurer, font: f32) -> DiagramLayout {
    let mut layout = DiagramLayout::default();
    let title_size = font * 1.1;
    let legend_size = font * 0.9;
    let title_height = if chart.title.is_some() {
        line_height(m, title_size) + 8.0
    } else {
        0.0
    };
    let radius = (font * 5.5).clamp(48.0, 130.0);
    let center = PointF::new(PAD + radius + 4.0, PAD + title_height + radius + 4.0);
    if let Some(title) = &chart.title {
        let width = text_width(m, title, title_size, true);
        layout.texts.push(TextRun {
            x: center.x - width * 0.5,
            baseline: PAD + title_size * 0.85,
            text: title.clone(),
            size: title_size,
            bold: true,
            role: TextRole::Title,
        });
    }
    let total = chart.total();
    let mut slices = Vec::with_capacity(chart.slices.len());
    let mut angle = -std::f32::consts::FRAC_PI_2;
    for (index, slice) in chart.slices.iter().enumerate() {
        let fraction = if total > 0.0 {
            (slice.value.max(0.0) / total) as f32
        } else {
            0.0
        };
        let end = angle + fraction * std::f32::consts::TAU;
        slices.push(PieSliceGeom {
            start: angle,
            end,
            color: index,
        });
        angle = end;
    }
    layout.pie = Some(PieGeometry {
        center,
        radius,
        slices,
    });

    // Legend to the right of the pie.
    let mut legend_x = center.x + radius + 28.0;
    let mut legend_y = center.y - radius;
    let mut max_label = 0.0f32;
    for slice in &chart.slices {
        max_label = max_label.max(text_width(m, &slice.label, legend_size, false));
    }
    for (index, slice) in chart.slices.iter().enumerate() {
        layout.legend.push(LegendItem {
            rect: RectF::new(legend_x, legend_y + 2.0, 12.0, 12.0),
            color: index,
        });
        let percent = if total > 0.0 {
            slice.value.max(0.0) / total * 100.0
        } else {
            0.0
        };
        let text = if chart.show_data {
            format!("{} ({:.0}, {:.0}%)", slice.label, slice.value, percent)
        } else {
            format!("{} ({:.0}%)", slice.label, percent)
        };
        layout.texts.push(TextRun {
            x: legend_x + 18.0,
            baseline: legend_y + 12.0,
            text,
            size: legend_size,
            bold: false,
            role: TextRole::Legend,
        });
        legend_y += 22.0;
    }
    legend_x += 18.0 + max_label + 40.0;
    layout.width = legend_x.max(center.x + radius + PAD);
    layout.height = (center.y + radius + PAD).max(legend_y + PAD * 0.5);
    layout
}

// ---------------------------------------------------------------------------
// Class / ER diagrams
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct BoxSpec {
    title: String,
    members: Vec<String>,
}

fn layout_class(chart: &ClassDiagram, m: &dyn TextMeasurer, font: f32) -> DiagramLayout {
    let title_size = font;
    let member_size = font * 0.85;
    let specs: Vec<BoxSpec> = chart
        .classes
        .iter()
        .map(|class| BoxSpec {
            title: class.name.clone(),
            members: class.members.clone(),
        })
        .collect();
    let (rects, text_lines) = grid_boxes(&specs, m, title_size, member_size, TextRole::Member);
    let mut layout = DiagramLayout::default();
    let lh = line_height(m, member_size);
    let title_lh = line_height(m, title_size);

    for (index, spec) in specs.iter().enumerate() {
        let rect = rects[index];
        layout.nodes.push(LayoutNode {
            rect,
            shape: NodeShape::Rect,
            filled: false,
            color: index,
            group: None,
        });
        let title_width = text_width(m, &spec.title, title_size, true);
        layout.texts.push(TextRun {
            x: rect.center_x() - title_width * 0.5,
            baseline: rect.y + title_lh * 0.5 + title_size * 0.3 + 4.0,
            text: spec.title.clone(),
            size: title_size,
            bold: true,
            role: TextRole::Node,
        });
        layout.guides.push(LayoutEdge {
            points: vec![
                PointF::new(rect.x + 8.0, rect.y + title_lh + 6.0),
                PointF::new(rect.right() - 8.0, rect.y + title_lh + 6.0),
            ],
            dashed: false,
            thick: false,
            arrow: false,
        });
        let lines = &text_lines[index];
        for (line_index, line) in lines.iter().enumerate() {
            layout.texts.push(TextRun {
                x: rect.x + 10.0,
                baseline: rect.y
                    + title_lh
                    + 10.0
                    + line_index as f32 * lh
                    + lh * 0.5
                    + member_size * 0.3,
                text: line.clone(),
                size: member_size,
                bold: false,
                role: TextRole::Member,
            });
        }
    }

    for relation in &chart.relations {
        let (Some(from), Some(to)) = (rects.get(relation.from), rects.get(relation.to)) else {
            continue;
        };
        if relation.from == relation.to {
            continue;
        }
        let (start, end) = border_points(*from, *to);
        layout.edges.push(LayoutEdge {
            points: vec![start, end],
            dashed: relation.kind == RelationKind::Dependency,
            thick: false,
            arrow: matches!(
                relation.kind,
                RelationKind::Inheritance | RelationKind::Association | RelationKind::Dependency
            ),
        });
        if let Some(label) = relation.label.as_deref().filter(|label| !label.is_empty()) {
            let size = font * 0.78;
            let width = text_width(m, label, size, false);
            let mid = PointF::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
            layout.texts.push(TextRun {
                x: mid.x - width * 0.5,
                baseline: mid.y - 4.0,
                text: label.to_owned(),
                size,
                bold: false,
                role: TextRole::EdgeLabel,
            });
        }
    }
    finish_box_layout(layout, &rects)
}

fn layout_er(chart: &ErDiagram, m: &dyn TextMeasurer, font: f32) -> DiagramLayout {
    let title_size = font;
    let member_size = font * 0.82;
    let specs: Vec<BoxSpec> = chart
        .entities
        .iter()
        .map(|entity| BoxSpec {
            title: entity.name.clone(),
            members: entity.attributes.clone(),
        })
        .collect();
    let (rects, text_lines) = grid_boxes(&specs, m, title_size, member_size, TextRole::Member);
    let mut layout = DiagramLayout::default();
    let lh = line_height(m, member_size);
    let title_lh = line_height(m, title_size);

    for (index, spec) in specs.iter().enumerate() {
        let rect = rects[index];
        layout.nodes.push(LayoutNode {
            rect,
            shape: NodeShape::Rect,
            filled: false,
            color: index,
            group: None,
        });
        let title_width = text_width(m, &spec.title, title_size, true);
        layout.texts.push(TextRun {
            x: rect.center_x() - title_width * 0.5,
            baseline: rect.y + title_lh * 0.5 + title_size * 0.3 + 4.0,
            text: spec.title.clone(),
            size: title_size,
            bold: true,
            role: TextRole::Node,
        });
        layout.guides.push(LayoutEdge {
            points: vec![
                PointF::new(rect.x + 8.0, rect.y + title_lh + 6.0),
                PointF::new(rect.right() - 8.0, rect.y + title_lh + 6.0),
            ],
            dashed: false,
            thick: false,
            arrow: false,
        });
        let lines = &text_lines[index];
        for (line_index, line) in lines.iter().enumerate() {
            layout.texts.push(TextRun {
                x: rect.x + 10.0,
                baseline: rect.y
                    + title_lh
                    + 10.0
                    + line_index as f32 * lh
                    + lh * 0.5
                    + member_size * 0.3,
                text: line.clone(),
                size: member_size,
                bold: false,
                role: TextRole::Member,
            });
        }
    }

    for relation in &chart.relations {
        let (Some(from), Some(to)) = (rects.get(relation.from), rects.get(relation.to)) else {
            continue;
        };
        if relation.from == relation.to {
            continue;
        }
        let (start, end) = border_points(*from, *to);
        layout.edges.push(LayoutEdge {
            points: vec![start, end],
            dashed: false,
            thick: false,
            arrow: false,
        });
        let size = font * 0.75;
        if !relation.left_cardinality.is_empty() {
            layout.texts.push(TextRun {
                x: start.x + 4.0,
                baseline: start.y - 4.0,
                text: relation.left_cardinality.clone(),
                size,
                bold: false,
                role: TextRole::EdgeLabel,
            });
        }
        if !relation.right_cardinality.is_empty() {
            let width = text_width(m, &relation.right_cardinality, size, false);
            layout.texts.push(TextRun {
                x: end.x - width - 4.0,
                baseline: end.y - 4.0,
                text: relation.right_cardinality.clone(),
                size,
                bold: false,
                role: TextRole::EdgeLabel,
            });
        }
        if let Some(label) = relation.label.as_deref().filter(|label| !label.is_empty()) {
            let width = text_width(m, label, size, false);
            let mid = PointF::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5);
            layout.texts.push(TextRun {
                x: mid.x - width * 0.5,
                baseline: mid.y - 5.0,
                text: label.to_owned(),
                size,
                bold: false,
                role: TextRole::EdgeLabel,
            });
        }
    }
    finish_box_layout(layout, &rects)
}

/// Compute box rectangles in a compact grid (max 3 columns).
fn grid_boxes(
    specs: &[BoxSpec],
    m: &dyn TextMeasurer,
    title_size: f32,
    member_size: f32,
    _member_role: TextRole,
) -> (Vec<RectF>, Vec<Vec<String>>) {
    if specs.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let title_lh = line_height(m, title_size);
    let member_lh = line_height(m, member_size);
    let mut text_lines = Vec::with_capacity(specs.len());
    let mut sizes = Vec::with_capacity(specs.len());
    for spec in specs {
        let mut lines = Vec::new();
        for member in &spec.members {
            lines.extend(wrap_lines(m, member, member_size, false, 220.0));
        }
        let title_width = text_width(m, &spec.title, title_size, true);
        let member_width = lines
            .iter()
            .map(|line| text_width(m, line, member_size, false))
            .fold(0.0f32, f32::max);
        let width = title_width.max(member_width) + 28.0;
        let height = title_lh + 14.0 + lines.len() as f32 * member_lh + 8.0;
        sizes.push((width.max(120.0), height.max(title_lh + 30.0)));
        text_lines.push(lines);
    }
    let columns = if specs.len() <= 2 {
        specs.len().max(1)
    } else if specs.len() <= 6 {
        2
    } else {
        3
    };
    let rows = specs.len().div_ceil(columns);
    let mut column_widths = vec![0.0f32; columns];
    for (index, (width, _)) in sizes.iter().enumerate() {
        let column = index % columns;
        column_widths[column] = column_widths[column].max(*width);
    }
    let mut row_heights = vec![0.0f32; rows];
    for (index, (_, height)) in sizes.iter().enumerate() {
        let row = index / columns;
        row_heights[row] = row_heights[row].max(*height);
    }
    let gap_x = 36.0;
    let gap_y = 40.0;
    let mut column_x = vec![PAD; columns];
    for column in 1..columns {
        column_x[column] = column_x[column - 1] + column_widths[column - 1] + gap_x;
    }
    let mut row_y = vec![PAD; rows + 1];
    for row in 1..rows {
        row_y[row] = row_y[row - 1] + row_heights[row - 1] + gap_y;
    }
    let mut rects = Vec::with_capacity(specs.len());
    for (index, (width, height)) in sizes.iter().enumerate() {
        let column = index % columns;
        let row = index / columns;
        rects.push(RectF::new(column_x[column], row_y[row], *width, *height));
    }
    (rects, text_lines)
}

fn finish_box_layout(mut layout: DiagramLayout, rects: &[RectF]) -> DiagramLayout {
    let mut width = rects.iter().map(RectF::right).fold(0.0f32, f32::max);
    let mut height = rects.iter().map(RectF::bottom).fold(0.0f32, f32::max);
    for edge in &layout.edges {
        for point in &edge.points {
            width = width.max(point.x);
            height = height.max(point.y);
        }
    }
    for text in &layout.texts {
        width = width.max(text.x + text.text.chars().count() as f32 * text.size * 0.52);
        height = height.max(text.baseline + text.size * 0.3);
    }
    layout.width = width + PAD;
    layout.height = height + PAD;
    layout
}

/// Point on the border of `from` towards the center of `to`.
fn border_points(from: RectF, to: RectF) -> (PointF, PointF) {
    let dx = to.center_x() - from.center_x();
    let dy = to.center_y() - from.center_y();
    let start = border_point(from, dx, dy);
    let end = border_point(to, -dx, -dy);
    (start, end)
}

fn border_point(rect: RectF, dx: f32, dy: f32) -> PointF {
    let cx = rect.center_x();
    let cy = rect.center_y();
    if dx.abs() < 1e-3 && dy.abs() < 1e-3 {
        return PointF::new(cx, cy);
    }
    let half_w = rect.w * 0.5;
    let half_h = rect.h * 0.5;
    let tx = if dx.abs() > 1e-3 {
        half_w / dx.abs()
    } else {
        f32::MAX
    };
    let ty = if dy.abs() > 1e-3 {
        half_h / dy.abs()
    } else {
        f32::MAX
    };
    let t = tx.min(ty).min(1.0);
    PointF::new(cx + dx * t, cy + dy * t)
}

// ---------------------------------------------------------------------------
// Gantt chart
// ---------------------------------------------------------------------------

/// Absolute upper bound on the gantt time axis (100 years). Keeps the guide
/// loop and bar geometry finite no matter what durations the source contains.
const MAX_GANTT_DAYS: f32 = 36_500.0;

fn layout_gantt(chart: &GanttChart, m: &dyn TextMeasurer, font: f32) -> DiagramLayout {
    let mut layout = DiagramLayout::default();
    let title_size = font * 1.1;
    let label_size = font * 0.88;
    let section_size = font * 0.9;
    let day_width = 18.0f32;
    let title_height = if chart.title.is_some() {
        line_height(m, title_size) + 10.0
    } else {
        0.0
    };
    if let Some(title) = &chart.title {
        let width = text_width(m, title, title_size, true);
        layout.texts.push(TextRun {
            x: PAD + width * 0.5,
            baseline: PAD + title_size * 0.85,
            text: title.clone(),
            size: title_size,
            bold: true,
            role: TextRole::Title,
        });
    }
    layout.width = PAD * 2.0;
    layout.height = PAD * 2.0 + title_height;
    if chart.tasks.is_empty() {
        return layout;
    }

    // Label column width (bounded; long names are truncated).
    let mut label_width = 60.0f32;
    for section in &chart.sections {
        label_width = label_width.max(text_width(m, section, section_size, true));
    }
    for task in &chart.tasks {
        label_width = label_width.max(text_width(m, &task.name, label_size, false));
    }
    label_width = label_width.clamp(80.0, 320.0) + 16.0;

    let total_days = chart
        .tasks
        .iter()
        .map(|task| task.start_day + task.duration_days)
        .fold(0.0f32, f32::max)
        .max(1.0);
    // Never let a hostile duration/date blow up the axis (100 years max), and
    // keep the guide loop bounded even if a value is not finite.
    let total_days = if total_days.is_finite() {
        total_days.min(MAX_GANTT_DAYS)
    } else {
        MAX_GANTT_DAYS
    };
    let row_height = 24.0f32;
    let section_height = 27.0f32;
    let mut y = title_height + PAD;
    let top = y;
    let mut current_section: Option<usize> = None;
    // At most ~500 guides: widen the step instead of drawing thousands of
    // lines (weekly guides are kept for normal charts).
    let guide_step = (total_days / 500.0).ceil().max(7.0);
    let guide_step = if guide_step.is_finite() {
        guide_step
    } else {
        7.0
    };

    for (row_index, task) in chart.tasks.iter().enumerate() {
        if task.section != current_section {
            if let Some(section) = task.section {
                let name = chart.sections.get(section).cloned().unwrap_or_default();
                layout.texts.push(TextRun {
                    x: PAD,
                    baseline: y + section_height * 0.55 + section_size * 0.3,
                    text: truncate_to_width(m, &name, section_size, true, label_width - 8.0),
                    size: section_size,
                    bold: true,
                    role: TextRole::Section,
                });
                layout.guides.push(LayoutEdge {
                    points: vec![
                        PointF::new(PAD, y + section_height - 3.0),
                        PointF::new(
                            PAD + label_width + total_days * day_width + 20.0,
                            y + section_height - 3.0,
                        ),
                    ],
                    dashed: false,
                    thick: false,
                    arrow: false,
                });
                y += section_height;
            }
            current_section = task.section;
        }
        let start_day = if task.start_day.is_finite() {
            task.start_day.clamp(0.0, MAX_GANTT_DAYS)
        } else {
            0.0
        };
        let duration = if task.duration_days.is_finite() {
            task.duration_days.clamp(0.1, MAX_GANTT_DAYS)
        } else {
            MAX_GANTT_DAYS
        };
        let bar_x = PAD + label_width + 12.0 + start_day * day_width;
        let bar_w = (duration * day_width).max(6.0);
        layout.bars.push(GanttBar {
            rect: RectF::new(bar_x, y + 5.0, bar_w, 14.0),
            color: row_index,
        });
        layout.texts.push(TextRun {
            x: PAD,
            baseline: y + row_height * 0.5 + label_size * 0.3,
            text: truncate_to_width(m, &task.name, label_size, false, label_width - 8.0),
            size: label_size,
            bold: false,
            role: TextRole::Node,
        });
        y += row_height;
    }

    // Weekly (or wider) guides across the chart area, hard-capped.
    let grid_right = PAD + label_width + 12.0 + total_days * day_width;
    let mut day = 0.0f32;
    let mut guides = 0usize;
    while day <= total_days && guides < 500 {
        let x = PAD + label_width + 12.0 + day * day_width;
        layout.guides.push(LayoutEdge {
            points: vec![PointF::new(x, top), PointF::new(x, y)],
            dashed: day > 0.0,
            thick: false,
            arrow: false,
        });
        day += guide_step;
        guides += 1;
    }
    layout.width = grid_right + PAD;
    layout.height = y + PAD;
    layout
}

fn truncate_to_width(
    m: &dyn TextMeasurer,
    text: &str,
    size: f32,
    bold: bool,
    max_width: f32,
) -> String {
    if text_width(m, text, size, bold) <= max_width {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        candidate.push('…');
        if text_width(m, &candidate, size, bold) > max_width {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    /// Deterministic measurer: 0.5 em per character.
    struct MockMeasurer;

    impl TextMeasurer for MockMeasurer {
        fn measure(&self, text: &str, size: f32, _bold: bool) -> (f32, f32) {
            (text.chars().count() as f32 * 0.5 * size, size * 1.25)
        }
    }

    fn laid(source: &str) -> DiagramLayout {
        let diagram = parse(source).expect("parse");
        layout_diagram(&diagram, &MockMeasurer, 16.0)
    }

    #[test]
    fn flowchart_nodes_have_positive_geometry_and_edges_touch_them() {
        let layout =
            laid("flowchart TD\nA[開始] --> B{判定}\nB -->|はい| C(処理)\nC --> D[終了]\n");
        assert_eq!(layout.nodes.len(), 4);
        assert_eq!(layout.edges.len(), 3);
        for node in &layout.nodes {
            assert!(node.rect.w > 0.0 && node.rect.h > 0.0);
            assert!(node.rect.x >= 0.0 && node.rect.y >= 0.0);
        }
        // Start of each edge lies on the source node, end on the target node.
        assert!(
            layout.nodes[0]
                .rect
                .contains(layout.edges[0].points[0].x, layout.edges[0].points[0].y)
        );
        assert!(layout.nodes[1].rect.contains(
            layout.edges[0].points.last().unwrap().x,
            layout.edges[0].points.last().unwrap().y
        ));
        assert!(
            layout.width
                >= layout
                    .nodes
                    .iter()
                    .map(|node| node.rect.right())
                    .fold(0.0, f32::max)
        );
        assert!(layout.height > 0.0);
        assert!(layout.texts.iter().any(|text| text.text == "開始"));
        assert!(
            layout
                .texts
                .iter()
                .any(|text| text.text == "はい" && text.role == TextRole::EdgeLabel)
        );
    }

    #[test]
    fn top_down_layers_follow_the_edge_direction() {
        let layout = laid("graph TD\nA --> B\nB --> C\n");
        assert!(layout.nodes[0].rect.y < layout.nodes[1].rect.y);
        assert!(layout.nodes[1].rect.y < layout.nodes[2].rect.y);
        let layout = laid("graph LR\nA --> B\nB --> C\n");
        assert!(layout.nodes[0].rect.x < layout.nodes[1].rect.x);
        assert!(layout.nodes[1].rect.x < layout.nodes[2].rect.x);
    }

    #[test]
    fn bottom_up_and_right_left_mirror_the_layers() {
        let layout = laid("graph BT\nA --> B\nB --> C\n");
        assert!(layout.nodes[0].rect.y > layout.nodes[1].rect.y);
        assert!(layout.nodes[1].rect.y > layout.nodes[2].rect.y);
        let layout = laid("graph RL\nA --> B\nB --> C\n");
        assert!(layout.nodes[0].rect.x > layout.nodes[1].rect.x);
    }

    #[test]
    fn triangle_and_diamond_get_extra_room() {
        let layout = laid("flowchart TD\nA{Decision} --> B((Circle))\n");
        let diamond = layout.nodes[0].rect;
        let circle = layout.nodes[1].rect;
        assert!(diamond.w > 72.0 && diamond.h > 38.0);
        assert!((circle.w - circle.h).abs() < 0.01, "circle must be round");
    }

    #[test]
    fn subgraphs_produce_a_frame_around_their_nodes() {
        let layout = laid("flowchart TD\nsubgraph グループ\nA --> B\nend\nB --> C\n");
        assert_eq!(layout.groups.len(), 1);
        let frame = layout.groups[0].rect;
        for node in &layout.nodes[..2] {
            assert!(frame.x <= node.rect.x && frame.right() >= node.rect.right());
        }
        assert!(
            layout
                .texts
                .iter()
                .any(|text| text.text == "グループ" && text.role == TextRole::GroupTitle)
        );
    }

    #[test]
    fn sequence_lays_out_lifelines_messages_and_notes() {
        let layout = laid(
            "sequenceDiagram\nparticipant A as クライアント\nparticipant B\nA->>B: 要求\nNote right of B: メモ\nB-->>A: 応答\n",
        );
        assert_eq!(layout.nodes.len(), 2);
        assert_eq!(layout.lifelines.len(), 2);
        assert_eq!(layout.edges.len(), 2);
        for lifeline in &layout.lifelines {
            assert!(lifeline.top < lifeline.bottom);
        }
        assert!(layout.groups.iter().any(|group| group.note));
        assert!(layout.texts.iter().any(|text| text.text == "要求"));
        assert!(layout.width > 0.0 && layout.height > 0.0);
        assert!(layout.edges[0].points[0].y < layout.edges[1].points[0].y);
    }

    #[test]
    fn sequence_groups_close_into_frames() {
        let layout = laid("sequenceDiagram\nA->>B: one\nloop 繰り返し\nA->>B: two\nend\n");
        let frame = layout
            .groups
            .iter()
            .find(|group| group.kind == GroupFrame::Sequence)
            .expect("frame");
        assert!(frame.rect.h > 20.0);
        assert!(
            layout
                .texts
                .iter()
                .any(|text| text.text.contains("繰り返し"))
        );
    }

    #[test]
    fn pie_slices_cover_a_full_circle() {
        let layout = laid("pie title 割合\n\"A\": 30\n\"B\": 50\n\"C\": 20\n");
        let pie = layout.pie.as_ref().expect("pie geometry");
        assert_eq!(pie.slices.len(), 3);
        assert!(pie.radius > 0.0);
        let covered: f32 = pie.slices.iter().map(|slice| slice.end - slice.start).sum();
        assert!((covered - std::f32::consts::TAU).abs() < 0.01);
        assert_eq!(layout.legend.len(), 3);
        assert!(layout.width > pie.center.x + pie.radius);
    }

    #[test]
    fn class_boxes_and_relations_are_positioned() {
        let layout = laid("classDiagram\nclass A {\n+field\n}\nclass B\nA <|-- B\n");
        assert_eq!(layout.nodes.len(), 2);
        assert_eq!(layout.edges.len(), 1);
        for node in &layout.nodes {
            assert!(node.rect.w >= 120.0 && node.rect.h > 0.0);
        }
        assert!(layout.texts.iter().any(|text| text.text == "+field"));
        assert!(layout.texts.iter().any(|text| text.text == "A"));
    }

    #[test]
    fn er_entities_render_attributes_and_cardinality() {
        let layout =
            laid("erDiagram\nCUSTOMER {\n string name\n}\nCUSTOMER ||--o{ ORDER : places\n");
        assert_eq!(layout.nodes.len(), 2);
        assert_eq!(layout.edges.len(), 1);
        assert!(layout.texts.iter().any(|text| text.text == "string name"));
        assert!(layout.texts.iter().any(|text| text.text == "||"));
        assert!(layout.texts.iter().any(|text| text.text == "o{"));
        assert!(layout.texts.iter().any(|text| text.text == "places"));
    }

    #[test]
    fn gantt_bars_are_ordered_by_day_offsets() {
        let layout = laid("gantt\nsection 設計\nA :a, 2024-01-01, 5d\nB : 2024-01-10, 2d\n");
        assert_eq!(layout.bars.len(), 2);
        assert!(layout.bars[0].rect.x < layout.bars[1].rect.x);
        assert!(layout.bars[0].rect.w > layout.bars[1].rect.w);
        assert!(layout.texts.iter().any(|text| text.text == "設計"));
        assert!(!layout.guides.is_empty());
    }

    #[test]
    fn empty_diagrams_are_safe() {
        // A graph with only a header has no nodes; the layout must not panic.
        let layout = laid("flowchart TD\n");
        assert!(layout.width >= 0.0 && layout.height >= 0.0);
        let layout = laid("gantt\ntitle タイトル\n");
        assert!(layout.texts.iter().any(|text| text.text == "タイトル"));
    }

    #[test]
    fn huge_gantt_durations_and_dates_are_bounded() {
        // A huge duration and an out-of-range date must not panic, hang or
        // allocate an unbounded number of guides.
        let layout = laid("gantt\n task :a, 2024-01-01, 999999999999d\n");
        assert!(layout.width.is_finite() && layout.height.is_finite());
        assert!(layout.guides.len() <= 500, "{} guides", layout.guides.len());
        assert!(layout.width < 2_000_000.0);

        // 1e30d is not a duration this parser understands: it is skipped.
        let layout = laid("gantt\n task :a, 2024-01-01, 1e30d\n");
        assert!(layout.bars.is_empty());
        assert!(layout.width.is_finite() && layout.height.is_finite());

        // Year 999999999 is outside the supported range.
        let layout = laid("gantt\n task :a, 999999999-01-01, 5d\n");
        assert!(layout.width.is_finite() && layout.height.is_finite());
    }

    #[test]
    fn sequence_notes_do_not_escape_the_canvas() {
        let layout = laid(
            "sequenceDiagram\nparticipant A\nparticipant B\nNote over B,A: both\nNote left of A: left\n",
        );
        for group in &layout.groups {
            assert!(group.rect.x >= 0.0, "note starts off-canvas");
            assert!(group.rect.w > 0.0);
        }
        assert!(layout.width.is_finite() && layout.height.is_finite());
    }

    #[test]
    fn unbalanced_sequence_groups_are_all_closed() {
        let layout = laid("sequenceDiagram\nparticipant A\nloop one\nloop two\nA->>A: x\n");
        // Two `loop` frames were opened and never closed: both are closed now.
        assert_eq!(layout.groups.len(), 2);
    }

    #[test]
    fn wrapped_labels_stay_within_the_maximum_width() {
        let source = format!("flowchart TD\nA[{}] --> B\n", "長いラベル".repeat(30));
        let layout = laid(&source);
        let max_width = MAX_LABEL_WIDTH + NODE_PAD_X * 2.0 + 30.0;
        assert!(layout.nodes[0].rect.w <= max_width);
        assert!(
            layout
                .texts
                .iter()
                .filter(|text| text.role == TextRole::Node)
                .count()
                > 2
        );
    }
}
