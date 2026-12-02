//! "最近のアクセス" (recently opened) start view.
//!
//! Shows the most-recently opened files and folders when no document is open
//! (`StartupMode::Recent`). Geometry is computed without fonts so it can be
//! unit-tested headlessly; drawing uses the shared glyph cache and embedded
//! icons.

use qmdv_core::recent::RecentEntry;
use tiny_skia::Pixmap;

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::icons::{draw_icon, Icon};
use crate::theme::Theme;
use crate::ui::{draw_text, estimate_text_width, UiText};
use crate::Rect;

/// Metrics of the recent-items view. Colors come from [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecentViewStyle {
    pub title_height: f32,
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
            row_height: base.row_height * scale,
            font_size: base.font_size * scale,
            title_font_size: base.title_font_size * scale,
            padding: base.padding * scale,
            icon_size: base.icon_size * scale,
            scale,
        }
    }
}

/// One laid-out recent entry row (device logical pixels).
#[derive(Debug, Clone)]
pub struct RecentRow {
    /// Index into the entries slice handed to [`RecentView::compute`].
    pub index: usize,
    /// Row rectangle (already scrolled; may extend outside the view).
    pub rect: Rect,
    pub entry: RecentEntry,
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
    /// Lay out `entries` inside `rect` at `scroll`.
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
        let total = entries.len() as f32 * row_height;
        let max_scroll = (total - content_height).max(0.0);
        let scroll = if scroll.is_finite() {
            scroll.clamp(0.0, max_scroll)
        } else {
            0.0
        };

        let rows = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| RecentRow {
                index,
                rect: Rect::new(
                    rect.x,
                    content_top + index as f32 * row_height - scroll,
                    width,
                    row_height,
                ),
                entry: entry.clone(),
            })
            .collect();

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

    /// Index of the row under a device-space point, if any.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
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
            .find(|row| y >= row.rect.y && y < row.rect.y + row.rect.height)
            .map(|row| row.index)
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

/// Display name of an entry (the last path component).
fn entry_name(entry: &RecentEntry) -> String {
    entry
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| entry.path.to_string_lossy().into_owned())
}

/// Parent directory of an entry, as a display string (empty for roots).
fn entry_parent(entry: &RecentEntry) -> String {
    entry
        .path
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default()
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

/// Draw the recent-items view (opaque background, title, rows / empty state).
pub fn draw_recent_view(
    fonts: &mut Fonts,
    pixmap: &mut Pixmap,
    view: &RecentView,
    theme: &Theme,
    hover: Option<usize>,
) {
    let rect = view.rect;
    let style = view.style;
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let clip = Clip::from_rect(rect, pixmap);

    // Opaque background: this view replaces the document body.
    fill_rect(
        pixmap,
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
        pixmap,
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
        let message =
            "最近のアクセスはありません。「ファイルを開く」または「フォルダを開く」から開始してください。";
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
                pixmap,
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
    for row in &view.rows {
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
        let row_clip = Clip::from_rect(row_clip_rect, pixmap);

        if hover == Some(row.index) {
            fill_rect(
                pixmap,
                rect.x,
                top,
                rect.width,
                row.rect.height,
                theme.sidebar_selected_bg,
                &row_clip,
            );
        }

        let icon_size = style.icon_size.max(1.0);
        let icon_x = rect.x + style.padding;
        let icon_y = top + (row.rect.height - icon_size) * 0.5;
        // `draw_icon` has no clip parameter; skip a partially visible icon so
        // it cannot bleed over the title band when the list is scrolled.
        if icon_y >= content_top && icon_y + icon_size <= content_bottom {
            draw_icon(
                pixmap,
                entry_icon(row.entry.is_dir),
                icon_x,
                icon_y,
                icon_size,
                theme.sidebar_dir,
            );
        }

        let gap = (style.padding * 0.5).max(2.0);
        let text_x = icon_x + icon_size + gap;
        let text_y = top + (row.rect.height - text_height) * 0.5;
        let right = rect.x + rect.width - style.padding;
        let name = entry_name(&row.entry);
        let name_width = estimate_text_width(&name, style.font_size);
        let name_clip_width = (right - text_x).max(0.0);
        draw_text(
            fonts,
            pixmap,
            UiText {
                text: &name,
                x: text_x,
                y: text_y,
                font_size: style.font_size,
                color: theme.text,
                clip: Rect::new(
                    text_x,
                    row_clip_rect.y,
                    name_clip_width,
                    row_clip_rect.height,
                ),
            },
        );

        let parent = entry_parent(&row.entry);
        let parent_x = text_x + name_width + gap;
        let parent_width = (right - parent_x).max(0.0);
        if !parent.is_empty() && parent_width > 1.0 {
            draw_text(
                fonts,
                pixmap,
                UiText {
                    text: &parent,
                    x: parent_x,
                    y: text_y,
                    font_size: style.font_size,
                    color: theme.sidebar_dir,
                    clip: Rect::new(
                        parent_x,
                        row_clip_rect.y,
                        parent_width,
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
    use std::path::PathBuf;

    fn entry(name: &str, is_dir: bool) -> RecentEntry {
        RecentEntry {
            path: PathBuf::from(format!("C:/docs/{name}")),
            is_dir,
        }
    }

    fn entries(count: usize) -> Vec<RecentEntry> {
        (0..count)
            .map(|index| entry(&format!("file{index}.md"), false))
            .collect()
    }

    #[test]
    fn rows_are_laid_out_and_hit_testable() {
        let style = RecentViewStyle::default();
        let items = vec![
            entry("a.md", false),
            entry("folder", true),
            entry("c.md", false),
        ];
        let view = RecentView::compute(Rect::new(10.0, 20.0, 300.0, 200.0), &items, 0.0, style);
        assert_eq!(view.rows.len(), 3);
        assert!(!view.empty);
        assert_eq!(view.title_rect.height, style.title_height);
        for (index, row) in view.rows.iter().enumerate() {
            assert_eq!(row.index, index);
            assert!(
                (row.rect.y - (20.0 + style.title_height + index as f32 * style.row_height)).abs()
                    < 0.01
            );
        }
        let row = &view.rows[1];
        let x = row.rect.x + row.rect.width * 0.5;
        let y = row.rect.y + row.rect.height * 0.5;
        assert_eq!(view.hit(x, y), Some(1));
        // Title and outside the view are misses.
        assert_eq!(view.hit(x, view.title_rect.y + 2.0), None);
        assert_eq!(view.hit(400.0, y), None);
        assert_eq!(view.hit(f32::NAN, y), None);
    }

    #[test]
    fn directory_and_file_icons_differ() {
        assert_eq!(entry_icon(true), Icon::FolderOpen);
        assert_eq!(entry_icon(false), Icon::FileText);
        assert_ne!(entry_icon(true), entry_icon(false));
        assert_eq!(entry_name(&entry("a.md", false)), "a.md");
        assert_eq!(
            entry_parent(&entry("a.md", false)),
            PathBuf::from("C:/docs").to_string_lossy()
        );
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
    fn scroll_is_clamped_to_the_content() {
        let style = RecentViewStyle::default();
        let items = entries(20);
        let rect = Rect::new(0.0, 0.0, 300.0, 200.0);
        let view = RecentView::compute(rect, &items, 10_000.0, style);
        assert!(view.max_scroll > 0.0);
        assert!((view.scroll - view.max_scroll).abs() < 0.01);
        // Scrolled rows still hit-test against the offset.
        let last_y = rect.y + rect.height - 2.0;
        let hit = view.hit(rect.x + 10.0, last_y);
        assert!(
            hit.is_some(),
            "bottom row should be hit-testable when scrolled"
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
    fn drawing_paints_the_background_and_title() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::dark();
        let style = RecentViewStyle::default();
        let items = entries(3);
        let view = RecentView::compute(Rect::new(0.0, 0.0, 300.0, 200.0), &items, 0.0, style);
        let mut pixmap = Pixmap::new(320, 220).expect("pixmap");
        pixmap.fill(tiny_skia::Color::from_rgba8(255, 0, 255, 255));
        draw_recent_view(&mut fonts, &mut pixmap, &view, &theme, Some(1));
        // The view rect is covered by the opaque theme background.
        let index = ((10 * pixmap.width() + 10) as usize) * 4;
        let pixel = &pixmap.data()[index..index + 4];
        assert_eq!(
            &pixel[..3],
            &[theme.background.r, theme.background.g, theme.background.b]
        );
        // Pixels outside the view rect are untouched.
        let outside = (200 * pixmap.width() + 310) as usize * 4;
        assert_eq!(&pixmap.data()[outside..outside + 3], [255, 0, 255]);
    }
}
