//! Settings panel overlay: pure geometry / hit testing plus drawing.
//!
//! The panel is a scrollable, rounded modal card with a dimmed backdrop and
//! section sub-cards. Like [`crate::toolbar`] the layout is computed without
//! fonts so the hit rectangles can be tested headlessly; [`draw_settings_panel`]
//! only rasterizes labels with the shared glyph cache. Values and shortcut
//! labels are read from [`qmdv_core::settings::Settings`]; the app applies the
//! actions.

use crate::canvas::CanvasMut;
use qmdv_core::settings::{PageWidthMode, Settings, StartupMode, ThemeMode};

use crate::Rect;
use crate::draw::{Clip, fill_rect, fill_round_rect};
use crate::fonts::Fonts;
use crate::scrollbar::ScrollbarGeometry;
use crate::theme::{Color, Theme};
use crate::ui::{UiText, draw_text, estimate_text_width};

/// Preferred logical width of the panel before clamping to the window.
pub const SETTINGS_PANEL_WIDTH: f32 = 480.0;

/// An action triggered by a click inside the settings panel.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsAction {
    /// No item under the point.
    None,
    SetTheme(ThemeMode),
    SetPageWidth(PageWidthMode),
    SetStartupMode(StartupMode),
    /// Show/hide the floating current-chapter pill.
    SetChapterBadge(bool),
    /// Animate wheel / keyboard scrolling instead of jumping.
    SetSmoothScroll(bool),
    /// Show dotfiles and dot-directories in the directory tree.
    SetShowHiddenFiles(bool),
    /// Soft-wrap code lines instead of scrolling horizontally.
    SetWrapLines(bool),
    /// Set code & fenced-code-block tab stop width (presets: 2 / 4 / 8).
    SetTabWidth(usize),
    /// Render single newlines as real line breaks.
    SetHardBreaks(bool),
    /// Fetch and display `http(s)` remote Markdown images.
    SetLoadRemoteImages(bool),
    /// Wheel scroll amount (negative = fewer lines).
    ScrollDelta(f32),
    FontSizeDelta(f32),
    WeightDelta(i32),
    /// Middle-click autoscroll speed multiplier.
    AutoscrollDelta(f32),
    /// Start capturing the next key press for this command id.
    BeginCapture(String),
    /// Open `settings.json` with the OS handler.
    OpenConfig,
    /// Drop every in-memory cache (images/math/mermaid LRU, glyphs, layout,
    /// code highlights, chunk ASTs) and the WebView2 profile.
    ClearCache,
    Close,
}

/// Metrics of the panel. Colors come from [`Theme`] at draw time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingsPanelStyle {
    pub width: f32,
    pub margin: f32,
    pub padding: f32,
    pub title_height: f32,
    pub row_height: f32,
    pub shortcut_height: f32,
    pub section_gap: f32,
    pub font_size: f32,
    pub title_font_size: f32,
    pub button_height: f32,
    pub small_button: f32,
    pub value_width: f32,
    pub label_width: f32,
    pub scale: f32,
}

impl Default for SettingsPanelStyle {
    fn default() -> Self {
        Self {
            width: SETTINGS_PANEL_WIDTH,
            margin: 24.0,
            padding: 20.0,
            title_height: 46.0,
            row_height: 36.0,
            shortcut_height: 30.0,
            section_gap: 14.0,
            font_size: 13.0,
            title_font_size: 17.0,
            button_height: 28.0,
            small_button: 26.0,
            value_width: 74.0,
            label_width: 140.0,
            scale: 1.0,
        }
    }
}

impl SettingsPanelStyle {
    /// Scale the text metrics with the theme's base font size (zoom).
    /// The upper bound covers a 4× DPI window; the theme font size is in
    /// physical pixels, so the card keeps its logical size on high DPI.
    pub fn from_theme(theme: &Theme) -> Self {
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let base = Self::default();
        Self {
            // The card keeps its logical 480px width on high DPI; `compute`
            // clamps it to the window anyway.
            width: base.width * scale,
            margin: base.margin * scale,
            padding: base.padding * scale,
            title_height: base.title_height * scale,
            row_height: base.row_height * scale,
            shortcut_height: base.shortcut_height * scale,
            section_gap: base.section_gap * scale,
            font_size: base.font_size * scale,
            title_font_size: base.title_font_size * scale,
            button_height: base.button_height * scale,
            small_button: base.small_button * scale,
            value_width: base.value_width * scale,
            label_width: base.label_width * scale,
            scale,
        }
    }
}

/// How a text row is aligned inside its rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Drawing role of a text row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRole {
    Primary,
    Muted,
    Accent,
}

/// Semantic kind of a laid-out text row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelTextKind {
    SectionHeading,
    Label,
    Value,
    Keycap,
}

/// A clickable region of the panel (content coordinates, before scrolling).
#[derive(Debug, Clone)]
pub struct PanelItem {
    pub rect: Rect,
    pub action: SettingsAction,
}

/// A label row (content coordinates, before scrolling).
#[derive(Debug, Clone)]
pub struct PanelText {
    pub rect: Rect,
    pub text: String,
    pub role: TextRole,
    pub align: TextAlign,
    /// For shortcut key labels: the command id, so the capture hint can
    /// replace the text while waiting for a key.
    pub command: Option<String>,
    pub kind: PanelTextKind,
}

/// Computed panel geometry for one frame.
#[derive(Debug, Clone)]
pub struct SettingsPanel {
    pub rect: Rect,
    /// The scrollable area inside the card (title strip excluded).
    pub content_rect: Rect,
    /// Title strip.
    pub title_rect: Rect,
    /// Bottom strip used for transient status messages / capture hints.
    pub footer_rect: Rect,
    /// Header close button (`×`), hit-tested separately from scrolled items.
    pub close_rect: Rect,
    /// Rounded pill track behind the 4-way theme segmented control.
    pub theme_track: Rect,
    /// Border of the four theme segments (content coordinates).
    pub theme_segments: Vec<Rect>,
    /// Rounded pill track behind the 3-way page-width segmented control.
    pub page_width_track: Rect,
    /// Border of the three page-width segments (content coordinates).
    pub page_width_segments: Vec<Rect>,
    /// Rounded pill track behind the 3-way tab-width segmented control (`2`/`4`/`8`).
    pub tab_width_track: Rect,
    /// Border of the three tab-width segments (content coordinates).
    pub tab_width_segments: Vec<Rect>,
    /// Rounded sub-card backgrounds (content coordinates).
    pub cards: Vec<Rect>,
    /// Thin 1px dividers between rows inside sub-cards (content coordinates).
    pub dividers: Vec<Rect>,
    pub style: SettingsPanelStyle,
    pub scroll: f32,
    pub max_scroll: f32,
    pub items: Vec<PanelItem>,
    pub texts: Vec<PanelText>,
}

impl SettingsPanel {
    /// Lay out the panel for a window of `window_w` × `window_h` logical px.
    pub fn compute(
        window_w: f32,
        window_h: f32,
        theme: &Theme,
        settings: &Settings,
        scroll: f32,
    ) -> Self {
        let style = SettingsPanelStyle::from_theme(theme);
        let scale = style.scale;
        let window_w = window_w.max(1.0);
        let window_h = window_h.max(1.0);
        // A window smaller than the preferred margins must still contain the
        // whole card: drop below the comfortable minimum instead of letting
        // the panel hang off the edge.
        let width = style.width.min((window_w - style.margin * 2.0).max(1.0));
        let width = width.min(window_w);
        let height = (window_h - style.margin * 2.0).max(1.0).min(window_h);
        let x = ((window_w - width) * 0.5).max(0.0);
        let y = ((window_h - height) * 0.5).max(0.0);
        let rect = Rect::new(x, y, width, height);
        let title_height = style.title_height.min(height).max(1.0);
        let title_rect = Rect::new(x, y, width, title_height);
        // Reserve the footer strip below the scrollable area so content rows
        // never paint under it or receive clicks through it. Tiny windows
        // shrink the footer to keep the content rectangle inside the card.
        let footer_height = style.row_height.min((height - title_height).max(0.0));
        let footer_rect = Rect::new(x, y + height - footer_height, width, footer_height);
        let content_top = title_rect.y + title_rect.height;
        let content_rect = Rect::new(
            x,
            content_top,
            width,
            (footer_rect.y - content_top).max(0.0),
        );

        // Header close button (`×`).
        let close_size = (style.button_height * 0.95)
            .max(16.0 * scale)
            .min(width.max(1.0))
            .min(title_height);
        let close_x = (x + width - style.padding * 0.75 - close_size).max(x);
        let close_y = y + (title_height - close_size).max(0.0) * 0.5;
        let close_rect = Rect::new(close_x, close_y, close_size, close_size);

        let pad_x = style.padding.min((width * 0.25).max(0.0));
        let inner_x = x + pad_x;
        let inner_w = (width - pad_x * 2.0).max(1.0);
        let card_pad_x = (8.0 * scale).min((inner_w * 0.1).max(0.0));
        let card_pad_y = (6.0 * scale).min(style.row_height * 0.25);
        let row_x = inner_x + card_pad_x;
        let row_w = (inner_w - card_pad_x * 2.0).max(1.0);
        let heading_h = style.row_height * 0.8;
        let gap_after_heading = 4.0 * scale;

        let mut items = Vec::new();
        let mut texts = Vec::new();
        let mut cards = Vec::new();
        let mut dividers = Vec::new();
        let mut cursor = content_rect.y + style.padding.min(style.section_gap * 1.5);

        // --- 外観 (appearance) --------------------------------------------
        push_heading(&mut texts, &mut cursor, inner_x, inner_w, heading_h, "外観");
        cursor += gap_after_heading;
        let seg_gap = 3.0 * scale;
        let track_pad = 3.0 * scale;
        let track_h = style.button_height + track_pad * 2.0;
        let theme_track = Rect::new(inner_x, cursor, inner_w, track_h);
        let seg_w = ((inner_w - track_pad * 2.0 - seg_gap * 3.0) / 4.0).max(1.0);
        let mut theme_segments = Vec::with_capacity(4);
        for (index, mode) in [
            ThemeMode::System,
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::Custom,
        ]
        .into_iter()
        .enumerate()
        {
            let seg_rect = Rect::new(
                theme_track.x + track_pad + index as f32 * (seg_w + seg_gap),
                theme_track.y + track_pad,
                seg_w,
                (track_h - track_pad * 2.0).max(1.0),
            );
            theme_segments.push(seg_rect);
            items.push(PanelItem {
                rect: seg_rect,
                action: SettingsAction::SetTheme(mode),
            });
        }
        cursor += track_h + gap_after_heading;

        // 3-way page width segmented control ("本文幅") styled like the theme
        // control directly beneath the appearance section.
        let page_width_label_h = (style.row_height * 0.78).max(1.0);
        texts.push(PanelText {
            rect: Rect::new(inner_x + 2.0 * scale, cursor, inner_w, page_width_label_h),
            text: "本文幅".to_owned(),
            role: TextRole::Primary,
            align: TextAlign::Left,
            command: None,
            kind: PanelTextKind::Label,
        });
        cursor += page_width_label_h;
        let page_width_track = Rect::new(inner_x, cursor, inner_w, track_h);
        let page_seg_w = ((inner_w - track_pad * 2.0 - seg_gap * 2.0) / 3.0).max(1.0);
        let mut page_width_segments = Vec::with_capacity(3);
        for (index, mode) in [
            PageWidthMode::Auto,
            PageWidthMode::Readable,
            PageWidthMode::FixedScroll,
        ]
        .into_iter()
        .enumerate()
        {
            let seg_rect = Rect::new(
                page_width_track.x + track_pad + index as f32 * (page_seg_w + seg_gap),
                page_width_track.y + track_pad,
                page_seg_w,
                (track_h - track_pad * 2.0).max(1.0),
            );
            page_width_segments.push(seg_rect);
            items.push(PanelItem {
                rect: seg_rect,
                action: SettingsAction::SetPageWidth(mode),
            });
        }
        cursor += track_h + style.section_gap;

        // --- 表示と動作 (display & behavior) --------------------------------
        push_heading(
            &mut texts,
            &mut cursor,
            inner_x,
            inner_w,
            heading_h,
            "表示と動作",
        );
        cursor += gap_after_heading;
        let switch_w = 40.0 * scale;
        let toggle_rows: [(&str, SettingsAction); 7] = [
            (
                "起動時に最近のアクセスを表示",
                SettingsAction::SetStartupMode(match settings.startup_mode {
                    StartupMode::Recent => StartupMode::Empty,
                    StartupMode::Empty => StartupMode::Recent,
                }),
            ),
            (
                "現在の章を上部に表示",
                SettingsAction::SetChapterBadge(!settings.chapter_badge),
            ),
            (
                "滑らかなスクロール",
                SettingsAction::SetSmoothScroll(!settings.smooth_scroll),
            ),
            (
                "隠しファイルを表示",
                SettingsAction::SetShowHiddenFiles(!settings.show_hidden_files),
            ),
            (
                "コード・表を折り返す",
                SettingsAction::SetWrapLines(!settings.wrap_lines),
            ),
            (
                "単一改行で改行する",
                SettingsAction::SetHardBreaks(!settings.hard_breaks),
            ),
            (
                "リモート画像を表示",
                SettingsAction::SetLoadRemoteImages(!settings.load_remote_images),
            ),
        ];
        let row_h = style.row_height;
        let card_top = cursor;
        let mut row_y = card_top + card_pad_y;
        let toggle_label_w = (row_w - switch_w - 22.0 * scale).max(1.0);
        for (label, action) in toggle_rows {
            items.push(PanelItem {
                rect: Rect::new(row_x, row_y, row_w, row_h),
                action,
            });
            texts.push(PanelText {
                rect: Rect::new(row_x + 4.0 * scale, row_y, toggle_label_w, row_h),
                text: label.to_owned(),
                role: TextRole::Primary,
                align: TextAlign::Left,
                command: None,
                kind: PanelTextKind::Label,
            });
            dividers.push(Rect::new(
                row_x + 2.0 * scale,
                row_y + row_h - 0.5,
                (row_w - 4.0 * scale).max(1.0),
                1.0,
            ));
            row_y += row_h;
        }
        // Tab-width 3-way segmented row (`2` / `4` / `8`) inside 表示と動作.
        let tab_track_w = (126.0 * scale).min(row_w * 0.5).max(60.0 * scale);
        let tab_track_h = (row_h - 8.0 * scale).max(20.0 * scale);
        let tab_width_track = Rect::new(
            row_x + row_w - tab_track_w,
            row_y + (row_h - tab_track_h) * 0.5,
            tab_track_w,
            tab_track_h,
        );
        let tab_label_w = (tab_width_track.x - (row_x + 4.0 * scale) - 8.0 * scale).max(1.0);
        texts.push(PanelText {
            rect: Rect::new(row_x + 4.0 * scale, row_y, tab_label_w, row_h),
            text: "タブ幅".to_owned(),
            role: TextRole::Primary,
            align: TextAlign::Left,
            command: None,
            kind: PanelTextKind::Label,
        });
        let tab_seg_w = ((tab_track_w - track_pad * 2.0 - seg_gap * 2.0) / 3.0).max(1.0);
        let mut tab_width_segments = Vec::with_capacity(3);
        for (index, width) in [2usize, 4, 8].into_iter().enumerate() {
            let seg_rect = Rect::new(
                tab_width_track.x + track_pad + index as f32 * (tab_seg_w + seg_gap),
                tab_width_track.y + track_pad,
                tab_seg_w,
                (tab_track_h - track_pad * 2.0).max(1.0),
            );
            tab_width_segments.push(seg_rect);
            items.push(PanelItem {
                rect: seg_rect,
                action: SettingsAction::SetTabWidth(width),
            });
        }
        row_y += row_h;
        let card_bottom = row_y + card_pad_y;
        cards.push(Rect::new(
            inner_x,
            card_top,
            inner_w,
            (card_bottom - card_top).max(1.0),
        ));
        cursor = card_bottom + style.section_gap;

        // --- 文字とスクロール (text & scroll) --------------------------------
        push_heading(
            &mut texts,
            &mut cursor,
            inner_x,
            inner_w,
            heading_h,
            "文字とスクロール",
        );
        cursor += gap_after_heading;
        let card_top = cursor;
        let numeric_rows = [
            (
                "スクロール量",
                format!("{:.1} 行", settings.scroll_lines),
                SettingsAction::ScrollDelta(-0.5),
                SettingsAction::ScrollDelta(0.5),
            ),
            (
                "文字サイズ",
                format!("{:.0} px", settings.font_size),
                SettingsAction::FontSizeDelta(-1.0),
                SettingsAction::FontSizeDelta(1.0),
            ),
            (
                "文字太さ",
                format!("{}", settings.font_weight),
                SettingsAction::WeightDelta(-100),
                SettingsAction::WeightDelta(100),
            ),
            (
                "中ボタン速度",
                format!("{:.1}x", settings.autoscroll_speed),
                SettingsAction::AutoscrollDelta(-0.5),
                SettingsAction::AutoscrollDelta(0.5),
            ),
        ];
        let numeric_count = numeric_rows.len();
        let mut row_y = card_top + card_pad_y;
        for (index, (label, value, minus, plus)) in numeric_rows.into_iter().enumerate() {
            let mut next = row_y;
            add_value_row(
                &mut items,
                &mut texts,
                &mut dividers,
                &mut next,
                &style,
                row_x,
                row_w,
                label,
                value,
                minus,
                plus,
                index + 1 < numeric_count,
            );
            row_y = next;
        }
        let card_bottom = row_y + card_pad_y;
        cards.push(Rect::new(
            inner_x,
            card_top,
            inner_w,
            (card_bottom - card_top).max(1.0),
        ));
        cursor = card_bottom + style.section_gap;

        // --- ショートカット (shortcuts) -------------------------------------
        push_heading(
            &mut texts,
            &mut cursor,
            inner_x,
            inner_w,
            heading_h,
            "ショートカット",
        );
        cursor += gap_after_heading;
        let card_top = cursor;
        let row_h = style.shortcut_height;
        let mut row_y = card_top + card_pad_y;
        let command_count = qmdv_core::settings::COMMANDS.len();
        for (index, info) in qmdv_core::settings::COMMANDS.iter().enumerate() {
            let keys = settings
                .shortcuts
                .get(info.id)
                .map(|value| value.trim().to_owned())
                .unwrap_or_default();
            let keys = if keys.is_empty() {
                "未設定".to_owned()
            } else {
                keys
            };
            let row = Rect::new(row_x, row_y, row_w, row_h);
            items.push(PanelItem {
                rect: row,
                action: SettingsAction::BeginCapture(info.id.to_owned()),
            });
            let line_height = style.font_size * 1.3;
            let text_y = row_y + (row_h - line_height).max(0.0) * 0.5;
            let label_w = (row_w * 0.42).max(1.0);
            texts.push(PanelText {
                rect: Rect::new(row_x + 4.0 * scale, text_y, label_w, line_height),
                text: info.label.to_owned(),
                role: TextRole::Primary,
                align: TextAlign::Left,
                // The command name must stay visible while the key is being
                // captured; only the right column shows the capture hint.
                command: None,
                kind: PanelTextKind::Label,
            });
            let key_x = row_x + label_w + 6.0 * scale;
            let key_w = (row_x + row_w - 4.0 * scale - key_x).max(1.0);
            texts.push(PanelText {
                rect: Rect::new(key_x, text_y, key_w, line_height),
                text: keys,
                role: TextRole::Muted,
                align: TextAlign::Right,
                command: Some(info.id.to_owned()),
                kind: PanelTextKind::Keycap,
            });
            if index + 1 < command_count {
                dividers.push(Rect::new(
                    row_x + 2.0 * scale,
                    row_y + row_h - 0.5,
                    (row_w - 4.0 * scale).max(1.0),
                    1.0,
                ));
            }
            row_y += row_h;
        }
        let card_bottom = row_y + card_pad_y;
        cards.push(Rect::new(
            inner_x,
            card_top,
            inner_w,
            (card_bottom - card_top).max(1.0),
        ));
        cursor = card_bottom + style.section_gap;

        // --- 管理 (management) ---------------------------------------------
        push_heading(&mut texts, &mut cursor, inner_x, inner_w, heading_h, "管理");
        cursor += gap_after_heading;
        let button_gap = 10.0 * scale;
        let button_w = ((inner_w - button_gap) / 2.0).max(1.0);
        let button_h = (style.button_height + 4.0 * scale).max(1.0);
        items.push(PanelItem {
            rect: Rect::new(inner_x, cursor, button_w, button_h),
            action: SettingsAction::OpenConfig,
        });
        items.push(PanelItem {
            rect: Rect::new(inner_x + button_w + button_gap, cursor, button_w, button_h),
            action: SettingsAction::ClearCache,
        });
        cursor += button_h;

        let content_height = (cursor - content_rect.y) + style.padding.min(style.section_gap * 1.5);
        let max_scroll = (content_height - content_rect.height).max(0.0);
        let scroll = if scroll.is_finite() {
            scroll.clamp(0.0, max_scroll)
        } else {
            0.0
        };

        Self {
            rect,
            content_rect,
            title_rect,
            footer_rect,
            close_rect,
            theme_track,
            theme_segments,
            page_width_track,
            page_width_segments,
            tab_width_track,
            tab_width_segments,
            cards,
            dividers,
            style,
            scroll,
            max_scroll,
            items,
            texts,
        }
    }

    /// Action under a window-space point.
    pub fn hit_test(&self, x: f32, y: f32) -> SettingsAction {
        if !x.is_finite() || !y.is_finite() {
            return SettingsAction::None;
        }
        if contains(self.close_rect, x, y) {
            return SettingsAction::Close;
        }
        if !contains(self.content_rect, x, y) {
            return SettingsAction::None;
        }
        for item in &self.items {
            let rect = Rect::new(
                item.rect.x,
                item.rect.y - self.scroll,
                item.rect.width,
                item.rect.height,
            );
            if contains(rect, x, y) {
                return item.action.clone();
            }
        }
        SettingsAction::None
    }

    /// Whether a window-space point is inside the panel card.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        contains(self.rect, x, y)
    }

    /// Visible clip of a content-space row, intersected with the scroll area so
    /// rows never paint over the title strip or the footer.
    pub fn row_clip(&self, rect: Rect) -> Rect {
        intersect(
            Rect::new(rect.x, rect.y - self.scroll, rect.width, rect.height),
            self.content_rect,
        )
    }

    /// Scroll amount so that `delta` moves the content without overshooting.
    pub fn scrolled_by(&self, delta: f32) -> f32 {
        if !delta.is_finite() {
            return self.scroll;
        }
        (self.scroll + delta).clamp(0.0, self.max_scroll)
    }

    /// Geometry of the slim scrollbar on the right edge of `content_rect`.
    ///
    /// `None` when the panel content fits without scrolling; the returned
    /// geometry is shared by drawing and drag/track hit testing so the thumb
    /// under the pointer always matches the painted one.
    pub fn scrollbar_geometry(&self) -> Option<ScrollbarGeometry> {
        if self.max_scroll <= 0.0 || self.content_rect.height <= 0.0 {
            return None;
        }
        let scale = self.style.scale;
        let track_w = (4.0 * scale).max(2.0);
        let track_x = self.content_rect.x + self.content_rect.width - track_w - 4.0 * scale;
        let inset_y = (4.0 * scale).min(self.content_rect.height * 0.25);
        let track_top = self.content_rect.y + inset_y;
        let track_h = (self.content_rect.height - inset_y * 2.0)
            .max(1.0)
            .min(self.content_rect.height);
        let track = Rect::new(track_x, track_top, track_w, track_h);
        let total = self.content_rect.height + self.max_scroll;
        let visible_ratio = (self.content_rect.height / total.max(1.0)).clamp(0.08, 1.0);
        let min_thumb = (16.0 * scale).min(track_h);
        let thumb_h = (track_h * visible_ratio).clamp(min_thumb, track_h);
        let scroll_ratio = (self.scroll / self.max_scroll).clamp(0.0, 1.0);
        let thumb_y = track_top + (track_h - thumb_h) * scroll_ratio;
        let thumb = Rect::new(track_x, thumb_y, track_w, thumb_h);
        Some(ScrollbarGeometry {
            track,
            thumb,
            max_scroll: self.max_scroll,
            content_h: total,
            viewport_h: self.content_rect.height,
        })
    }
}

fn push_heading(
    texts: &mut Vec<PanelText>,
    cursor: &mut f32,
    inner_x: f32,
    inner_w: f32,
    heading_h: f32,
    text: &str,
) {
    texts.push(PanelText {
        rect: Rect::new(inner_x + 2.0, *cursor, inner_w, heading_h),
        text: text.to_owned(),
        role: TextRole::Muted,
        align: TextAlign::Left,
        command: None,
        kind: PanelTextKind::SectionHeading,
    });
    *cursor += heading_h;
}

#[allow(clippy::too_many_arguments)]
fn add_value_row(
    items: &mut Vec<PanelItem>,
    texts: &mut Vec<PanelText>,
    dividers: &mut Vec<Rect>,
    cursor: &mut f32,
    style: &SettingsPanelStyle,
    row_x: f32,
    row_w: f32,
    label: &str,
    value: String,
    minus: SettingsAction,
    plus: SettingsAction,
    divider: bool,
) {
    let scale = style.scale;
    let top = *cursor;
    let row_h = style.row_height;
    let minus_w = style.small_button.min((row_w * 0.25).max(1.0));
    let value_w = style.value_width.min((row_w * 0.35).max(1.0));
    let group_w = minus_w * 2.0 + value_w;
    let group_x = (row_x + row_w - group_w).max(row_x);
    let label_w = (group_x - row_x - 8.0 * scale).max(1.0);
    texts.push(PanelText {
        rect: Rect::new(row_x, top, label_w, row_h),
        text: label.to_owned(),
        role: TextRole::Primary,
        align: TextAlign::Left,
        command: None,
        kind: PanelTextKind::Label,
    });
    let button_h = style.button_height.min(row_h).max(1.0);
    let button_top = top + (row_h - button_h) * 0.5;
    items.push(PanelItem {
        rect: Rect::new(group_x, button_top, minus_w, button_h),
        action: minus,
    });
    texts.push(PanelText {
        rect: Rect::new(group_x + minus_w, top, value_w, row_h),
        text: value,
        role: TextRole::Primary,
        align: TextAlign::Center,
        command: None,
        kind: PanelTextKind::Value,
    });
    items.push(PanelItem {
        rect: Rect::new(group_x + minus_w + value_w, button_top, minus_w, button_h),
        action: plus,
    });
    if divider {
        dividers.push(Rect::new(
            row_x + 2.0 * scale,
            top + row_h - 0.5,
            (row_w - 4.0 * scale).max(1.0),
            1.0,
        ));
    }
    *cursor += row_h;
}

fn contains(rect: Rect, x: f32, y: f32) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

fn mix(a: Color, b: Color, amount: f32) -> Color {
    let t = if amount.is_finite() {
        amount.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let channel = |from: u8, to: u8| -> u8 {
        (from as f32 + (to as f32 - from as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::rgb(channel(a.r, b.r), channel(a.g, b.g), channel(a.b, b.b))
}

/// Text color that stays readable on an accent (`theme.link`) fill.
fn accent_text(theme: &Theme) -> Color {
    if theme.dark {
        Color::rgb(0x0d, 0x11, 0x17)
    } else {
        Color::rgb(0xff, 0xff, 0xff)
    }
}

/// Fill a rounded rectangle with a crisp 1px-style border.
#[allow(clippy::too_many_arguments)]
fn rounded_box(
    canvas: &mut CanvasMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: Color,
    border: Color,
    border_width: f32,
    clip: &Clip,
) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return;
    }
    let radius = radius.max(0.0).min(w * 0.5).min(h * 0.5);
    let border_width = if border_width.is_finite() {
        border_width.max(0.0)
    } else {
        0.0
    };
    if border_width <= 0.0 {
        fill_round_rect(canvas, x, y, w, h, radius, fill, clip);
        return;
    }
    fill_round_rect(canvas, x, y, w, h, radius, border, clip);
    let inset = border_width.min(w * 0.5).min(h * 0.5);
    let inner_w = w - inset * 2.0;
    let inner_h = h - inset * 2.0;
    if inner_w > 0.0 && inner_h > 0.0 {
        fill_round_rect(
            canvas,
            x + inset,
            y + inset,
            inner_w,
            inner_h,
            (radius - inset).max(0.0),
            fill,
            clip,
        );
    }
}

fn theme_mode_label(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::System => "System",
        ThemeMode::Light => "Light",
        ThemeMode::Dark => "Dark",
        ThemeMode::Custom => "Custom",
    }
}

fn page_width_label(mode: PageWidthMode) -> &'static str {
    match mode {
        PageWidthMode::Auto => "自動",
        PageWidthMode::Readable => "中央",
        PageWidthMode::FixedScroll => "固定幅",
    }
}

/// Toggle switch rectangle inside a full-row toggle item.
fn toggle_switch_rect(row: Rect, scale: f32) -> Rect {
    let switch_w = 40.0 * scale;
    let switch_h = 22.0 * scale;
    let right_pad = 8.0 * scale;
    let w = switch_w.min((row.width - right_pad * 2.0).max(1.0));
    let h = switch_h.min((row.height - 4.0 * scale).max(1.0));
    Rect::new(
        (row.x + row.width - right_pad - w).max(row.x),
        row.y + (row.height - h) * 0.5,
        w,
        h,
    )
}

/// Whether a toggle action's underlying setting is currently ON.
fn toggle_is_on(action: &SettingsAction, settings: &Settings) -> Option<bool> {
    match action {
        SettingsAction::SetStartupMode(_) => Some(settings.startup_mode == StartupMode::Recent),
        SettingsAction::SetChapterBadge(_) => Some(settings.chapter_badge),
        SettingsAction::SetSmoothScroll(_) => Some(settings.smooth_scroll),
        SettingsAction::SetShowHiddenFiles(_) => Some(settings.show_hidden_files),
        SettingsAction::SetWrapLines(_) => Some(settings.wrap_lines),
        SettingsAction::SetHardBreaks(_) => Some(settings.hard_breaks),
        SettingsAction::SetLoadRemoteImages(_) => Some(settings.load_remote_images),
        _ => None,
    }
}

/// Glyph shown on a stepper button.
fn stepper_label(action: &SettingsAction) -> Option<&'static str> {
    let negative = match action {
        SettingsAction::ScrollDelta(delta) | SettingsAction::FontSizeDelta(delta) => *delta < 0.0,
        SettingsAction::WeightDelta(delta) => *delta < 0,
        SettingsAction::AutoscrollDelta(delta) => *delta < 0.0,
        _ => return None,
    };
    Some(if negative { "\u{2212}" } else { "\u{ff0b}" })
}

/// Draw the settings modal: dimmed backdrop, shadowed rounded card, sections,
/// controls and slim content scrollbar.
///
/// `capture` is the command id currently waiting for a key press; `message` is
/// a status line (save failure / duplicate shortcut) drawn at the bottom.
#[allow(clippy::too_many_arguments)]
pub fn draw_settings_panel(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    panel: &SettingsPanel,
    settings: &Settings,
    capture: Option<&str>,
    message: Option<&str>,
    theme: &Theme,
) {
    let style = panel.style;
    let scale = style.scale;
    let rect = panel.rect;
    let canvas_w = canvas.width() as f32;
    let canvas_h = canvas.height() as f32;
    let full_rect = Rect::new(0.0, 0.0, canvas_w, canvas_h);
    let full_clip = Clip::from_rect(full_rect, canvas);

    // 1. Backdrop dimming over the whole window.
    fill_rect(
        canvas,
        0.0,
        0.0,
        canvas_w,
        canvas_h,
        Color::rgba(0, 0, 0, 96),
        &full_clip,
    );

    // 2. Multi-step drop shadow + rounded modal card with crisp 1px border.
    let radius = 10.0 * scale;
    if rect.width > 0.0 && rect.height > 0.0 {
        for (spread, alpha) in [(10.0 * scale, 14u8), (5.0 * scale, 24), (2.0 * scale, 34)] {
            fill_round_rect(
                canvas,
                rect.x - spread,
                rect.y - spread + 2.0 * scale,
                rect.width + spread * 2.0,
                rect.height + spread * 2.0,
                radius + spread,
                Color::rgba(0, 0, 0, alpha),
                &full_clip,
            );
        }
        rounded_box(
            canvas,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            radius,
            theme.background,
            theme.menu_border,
            1.0,
            &full_clip,
        );
    }
    let card_clip = Clip::from_rect(rect, canvas);
    let content_clip = Clip::from_rect(panel.content_rect, canvas);
    let divider_color = mix(theme.menu_border, theme.toolbar_bg, 0.55);

    // 3. Header: divider, title, capture hint and rounded `×` close button.
    if panel.title_rect.height > 0.0 {
        if panel.title_rect.height > 1.0 && rect.width > 2.0 {
            fill_rect(
                canvas,
                rect.x + 1.0,
                panel.title_rect.y + panel.title_rect.height - 1.0,
                rect.width - 2.0,
                1.0,
                theme.menu_border,
                &card_clip,
            );
        }
        let title_h = (style.title_font_size * 1.3).max(1.0);
        let title_x = rect.x + style.padding.min(rect.width * 0.25);
        draw_text(
            fonts,
            canvas,
            UiText {
                text: "設定",
                x: title_x,
                y: panel.title_rect.y + (panel.title_rect.height - title_h) * 0.5,
                font_size: style.title_font_size,
                color: theme.menu_text,
                clip: panel.title_rect,
            },
        );
        if capture.is_some() {
            let hint = "キーを押してください…（Esc でキャンセル）";
            let hint_h = (style.font_size * 1.3).max(1.0);
            let hint_w = estimate_text_width(hint, style.font_size);
            let hint_right = (panel.close_rect.x - style.padding * 0.5).max(title_x);
            let hint_x = (hint_right - hint_w).max(title_x);
            let hint_w = (hint_right - hint_x).max(1.0);
            draw_text(
                fonts,
                canvas,
                UiText {
                    text: hint,
                    x: hint_x,
                    y: panel.title_rect.y + (panel.title_rect.height - hint_h) * 0.5,
                    font_size: style.font_size,
                    color: theme.link,
                    clip: Rect::new(
                        hint_x,
                        panel.title_rect.y,
                        hint_w,
                        panel.title_rect.height.max(1.0),
                    ),
                },
            );
        }
        let close = panel.close_rect;
        if close.width > 0.0 && close.height > 0.0 {
            let close_radius = 6.0 * scale;
            rounded_box(
                canvas,
                close.x,
                close.y,
                close.width,
                close.height,
                close_radius,
                theme.toolbar_bg,
                theme.menu_border,
                1.0,
                &card_clip,
            );
            draw_centered(
                fonts,
                canvas,
                &close,
                "×",
                style.title_font_size * 0.95,
                theme.menu_text,
                close,
            );
        }
    }

    // 4. Section sub-cards (scrolled and clipped to the content viewport).
    for card in &panel.cards {
        let card_rect = Rect::new(card.x, card.y - panel.scroll, card.width, card.height);
        if card_rect.y + card_rect.height < panel.content_rect.y
            || card_rect.y > panel.content_rect.y + panel.content_rect.height
        {
            continue;
        }
        let clip_rect = intersect(card_rect, panel.content_rect);
        if clip_rect.width <= 0.0 || clip_rect.height <= 0.0 {
            continue;
        }
        let clip = Clip::from_rect(clip_rect, canvas);
        rounded_box(
            canvas,
            card_rect.x,
            card_rect.y,
            card_rect.width,
            card_rect.height,
            8.0 * scale,
            theme.toolbar_bg,
            theme.menu_border,
            1.0,
            &clip,
        );
    }

    // 5. Segmented-control tracks (theme + page width + tab width).
    for track in [
        panel.theme_track,
        panel.page_width_track,
        panel.tab_width_track,
    ] {
        let track_rect = Rect::new(track.x, track.y - panel.scroll, track.width, track.height);
        if track_rect.y + track_rect.height >= panel.content_rect.y
            && track_rect.y <= panel.content_rect.y + panel.content_rect.height
        {
            let clip_rect = intersect(track_rect, panel.content_rect);
            if clip_rect.width > 0.0 && clip_rect.height > 0.0 {
                let clip = Clip::from_rect(clip_rect, canvas);
                rounded_box(
                    canvas,
                    track_rect.x,
                    track_rect.y,
                    track_rect.width,
                    track_rect.height,
                    track_rect.height * 0.5,
                    theme.toolbar_bg,
                    theme.menu_border,
                    1.0,
                    &clip,
                );
            }
        }
    }

    // 6. Crisp 1px dividers between rows inside sub-cards.
    for divider in &panel.dividers {
        let d_rect = Rect::new(
            divider.x,
            divider.y - panel.scroll,
            divider.width,
            divider.height,
        );
        if d_rect.y + d_rect.height < panel.content_rect.y
            || d_rect.y > panel.content_rect.y + panel.content_rect.height
        {
            continue;
        }
        let clip_rect = intersect(d_rect, panel.content_rect);
        if clip_rect.width <= 0.0 || clip_rect.height <= 0.0 {
            continue;
        }
        let clip = Clip::from_rect(clip_rect, canvas);
        fill_rect(
            canvas,
            d_rect.x,
            d_rect.y,
            d_rect.width,
            d_rect.height,
            divider_color,
            &clip,
        );
    }

    // 7. Interactive controls and their labels.
    for item in &panel.items {
        let item_rect = Rect::new(
            item.rect.x,
            item.rect.y - panel.scroll,
            item.rect.width,
            item.rect.height,
        );
        if item_rect.y + item_rect.height < panel.content_rect.y
            || item_rect.y > panel.content_rect.y + panel.content_rect.height
        {
            continue;
        }
        let clip_rect = intersect(item_rect, panel.content_rect);
        if clip_rect.width <= 0.0 || clip_rect.height <= 0.0 {
            continue;
        }
        let clip = Clip::from_rect(clip_rect, canvas);
        match &item.action {
            SettingsAction::SetTheme(mode) => {
                let selected = *mode == settings.theme;
                draw_segmented_item(
                    fonts,
                    canvas,
                    &item_rect,
                    clip_rect,
                    theme_mode_label(*mode),
                    selected,
                    style.font_size,
                    scale,
                    theme,
                );
            }
            SettingsAction::SetPageWidth(mode) => {
                let selected = *mode == settings.page_width;
                draw_segmented_item(
                    fonts,
                    canvas,
                    &item_rect,
                    clip_rect,
                    page_width_label(*mode),
                    selected,
                    style.font_size,
                    scale,
                    theme,
                );
            }
            SettingsAction::SetTabWidth(width) => {
                let label = match width {
                    2 => "2",
                    4 => "4",
                    8 => "8",
                    _ => "4",
                };
                let selected =
                    qmdv_core::settings::sanitize_tab_width(settings.tab_width) == *width;
                draw_segmented_item(
                    fonts,
                    canvas,
                    &item_rect,
                    clip_rect,
                    label,
                    selected,
                    style.font_size,
                    scale,
                    theme,
                );
            }
            action if toggle_is_on(action, settings).is_some() => {
                let on = toggle_is_on(action, settings).unwrap_or(false);
                let switch_rect = toggle_switch_rect(item_rect, scale);
                let switch_clip_rect = intersect(switch_rect, panel.content_rect);
                if switch_clip_rect.width <= 0.0 || switch_clip_rect.height <= 0.0 {
                    continue;
                }
                let switch_clip = Clip::from_rect(switch_clip_rect, canvas);
                let (track_fill, track_border, knob) = if on {
                    (theme.link, theme.link, Color::rgb(0xff, 0xff, 0xff))
                } else {
                    (theme.background, theme.menu_border, theme.menu_disabled)
                };
                rounded_box(
                    canvas,
                    switch_rect.x,
                    switch_rect.y,
                    switch_rect.width,
                    switch_rect.height,
                    switch_rect.height * 0.5,
                    track_fill,
                    track_border,
                    1.0,
                    &switch_clip,
                );
                let knob_d = (switch_rect.height - 4.0 * scale).max(1.0);
                let knob_x = if on {
                    switch_rect.x + switch_rect.width - 2.0 * scale - knob_d
                } else {
                    switch_rect.x + 2.0 * scale
                };
                let knob_y = switch_rect.y + (switch_rect.height - knob_d) * 0.5;
                fill_round_rect(
                    canvas,
                    knob_x,
                    knob_y,
                    knob_d,
                    knob_d,
                    knob_d * 0.5,
                    knob,
                    &switch_clip,
                );
            }
            SettingsAction::ScrollDelta(_)
            | SettingsAction::FontSizeDelta(_)
            | SettingsAction::WeightDelta(_)
            | SettingsAction::AutoscrollDelta(_) => {
                rounded_box(
                    canvas,
                    item_rect.x,
                    item_rect.y,
                    item_rect.width,
                    item_rect.height,
                    6.0 * scale,
                    theme.background,
                    theme.menu_border,
                    1.0,
                    &clip,
                );
                if let Some(label) = stepper_label(&item.action) {
                    draw_centered(
                        fonts,
                        canvas,
                        &item_rect,
                        label,
                        style.font_size,
                        theme.menu_text,
                        clip_rect,
                    );
                }
            }
            SettingsAction::BeginCapture(id) => {
                if capture == Some(id.as_str()) {
                    rounded_box(
                        canvas,
                        item_rect.x,
                        item_rect.y,
                        item_rect.width,
                        item_rect.height,
                        6.0 * scale,
                        mix(theme.toolbar_bg, theme.link, 0.12),
                        theme.link,
                        1.0,
                        &clip,
                    );
                }
            }
            SettingsAction::OpenConfig => {
                rounded_box(
                    canvas,
                    item_rect.x,
                    item_rect.y,
                    item_rect.width,
                    item_rect.height,
                    8.0 * scale,
                    theme.toolbar_bg,
                    theme.menu_border,
                    1.0,
                    &clip,
                );
                draw_centered(
                    fonts,
                    canvas,
                    &item_rect,
                    "settings.json を開く",
                    style.font_size,
                    theme.menu_text,
                    clip_rect,
                );
            }
            SettingsAction::ClearCache => {
                rounded_box(
                    canvas,
                    item_rect.x,
                    item_rect.y,
                    item_rect.width,
                    item_rect.height,
                    8.0 * scale,
                    mix(theme.toolbar_bg, theme.tab_error, 0.14),
                    theme.tab_error,
                    1.0,
                    &clip,
                );
                draw_centered(
                    fonts,
                    canvas,
                    &item_rect,
                    "キャッシュと履歴を削除",
                    style.font_size,
                    theme.tab_error,
                    clip_rect,
                );
            }
            _ => {}
        }
    }

    // 8. Text rows (section headings, toggle/stepper labels, values, keycaps).
    for row in &panel.texts {
        let row_rect = Rect::new(
            row.rect.x,
            row.rect.y - panel.scroll,
            row.rect.width,
            row.rect.height,
        );
        if row_rect.y + row_rect.height < panel.content_rect.y
            || row_rect.y > panel.content_rect.y + panel.content_rect.height
        {
            continue;
        }
        let clip_rect = panel.row_clip(row.rect);
        if clip_rect.width <= 0.0 || clip_rect.height <= 0.0 {
            continue;
        }
        match row.kind {
            PanelTextKind::Keycap => {
                let capturing = row.command.as_deref().is_some_and(|id| capture == Some(id));
                let text = match &row.command {
                    Some(id) if capture == Some(id.as_str()) => "キーを押してください…",
                    _ => row.text.as_str(),
                };
                let font_size = style.font_size;
                let text_w = estimate_text_width(text, font_size).max(1.0);
                let pill_h = (font_size * 1.7)
                    .max(18.0 * scale)
                    .min(row_rect.height.max(1.0));
                let pill_w = (text_w + 14.0 * scale)
                    .min(row_rect.width.max(1.0))
                    .max(1.0);
                let pill = Rect::new(
                    row_rect.x + (row_rect.width - pill_w).max(0.0),
                    row_rect.y + (row_rect.height - pill_h) * 0.5,
                    pill_w,
                    pill_h,
                );
                let pill_clip_rect = intersect(pill, panel.content_rect);
                if pill_clip_rect.width > 0.0 && pill_clip_rect.height > 0.0 {
                    let pill_clip = Clip::from_rect(pill_clip_rect, canvas);
                    let fill = if capturing {
                        mix(theme.toolbar_bg, theme.link, 0.22)
                    } else {
                        theme.background
                    };
                    let border = if capturing {
                        theme.link
                    } else {
                        theme.menu_border
                    };
                    rounded_box(
                        canvas,
                        pill.x,
                        pill.y,
                        pill.width,
                        pill.height,
                        (6.0 * scale).min(pill.height * 0.5),
                        fill,
                        border,
                        if capturing { 1.5 } else { 1.0 },
                        &pill_clip,
                    );
                }
                let color = if capturing {
                    theme.link
                } else if text == "未設定" || text == "キーを押してください…" {
                    theme.menu_disabled
                } else {
                    theme.menu_text
                };
                draw_aligned(
                    fonts,
                    canvas,
                    pill,
                    text,
                    font_size,
                    color,
                    TextAlign::Center,
                    clip_rect,
                );
            }
            _ => {
                let color = match row.kind {
                    PanelTextKind::SectionHeading => mix(theme.menu_text, theme.background, 0.25),
                    _ => match row.role {
                        TextRole::Primary => theme.menu_text,
                        TextRole::Muted => theme.menu_disabled,
                        TextRole::Accent => theme.link,
                    },
                };
                draw_aligned(
                    fonts,
                    canvas,
                    row_rect,
                    &row.text,
                    style.font_size,
                    color,
                    row.align,
                    clip_rect,
                );
            }
        }
    }

    // 9. Slim rounded scrollbar thumb on the right edge of `content_rect`.
    if let Some(geometry) = panel.scrollbar_geometry() {
        let track = geometry.track;
        let thumb = geometry.thumb;
        fill_round_rect(
            canvas,
            track.x,
            track.y,
            track.width,
            track.height,
            track.width * 0.5,
            theme.scrollbar_track,
            &content_clip,
        );
        fill_round_rect(
            canvas,
            thumb.x,
            thumb.y,
            thumb.width,
            thumb.height,
            thumb.width * 0.5,
            theme.scrollbar_thumb,
            &content_clip,
        );
    }

    // 10. Transient status message / capture hint at the bottom of the card.
    let footer_text = message
        .map(|message| (message, theme.tab_error))
        .or_else(|| capture.map(|_| ("キーを押してください…（Esc でキャンセル）", theme.link)));
    if let Some((text, color)) = footer_text {
        let footer = panel.footer_rect;
        let inset = style.padding * 0.5;
        let box_rect = Rect::new(
            footer.x + inset,
            footer.y + 4.0 * scale,
            (footer.width - inset * 2.0).max(1.0),
            (footer.height - 8.0 * scale).max(1.0),
        );
        let clip_rect = intersect(box_rect, rect);
        if clip_rect.width > 0.0 && clip_rect.height > 0.0 {
            let clip = Clip::from_rect(clip_rect, canvas);
            rounded_box(
                canvas,
                box_rect.x,
                box_rect.y,
                box_rect.width,
                box_rect.height,
                6.0 * scale,
                theme.menu_hover_bg,
                theme.menu_border,
                1.0,
                &clip,
            );
            draw_aligned(
                fonts,
                canvas,
                Rect::new(
                    box_rect.x + style.padding * 0.5,
                    box_rect.y,
                    (box_rect.width - style.padding).max(0.0),
                    box_rect.height,
                ),
                text,
                style.font_size,
                color,
                TextAlign::Left,
                clip_rect,
            );
        }
    }
}

/// Draw one rounded segmented-control button (shared by theme and page width).
#[allow(clippy::too_many_arguments)]
fn draw_segmented_item(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    item_rect: &Rect,
    clip_rect: Rect,
    label: &str,
    selected: bool,
    font_size: f32,
    scale: f32,
    theme: &Theme,
) {
    let clip = Clip::from_rect(clip_rect, canvas);
    let seg_radius = (item_rect.height * 0.5).min(8.0 * scale);
    let fill = if selected {
        theme.link
    } else {
        theme.background
    };
    let border = if selected {
        theme.link
    } else {
        theme.menu_border
    };
    rounded_box(
        canvas,
        item_rect.x,
        item_rect.y,
        item_rect.width,
        item_rect.height,
        seg_radius,
        fill,
        border,
        1.0,
        &clip,
    );
    let color = if selected {
        accent_text(theme)
    } else {
        theme.menu_text
    };
    draw_centered(fonts, canvas, item_rect, label, font_size, color, clip_rect);
}

fn draw_centered(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    rect: &Rect,
    text: &str,
    font_size: f32,
    color: Color,
    clip: Rect,
) {
    draw_aligned(
        fonts,
        canvas,
        *rect,
        text,
        font_size,
        color,
        TextAlign::Center,
        clip,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_aligned(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    rect: Rect,
    text: &str,
    font_size: f32,
    color: Color,
    align: TextAlign,
    clip: Rect,
) {
    if text.is_empty() || rect.width <= 0.0 {
        return;
    }
    let line_height = (font_size * 1.3).max(1.0);
    let width = estimate_text_width(text, font_size).min(rect.width);
    let x = match align {
        TextAlign::Left => rect.x,
        TextAlign::Center => rect.x + (rect.width - width) * 0.5,
        TextAlign::Right => rect.x + rect.width - width,
    };
    draw_text(
        fonts,
        canvas,
        UiText {
            text,
            x,
            y: rect.y + (rect.height - line_height) * 0.5,
            font_size,
            color,
            clip,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use crate::scrollbar::ScrollbarHit;

    fn panel(scroll: f32) -> SettingsPanel {
        SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &Settings::default(), scroll)
    }

    fn item_action(panel: &SettingsPanel, action: &SettingsAction) -> Rect {
        panel
            .items
            .iter()
            .find(|item| &item.action == action)
            .map(|item| item.rect)
            .expect("action item")
    }

    fn hit_item(panel: &SettingsPanel, action: &SettingsAction) {
        let rect = item_action(panel, action);
        let x = rect.x + rect.width * 0.5;
        let y = rect.y + rect.height * 0.5 - panel.scroll;
        assert_eq!(panel.hit_test(x, y), *action);
    }

    #[test]
    fn startup_label_and_dir_none_are_gone() {
        let panel = panel(0.0);
        assert!(
            panel
                .texts
                .iter()
                .all(|row| !row.text.contains("ディレクトリなし")),
            "the old 'ディレクトリなし' label must be removed"
        );
        assert!(
            panel
                .texts
                .iter()
                .all(|row| row.text != "起動時（引数なし）"),
            "the old two-button startup heading must be replaced by a toggle row"
        );
        assert!(
            panel
                .texts
                .iter()
                .any(|row| row.text == "起動時に最近のアクセスを表示"),
            "the new single-row startup toggle label is present"
        );
        let startup_items: Vec<&PanelItem> = panel
            .items
            .iter()
            .filter(|item| matches!(item.action, SettingsAction::SetStartupMode(_)))
            .collect();
        assert_eq!(startup_items.len(), 1, "one startup toggle row");
    }

    #[test]
    fn close_button_lives_in_the_header_and_hits_close() {
        let panel = panel(0.0);
        assert!(
            !panel
                .items
                .iter()
                .any(|item| item.action == SettingsAction::Close),
            "the bottom full-width '閉じる' bar is removed"
        );
        assert!(panel.texts.iter().all(|row| row.text != "閉じる"));
        let close = panel.close_rect;
        assert!(close.width > 0.0 && close.height > 0.0);
        assert!(close.y >= panel.title_rect.y);
        assert!(close.y + close.height <= panel.title_rect.y + panel.title_rect.height + 0.01);
        assert!(close.x + close.width <= panel.rect.x + panel.rect.width + 0.01);
        let x = close.x + close.width * 0.5;
        let y = close.y + close.height * 0.5;
        assert_eq!(panel.hit_test(x, y), SettingsAction::Close);
        // Still hit-testable after scrolling the content to the bottom.
        let scrolled = SettingsPanel::compute(
            1000.0,
            800.0,
            &Theme::light(),
            &Settings::default(),
            panel.max_scroll,
        );
        assert_eq!(scrolled.hit_test(x, y), SettingsAction::Close);
        // The empty left side of the title bar is not a button.
        assert_eq!(
            panel.hit_test(panel.rect.x + 4.0, panel.title_rect.y + 4.0),
            SettingsAction::None
        );
    }

    #[test]
    fn toggle_rows_are_single_row_switches_with_flip_actions() {
        let panel = panel(0.0);
        let settings = Settings::default();
        let labels_and_actions = [
            (
                "起動時に最近のアクセスを表示",
                SettingsAction::SetStartupMode(StartupMode::Empty),
            ),
            (
                "現在の章を上部に表示",
                SettingsAction::SetChapterBadge(!settings.chapter_badge),
            ),
            (
                "滑らかなスクロール",
                SettingsAction::SetSmoothScroll(!settings.smooth_scroll),
            ),
            (
                "隠しファイルを表示",
                SettingsAction::SetShowHiddenFiles(!settings.show_hidden_files),
            ),
            (
                "コード・表を折り返す",
                SettingsAction::SetWrapLines(!settings.wrap_lines),
            ),
            (
                "単一改行で改行する",
                SettingsAction::SetHardBreaks(!settings.hard_breaks),
            ),
            (
                "リモート画像を表示",
                SettingsAction::SetLoadRemoteImages(!settings.load_remote_images),
            ),
        ];
        let mut previous_y = f32::NEG_INFINITY;
        for (label, action) in labels_and_actions {
            let text = panel
                .texts
                .iter()
                .find(|row| row.text == label && row.kind == PanelTextKind::Label)
                .unwrap_or_else(|| panic!("missing toggle label {label}"));
            let rect = item_action(&panel, &action);
            assert!(rect.width > 0.0 && rect.height > 0.0);
            // The whole row (label on the left, switch on the right) toggles.
            assert!((text.rect.y - rect.y).abs() < 0.01, "label shares the row");
            assert!(text.rect.y > previous_y, "rows stack vertically");
            previous_y = rect.y;
            // Label half and switch (right) half both return the flip action.
            let label_x = rect.x + 6.0;
            let center_y = rect.y + rect.height * 0.5;
            assert_eq!(panel.hit_test(label_x, center_y), action);
            let switch = toggle_switch_rect(rect, panel.style.scale);
            assert_eq!(
                panel.hit_test(switch.x + switch.width * 0.5, center_y),
                action
            );
            hit_item(&panel, &action);
        }
    }

    #[test]
    fn toggle_actions_flip_with_the_current_settings() {
        let settings = Settings {
            startup_mode: StartupMode::Empty,
            chapter_badge: false,
            smooth_scroll: false,
            show_hidden_files: false,
            wrap_lines: true,
            hard_breaks: true,
            load_remote_images: false,
            ..Settings::default()
        };
        let panel = SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &settings, 0.0);
        for action in [
            SettingsAction::SetStartupMode(StartupMode::Recent),
            SettingsAction::SetChapterBadge(true),
            SettingsAction::SetSmoothScroll(true),
            SettingsAction::SetShowHiddenFiles(true),
            SettingsAction::SetWrapLines(false),
            SettingsAction::SetHardBreaks(false),
            SettingsAction::SetLoadRemoteImages(true),
        ] {
            hit_item(&panel, &action);
        }
        // State derivations used by the drawn switch knob position.
        assert_eq!(
            toggle_is_on(
                &SettingsAction::SetStartupMode(StartupMode::Recent),
                &settings
            ),
            Some(false)
        );
        assert_eq!(
            toggle_is_on(
                &SettingsAction::SetStartupMode(StartupMode::Empty),
                &settings
            ),
            Some(false)
        );
        let default_settings = Settings::default();
        assert_eq!(
            toggle_is_on(
                &SettingsAction::SetStartupMode(StartupMode::Empty),
                &default_settings
            ),
            Some(true)
        );
        assert_eq!(
            toggle_is_on(&SettingsAction::SetChapterBadge(false), &settings),
            Some(false)
        );
        assert_eq!(
            toggle_is_on(&SettingsAction::SetChapterBadge(false), &default_settings),
            Some(true)
        );
    }

    #[test]
    fn section_headings_and_management_buttons_are_present() {
        let panel = panel(0.0);
        for heading in [
            "外観",
            "表示と動作",
            "文字とスクロール",
            "ショートカット",
            "管理",
        ] {
            assert!(
                panel
                    .texts
                    .iter()
                    .any(|row| row.text == heading && row.kind == PanelTextKind::SectionHeading),
                "missing section heading {heading}"
            );
        }
        for label in ["スクロール量", "文字サイズ", "文字太さ", "中ボタン速度"]
        {
            assert!(
                panel
                    .texts
                    .iter()
                    .any(|row| row.text == label && row.kind == PanelTextKind::Label),
                "missing numeric row label {label}"
            );
        }
        // Sub-cards exist for the three grouped sections.
        assert!(panel.cards.len() >= 3);
        // Dividers separate rows inside the sub-cards.
        assert!(!panel.dividers.is_empty());
    }

    #[test]
    fn panel_is_centered_and_fits_the_window() {
        let panel = panel(0.0);
        assert!(panel.rect.width <= SETTINGS_PANEL_WIDTH + 0.01);
        assert!(panel.rect.x >= 0.0);
        assert!(panel.rect.y >= 0.0);
        assert!(panel.rect.x + panel.rect.width <= 1000.0);
        assert!(panel.rect.y + panel.rect.height <= 800.0);
        assert!(panel.content_rect.y >= panel.title_rect.y);
        assert!(panel.max_scroll > 0.0, "shortcuts need scrolling");
        assert!(panel.rect.width > 420.0, "panel widened to 480 logical px");
    }

    #[test]
    fn narrow_windows_clamp_the_panel_width() {
        let panel =
            SettingsPanel::compute(300.0, 400.0, &Theme::light(), &Settings::default(), 0.0);
        assert!(panel.rect.width <= 300.0);
        assert!(panel.rect.width >= 160.0);
        assert!(panel.rect.x >= 0.0);
        assert!(panel.rect.y >= 0.0);
        assert!(panel.rect.y + panel.rect.height <= 400.0 + 0.01);
        // Every item still has a positive size.
        assert!(panel.items.iter().all(|item| item.rect.width > 0.0));
    }

    #[test]
    fn tiny_windows_still_contain_the_whole_panel() {
        // Below the old 160×120 minimum the card must shrink with the window
        // instead of hanging off the right/bottom edge.
        for (width, height) in [
            (159.0, 119.0),
            (120.0, 90.0),
            (40.0, 30.0),
            (1.0, 1.0),
            (0.0, f32::NAN),
        ] {
            let panel =
                SettingsPanel::compute(width, height, &Theme::light(), &Settings::default(), 0.0);
            assert!(panel.rect.width > 0.0 && panel.rect.width <= width.max(1.0) + 0.01);
            assert!(panel.rect.height > 0.0 && panel.rect.height <= height.max(1.0) + 0.01);
            assert!(panel.rect.x >= 0.0);
            assert!(panel.rect.y >= 0.0);
            assert!(panel.rect.x + panel.rect.width <= width.max(1.0) + 0.01);
            assert!(panel.rect.y + panel.rect.height <= height.max(1.0) + 0.01);
        }
    }

    #[test]
    fn management_buttons_and_header_close_are_hit_testable() {
        // The management buttons sit at the bottom; scroll them into view.
        let scroll = panel(0.0).max_scroll;
        let panel = panel(scroll);
        for action in [SettingsAction::OpenConfig, SettingsAction::ClearCache] {
            let rect = item_action(&panel, &action);
            let x = rect.x + rect.width * 0.5;
            let y = rect.y + rect.height * 0.5 - panel.scroll;
            assert_eq!(panel.hit_test(x, y), action);
        }
        // The two buttons sit side by side without overlapping.
        let open = item_action(&panel, &SettingsAction::OpenConfig);
        let clear = item_action(&panel, &SettingsAction::ClearCache);
        assert!(open.x + open.width <= clear.x);
        assert!((open.y - clear.y).abs() < 0.01, "side-by-side row");
        // Header close is always available.
        let close = panel.close_rect;
        assert_eq!(
            panel.hit_test(close.x + close.width * 0.5, close.y + close.height * 0.5),
            SettingsAction::Close
        );
    }

    #[test]
    fn theme_buttons_report_their_mode() {
        let panel = panel(0.0);
        for mode in [
            ThemeMode::System,
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::Custom,
        ] {
            hit_item(&panel, &SettingsAction::SetTheme(mode));
        }
        // Four segments share the bordered track without overlapping.
        assert_eq!(panel.theme_segments.len(), 4);
        for pair in panel.theme_segments.windows(2) {
            assert!(pair[0].x + pair[0].width <= pair[1].x);
        }
    }

    #[test]
    fn page_width_buttons_report_their_mode() {
        let panel = panel(0.0);
        for mode in [
            PageWidthMode::Auto,
            PageWidthMode::Readable,
            PageWidthMode::FixedScroll,
        ] {
            hit_item(&panel, &SettingsAction::SetPageWidth(mode));
            let rect = item_action(&panel, &SettingsAction::SetPageWidth(mode));
            assert!(rect.x >= panel.page_width_track.x);
            assert!(
                rect.x + rect.width
                    <= panel.page_width_track.x + panel.page_width_track.width + 0.01
            );
        }
        assert_eq!(panel.page_width_segments.len(), 3);
        for pair in panel.page_width_segments.windows(2) {
            assert!(pair[0].x + pair[0].width <= pair[1].x);
        }
        assert!(
            panel
                .texts
                .iter()
                .any(|row| row.text == "本文幅" && row.kind == PanelTextKind::Label),
            "page width label is present"
        );
        assert_eq!(page_width_label(PageWidthMode::Auto), "自動");
        assert_eq!(page_width_label(PageWidthMode::Readable), "中央");
        assert_eq!(page_width_label(PageWidthMode::FixedScroll), "固定幅");
    }

    #[test]
    fn tab_width_buttons_report_their_width() {
        let panel = panel(0.0);
        for width in [2usize, 4, 8] {
            hit_item(&panel, &SettingsAction::SetTabWidth(width));
            let rect = item_action(&panel, &SettingsAction::SetTabWidth(width));
            assert!(rect.x >= panel.tab_width_track.x);
            assert!(
                rect.x + rect.width <= panel.tab_width_track.x + panel.tab_width_track.width + 0.01
            );
        }
        assert_eq!(panel.tab_width_segments.len(), 3);
        for pair in panel.tab_width_segments.windows(2) {
            assert!(pair[0].x + pair[0].width <= pair[1].x);
        }
        assert!(
            panel
                .texts
                .iter()
                .any(|row| row.text == "タブ幅" && row.kind == PanelTextKind::Label),
            "tab width label is present"
        );
    }

    #[test]
    fn hard_breaks_toggle_is_present_and_flips_with_the_setting() {
        let default_settings = Settings::default();
        let panel = panel(0.0);
        assert!(
            panel
                .texts
                .iter()
                .any(|row| row.text == "単一改行で改行する"),
            "hard-break toggle label is present"
        );
        hit_item(
            &panel,
            &SettingsAction::SetHardBreaks(!default_settings.hard_breaks),
        );
        assert_eq!(
            toggle_is_on(&SettingsAction::SetHardBreaks(true), &default_settings),
            Some(false)
        );

        let hard = Settings {
            hard_breaks: true,
            ..Settings::default()
        };
        let panel = SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &hard, 0.0);
        hit_item(&panel, &SettingsAction::SetHardBreaks(!hard.hard_breaks));
        assert_eq!(
            toggle_is_on(&SettingsAction::SetHardBreaks(false), &hard),
            Some(true)
        );
    }

    #[test]
    fn remote_image_toggle_is_present_and_flips_with_the_setting() {
        let default_settings = Settings::default();
        let panel = panel(0.0);
        assert!(
            panel
                .texts
                .iter()
                .any(|row| row.text == "リモート画像を表示"),
            "remote image toggle label is present"
        );
        hit_item(
            &panel,
            &SettingsAction::SetLoadRemoteImages(!default_settings.load_remote_images),
        );
        assert_eq!(
            toggle_is_on(
                &SettingsAction::SetLoadRemoteImages(true),
                &default_settings
            ),
            Some(true)
        );

        let off = Settings {
            load_remote_images: false,
            ..Settings::default()
        };
        let panel = SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &off, 0.0);
        hit_item(
            &panel,
            &SettingsAction::SetLoadRemoteImages(!off.load_remote_images),
        );
        assert_eq!(
            toggle_is_on(&SettingsAction::SetLoadRemoteImages(true), &off),
            Some(false)
        );
    }

    #[test]
    fn numeric_stepper_buttons_are_hit_testable() {
        let base = panel(0.0);
        for action in [
            SettingsAction::ScrollDelta(-0.5),
            SettingsAction::ScrollDelta(0.5),
            SettingsAction::FontSizeDelta(-1.0),
            SettingsAction::FontSizeDelta(1.0),
            SettingsAction::WeightDelta(-100),
            SettingsAction::WeightDelta(100),
            SettingsAction::AutoscrollDelta(-0.5),
            SettingsAction::AutoscrollDelta(0.5),
        ] {
            let rect = item_action(&base, &action);
            let scroll = ((rect.y + rect.height)
                - (base.content_rect.y + base.content_rect.height))
                .max(0.0);
            let scrolled = panel(scroll);
            hit_item(&scrolled, &action);
        }
        // Minus sits left of plus on the same row.
        let minus = item_action(&base, &SettingsAction::ScrollDelta(-0.5));
        let plus = item_action(&base, &SettingsAction::ScrollDelta(0.5));
        assert!(minus.x + minus.width < plus.x);
        assert!((minus.y - plus.y).abs() < 0.01);
    }

    #[test]
    fn shortcut_rows_scroll_into_view() {
        let action = SettingsAction::BeginCapture("settings".to_owned());
        let top = SettingsPanel::compute(700.0, 480.0, &Theme::light(), &Settings::default(), 0.0);
        let rect = item_action(&top, &action);
        let x = rect.x + rect.width * 0.5;
        let visible_y = rect.y + rect.height * 0.5;
        // The last shortcut row starts below the visible content area.
        assert!(visible_y > top.content_rect.y + top.content_rect.height);
        assert_eq!(top.hit_test(x, visible_y), SettingsAction::None);

        let bottom = SettingsPanel::compute(
            700.0,
            480.0,
            &Theme::light(),
            &Settings::default(),
            top.max_scroll,
        );
        let rect = item_action(&bottom, &action);
        let x = rect.x + rect.width * 0.5;
        let y = rect.y + rect.height * 0.5 - bottom.scroll;
        assert_eq!(
            bottom.hit_test(x, y),
            SettingsAction::BeginCapture("settings".to_owned())
        );
    }

    #[test]
    fn scroll_is_clamped_and_hits_outside_are_none() {
        let panel =
            SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &Settings::default(), 9999.0);
        assert!((panel.scroll - panel.max_scroll).abs() < 0.01);
        assert_eq!(panel.scrolled_by(-9999.0), 0.0);
        assert_eq!(panel.hit_test(-5.0, -5.0), SettingsAction::None);
        assert_eq!(
            panel.hit_test(panel.rect.x + 2.0, panel.title_rect.y + 2.0),
            SettingsAction::None
        );
        assert_eq!(panel.hit_test(f32::NAN, 100.0), SettingsAction::None);
    }

    #[test]
    fn every_visible_item_returns_its_own_action() {
        let panel = SettingsPanel::compute(
            1000.0,
            800.0,
            &Theme::light(),
            &Settings::default(),
            panel_max_scroll(),
        );
        for item in &panel.items {
            let x = item.rect.x + item.rect.width * 0.5;
            let y = item.rect.y + item.rect.height * 0.5 - panel.scroll;
            if y < panel.content_rect.y || y >= panel.content_rect.y + panel.content_rect.height {
                continue;
            }
            assert_eq!(panel.hit_test(x, y), item.action);
        }
    }

    fn panel_max_scroll() -> f32 {
        SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &Settings::default(), 0.0).max_scroll
    }

    #[test]
    fn dark_theme_style_scales_with_zoom() {
        let normal = SettingsPanelStyle::from_theme(&Theme::dark());
        let mut theme = Theme::dark();
        theme.base_font_size = 24.0;
        let zoomed = SettingsPanelStyle::from_theme(&theme);
        assert!(zoomed.font_size > normal.font_size);
        assert!(zoomed.row_height > normal.row_height);
        assert!(
            zoomed.width > normal.width,
            "the card width follows the DPI"
        );
    }

    #[test]
    fn high_dpi_panel_keeps_every_button_inside_the_card() {
        let mut theme = Theme::light();
        theme.base_font_size = 32.0; // 2× DPI
        let panel = SettingsPanel::compute(1400.0, 1600.0, &theme, &Settings::default(), 0.0);
        assert!(panel.rect.width <= 480.0 * 2.0 + 0.01);
        assert!(panel.rect.width > 420.0, "2× card is twice as wide");
        let left = panel.rect.x;
        let right = panel.rect.x + panel.rect.width;
        for item in &panel.items {
            assert!(item.rect.x >= left - 0.01, "item starts left of the card");
            assert!(
                item.rect.x + item.rect.width <= right + 0.01,
                "item {} overflows the card",
                item.rect.x
            );
        }
        // The theme buttons share the inner width without spilling over.
        let theme_buttons: Vec<&PanelItem> = panel
            .items
            .iter()
            .filter(|item| matches!(item.action, SettingsAction::SetTheme(_)))
            .collect();
        assert_eq!(theme_buttons.len(), 4);
        let last = &theme_buttons[3];
        assert!(
            last.rect.x + last.rect.width <= right - panel.style.padding + 0.01,
            "theme segments stay inside the padded card"
        );
    }

    #[test]
    fn capture_hint_replaces_only_the_key_column() {
        let panel =
            SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &Settings::default(), 0.0);
        let label = panel
            .texts
            .iter()
            .find(|row| row.text == "設定" && row.command.is_none())
            .expect("settings shortcut label row");
        assert_eq!(
            label.command, None,
            "the command name is not a capture slot"
        );
        let keys = panel
            .texts
            .iter()
            .find(|row| row.command.as_deref() == Some("settings"))
            .expect("key column");
        assert_eq!(keys.kind, PanelTextKind::Keycap);
        assert_eq!(keys.text, "Ctrl+,");
        assert_eq!(
            panel
                .texts
                .iter()
                .filter(|row| row.command.as_deref() == Some("settings"))
                .count(),
            1
        );
    }

    #[test]
    fn content_rect_stops_above_the_footer_strip() {
        let panel = panel(0.0);
        assert!(panel.footer_rect.height > 0.0);
        assert!(
            panel.content_rect.y + panel.content_rect.height <= panel.footer_rect.y + 0.01,
            "content must not extend under the footer strip"
        );
        // Scrolled to the very bottom, a point in the footer strip is inert.
        let bottom = SettingsPanel::compute(
            1000.0,
            800.0,
            &Theme::light(),
            &Settings::default(),
            panel.max_scroll,
        );
        let x = bottom.rect.x + bottom.rect.width * 0.5;
        let y = bottom.footer_rect.y + bottom.footer_rect.height * 0.5;
        assert!(!contains(bottom.content_rect, x, y));
        assert_eq!(bottom.hit_test(x, y), SettingsAction::None);

        // Tiny windows keep both rectangles inside the card without overlap.
        for (width, height) in [
            (1000.0, 800.0),
            (300.0, 120.0),
            (120.0, 50.0),
            (40.0, 30.0),
            (1.0, 1.0),
        ] {
            let panel =
                SettingsPanel::compute(width, height, &Theme::light(), &Settings::default(), 0.0);
            assert!(panel.content_rect.x >= panel.rect.x - 0.01);
            assert!(panel.content_rect.y >= panel.rect.y - 0.01);
            assert!(
                panel.content_rect.y + panel.content_rect.height
                    <= panel.rect.y + panel.rect.height + 0.01
            );
            assert!(
                panel.content_rect.y + panel.content_rect.height <= panel.footer_rect.y + 0.01,
                "content overlaps footer at {width}x{height}"
            );
            assert!(panel.footer_rect.height >= 0.0);
        }
    }

    #[test]
    fn scrollbar_geometry_supports_hit_and_drag_calculations() {
        let panel =
            SettingsPanel::compute(700.0, 480.0, &Theme::light(), &Settings::default(), 0.0);
        assert!(panel.max_scroll > 0.0);
        let geometry = panel.scrollbar_geometry().expect("scrollbar geometry");
        let x = geometry.track.x + geometry.track.width * 0.5;
        assert!(
            geometry.track.x + geometry.track.width
                <= panel.content_rect.x + panel.content_rect.width + 0.01
        );
        assert!(
            geometry.track.y + geometry.track.height <= panel.footer_rect.y + 0.01,
            "scrollbar track must stay above the footer strip"
        );
        assert_eq!(
            geometry.hit_test(x, geometry.thumb.y + geometry.thumb.height * 0.5),
            Some(ScrollbarHit::Thumb)
        );
        let track_y = geometry.track.y + geometry.track.height * 0.8;
        assert_eq!(geometry.hit_test(x, track_y), Some(ScrollbarHit::Track));
        // A click on the track centres the thumb at the pointer.
        let grab = geometry.thumb.height * 0.5;
        let target = geometry.scroll_for_thumb_y(track_y - grab);
        assert!(target > 0.0 && target <= panel.max_scroll + 0.01);
        // Dragging preserves the grab offset and clamps at the track end.
        let grab_offset = geometry.thumb.height * 0.25;
        let pointer_y = geometry.thumb.y + grab_offset;
        assert!((geometry.scroll_for_grab(grab_offset, pointer_y) - panel.scroll).abs() < 0.01);
        let dragged = geometry.scroll_for_grab(grab_offset, pointer_y + 40.0);
        assert!(dragged > panel.scroll && dragged <= panel.max_scroll + 0.01);
        assert_eq!(
            geometry.scroll_for_grab(
                grab_offset,
                geometry.track.y + geometry.track.height + 100.0
            ),
            panel.max_scroll
        );
        assert_eq!(
            geometry.hit_test(x, panel.footer_rect.y + 1.0),
            None,
            "the footer strip must not hit-test as the scrollbar"
        );
        // Content that fits has no scrollbar.
        let fits =
            SettingsPanel::compute(1000.0, 5000.0, &Theme::light(), &Settings::default(), 0.0);
        assert_eq!(fits.max_scroll, 0.0);
        assert!(fits.scrollbar_geometry().is_none());
    }

    #[test]
    fn row_clips_stay_inside_the_scroll_area() {
        let panel =
            SettingsPanel::compute(700.0, 480.0, &Theme::light(), &Settings::default(), 0.0);
        let content = panel.content_rect;
        // A row in the middle of the visible area keeps its full height.
        let middle = Rect::new(content.x, content.y + content.height * 0.5, 100.0, 20.0);
        let clip = panel.row_clip(middle);
        assert!((clip.y - middle.y).abs() < 0.01);
        assert!((clip.height - middle.height).abs() < 0.01);

        // Scrolled to the bottom, a row above the viewport is fully clipped.
        let scrolled = SettingsPanel::compute(
            700.0,
            480.0,
            &Theme::light(),
            &Settings::default(),
            panel.max_scroll,
        );
        let above = Rect::new(content.x, content.y + 5.0, 100.0, 20.0);
        let clip = scrolled.row_clip(above);
        assert!(clip.height <= 0.01, "rows above the viewport are clipped");
        assert!(clip.y >= content.y - 0.01);

        // A row below the viewport is clipped at the content bottom.
        let below = Rect::new(content.x, content.y + content.height - 4.0, 100.0, 20.0);
        let clip = scrolled.row_clip(below);
        assert!(clip.height <= 4.01);
        assert!(clip.y + clip.height <= content.y + content.height + 0.01);
    }

    #[test]
    fn renders_in_both_light_and_dark_themes() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        for theme in [Theme::light(), Theme::dark()] {
            let mut canvas = Canvas::new(1000, 800);
            canvas.fill(Color::rgb(255, 0, 255));
            let panel = SettingsPanel::compute(1000.0, 800.0, &theme, &Settings::default(), 0.0);
            draw_settings_panel(
                &mut fonts,
                &mut canvas.as_mut(),
                &panel,
                &Settings::default(),
                Some("open_file"),
                Some("保存しました"),
                &theme,
            );
            // The backdrop dims the whole window behind the card.
            let corner = canvas.pixel(4, 4).expect("corner pixel");
            assert_ne!(corner, [255, 0, 255], "backdrop must dim the window");
            // Card interior uses theme.background and header text/controls paint.
            let probe_x = (panel.rect.x + panel.rect.width * 0.5) as u32;
            let probe_y = (panel.content_rect.y + 4.0) as u32;
            let card_pixel = canvas.pixel(probe_x, probe_y).expect("card pixel");
            assert_eq!(
                card_pixel,
                [theme.background.r, theme.background.g, theme.background.b]
            );
            // Title area and close button received pixels.
            let mut painted = 0usize;
            for y in
                panel.title_rect.y as u32..(panel.title_rect.y + panel.title_rect.height) as u32
            {
                for x in panel.rect.x as u32..(panel.rect.x + panel.rect.width) as u32 {
                    if canvas.pixel(x, y)
                        != Some([theme.background.r, theme.background.g, theme.background.b])
                    {
                        painted += 1;
                    }
                }
            }
            assert!(painted > 0, "header title / close button must paint");
            // Scrollbar thumb sits on the right edge of content_rect.
            let scale = panel.style.scale;
            let sb_x = (panel.content_rect.x + panel.content_rect.width
                - (4.0 * scale).max(2.0) * 0.5
                - 4.0 * scale) as u32;
            let sb_y = (panel.content_rect.y + 8.0 * scale) as u32;
            let sb_pixel = canvas.pixel(sb_x, sb_y).expect("scrollbar pixel");
            assert_ne!(
                sb_pixel,
                [theme.background.r, theme.background.g, theme.background.b],
                "slim scrollbar thumb is drawn"
            );
        }
    }
}
