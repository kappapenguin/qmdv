//! GFM table column-width calculation, cell wrapping, and horizontal scrolling.

use qmdv_core::doc::{Align, Inline};

use crate::theme::Theme;

use super::inline::{
    flatten, inline_unit_segments, inline_units, line_content_bounds, measure_runs_width,
    push_line, shape_runs_all, shift_line_x,
};
use super::types::{Decoration, HScrollRegion, Line};
use super::{Area, Ctx, H_SCROLL_PAD, TextSpec};

/// Layout a GFM table: measured column widths, per-cell wrapping, alignment,
/// header background and a GitHub-style cell grid.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_table(
    ctx: &mut Ctx,
    block_id: usize,
    alignments: &[Align],
    header: &[Vec<Vec<Inline>>],
    rows: &[Vec<Vec<Inline>>],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let font_size = ctx.theme.base_font_size;
    let line_height = ctx.theme.line_height_for(font_size);
    let pad_x = ctx.theme.table_pad_x();
    let pad_y = ctx.theme.table_pad_y();
    let cols = alignments
        .len()
        .max(header.iter().map(Vec::len).max().unwrap_or(0))
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return 0.0;
    }

    let (widths, column_x, total_width) = resolve_table_geometry(
        ctx, header, rows, cols, area.x, area.width, font_size, pad_x,
    );
    // Horizontal-scroll mode: wide tables keep comfortable column widths and
    // become a clipped, horizontally scrollable region instead of being
    // crushed into the page width.
    let content_width = total_width + H_SCROLL_PAD;
    let scrollable = !ctx.wrap && total_width > area.width;
    let h_region = scrollable.then_some(block_id);
    let table_x = area.x;
    let border = ctx.theme.table_border;
    let header_bg = ctx.theme.table_header_bg;

    let mut cur_y = area.y;
    for (row_index, row) in header.iter().chain(rows.iter()).enumerate() {
        let is_header = row_index < header.len();
        let row_start = cur_y;
        let mut content_height = 0.0f32;
        let mut shaped: Vec<(usize, Vec<Line>)> = Vec::with_capacity(cols);
        for column in 0..cols {
            let inner_width = (widths[column] - pad_x * 2.0).max(1.0);
            let Some(cell) = row.get(column) else {
                continue;
            };
            let mut runs = flatten(cell, ctx.hard_breaks);
            if is_header {
                for run in &mut runs {
                    run.style.bold = true;
                }
            }
            if runs.is_empty() {
                continue;
            }
            let (mut lines, height) = shape_runs_all(
                ctx,
                &runs,
                Area {
                    x: 0.0,
                    y: row_start + pad_y,
                    width: inner_width,
                },
                TextSpec::new(font_size, ctx.theme.text),
                None,
            );
            let align = alignments.get(column).copied().unwrap_or(Align::None);
            for line in &mut lines {
                if let Some((left, right)) = line_content_bounds(line) {
                    let remaining = (inner_width - (right - left)).max(0.0);
                    let offset = match align {
                        Align::Center => remaining * 0.5,
                        Align::Right => remaining,
                        _ => 0.0,
                    };
                    let target = column_x[column] + pad_x + offset;
                    shift_line_x(line, (target - left).round());
                }
                // The cell's box is what hit testing / link clicks use when
                // several cell lines share the same Y band.
                line.x_range = Some((column_x[column], column_x[column] + widths[column]));
                line.h_region = h_region;
            }
            content_height = content_height.max(height);
            shaped.push((column, lines));
        }

        let row_height = content_height.max(line_height) + pad_y * 2.0;
        let row_bottom = row_start + row_height;
        let before = out.len();
        for (_, lines) in shaped {
            for line in lines {
                push_line(out, line, &ctx.y_range);
            }
        }
        let row_visible = row_bottom >= ctx.y_range.start && row_start <= ctx.y_range.end;
        if out.len() == before && row_visible {
            // Every cell is empty (or none of the shaped rows are visible but
            // the row itself is): keep a row carrier so the background, grid
            // and separator are still painted.
            out.push(empty_table_row_line(
                row_start, row_height, table_x, ctx.block, h_region,
            ));
        }

        decorate_table_row(
            &mut out[before..],
            row_index,
            is_header,
            row_start,
            row_height,
            row_bottom,
            table_x,
            total_width,
            &column_x,
            header_bg,
            border,
        );

        cur_y = row_bottom;
    }

    let height = cur_y - area.y;
    if scrollable {
        ctx.h_regions.push(HScrollRegion {
            id: block_id,
            x: table_x,
            y: area.y,
            width: area.width,
            height,
            content_width,
            max_scroll: (content_width - area.width).max(0.0),
            scroll_x: 0.0,
        });
    }
    height
}

/// Measure natural/minimum widths and resolve final column widths and X edges.
#[allow(clippy::too_many_arguments)]
fn resolve_table_geometry(
    ctx: &mut Ctx,
    header: &[Vec<Vec<Inline>>],
    rows: &[Vec<Vec<Inline>>],
    cols: usize,
    table_x: f32,
    available: f32,
    font_size: f32,
    pad_x: f32,
) -> (Vec<f32>, Vec<f32>, f32) {
    // Natural width = widest cell in the column + horizontal cell padding.
    // The minimum keeps header text and short body values (numbers, dates)
    // from wrapping when the table has to shrink.
    let mut natural = vec![0.0f32; cols];
    let mut minimums = vec![font_size * 1.5 + pad_x * 2.0; cols];
    for row in header.iter() {
        for (column, cell) in row.iter().enumerate().take(cols) {
            let runs = flatten(cell, ctx.hard_breaks);
            let width = measure_runs_width(ctx, &runs, font_size) + pad_x * 2.0;
            natural[column] = natural[column].max(width);
            minimums[column] = minimums[column].max(width);
        }
    }
    let short_value = font_size * 6.0 + pad_x * 2.0;
    for row in rows.iter() {
        for (column, cell) in row.iter().enumerate().take(cols) {
            let runs = flatten(cell, ctx.hard_breaks);
            let width = measure_runs_width(ctx, &runs, font_size) + pad_x * 2.0;
            natural[column] = natural[column].max(width);
            minimums[column] = minimums[column].max(width.min(short_value));
        }
    }
    let widths = if ctx.wrap {
        table_column_widths_min(&natural, &minimums, available)
    } else {
        scroll_table_column_widths(&natural, &minimums, available, ctx.theme)
    };
    let total_width: f32 = widths.iter().sum();
    let mut column_x = Vec::with_capacity(cols + 1);
    let mut x = table_x;
    column_x.push(x);
    for width in &widths {
        x += *width;
        column_x.push(x);
    }
    (widths, column_x, total_width)
}

fn empty_table_row_line(
    y: f32,
    height: f32,
    x: f32,
    block: usize,
    h_region: Option<usize>,
) -> Line {
    Line {
        y,
        height,
        x,
        block,
        fragments: Vec::new(),
        background: None,
        left_bars: Vec::new(),
        rule: false,
        marker: None,
        decorations: Vec::new(),
        details: None,
        image: None,
        maths: Vec::new(),
        source_row: None,
        logical: 0,
        soft_break: false,
        x_range: None,
        h_region,
        code_copy: None,
    }
}

/// Paint header background, vertical column borders, and top/bottom dividers.
#[allow(clippy::too_many_arguments)]
fn decorate_table_row(
    row_lines: &mut [Line],
    row_index: usize,
    is_header: bool,
    row_start: f32,
    row_height: f32,
    row_bottom: f32,
    table_x: f32,
    total_width: f32,
    column_x: &[f32],
    header_bg: crate::theme::Color,
    border: crate::theme::Color,
) {
    let visible = row_lines.len();
    for (offset, line) in row_lines.iter_mut().enumerate() {
        let row_offset = row_start - line.y;
        if is_header && offset == 0 {
            line.decorations.insert(
                0,
                Decoration::fill(table_x, row_offset, total_width, row_height, header_bg),
            );
        }
        if offset == 0 {
            for boundary in column_x {
                line.decorations.push(Decoration::fill(
                    *boundary, row_offset, 1.0, row_height, border,
                ));
            }
            // Top separator: only the table's leading edge (each row's bottom
            // edge already separates it from the following row).
            if row_index == 0 {
                line.decorations.push(Decoration::fill(
                    table_x,
                    row_offset,
                    total_width,
                    1.0,
                    border,
                ));
            }
        }
        if offset + 1 == visible {
            line.decorations.push(Decoration::fill(
                table_x,
                row_bottom - line.y - 1.0,
                total_width,
                1.0,
                border,
            ));
        }
    }
}

/// Column widths for horizontal-scroll table mode.
///
/// * If every column fits within `available`, the natural widths are kept so
///   the table does not wrap while the viewport has unused horizontal space.
/// * Otherwise each column keeps its comfortable minimum width and is capped
///   at `max(420px * scale, available / columns)`; any space left over after
///   the caps is then handed to columns whose natural content still needs it,
///   so a 2-column table fills the viewport instead of wrapping halfway across
///   the page.
/// * Genuinely wide multi-column tables keep their capped/minimum widths and
///   grow beyond `available`, turning into a horizontally scrollable region.
pub(super) fn scroll_table_column_widths(
    natural: &[f32],
    minimums: &[f32],
    available: f32,
    theme: &Theme,
) -> Vec<f32> {
    let count = natural.len();
    if count == 0 {
        return Vec::new();
    }
    let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
    let natural: Vec<f32> = natural
        .iter()
        .map(|&width| {
            if width.is_finite() {
                width.max(0.0)
            } else {
                0.0
            }
        })
        .collect();
    let minimums: Vec<f32> = (0..count)
        .map(|index| {
            let natural = natural[index].max(1.0);
            minimums
                .get(index)
                .copied()
                .unwrap_or(1.0)
                .max(1.0)
                .min(natural)
        })
        .collect();
    let available = if available.is_finite() {
        available.max(1.0)
    } else {
        1.0
    };
    let total: f32 = natural.iter().sum();
    if total <= available {
        return natural;
    }
    // The baseline cap keeps a prose column readable (~420px) but never lets
    // it starve the other columns; the per-column share is redistributed below.
    let cap = (420.0 * scale).max(available / count as f32);
    let mut widths: Vec<f32> = (0..count)
        .map(|index| {
            natural[index]
                .max(minimums[index])
                .min(cap)
                .max(minimums[index])
        })
        .collect();
    let sum: f32 = widths.iter().sum();
    let leftover = available - sum;
    if leftover > 0.0 {
        // Hand the remaining viewport space to columns whose natural width is
        // still larger than their allocation, proportionally to the deficit.
        let deficits: Vec<f32> = (0..count)
            .map(|index| (natural[index] - widths[index]).max(0.0))
            .collect();
        let deficit_total: f32 = deficits.iter().sum();
        if deficit_total > 0.0 {
            let grant = leftover.min(deficit_total);
            let ratio = grant / deficit_total;
            for (index, width) in widths.iter_mut().enumerate() {
                *width += deficits[index] * ratio;
            }
        }
    }
    widths
}

/// Pure column-width solver for tables.
///
/// `natural` are the content+padding widths, `available` the viewport width.
/// When everything fits the natural widths are kept (GitHub tables do not
/// stretch). Otherwise columns shrink proportionally with a `min` floor; if the
/// floor does not fit either, the result is scaled to the available width.
pub fn table_column_widths(natural: &[f32], available: f32, min: f32) -> Vec<f32> {
    let minimums = vec![min.max(1.0); natural.len()];
    table_column_widths_min(natural, &minimums, available)
}

/// Like [`table_column_widths`], with a per-column minimum width.
pub fn table_column_widths_min(natural: &[f32], minimums: &[f32], available: f32) -> Vec<f32> {
    let count = natural.len();
    if count == 0 {
        return Vec::new();
    }
    let natural: Vec<f32> = natural.iter().map(|w| w.max(0.0)).collect();
    let minimums: Vec<f32> = (0..count)
        .map(|i| minimums.get(i).copied().unwrap_or(1.0).max(0.0))
        .collect();
    let total: f32 = natural.iter().sum();
    let available = available.max(1.0);
    if total <= available {
        return natural;
    }
    let mut widths = vec![0.0f32; count];
    let mut free: Vec<usize> = (0..count).collect();
    loop {
        if free.is_empty() {
            break;
        }
        let free_total: f32 = free.iter().map(|&i| natural[i]).sum();
        let reserved: f32 = (0..count)
            .filter(|index| !free.contains(index))
            .map(|index| minimums[index])
            .sum();
        let budget = (available - reserved).max(0.0);
        if free_total <= 0.0 {
            let each = budget / free.len() as f32;
            for &index in &free {
                widths[index] = each.max(minimums[index]);
            }
            break;
        }
        let scale = budget / free_total;
        let small: Vec<usize> = free
            .iter()
            .copied()
            .filter(|&i| natural[i] * scale < minimums[i])
            .collect();
        if small.is_empty() {
            for &index in &free {
                widths[index] = natural[index] * scale;
            }
            break;
        }
        for &index in &small {
            widths[index] = minimums[index];
        }
        free.retain(|index| !small.contains(index));
    }
    for (index, width) in widths.iter_mut().enumerate() {
        *width = width.max(minimums[index]);
    }
    let sum: f32 = widths.iter().sum();
    if sum > available && sum > 0.0 {
        let scale = available / sum;
        for width in &mut widths {
            *width *= scale;
        }
    }
    widths
}

/// Estimated table height mirroring [`layout_table`]'s column solver.
///
/// In scroll mode (`wrap == false`) columns use
/// [`scroll_table_column_widths`]'s readable cap instead of being crushed into
/// the viewport width, so wide tables do not overestimate their height.
pub(super) fn estimate_table_height(
    header: &[Vec<Vec<Inline>>],
    rows: &[Vec<Vec<Inline>>],
    width: f32,
    theme: &Theme,
    wrap: bool,
    hard_breaks: bool,
) -> f32 {
    let font_size = theme.base_font_size;
    let line_height = theme.line_height_for(font_size);
    let pad_x = theme.table_pad_x();
    let pad_y = theme.table_pad_y();
    let columns = header
        .iter()
        .map(Vec::len)
        .chain(rows.iter().map(Vec::len))
        .max()
        .unwrap_or(0);
    if columns == 0 {
        return 0.0;
    }
    let char_width = (font_size * 0.6).max(1.0);
    let short_value = font_size * 6.0 + pad_x * 2.0;
    let mut natural = vec![0.0f32; columns];
    let mut minimums = vec![font_size * 1.5 + pad_x * 2.0; columns];
    for row in header {
        for (column, cell) in row.iter().enumerate().take(columns) {
            let cell_width = inline_units(cell, hard_breaks) as f32 * char_width + pad_x * 2.0;
            natural[column] = natural[column].max(cell_width);
            minimums[column] = minimums[column].max(cell_width);
        }
    }
    for row in rows {
        for (column, cell) in row.iter().enumerate().take(columns) {
            let cell_width = inline_units(cell, hard_breaks) as f32 * char_width + pad_x * 2.0;
            natural[column] = natural[column].max(cell_width);
            minimums[column] = minimums[column].max(cell_width.min(short_value));
        }
    }
    let widths = if wrap {
        table_column_widths_min(&natural, &minimums, width)
    } else {
        scroll_table_column_widths(&natural, &minimums, width, theme)
    };
    let mut total = 0.0;
    for row in header.iter().chain(rows.iter()) {
        let mut lines = 1.0f32;
        for (column, cell) in row.iter().enumerate().take(columns) {
            let inner_width = (widths[column] - pad_x * 2.0).max(1.0);
            let segments = inline_unit_segments(cell, hard_breaks);
            let segment_count = segments.len();
            let mut cell_lines = 0.0f32;
            for (index, units) in segments.into_iter().enumerate() {
                if units == 0 {
                    if index > 0 && index + 1 < segment_count {
                        cell_lines += 1.0;
                    }
                    continue;
                }
                let width_units = units as f32 * char_width;
                cell_lines += (width_units / inner_width).ceil().max(1.0);
            }
            lines = lines.max(cell_lines.max(1.0));
        }
        total += lines * line_height + pad_y * 2.0;
    }
    total
}
