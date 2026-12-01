//! Box layout for parsed math expressions.
//!
//! Layout is independent of any font rasterizer: a [`TextMeasurer`] supplies
//! em-based metrics and the engine turns them into a [`MathBox`] whose items
//! are already positioned relative to the formula baseline (positive Y goes
//! down). The renderer only has to rasterize text items and paint rules/lines.

use std::cell::Cell;

use crate::ast::{big_op_text, AccentKind, Expr, MathStyle, Symbol};

/// Metrics of a text run, in em units for the requested size.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextMetrics {
    /// Advance width.
    pub width: f32,
    /// Total line height.
    pub height: f32,
    /// Height above the baseline.
    pub ascent: f32,
}

/// Measures text runs for the layout engine.
///
/// `size_em` is the font size in em units relative to the base size (1.0 is
/// the body text size). Implementations return metrics in the same em units,
/// so the layout can scale everything by its `base_size_em` argument.
pub trait TextMeasurer {
    fn measure(&self, text: &str, size_em: f32, style: MathStyle) -> TextMetrics;
}

/// Display math uses full-size fractions and limits above/below big operators;
/// inline math shrinks fractions and puts limits beside ordinary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutStyle {
    Display,
    Inline,
}

/// One drawable item of a laid-out formula.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A text run whose baseline is at `(x, y)` (`size` in logical pixels).
    Text {
        x: f32,
        y: f32,
        text: String,
        size: f32,
        style: MathStyle,
    },
    /// A filled rectangle (fraction bars, radical bars, delimiter strokes).
    Rule { x: f32, y: f32, w: f32, h: f32 },
    /// A stroked line segment (radical diagonal, parenthesis arcs).
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        thickness: f32,
    },
    /// A pre-positioned child box (fractions, scripts, matrix cells, …).
    Group { x: f32, y: f32, child: Box<MathBox> },
}

/// A laid-out formula box.
///
/// `width` is the horizontal extent, `height` the distance from the top to the
/// baseline and `depth` the distance from the baseline to the bottom. Items
/// use the box origin as `(0, 0)` with the baseline at `y = 0`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MathBox {
    pub width: f32,
    pub height: f32,
    pub depth: f32,
    pub items: Vec<Item>,
}

impl MathBox {
    pub fn empty() -> Self {
        Self::default()
    }

    /// Append `child` at offset `(dx, dy)` from this box's origin.
    pub fn push_child(&mut self, child: MathBox, dx: f32, dy: f32) {
        self.items.push(Item::Group {
            x: dx,
            y: dy,
            child: Box::new(child),
        });
    }

    /// Deepest absolute X coordinate reached by any item (mainly for tests).
    pub fn right_edge(&self) -> f32 {
        let mut right = 0.0f32;
        for item in &self.items {
            let item_right = match item {
                Item::Text { x, text, size, .. } => x + text.chars().count() as f32 * size * 0.6,
                Item::Rule { x, w, .. } => x + w,
                Item::Line { x1, x2, .. } => x1.max(*x2),
                Item::Group { x, child, .. } => x + child.right_edge(),
            };
            right = right.max(item_right);
        }
        right
    }
}

/// Lay out a formula in display style.
pub fn layout(expr: &Expr, measurer: &dyn TextMeasurer, base_size_em: f32) -> MathBox {
    layout_with_style(expr, measurer, base_size_em, LayoutStyle::Display)
}

/// Lay out a formula in inline style.
pub fn layout_inline(expr: &Expr, measurer: &dyn TextMeasurer, base_size_em: f32) -> MathBox {
    layout_with_style(expr, measurer, base_size_em, LayoutStyle::Inline)
}

/// Lay out with an explicit display/inline style.
pub fn layout_with_style(
    expr: &Expr,
    measurer: &dyn TextMeasurer,
    base_size_em: f32,
    style: LayoutStyle,
) -> MathBox {
    layout_expr(
        expr,
        measurer,
        base_size_em.max(1.0),
        1.0,
        style,
        MathStyle::Normal,
    )
}

/// Layout recursion guard. The parser already bounds the AST depth, but the
/// layout API can be called with a hand-built AST, so it must be self-defensive
/// too (a stack overflow would kill the process).
const MAX_LAYOUT_DEPTH: usize = 96;

thread_local! {
    static LAYOUT_DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct LayoutDepthGuard {
    too_deep: bool,
}

impl LayoutDepthGuard {
    fn enter() -> Self {
        let depth = LAYOUT_DEPTH.with(|cell| {
            let value = cell.get().saturating_add(1);
            cell.set(value);
            value
        });
        Self {
            too_deep: depth > MAX_LAYOUT_DEPTH,
        }
    }
}

impl Drop for LayoutDepthGuard {
    fn drop(&mut self) {
        LAYOUT_DEPTH.with(|cell| cell.set(cell.get().saturating_sub(1)));
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_expr(
    expr: &Expr,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let guard = LayoutDepthGuard::enter();
    if guard.too_deep {
        return MathBox::default();
    }
    match expr {
        Expr::Seq(items) => layout_sequence(items, measurer, base, size, style, text_style),
        Expr::Symbol(symbol) => layout_symbol(symbol, measurer, base, size, text_style),
        Expr::Text(text) => layout_text(text, measurer, base, size, MathStyle::Text),
        Expr::Space(factor) => MathBox {
            width: factor * base * size,
            height: 0.0,
            depth: 0.0,
            items: Vec::new(),
        },
        Expr::Frac { num, den } => layout_frac(num, den, measurer, base, size, style, text_style),
        Expr::Sqrt { index, body } => layout_sqrt(
            index.as_deref(),
            body,
            measurer,
            base,
            size,
            style,
            text_style,
        ),
        Expr::Script {
            base: body,
            sub,
            sup,
        } => layout_script(
            body,
            sub.as_deref(),
            sup.as_deref(),
            measurer,
            base,
            size,
            style,
            text_style,
        ),
        Expr::Matrix { env, rows } => {
            layout_matrix(env, rows, measurer, base, size, style, text_style)
        }
        Expr::Delim { left, right, body } => {
            layout_delim(left, right, body, measurer, base, size, style, text_style)
        }
        Expr::BigOp { op, lower, upper } => layout_big_op(
            *op,
            lower.as_deref(),
            upper.as_deref(),
            measurer,
            base,
            size,
            style,
            text_style,
        ),
        Expr::Accent { kind, body } => {
            layout_accent(*kind, body, measurer, base, size, style, text_style)
        }
        Expr::Styled {
            style: inner_style,
            body,
        } => layout_expr(
            body,
            measurer,
            base,
            size,
            style,
            combine_style(text_style, *inner_style),
        ),
    }
}

fn combine_style(outer: MathStyle, inner: MathStyle) -> MathStyle {
    if inner == MathStyle::Normal {
        outer
    } else {
        inner
    }
}

fn layout_sequence(
    items: &[Expr],
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let mut out = MathBox::empty();
    let mut x = 0.0f32;
    for item in items {
        let child = layout_expr(item, measurer, base, size, style, text_style);
        let child_width = child.width.max(0.0);
        out.width = x + child_width;
        out.height = out.height.max(child.height);
        out.depth = out.depth.max(child.depth);
        out.push_child(child, x, 0.0);
        x += child_width;
    }
    out.width = x;
    out
}

fn layout_symbol(
    symbol: &Symbol,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    text_style: MathStyle,
) -> MathBox {
    let (text, resolved) = match symbol {
        Symbol::Char(ch) => {
            let style = if text_style == MathStyle::Normal && ch.is_alphabetic() {
                MathStyle::Italic
            } else {
                text_style
            };
            (ch.to_string(), style)
        }
        Symbol::Text(text) => (
            text.clone(),
            if text_style == MathStyle::Normal {
                MathStyle::Roman
            } else {
                text_style
            },
        ),
    };
    layout_text(&text, measurer, base, size, resolved)
}

fn layout_text(
    text: &str,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: MathStyle,
) -> MathBox {
    if text.is_empty() {
        return MathBox::empty();
    }
    let metrics = measurer.measure(text, size, style);
    let width = (metrics.width * base).max(0.0);
    let height = (metrics.height * base).max(0.0);
    let ascent = (metrics.ascent * base).clamp(0.0, height);
    MathBox {
        width,
        height: ascent,
        depth: (height - ascent).max(0.0),
        items: vec![Item::Text {
            x: 0.0,
            y: 0.0,
            text: text.to_owned(),
            size: (size * base).max(1.0),
            style,
        }],
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_frac(
    num: &Expr,
    den: &Expr,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let inner = match style {
        LayoutStyle::Display => size,
        LayoutStyle::Inline => size * 0.88,
    };
    let num_box = layout_expr(num, measurer, base, inner, style, text_style);
    let den_box = layout_expr(den, measurer, base, inner, style, text_style);
    let em = base * size;
    let axis = em * 0.28;
    let pad = em * 0.12;
    let thickness = (em * 0.06).max(1.0);
    let width = num_box.width.max(den_box.width) + em * 0.2;
    let height = axis + pad + num_box.height + num_box.depth;
    // Both numerator and denominator are centred on the math axis (which sits
    // `axis` above the baseline), not on the baseline itself.
    let depth = (-axis + pad + den_box.height + den_box.depth).max(0.0);
    let mut out = MathBox {
        width,
        height,
        depth,
        items: Vec::new(),
    };
    let num_x = (width - num_box.width).max(0.0) * 0.5;
    let num_y = -(axis + pad + num_box.depth);
    out.push_child(num_box, num_x, num_y);
    let den_x = (width - den_box.width).max(0.0) * 0.5;
    let den_y = -axis + pad + den_box.height;
    out.push_child(den_box, den_x, den_y);
    out.items.push(Item::Rule {
        x: 0.0,
        y: -axis - thickness * 0.5,
        w: width,
        h: thickness,
    });
    out
}

#[allow(clippy::too_many_arguments)]
fn layout_sqrt(
    index: Option<&Expr>,
    body: &Expr,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let body_box = layout_expr(body, measurer, base, size, style, text_style);
    let em = base * size;
    let thickness = (em * 0.06).max(1.0);
    let gap = em * 0.10;
    let radical_width = em * 0.45 + body_box.height * 0.12;
    let top = -(body_box.height + gap + thickness);
    let mut out = MathBox::empty();
    out.width = radical_width + body_box.width + em * 0.08;
    out.height = body_box.height + gap + thickness * 2.0;
    out.depth = body_box.depth;
    let body_x = radical_width;
    out.push_child(body_box, body_x, 0.0);
    out.items.push(Item::Rule {
        x: body_x,
        y: top,
        w: (out.width - body_x).max(1.0),
        h: thickness,
    });
    let top_point = (body_x * 0.55, top);
    let bottom_point = (radical_width * 0.10, gap + thickness);
    out.items.push(Item::Line {
        x1: 0.0,
        y1: em * 0.02,
        x2: top_point.0,
        y2: top_point.1,
        thickness,
    });
    out.items.push(Item::Line {
        x1: top_point.0,
        y1: top_point.1,
        x2: bottom_point.0,
        y2: bottom_point.1,
        thickness,
    });
    if let Some(index) = index {
        let index_box = layout_expr(index, measurer, base, size * 0.55, style, text_style);
        let index_y = top - index_box.depth - em * 0.05;
        out.height = out.height.max(-index_y + index_box.height);
        out.push_child(index_box, radical_width * 0.05, index_y);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn layout_script(
    body: &Expr,
    sub: Option<&Expr>,
    sup: Option<&Expr>,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let base_box = layout_expr(body, measurer, base, size, style, text_style);
    let script_size = size * 0.70;
    let sup_box = sup.map(|expr| layout_expr(expr, measurer, base, script_size, style, text_style));
    let sub_box = sub.map(|expr| layout_expr(expr, measurer, base, script_size, style, text_style));
    let em = base * size;
    let sup_shift = (em * 0.42).max(base_box.height * 0.55);
    let sub_shift = (em * 0.20).max(base_box.depth * 0.5);
    let script_x = base_box.width + em * 0.06;
    let script_width = sup_box
        .as_ref()
        .map(|b| b.width)
        .unwrap_or(0.0)
        .max(sub_box.as_ref().map(|b| b.width).unwrap_or(0.0));
    let has_script = sub.is_some() || sup.is_some();
    let mut out = MathBox {
        width: base_box.width
            + if has_script {
                script_width + em * 0.06
            } else {
                0.0
            },
        height: base_box.height,
        depth: base_box.depth,
        items: Vec::new(),
    };
    out.push_child(base_box, 0.0, 0.0);
    if let Some(sup_box) = sup_box {
        let y = -sup_shift;
        out.height = out.height.max(-y + sup_box.height);
        out.depth = out.depth.max(y + sup_box.depth);
        out.push_child(sup_box, script_x, y);
    }
    if let Some(sub_box) = sub_box {
        let y = sub_shift + sub_box.height;
        out.depth = out.depth.max(y + sub_box.depth);
        out.push_child(sub_box, script_x, y);
    }
    out
}

fn matrix_delimiters(env: &str) -> (&'static str, &'static str) {
    match env {
        "pmatrix" => ("(", ")"),
        "bmatrix" => ("[", "]"),
        "vmatrix" => ("|", "|"),
        "Vmatrix" => ("\u{2016}", "\u{2016}"),
        "Bmatrix" => ("{", "}"),
        "cases" => ("{", ""),
        _ => ("", ""),
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_matrix(
    env: &str,
    rows: &[Vec<Vec<Expr>>],
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let em = base * size;
    let col_gap = em * 0.75;
    let row_gap = em * 0.45;
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if rows.is_empty() || columns == 0 {
        return MathBox::empty();
    }

    let cells: Vec<Vec<MathBox>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| layout_sequence(cell, measurer, base, size, style, text_style))
                .collect()
        })
        .collect();

    let mut column_widths = vec![0.0f32; columns];
    for row in &cells {
        for (column, cell) in row.iter().enumerate() {
            column_widths[column] = column_widths[column].max(cell.width);
        }
    }
    let mut row_heights = Vec::with_capacity(rows.len());
    let mut row_depths = Vec::with_capacity(rows.len());
    for row in &cells {
        let mut height: f32 = 0.0;
        let mut depth: f32 = 0.0;
        for cell in row {
            height = height.max(cell.height);
            depth = depth.max(cell.depth);
        }
        row_heights.push(height);
        row_depths.push(depth);
    }

    let content_width: f32 =
        column_widths.iter().sum::<f32>() + col_gap * (columns.saturating_sub(1)) as f32;
    let content_height: f32 = row_heights
        .iter()
        .zip(row_depths.iter())
        .map(|(height, depth)| height + depth)
        .sum::<f32>()
        + row_gap * (rows.len().saturating_sub(1)) as f32;

    let (left, right) = matrix_delimiters(env);
    let left_box = layout_delimiter(left, content_height, 0.0, base, size);
    let right_box = layout_delimiter(right, content_height, 0.0, base, size);
    let sep = if left_box.width > 0.0 || right_box.width > 0.0 {
        em * 0.12
    } else {
        0.0
    };
    let body_x = left_box.width + sep;
    let width = body_x + content_width + sep + right_box.width;

    let mut out = MathBox {
        width,
        height: content_height,
        depth: 0.0,
        items: Vec::new(),
    };
    // The matrix body sits on the baseline (TeX centres it around the math
    // axis; a bottom-aligned block is simpler and stays stable when only the
    // row count changes).
    let mut row_top = -content_height;
    for (row_index, row) in cells.iter().enumerate() {
        let baseline = row_top + row_heights[row_index];
        let mut column_x = body_x;
        for (column, cell) in row.iter().enumerate() {
            let cell_x = if env == "cases" {
                column_x
            } else {
                column_x + (column_widths[column] - cell.width).max(0.0) * 0.5
            };
            out.push_child(cell.clone(), cell_x, baseline);
            column_x += column_widths[column] + col_gap;
        }
        row_top += row_heights[row_index] + row_depths[row_index] + row_gap;
    }

    let delim_height = content_height + em * 0.16;
    let delim_depth = em * 0.16;
    let left_box = layout_delimiter(left, delim_height, delim_depth, base, size);
    let right_box = layout_delimiter(right, delim_height, delim_depth, base, size);
    if left_box.width > 0.0 {
        out.push_child(left_box, 0.0, 0.0);
    }
    if right_box.width > 0.0 {
        let right_x = width - right_box.width;
        out.push_child(right_box, right_x, 0.0);
    }
    out.height = out.height.max(delim_height);
    out.depth = out.depth.max(delim_depth);
    out
}

/// Build a stretched delimiter of the given height/depth.
fn layout_delimiter(text: &str, height: f32, depth: f32, base: f32, size: f32) -> MathBox {
    if text.is_empty() {
        return MathBox::empty();
    }
    let em = base * size;
    let total = (height + depth).max(em);
    let thickness = (em * 0.07).max(1.0);
    let mut out = MathBox {
        width: 0.0,
        height,
        depth,
        items: Vec::new(),
    };
    let top = -height;
    let bottom = depth;
    match text {
        "(" | ")" => {
            let width = em * 0.38;
            let mid = (top + bottom) * 0.5;
            // Quadratic Bezier from the top hook through a left/right bulge to
            // the bottom hook, sampled into short segments.
            let bulge = if text == "(" { 0.0 } else { width };
            let outer = if text == "(" { width } else { 0.0 };
            let segments = 8;
            let mut points = Vec::with_capacity(segments + 1);
            for index in 0..=segments {
                let t = index as f32 / segments as f32;
                let one = 1.0 - t;
                let x = one * one * outer + 2.0 * one * t * bulge + t * t * outer;
                let y = one * one * top + 2.0 * one * t * mid + t * t * bottom;
                points.push((x, y));
            }
            out.width = width;
            push_polyline(&mut out, &points, thickness);
        }
        "[" | "]" => {
            let width = em * 0.32;
            let vertical_x = if text == "[" { 0.0 } else { width };
            let dir = if text == "[" { 1.0 } else { -1.0 };
            out.width = width;
            out.items.push(Item::Line {
                x1: vertical_x,
                y1: top,
                x2: vertical_x,
                y2: bottom,
                thickness,
            });
            out.items.push(Item::Line {
                x1: vertical_x,
                y1: top,
                x2: vertical_x + dir * width * 0.5,
                y2: top,
                thickness,
            });
            out.items.push(Item::Line {
                x1: vertical_x,
                y1: bottom,
                x2: vertical_x + dir * width * 0.5,
                y2: bottom,
                thickness,
            });
        }
        "{" | "}" => {
            let width = em * 0.34;
            let mid = (top + bottom) * 0.5;
            let span = bottom - top;
            let spine = width * 0.58;
            let cusp = 0.0;
            let mut points = vec![
                (width, top),
                (spine, top + span * 0.08),
                (spine, mid - span * 0.05),
                (cusp, mid),
                (spine, mid + span * 0.05),
                (spine, bottom - span * 0.08),
                (width, bottom),
            ];
            if text == "}" {
                for (x, _) in &mut points {
                    *x = width - *x;
                }
            }
            out.width = width;
            push_polyline(&mut out, &points, thickness);
        }
        "|" | "\u{2016}" => {
            let width = em * 0.16;
            out.width = width;
            out.items.push(Item::Rule {
                x: width * 0.35,
                y: top,
                w: thickness,
                h: total,
            });
            if text == "\u{2016}" {
                out.items.push(Item::Rule {
                    x: width * 0.35 + thickness * 1.8,
                    y: top,
                    w: thickness,
                    h: total,
                });
            }
        }
        "\u{27e8}" | "\u{27e9}" | "<" | ">" => {
            let width = em * 0.34;
            let left = matches!(text, "\u{27e8}" | "<");
            let open = if left { 0.0 } else { width };
            let point = if left { width } else { 0.0 };
            out.width = width;
            out.items.push(Item::Line {
                x1: open,
                y1: top,
                x2: point,
                y2: (top + bottom) * 0.5,
                thickness,
            });
            out.items.push(Item::Line {
                x1: point,
                y1: (top + bottom) * 0.5,
                x2: open,
                y2: bottom,
                thickness,
            });
        }
        "\u{2308}" | "\u{2309}" | "\u{230a}" | "\u{230b}" => {
            let width = em * 0.32;
            let left = matches!(text, "\u{2308}" | "\u{230a}");
            let vertical_x = if left { 0.0 } else { width };
            let dir = if left { 1.0 } else { -1.0 };
            let horizontal_y = if matches!(text, "\u{2308}" | "\u{2309}") {
                top
            } else {
                bottom
            };
            out.width = width;
            out.items.push(Item::Line {
                x1: vertical_x,
                y1: top,
                x2: vertical_x,
                y2: bottom,
                thickness,
            });
            out.items.push(Item::Line {
                x1: vertical_x,
                y1: horizontal_y,
                x2: vertical_x + dir * width * 0.5,
                y2: horizontal_y,
                thickness,
            });
        }
        _ => {
            // Unknown delimiter: a plain vertical bar keeps the formula
            // readable without depending on font coverage.
            let width = em * 0.18;
            out.width = width;
            out.items.push(Item::Rule {
                x: width * 0.5,
                y: top,
                w: thickness,
                h: total,
            });
        }
    }
    out
}

/// Append a stroked polyline as individual line items.
fn push_polyline(out: &mut MathBox, points: &[(f32, f32)], thickness: f32) {
    for pair in points.windows(2) {
        let (x1, y1) = pair[0];
        let (x2, y2) = pair[1];
        out.items.push(Item::Line {
            x1,
            y1,
            x2,
            y2,
            thickness,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_delim(
    left: &str,
    right: &str,
    body: &Expr,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let body_box = layout_expr(body, measurer, base, size, style, text_style);
    let em = base * size;
    let left_box = layout_delimiter(
        left,
        body_box.height + em * 0.1,
        body_box.depth + em * 0.1,
        base,
        size,
    );
    let right_box = layout_delimiter(
        right,
        body_box.height + em * 0.1,
        body_box.depth + em * 0.1,
        base,
        size,
    );
    let gap = if left_box.width > 0.0 || right_box.width > 0.0 {
        em * 0.10
    } else {
        0.0
    };
    let mut out = MathBox {
        width: left_box.width + gap + body_box.width + gap + right_box.width,
        height: body_box.height.max(left_box.height).max(right_box.height),
        depth: body_box.depth.max(left_box.depth).max(right_box.depth),
        items: Vec::new(),
    };
    let body_x = left_box.width + gap;
    out.push_child(body_box, body_x, 0.0);
    if left_box.width > 0.0 {
        out.push_child(left_box, 0.0, 0.0);
    }
    if right_box.width > 0.0 {
        let right_x = out.width - right_box.width;
        out.push_child(right_box, right_x, 0.0);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn layout_big_op(
    op: char,
    lower: Option<&Expr>,
    upper: Option<&Expr>,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let em = base * size;
    let display = style == LayoutStyle::Display;
    let op_scale = if display { 1.35 } else { 1.10 };
    let op_size = size * op_scale;
    let op_text = big_op_text(op);
    let op_style = if op_text.is_ascii() {
        MathStyle::Roman
    } else {
        MathStyle::Normal
    };
    let op_box = layout_text(op_text, measurer, base, op_size, op_style);
    let limit_size = size * 0.70;
    let lower_box =
        lower.map(|expr| layout_expr(expr, measurer, base, limit_size, style, text_style));
    let upper_box =
        upper.map(|expr| layout_expr(expr, measurer, base, limit_size, style, text_style));

    if display {
        let width = op_box
            .width
            .max(lower_box.as_ref().map(|b| b.width).unwrap_or(0.0))
            .max(upper_box.as_ref().map(|b| b.width).unwrap_or(0.0));
        let gap = em * 0.10;
        let mut height = op_box.height;
        let mut depth = op_box.depth;
        let op_height = op_box.height;
        if let Some(upper) = &upper_box {
            height = height.max(op_box.height + gap + upper.height + upper.depth);
        }
        if let Some(lower) = &lower_box {
            depth = depth.max(op_box.depth + gap + lower.height + lower.depth);
        }
        let mut out = MathBox {
            width,
            height,
            depth,
            items: Vec::new(),
        };
        let op_x = (width - op_box.width).max(0.0) * 0.5;
        out.push_child(op_box, op_x, 0.0);
        if let Some(upper) = upper_box {
            let x = (width - upper.width).max(0.0) * 0.5;
            let y = -(op_height + gap + upper.depth);
            out.push_child(upper, x, y);
        }
        if let Some(lower) = lower_box {
            let x = (width - lower.width).max(0.0) * 0.5;
            let y = depth - lower.depth - em * 0.02;
            out.push_child(lower, x, y);
        }
        out
    } else {
        // Inline style: limits are ordinary scripts placed to the right.
        let script_x = op_box.width + em * 0.04;
        let script_width = lower_box
            .as_ref()
            .map(|b| b.width)
            .unwrap_or(0.0)
            .max(upper_box.as_ref().map(|b| b.width).unwrap_or(0.0));
        let has_script = lower.is_some() || upper.is_some();
        let mut out = MathBox {
            width: op_box.width
                + if has_script {
                    script_width + em * 0.04
                } else {
                    0.0
                },
            height: op_box.height,
            depth: op_box.depth,
            items: Vec::new(),
        };
        out.push_child(op_box, 0.0, 0.0);
        if let Some(upper) = upper_box {
            let y = -em * 0.42;
            out.height = out.height.max(-y + upper.height);
            out.push_child(upper, script_x, y);
        }
        if let Some(lower) = lower_box {
            let y = em * 0.20 + lower.height;
            out.depth = out.depth.max(y + lower.depth);
            out.push_child(lower, script_x, y);
        }
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_accent(
    kind: AccentKind,
    body: &Expr,
    measurer: &dyn TextMeasurer,
    base: f32,
    size: f32,
    style: LayoutStyle,
    text_style: MathStyle,
) -> MathBox {
    let body_box = layout_expr(body, measurer, base, size, style, text_style);
    let em = base * size;
    let gap = em * 0.08;
    let accent_size = size * 0.85;
    let mut out = MathBox {
        width: body_box.width,
        height: body_box.height,
        depth: body_box.depth,
        items: Vec::new(),
    };
    out.push_child(body_box, 0.0, 0.0);
    match kind {
        AccentKind::Bar | AccentKind::Overline => {
            let thickness = (em * if kind == AccentKind::Bar { 0.07 } else { 0.05 }).max(1.0);
            let y = -(out.height + gap);
            out.items.push(Item::Rule {
                x: 0.0,
                y,
                w: out.width,
                h: thickness,
            });
            out.height += gap + thickness;
        }
        _ => {
            let accent = layout_text(kind.glyph(), measurer, base, accent_size, MathStyle::Normal);
            let y = -(out.height + gap + accent.depth);
            out.height = out.height.max(-y + accent.height);
            let x = (out.width - accent.width).max(0.0) * 0.5;
            out.push_child(accent, x, y);
        }
    }
    out
}

/// Cheap deterministic measurer for offscreen height estimates.
///
/// It approximates every character as 0.5 em wide, 1.0 em tall with an 0.8 em
/// ascent. Real rendering always uses the font-backed measurer.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApproxMeasurer;

impl TextMeasurer for ApproxMeasurer {
    fn measure(&self, text: &str, size_em: f32, _style: MathStyle) -> TextMetrics {
        let characters = text.chars().count() as f32;
        TextMetrics {
            width: characters * 0.5 * size_em,
            height: size_em,
            ascent: 0.8 * size_em,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    /// Deterministic measurer: 0.5 em per character, 1 em tall.
    struct MockMeasurer;

    impl TextMeasurer for MockMeasurer {
        fn measure(&self, text: &str, size_em: f32, _style: MathStyle) -> TextMetrics {
            TextMetrics {
                width: text.chars().count() as f32 * 0.5 * size_em,
                height: size_em,
                ascent: size_em * 0.8,
            }
        }
    }

    fn laid(tex: &str) -> MathBox {
        let expr = parse(tex).expect("parse");
        layout(&expr, &MockMeasurer, 16.0)
    }

    fn text_items(root: &MathBox) -> Vec<&Item> {
        let mut items = Vec::new();
        for item in &root.items {
            match item {
                Item::Group { child, .. } => items.extend(text_items(child)),
                Item::Text { .. } => items.push(item),
                _ => {}
            }
        }
        items
    }

    #[test]
    fn fractions_and_roots_have_positive_extents() {
        let frac = laid(r"\frac{1}{2}");
        assert!(frac.width > 0.0);
        assert!(frac.height > 0.0);
        assert!(frac.depth > 0.0);
        fn has_rule(root: &MathBox) -> bool {
            root.items.iter().any(|item| match item {
                Item::Rule { .. } => true,
                Item::Group { child, .. } => has_rule(child),
                _ => false,
            })
        }
        assert!(has_rule(&frac));
        let root = laid(r"\sqrt{2}");
        assert!(root.width > 0.0 && root.height > 0.0);
        assert!(root.width > laid("2").width, "radical should add width");
    }

    #[test]
    fn superscript_is_placed_above_the_baseline() {
        let script = laid("x^2");
        let mut sup_y = None;
        for item in &script.items {
            if let Item::Group { child, y, .. } = item {
                if text_items(child)
                    .iter()
                    .any(|item| matches!(*item, Item::Text { text, .. } if text == "2"))
                {
                    sup_y = Some(*y);
                }
            }
        }
        assert!(sup_y.unwrap_or(0.0) < 0.0, "superscript must move up");
        assert!(script.height > laid("x").height);
    }

    #[test]
    fn matrix_keeps_all_columns_and_rows() {
        let matrix = laid(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}");
        assert!(matrix.width > 0.0);
        assert!(matrix.height > 0.0);
        let texts: Vec<String> = text_items(&matrix)
            .into_iter()
            .filter_map(|item| match item {
                Item::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        for expected in ["a", "b", "c", "d"] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn left_right_delimiters_stretch_with_their_body() {
        let plain = laid("x");
        let tall = laid(r"\left( \frac{a}{b} \right)");
        assert!(tall.height + tall.depth > plain.height + plain.depth);
        fn line_count(root: &MathBox) -> usize {
            root.items
                .iter()
                .map(|item| match item {
                    Item::Line { .. } => 1,
                    Item::Group { child, .. } => line_count(child),
                    _ => 0,
                })
                .sum()
        }
        assert!(line_count(&tall) >= 4, "expected four paren strokes");
    }

    #[test]
    fn big_operator_limits_stack_in_display_style() {
        let expr = parse(r"\sum_{i=0}^{n} i").expect("parse");
        let display = layout_with_style(&expr, &MockMeasurer, 16.0, LayoutStyle::Display);
        let inline = layout_with_style(&expr, &MockMeasurer, 16.0, LayoutStyle::Inline);
        assert!(display.height > inline.height);
        let sum = laid(r"\sum_{i=0}^{n}");
        assert!(sum.depth > 0.0);
    }

    #[test]
    fn greek_and_text_render_as_text_items() {
        let boxed = laid(r"\alpha + \text{ ok }");
        let texts: Vec<String> = text_items(&boxed)
            .into_iter()
            .filter_map(|item| match item {
                Item::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|text| text == "α"));
        assert!(texts.iter().any(|text| text.contains("ok")));
    }

    #[test]
    fn every_expression_lays_out_without_panicking() {
        for tex in [
            "",
            r"\frac{1}{2}",
            r"\sqrt[3]{x}",
            r"\hat x",
            r"\vec{v}",
            r"\bar{x}",
            r"\begin{cases} 1 & x>0 \\ 0 & \text{else} \end{cases}",
            r"\left[ \begin{matrix} a & b \end{matrix} \right]",
            r"\lim_{x \to 0} \frac{\sin x}{x}",
            r"\int_0^1 x^2 \, dx",
            r"\unknown{cmd}",
        ] {
            let expr = parse(tex).unwrap_or_else(|error| panic!("{tex}: {error}"));
            let boxed = layout(&expr, &MockMeasurer, 14.0);
            assert!(boxed.width.is_finite() && boxed.height.is_finite());
        }
    }

    #[test]
    fn approx_measurer_produces_sane_metrics() {
        let metrics = ApproxMeasurer.measure("abc", 1.0, MathStyle::Normal);
        assert!(metrics.width > 0.0);
        assert!(metrics.ascent <= metrics.height);
    }

    #[test]
    fn hand_built_deep_asts_do_not_overflow_the_stack() {
        // Bypass the parser's own depth guard: the layout must defend itself.
        let mut expr = Expr::Symbol(Symbol::Char('x'));
        for _ in 0..2_000 {
            expr = Expr::Seq(vec![expr]);
        }
        let boxed = layout(&expr, &MockMeasurer, 14.0);
        assert!(boxed.width.is_finite() && boxed.height.is_finite());
    }
}
