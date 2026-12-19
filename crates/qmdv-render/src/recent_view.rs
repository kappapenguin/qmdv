//! "最近のアクセス" (recently opened) start view.
//!
//! Shows the most-recently opened files and folders grouped by directory when
//! no document is open (`StartupMode::Recent`) or when the recent-access
//! toolbar button is toggled on. Geometry is computed without fonts so it can
//! be unit-tested headlessly; drawing uses the shared glyph cache and embedded
//! icons.

use std::path::{Path, PathBuf};

use crate::canvas::CanvasMut;
use qmdv_core::recent::{RecentEntry, display_path, group_recent_entries};

use crate::Rect;
use crate::draw::{Clip, fill_rect};
use crate::fonts::Fonts;
use crate::icons::{Icon, draw_icon};
use crate::theme::Theme;
use crate::ui::{UiText, draw_text};

/// Metrics of the recent-items view. Colors come from [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecentViewStyle {
    pub title_height: f32,
    /// Height of a directory group header.
    pub group_height: f32,
    pub row_height: f32,
    pub font_size: f32,
    pub title_font_size: f32,
    pub padding: f32,
    pub icon_size: f32,
    /// Uniform scale derived from the theme's base font size.
    pub scale: f32,
}

impl Default for RecentViewStyle {
    fn default() -> Self {
        Self {
            title_height: 44.0,
            group_height: 28.0,
            row_height: 34.0,
            font_size: 14.0,
            title_font_size: 17.0,
            padding: 12.0,
            icon_size: 16.0,
            scale: 1.0,
        }
    }
}

impl RecentViewStyle {
    /// Scale the fixed metrics with the theme's base font size (zoom × DPI).
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            title_height: base.title_height * scale,
            group_height: base.group_height * scale,
            row_height: base.row_height * scale,
            font_size: base.font_size * scale,
            title_font_size: base.title_font_size * scale,
            padding: base.padding * scale,
            icon_size: base.icon_size * scale,
            scale,
        }
    }
}

/// What clicking a recent-view row opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecentHit {
    /// Clicking a directory group header opens that directory.
    Group {
        directory: PathBuf,
        first_index: usize,
    },
    /// Clicking an entry row opens the entry at this original index into the
    /// entries slice handed to [`RecentView::compute`].
    Entry { index: usize },
}

/// Kind of a laid-out row in the recent view.
#[derive(Debug, Clone)]
pub enum RecentRowKind {
    /// Directory group header.
    Header {
        directory: PathBuf,
        first_index: usize,
    },
    /// Indented file or folder row inside a group.
    Entry { entry: RecentEntry, index: usize },
}

/// One laid-out recent row (device logical pixels).
#[derive(Debug, Clone)]
pub struct RecentRow {
    pub kind: RecentRowKind,
    /// Row rectangle (already scrolled; may extend outside the view).
    pub rect: Rect,
}

/// Computed geometry of the recent-items view.
#[derive(Debug, Clone)]
pub struct RecentView {
    pub rect: Rect,
    pub title_rect: Rect,
    pub rows: Vec<RecentRow>,
    pub style: RecentViewStyle,
    pub scroll: f32,
    pub max_scroll: f32,
    pub empty: bool,
}

impl RecentView {
    /// Lay out `entries` (grouped by parent directory) inside `rect` at
    /// `scroll`.
    ///
    /// The scroll offset is clamped to `[0, max_scroll]`; non-finite values
    /// become 0.
    pub fn compute(
        rect: Rect,
        entries: &[RecentEntry],
        scroll: f32,
        style: RecentViewStyle,
    ) -> Self {
        let width = if rect.width.is_finite() {
            rect.width.max(0.0)
        } else {
            0.0
        };
        let height = if rect.height.is_finite() {
            rect.height.max(0.0)
        } else {
            0.0
        };
        let rect = Rect::new(rect.x, rect.y, width, height);
        let title_height = style.title_height.max(0.0).min(height);
        let title_rect = Rect::new(rect.x, rect.y, width, title_height);
        let content_top = rect.y + title_height;
        let content_height = (height - title_height).max(0.0);
        let row_height = style.row_height.max(1.0);
        let group_height = style.group_height.max(1.0);
        let groups = group_recent_entries(entries);

        let mut total = 0.0;
        for group in &groups {
            total += group_height + group.entries.len() as f32 * row_height;
        }
        let max_scroll = (total - content_height).max(0.0);
        let scroll = if scroll.is_finite() {
            scroll.clamp(0.0, max_scroll)
        } else {
            0.0
        };

        let mut rows = Vec::new();
        let mut y = content_top - scroll;
        for group in &groups {
            rows.push(RecentRow {
                kind: RecentRowKind::Header {
                    directory: group.directory.clone(),
                    first_index: group.first_index,
                },
                rect: Rect::new(rect.x, y, width, group_height),
            });
            y += group_height;
            for (entry, index) in group.entries.iter().cloned().zip(group.indices.iter()) {
                rows.push(RecentRow {
                    kind: RecentRowKind::Entry {
                        entry,
                        index: *index,
                    },
                    rect: Rect::new(rect.x, y, width, row_height),
                });
                y += row_height;
            }
        }

        Self {
            rect,
            title_rect,
            rows,
            style,
            scroll,
            max_scroll,
            empty: entries.is_empty(),
        }
    }

    /// Index of the laid-out row under a device-space point, if any.
    pub fn hit_row(&self, x: f32, y: f32) -> Option<usize> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let rect = self.rect;
        if x < rect.x || x >= rect.x + rect.width {
            return None;
        }
        let content_top = self.title_rect.y + self.title_rect.height;
        if y < content_top || y >= rect.y + rect.height {
            return None;
        }
        self.rows
            .iter()
            .position(|row| y >= row.rect.y && y < row.rect.y + row.rect.height)
    }

    /// Hit-test a point, mapping entry rows back to their original index.
    pub fn hit(&self, x: f32, y: f32) -> Option<RecentHit> {
        let row = self.rows.get(self.hit_row(x, y)?)?;
        match &row.kind {
            RecentRowKind::Header {
                directory,
                first_index,
            } => Some(RecentHit::Group {
                directory: directory.clone(),
                first_index: *first_index,
            }),
            RecentRowKind::Entry { index, .. } => Some(RecentHit::Entry { index: *index }),
        }
    }

    /// New scroll offset after a wheel delta (`delta` > 0 scrolls down).
    pub fn scrolled_by(&self, delta: f32) -> f32 {
        if !delta.is_finite() {
            return self.scroll;
        }
        (self.scroll + delta).clamp(0.0, self.max_scroll)
    }
}

/// Icon shown for an entry kind.
fn entry_icon(is_dir: bool) -> Icon {
    if is_dir {
        Icon::FolderOpen
    } else {
        Icon::FileText
    }
}

/// Display name of an entry (the last path component, without `\\?\`).
fn entry_name(entry: &RecentEntry) -> String {
    let display = display_path(&entry.path);
    if display.is_empty() {
        return ".".to_owned();
    }
    let trimmed = display.trim_end_matches(['\\', '/']);
    let name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    if name.is_empty() || name.ends_with(':') {
        display
    } else {
        name.to_owned()
    }
}

/// Display name of a group header directory (verbatim prefix stripped).
fn directory_label(directory: &Path) -> String {
    let text = display_path(directory);
    if text.is_empty() {
        ".".to_owned()
    } else {
        text
    }
}

/// Greedy character wrapping for the placeholder message (Japanese text has no
/// ASCII word boundaries, so this splits by estimated character width).
fn wrap_message(text: &str, font_size: f32, width: f32) -> Vec<String> {
    let chars_per_line = (width / (font_size * 0.95).max(1.0)).floor().max(1.0) as usize;
    let mut lines = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if current.chars().count() >= chars_per_line {
            lines.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Draw the recent-items view (opaque background, title, grouped rows).
///
/// `hover` is the laid-out row index from [`RecentView::hit_row`].
pub fn draw_recent_view(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    view: &RecentView,
    theme: &Theme,
    hover: Option<usize>,
) {
    let rect = view.rect;
    let style = view.style;
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let clip = Clip::from_rect(rect, canvas);

    // Opaque background: this view replaces the document body.
    fill_rect(
        canvas,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        theme.background,
        &clip,
    );

    // Title.
    let title_text_height = (style.title_font_size * 1.3).max(1.0);
    let title_y = view.title_rect.y + (view.title_rect.height - title_text_height).max(0.0) * 0.5;
    draw_text(
        fonts,
        canvas,
        UiText {
            text: "最近のアクセス",
            x: rect.x + style.padding,
            y: title_y,
            font_size: style.title_font_size,
            color: theme.heading,
            clip: Rect::new(
                rect.x + style.padding,
                view.title_rect.y,
                (rect.width - style.padding * 2.0).max(1.0),
                view.title_rect.height.max(1.0),
            ),
        },
    );

    let content_top = view.title_rect.y + view.title_rect.height;
    let content_bottom = rect.y + rect.height;
    let content_clip = Rect::new(
        rect.x,
        content_top,
        rect.width,
        (content_bottom - content_top).max(0.0),
    );
    if content_clip.height <= 0.0 {
        return;
    }

    if view.empty {
        let message = "最近のアクセスはありません。「ファイルを開く」または「フォルダを開く」から開始してください。";
        let lines = wrap_message(
            message,
            style.font_size,
            (rect.width - style.padding * 2.0).max(1.0),
        );
        let text_height = (style.font_size * 1.4).max(1.0);
        for (index, line) in lines.iter().enumerate() {
            let y = content_top + style.padding + index as f32 * text_height;
            if y + text_height > content_bottom {
                break;
            }
            draw_text(
                fonts,
                canvas,
                UiText {
                    text: line,
                    x: rect.x + style.padding,
                    y,
                    font_size: style.font_size,
                    color: theme.sidebar_dir,
                    clip: Rect::new(
                        rect.x + style.padding,
                        y,
                        (rect.width - style.padding * 2.0).max(1.0),
                        text_height,
                    ),
                },
            );
        }
        return;
    }

    let text_height = (style.font_size * 1.4).max(1.0);
    let gap = (style.padding * 0.5).max(2.0);
    let icon_size = style.icon_size.max(1.0);
    let right = rect.x + rect.width - style.padding;
    for (row_index, row) in view.rows.iter().enumerate() {
        let top = row.rect.y;
        let bottom = top + row.rect.height;
        if bottom < content_top || top > content_bottom {
            continue;
        }
        let row_top = top.max(content_top);
        let row_bottom = bottom.min(content_bottom);
        if row_bottom <= row_top {
            continue;
        }
        let row_clip_rect = Rect::new(rect.x, row_top, rect.width, row_bottom - row_top);
        let row_clip = Clip::from_rect(row_clip_rect, canvas);

        let (icon, icon_x, text, color) = match &row.kind {
            RecentRowKind::Header { directory, .. } => {
                fill_rect(
                    canvas,
                    rect.x,
                    top,
                    rect.width,
                    row.rect.height,
                    theme.toolbar_bg,
                    &row_clip,
                );
                if hover == Some(row_index) {
                    fill_rect(
                        canvas,
                        rect.x,
                        top,
                        rect.width,
                        row.rect.height,
                        theme.sidebar_selected_bg,
                        &row_clip,
                    );
                }
                (
                    Icon::FolderOpen,
                    rect.x + style.padding,
                    directory_label(directory),
                    theme.sidebar_text,
                )
            }
            RecentRowKind::Entry { entry, .. } => {
                if hover == Some(row_index) {
                    fill_rect(
                        canvas,
                        rect.x,
                        top,
                        rect.width,
                        row.rect.height,
                        theme.sidebar_selected_bg,
                        &row_clip,
                    );
                }
                let indent = style.padding + 16.0 * style.scale;
                (
                    entry_icon(entry.is_dir),
                    rect.x + indent,
                    entry_name(entry),
                    theme.text,
                )
            }
        };

        let icon_y = top + (row.rect.height - icon_size) * 0.5;
        // `draw_icon` has no clip parameter; skip a partially visible icon so
        // it cannot bleed over the title band when the list is scrolled.
        if icon_y >= content_top && icon_y + icon_size <= content_bottom {
            draw_icon(canvas, icon, icon_x, icon_y, icon_size, theme.sidebar_dir);
        }

        let text_x = icon_x + icon_size + gap;
        let text_y = top + (row.rect.height - text_height) * 0.5;
        let text_clip_width = (right - text_x).max(0.0);
        // `row_clip_rect` already clips text to the visible part of the row, so
        // partially visible rows at the top/bottom edges must still draw their
        // visible slice instead of dropping the text entirely.
        if text_clip_width > 1.0 {
            draw_text(
                fonts,
                canvas,
                UiText {
                    text: &text,
                    x: text_x,
                    y: text_y,
                    font_size: style.font_size,
                    color,
                    clip: Rect::new(
                        text_x,
                        row_clip_rect.y,
                        text_clip_width,
                        row_clip_rect.height,
                    ),
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use crate::theme::Color;
    use std::path::PathBuf;

    fn entry(path: &str, is_dir: bool) -> RecentEntry {
        RecentEntry {
            path: PathBuf::from(path),
            is_dir,
        }
    }

    fn entries(count: usize) -> Vec<RecentEntry> {
        (0..count)
            .map(|index| entry(&format!("C:/docs/file{index}.md"), false))
            .collect()
    }

    #[test]
    fn rows_are_grouped_by_directory_and_hit_testable() {
        let style = RecentViewStyle::default();
        let items = vec![
            entry("C:/docs/a.md", false),
            entry("C:/other/folder", true),
            entry("C:/docs/c.md", false),
        ];
        let view = RecentView::compute(Rect::new(10.0, 20.0, 300.0, 240.0), &items, 0.0, style);
        // Two directory groups (C:/docs first, C:/other second) plus 3 rows.
        assert_eq!(view.rows.len(), 5);
        assert!(!view.empty);
        assert_eq!(view.title_rect.height, style.title_height);
        assert!(matches!(
            &view.rows[0].kind,
            RecentRowKind::Header { directory, first_index }
                if directory == &PathBuf::from("C:/docs") && *first_index == 0
        ));
        assert!(matches!(
            &view.rows[1].kind,
            RecentRowKind::Entry { index: 0, .. }
        ));
        assert!(matches!(
            &view.rows[2].kind,
            RecentRowKind::Entry { index: 2, .. }
        ));
        assert!(matches!(
            &view.rows[3].kind,
            RecentRowKind::Header { directory, first_index }
                if directory == &PathBuf::from("C:/other") && *first_index == 1
        ));
        assert!(matches!(
            &view.rows[4].kind,
            RecentRowKind::Entry { index: 1, .. }
        ));
        // Rows stack directly after the previous row.
        assert!((view.rows[1].rect.y - (view.rows[0].rect.y + style.group_height)).abs() < 0.01);

        let header = &view.rows[0];
        let hx = header.rect.x + header.rect.width * 0.5;
        let hy = header.rect.y + header.rect.height * 0.5;
        assert_eq!(
            view.hit(hx, hy),
            Some(RecentHit::Group {
                directory: PathBuf::from("C:/docs"),
                first_index: 0,
            })
        );

        // Entry rows map back to the original entries index, not the row or
        // grouped position.
        let row = &view.rows[2];
        let x = row.rect.x + row.rect.width * 0.5;
        let y = row.rect.y + row.rect.height * 0.5;
        assert_eq!(view.hit(x, y), Some(RecentHit::Entry { index: 2 }));
        assert_eq!(view.hit_row(x, y), Some(2));
        // Title and outside the view are misses.
        assert_eq!(view.hit(x, view.title_rect.y + 2.0), None);
        assert_eq!(view.hit(400.0, y), None);
        assert_eq!(view.hit(f32::NAN, y), None);
    }

    #[test]
    fn a_recent_directory_header_and_folders_without_children_share_one_group() {
        let style = RecentViewStyle::default();
        let items = vec![
            entry("C:/docs", true),
            entry("C:/docs/a.md", false),
            entry("C:/docs/sub", true),
        ];
        let view = RecentView::compute(Rect::new(0.0, 0.0, 300.0, 240.0), &items, 0.0, style);
        // One C:/docs header followed by the file and the `sub` folder row; the
        // group directory itself is not repeated. `sub` has no recent child
        // entries so it is listed as a folder row under its parent group
        // instead of creating a duplicate header.
        assert_eq!(view.rows.len(), 3);
        assert!(matches!(
            &view.rows[0].kind,
            RecentRowKind::Header { directory, .. } if directory == &PathBuf::from("C:/docs")
        ));
        assert!(matches!(
            &view.rows[1].kind,
            RecentRowKind::Entry { index: 1, entry } if !entry.is_dir
        ));
        assert!(matches!(
            &view.rows[2].kind,
            RecentRowKind::Entry { index: 2, entry } if entry.is_dir
        ));
        let row = &view.rows[2];
        let x = row.rect.x + row.rect.width * 0.5;
        let y = row.rect.y + row.rect.height * 0.5;
        assert_eq!(view.hit(x, y), Some(RecentHit::Entry { index: 2 }));
    }

    #[test]
    fn directory_and_file_icons_differ() {
        assert_eq!(entry_icon(true), Icon::FolderOpen);
        assert_eq!(entry_icon(false), Icon::FileText);
        assert_ne!(entry_icon(true), entry_icon(false));
        assert_eq!(entry_name(&entry("C:/docs/a.md", false)), "a.md");
        assert_eq!(
            directory_label(Path::new("C:/docs")),
            PathBuf::from("C:/docs").to_string_lossy()
        );
        // Windows verbatim prefixes (`\\?\`) never reach the UI text.
        assert_eq!(
            directory_label(Path::new(r"\\?\C:\Users\wakuk\docs")),
            r"C:\Users\wakuk\docs"
        );
        assert_eq!(
            directory_label(Path::new(r"\\?\UNC\server\share")),
            r"\\server\share"
        );
        assert_eq!(
            entry_name(&entry(r"\\?\C:\Users\wakuk\docs\a.md", false)),
            "a.md"
        );
        // The fallback (no trailing component, e.g. a root) is also cleaned.
        assert_eq!(entry_name(&entry(r"\\?\C:\", true)), r"C:\");
        assert!(!directory_label(Path::new(r"\\?\C:\Users\wakuk")).contains(r"\\?\"));
        assert!(!entry_name(&entry(r"\\?\UNC\server\share\file.md", false)).contains(r"\\?\"));
    }

    #[test]
    fn empty_state_has_no_rows() {
        let style = RecentViewStyle::default();
        let view = RecentView::compute(Rect::new(0.0, 0.0, 300.0, 200.0), &[], 0.0, style);
        assert!(view.empty);
        assert!(view.rows.is_empty());
        assert_eq!(view.max_scroll, 0.0);
        assert_eq!(view.scroll, 0.0);
        // The message wraps into several lines instead of overflowing.
        let lines = wrap_message(
            "最近のアクセスはありません。「ファイルを開く」または「フォルダを開く」から開始してください。",
            style.font_size,
            120.0,
        );
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| !line.is_empty()));
    }

    #[test]
    fn scroll_is_clamped_to_the_grouped_content() {
        let style = RecentViewStyle::default();
        let items = entries(20);
        let rect = Rect::new(0.0, 0.0, 300.0, 200.0);
        let view = RecentView::compute(rect, &items, 10_000.0, style);
        assert!(view.max_scroll > 0.0);
        assert!((view.scroll - view.max_scroll).abs() < 0.01);
        // Scrolled rows still hit-test against the offset and map to the last
        // original entry.
        let last_y = rect.y + rect.height - 2.0;
        assert_eq!(
            view.hit(rect.x + 10.0, last_y),
            Some(RecentHit::Entry { index: 19 })
        );
        assert_eq!(view.scrolled_by(10_000.0), view.max_scroll);
        assert_eq!(view.scrolled_by(-10_000.0), 0.0);
        assert_eq!(view.scrolled_by(f32::NAN), view.scroll);
        // A viewport taller than the content cannot scroll.
        let tall = RecentView::compute(Rect::new(0.0, 0.0, 300.0, 2000.0), &items, 50.0, style);
        assert_eq!(tall.max_scroll, 0.0);
        assert_eq!(tall.scroll, 0.0);
    }

    #[test]
    fn drawing_paints_the_background_title_and_group_headers() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let style = RecentViewStyle::default();
        let items = entries(3);
        let view = RecentView::compute(Rect::new(0.0, 0.0, 300.0, 220.0), &items, 0.0, style);
        let mut canvas = Canvas::new(320, 240);
        canvas.fill(Color::rgb(255, 0, 255));
        draw_recent_view(&mut fonts, &mut canvas.as_mut(), &view, &theme, Some(1));
        // The view rect is covered by the opaque theme background.
        let pixel = canvas.pixel(10, 10).expect("pixel");
        assert_eq!(
            pixel,
            [theme.background.r, theme.background.g, theme.background.b]
        );
        // The group header strip uses the toolbar surface color.
        let header = &view.rows[0];
        let header_y = (header.rect.y + header.rect.height * 0.5) as u32;
        let header_pixel = canvas.pixel(295, header_y).expect("header pixel");
        assert_eq!(
            header_pixel,
            [theme.toolbar_bg.r, theme.toolbar_bg.g, theme.toolbar_bg.b]
        );
        // Pixels outside the view rect are untouched.
        assert_eq!(canvas.pixel(310, 220), Some([255, 0, 255]));
    }

    #[test]
    fn partially_visible_rows_at_the_content_edges_still_draw_text() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let style = RecentViewStyle::default();
        let items = entries(3);
        // Header height 28, row height 34, title height 44: scroll 38 puts the
        // first entry row at y=34..68 (content starts at 44), so its text
        // starts above content_top and is clipped, but must still be painted.
        let view = RecentView::compute(Rect::new(0.0, 0.0, 300.0, 110.0), &items, 38.0, style);
        let entry_row = view
            .rows
            .iter()
            .find(|row| matches!(row.kind, RecentRowKind::Entry { index: 0, .. }))
            .expect("first entry row");
        assert!(entry_row.rect.y < view.title_rect.height);
        let mut canvas = Canvas::new(320, 130);
        canvas.fill(Color::rgb(255, 0, 255));
        draw_recent_view(&mut fonts, &mut canvas.as_mut(), &view, &theme, None);
        let y_start = (view.title_rect.y + view.title_rect.height) as u32;
        let y_end = (entry_row.rect.y + entry_row.rect.height).min(110.0) as u32;
        let x_start = (view.rect.x + style.padding) as u32;
        let x_end = (view.rect.x + view.rect.width - style.padding) as u32;
        let mut text_pixels = 0usize;
        for y in y_start..y_end {
            for x in x_start..x_end {
                let px = canvas.pixel(x, y).expect("pixel");
                if px != [theme.background.r, theme.background.g, theme.background.b] {
                    text_pixels += 1;
                }
            }
        }
        assert!(
            text_pixels > 0,
            "partially clipped row must still render its visible text"
        );
    }
}
