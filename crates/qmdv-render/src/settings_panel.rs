//! Settings panel overlay: pure geometry / hit testing plus drawing.
//!
//! The panel is a scrollable, opaque card floating above the document. Like
//! [`crate::toolbar`] the layout is computed without fonts so the button
//! positions can be tested headlessly; [`draw_settings_panel`] only rasterizes
//! labels with the shared glyph cache. Values and shortcut labels are read from
//! [`qmdv_core::settings::Settings`]; the app applies the actions.

use crate::canvas::CanvasMut;
use qmdv_core::settings::{Settings, StartupMode, ThemeMode};

use crate::draw::{fill_rect, Clip};
use crate::fonts::Fonts;
use crate::theme::{Color, Theme};
use crate::ui::{draw_text, estimate_text_width, UiText};
use crate::Rect;

/// Preferred logical width of the panel before clamping to the window.
pub const SETTINGS_PANEL_WIDTH: f32 = 420.0;

/// An action triggered by a click inside the settings panel.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsAction {
    /// No item under the point.
    None,
    SetTheme(ThemeMode),
    SetStartupMode(StartupMode),
    /// Show/hide the floating current-chapter pill.
    SetChapterBadge(bool),
    /// Animate wheel / keyboard scrolling instead of jumping.
    SetSmoothScroll(bool),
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
            padding: 16.0,
            title_height: 36.0,
            row_height: 34.0,
            shortcut_height: 24.0,
            section_gap: 10.0,
            font_size: 13.0,
            title_font_size: 16.0,
            button_height: 26.0,
            small_button: 28.0,
            value_width: 74.0,
            label_width: 100.0,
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
            // The card keeps its logical 420px width on high DPI; `compute`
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
}

/// Computed panel geometry for one frame.
#[derive(Debug, Clone)]
pub struct SettingsPanel {
    pub rect: Rect,
    /// The scrollable area inside the card (title strip excluded).
    pub content_rect: Rect,
    /// Title strip.
    pub title_rect: Rect,
    /// Footer strip (status message / capture hint).
    pub footer_rect: Rect,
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
        let window_w = window_w.max(1.0);
        let window_h = window_h.max(1.0);
        // A window smaller than the preferred margins must still contain the
        // whole card: drop below the comfortable 160×120 minimum instead of
        // letting the panel hang off the edge.
        let width = style.width.min((window_w - style.margin * 2.0).max(1.0));
        let width = width.min(window_w);
        let height = (window_h - style.margin * 2.0).max(1.0).min(window_h);
        let x = ((window_w - width) * 0.5).max(0.0);
        let y = ((window_h - height) * 0.5).max(0.0);
        let rect = Rect::new(x, y, width, height);
        let title_rect = Rect::new(x, y, width, style.title_height);
        let footer_rect = Rect::new(x, y + height - style.row_height, width, style.row_height);
        let content_rect = Rect::new(
            x,
            y + style.title_height,
            width,
            (height - style.title_height - style.row_height).max(1.0),
        );

        let inner_x = x + style.padding;
        let inner_w = (width - style.padding * 2.0).max(40.0);
        let mut items = Vec::new();
        let mut texts = Vec::new();
        let mut cursor = content_rect.y + style.padding * 0.5;

        // --- Theme -------------------------------------------------------
        texts.push(PanelText {
            rect: Rect::new(inner_x, cursor, inner_w, style.row_height * 0.72),
            text: "テーマ".to_owned(),
            role: TextRole::Primary,
            align: TextAlign::Left,
            command: None,
        });
        cursor += style.row_height * 0.72;
        let gap = 6.0 * style.scale;
        let button_w = ((inner_w - gap * 3.0) / 4.0).max(1.0);
        for (index, mode) in [
            ThemeMode::System,
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::Custom,
        ]
        .into_iter()
        .enumerate()
        {
            items.push(PanelItem {
                rect: Rect::new(
                    inner_x + index as f32 * (button_w + gap),
                    cursor,
                    button_w,
                    style.button_height,
                ),
                action: SettingsAction::SetTheme(mode),
            });
        }
        cursor += style.button_height + style.section_gap;

        // --- Startup mode -------------------------------------------------
        texts.push(PanelText {
            rect: Rect::new(inner_x, cursor, inner_w, style.row_height * 0.72),
            text: "起動時（引数なし）".to_owned(),
            role: TextRole::Primary,
            align: TextAlign::Left,
            command: None,
        });
        cursor += style.row_height * 0.72;
        let startup_gap = 6.0 * style.scale;
        let startup_button_w = ((inner_w - startup_gap) / 2.0).max(1.0);
        for (index, mode) in [StartupMode::Recent, StartupMode::Empty]
            .into_iter()
            .enumerate()
        {
            items.push(PanelItem {
                rect: Rect::new(
                    inner_x + index as f32 * (startup_button_w + startup_gap),
                    cursor,
                    startup_button_w,
                    style.button_height,
                ),
                action: SettingsAction::SetStartupMode(mode),
            });
        }
        cursor += style.button_height + style.section_gap;

        // --- Chapter badge ------------------------------------------------
        texts.push(PanelText {
            rect: Rect::new(inner_x, cursor, inner_w, style.row_height * 0.72),
            text: "現在の章を上部に表示".to_owned(),
            role: TextRole::Primary,
            align: TextAlign::Left,
            command: None,
        });
        cursor += style.row_height * 0.72;
        let badge_gap = 6.0 * style.scale;
        let badge_button_w = ((inner_w - badge_gap) / 2.0).max(1.0);
        for (index, enabled) in [true, false].into_iter().enumerate() {
            items.push(PanelItem {
                rect: Rect::new(
                    inner_x + index as f32 * (badge_button_w + badge_gap),
                    cursor,
                    badge_button_w,
                    style.button_height,
                ),
                action: SettingsAction::SetChapterBadge(enabled),
            });
        }
        cursor += style.button_height + style.section_gap;

        // --- Scroll motion ------------------------------------------------
        texts.push(PanelText {
            rect: Rect::new(inner_x, cursor, inner_w, style.row_height * 0.72),
            text: "スクロールモーション".to_owned(),
            role: TextRole::Primary,
            align: TextAlign::Left,
            command: None,
        });
        cursor += style.row_height * 0.72;
        let motion_gap = 6.0 * style.scale;
        let motion_button_w = ((inner_w - motion_gap) / 2.0).max(1.0);
        for (index, enabled) in [true, false].into_iter().enumerate() {
            items.push(PanelItem {
                rect: Rect::new(
                    inner_x + index as f32 * (motion_button_w + motion_gap),
                    cursor,
                    motion_button_w,
                    style.button_height,
                ),
                action: SettingsAction::SetSmoothScroll(enabled),
            });
        }
        cursor += style.button_height + style.section_gap;

        // --- Numeric rows ------------------------------------------------
        add_value_row(
            &mut items,
            &mut texts,
            &mut cursor,
            &style,
            inner_x,
            "スクロール量",
            format!("{:.1} 行", settings.scroll_lines),
            SettingsAction::ScrollDelta(-0.5),
            SettingsAction::ScrollDelta(0.5),
        );
        add_value_row(
            &mut items,
            &mut texts,
            &mut cursor,
            &style,
            inner_x,
            "文字サイズ",
            format!("{:.0} px", settings.font_size),
            SettingsAction::FontSizeDelta(-1.0),
            SettingsAction::FontSizeDelta(1.0),
        );
        add_value_row(
            &mut items,
            &mut texts,
            &mut cursor,
            &style,
            inner_x,
            "文字太さ",
            format!("{}", settings.font_weight),
            SettingsAction::WeightDelta(-100),
            SettingsAction::WeightDelta(100),
        );
        add_value_row(
            &mut items,
            &mut texts,
            &mut cursor,
            &style,
            inner_x,
            "中ボタン速度",
            format!("{:.1}x", settings.autoscroll_speed),
            SettingsAction::AutoscrollDelta(-0.5),
            SettingsAction::AutoscrollDelta(0.5),
        );
        cursor += style.section_gap * 0.5;

        // --- Shortcuts ---------------------------------------------------
        texts.push(PanelText {
            rect: Rect::new(inner_x, cursor, inner_w, style.row_height * 0.72),
            text: "ショートカット".to_owned(),
            role: TextRole::Primary,
            align: TextAlign::Left,
            command: None,
        });
        cursor += style.row_height * 0.72;
        for info in qmdv_core::settings::COMMANDS.iter() {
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
            items.push(PanelItem {
                rect: Rect::new(inner_x, cursor, inner_w, style.shortcut_height),
                action: SettingsAction::BeginCapture(info.id.to_owned()),
            });
            let row_y = cursor + (style.shortcut_height - style.font_size * 1.3) * 0.5;
            texts.push(PanelText {
                rect: Rect::new(
                    inner_x + 6.0 * style.scale,
                    row_y,
                    inner_w * 0.55,
                    style.font_size * 1.3,
                ),
                text: info.label.to_owned(),
                role: TextRole::Primary,
                align: TextAlign::Left,
                // The command name must stay visible while the key is being
                // captured; only the right column shows the capture hint.
                command: None,
            });
            texts.push(PanelText {
                rect: Rect::new(
                    inner_x + inner_w * 0.5,
                    row_y,
                    inner_w * 0.5 - 6.0 * style.scale,
                    style.font_size * 1.3,
                ),
                text: keys,
                role: TextRole::Muted,
                align: TextAlign::Right,
                command: Some(info.id.to_owned()),
            });
            cursor += style.shortcut_height;
        }
        cursor += style.section_gap;

        // --- Footer buttons ---------------------------------------------
        items.push(PanelItem {
            rect: Rect::new(inner_x, cursor, inner_w, style.button_height),
            action: SettingsAction::OpenConfig,
        });
        cursor += style.button_height + style.section_gap * 0.5;
        items.push(PanelItem {
            rect: Rect::new(inner_x, cursor, inner_w, style.button_height),
            action: SettingsAction::ClearCache,
        });
        cursor += style.button_height + style.section_gap * 0.5;
        items.push(PanelItem {
            rect: Rect::new(inner_x, cursor, inner_w, style.button_height),
            action: SettingsAction::Close,
        });
        cursor += style.button_height;

        let content_height = (cursor - content_rect.y) + style.padding * 0.5;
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
            style,
            scroll,
            max_scroll,
            items,
            texts,
        }
    }

    /// Action under a window-space point.
    pub fn hit_test(&self, x: f32, y: f32) -> SettingsAction {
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
}

#[allow(clippy::too_many_arguments)]
fn add_value_row(
    items: &mut Vec<PanelItem>,
    texts: &mut Vec<PanelText>,
    cursor: &mut f32,
    style: &SettingsPanelStyle,
    inner_x: f32,
    label: &str,
    value: String,
    minus: SettingsAction,
    plus: SettingsAction,
) {
    let top = *cursor;
    let button_top = top + (style.row_height - style.button_height) * 0.5;
    texts.push(PanelText {
        rect: Rect::new(inner_x, top, style.label_width, style.row_height),
        text: label.to_owned(),
        role: TextRole::Primary,
        align: TextAlign::Left,
        command: None,
    });
    let minus_x = inner_x + style.label_width;
    items.push(PanelItem {
        rect: Rect::new(minus_x, button_top, style.small_button, style.button_height),
        action: minus,
    });
    texts.push(PanelText {
        rect: Rect::new(
            minus_x + style.small_button,
            top,
            style.value_width,
            style.row_height,
        ),
        text: value,
        role: TextRole::Primary,
        align: TextAlign::Center,
        command: None,
    });
    items.push(PanelItem {
        rect: Rect::new(
            minus_x + style.small_button + style.value_width,
            button_top,
            style.small_button,
            style.button_height,
        ),
        action: plus,
    });
    *cursor += style.row_height + style.section_gap * 0.35;
}

fn contains(rect: Rect, x: f32, y: f32) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

/// Draw panel backgrounds, item labels and text rows.
///
/// `capture` is the command id currently waiting for a key press; `message` is
/// a status line (save failure / duplicate shortcut) drawn in the footer.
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
    let rect = panel.rect;
    let panel_clip = Clip::from_rect(rect, canvas);
    // Opaque card: the document below must not show through.
    fill_rect(
        canvas,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        theme.menu_bg,
        &panel_clip,
    );
    // Title strip + 1px border.
    fill_rect(
        canvas,
        panel.title_rect.x,
        panel.title_rect.y,
        panel.title_rect.width,
        panel.title_rect.height,
        theme.toolbar_bg,
        &panel_clip,
    );
    fill_rect(
        canvas,
        rect.x,
        panel.title_rect.y + panel.title_rect.height - 1.0,
        rect.width,
        1.0,
        theme.menu_border,
        &panel_clip,
    );
    fill_rect(
        canvas,
        rect.x,
        rect.y,
        rect.width,
        1.0,
        theme.menu_border,
        &panel_clip,
    );
    fill_rect(
        canvas,
        rect.x,
        rect.y + rect.height - 1.0,
        rect.width,
        1.0,
        theme.menu_border,
        &panel_clip,
    );
    fill_rect(
        canvas,
        rect.x,
        rect.y,
        1.0,
        rect.height,
        theme.menu_border,
        &panel_clip,
    );
    fill_rect(
        canvas,
        rect.x + rect.width - 1.0,
        rect.y,
        1.0,
        rect.height,
        theme.menu_border,
        &panel_clip,
    );

    // Title.
    let title_height = (style.title_font_size * 1.3).max(1.0);
    draw_text(
        fonts,
        canvas,
        UiText {
            text: "設定",
            x: rect.x + style.padding,
            y: panel.title_rect.y + (panel.title_rect.height - title_height) * 0.5,
            font_size: style.title_font_size,
            color: theme.menu_text,
            clip: panel.rect,
        },
    );
    if capture.is_some() {
        let hint = "キーを押してください…（Esc でキャンセル）";
        let hint_height = (style.font_size * 1.3).max(1.0);
        let hint_width = estimate_text_width(hint, style.font_size);
        draw_text(
            fonts,
            canvas,
            UiText {
                text: hint,
                x: rect.x + rect.width - style.padding - hint_width,
                y: panel.title_rect.y + (panel.title_rect.height - hint_height) * 0.5,
                font_size: style.font_size,
                color: theme.link,
                clip: panel.rect,
            },
        );
    }

    // Item backgrounds (selected theme / buttons / capture row).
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
        let clip = Clip::from_rect(intersect(item_rect, panel.content_rect), canvas);
        let background = match &item.action {
            SettingsAction::SetTheme(mode) => {
                if *mode == settings.theme {
                    Some(theme.toolbar_active_bg)
                } else {
                    Some(theme.toolbar_bg)
                }
            }
            SettingsAction::SetStartupMode(mode) => {
                if *mode == settings.startup_mode {
                    Some(theme.toolbar_active_bg)
                } else {
                    Some(theme.toolbar_bg)
                }
            }
            SettingsAction::SetChapterBadge(enabled) => {
                if *enabled == settings.chapter_badge {
                    Some(theme.toolbar_active_bg)
                } else {
                    Some(theme.toolbar_bg)
                }
            }
            SettingsAction::SetSmoothScroll(enabled) => {
                if *enabled == settings.smooth_scroll {
                    Some(theme.toolbar_active_bg)
                } else {
                    Some(theme.toolbar_bg)
                }
            }
            SettingsAction::ScrollDelta(_)
            | SettingsAction::FontSizeDelta(_)
            | SettingsAction::WeightDelta(_)
            | SettingsAction::AutoscrollDelta(_)
            | SettingsAction::OpenConfig
            | SettingsAction::ClearCache
            | SettingsAction::Close => Some(theme.toolbar_bg),
            SettingsAction::BeginCapture(id) if capture == Some(id.as_str()) => {
                Some(theme.toolbar_active_bg)
            }
            _ => None,
        };
        if let Some(color) = background {
            fill_rect(
                canvas,
                item_rect.x,
                item_rect.y,
                item_rect.width,
                item_rect.height,
                color,
                &clip,
            );
        }
    }

    // Item labels (theme names / +- buttons / footer buttons).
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
        let (text, color) = match &item.action {
            SettingsAction::SetTheme(mode) => (
                theme_mode_label(*mode).to_owned(),
                if *mode == settings.theme {
                    theme.toolbar_active_text
                } else {
                    theme.menu_text
                },
            ),
            SettingsAction::SetStartupMode(mode) => (
                startup_mode_label(*mode).to_owned(),
                if *mode == settings.startup_mode {
                    theme.toolbar_active_text
                } else {
                    theme.menu_text
                },
            ),
            SettingsAction::SetChapterBadge(enabled) => (
                if *enabled { "ON" } else { "OFF" }.to_owned(),
                if *enabled == settings.chapter_badge {
                    theme.toolbar_active_text
                } else {
                    theme.menu_text
                },
            ),
            SettingsAction::SetSmoothScroll(enabled) => (
                if *enabled { "ON" } else { "OFF" }.to_owned(),
                if *enabled == settings.smooth_scroll {
                    theme.toolbar_active_text
                } else {
                    theme.menu_text
                },
            ),
            SettingsAction::ScrollDelta(delta) | SettingsAction::FontSizeDelta(delta) => (
                if *delta < 0.0 { "\u{2212}" } else { "\u{ff0b}" }.to_owned(),
                theme.menu_text,
            ),
            SettingsAction::WeightDelta(delta) => (
                if *delta < 0 { "\u{2212}" } else { "\u{ff0b}" }.to_owned(),
                theme.menu_text,
            ),
            SettingsAction::AutoscrollDelta(delta) => (
                if *delta < 0.0 { "\u{2212}" } else { "\u{ff0b}" }.to_owned(),
                theme.menu_text,
            ),
            SettingsAction::OpenConfig => ("settings.json を開く".to_owned(), theme.menu_text),
            SettingsAction::ClearCache => ("キャッシュと履歴を削除".to_owned(), theme.menu_text),
            SettingsAction::Close => ("閉じる".to_owned(), theme.menu_text),
            _ => continue,
        };
        draw_centered(
            fonts,
            canvas,
            &item_rect,
            &text,
            style.font_size,
            color,
            panel.row_clip(item.rect),
        );
    }

    // Text rows (section labels, values, shortcut rows).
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
        let text = match &row.command {
            Some(id) if capture == Some(id.as_str()) => "キーを押してください…",
            _ => row.text.as_str(),
        };
        let color = match row.role {
            TextRole::Primary => theme.menu_text,
            TextRole::Muted => theme.menu_disabled,
            TextRole::Accent => theme.link,
        };
        draw_aligned(
            fonts,
            canvas,
            row_rect,
            text,
            style.font_size,
            color,
            row.align,
            panel.row_clip(row.rect),
        );
    }

    // Footer status message (save failure / duplicate warning) or capture hint.
    let footer_text = message
        .map(|message| (message, theme.tab_error))
        .or_else(|| capture.map(|_| ("キーを押してください…（Esc でキャンセル）", theme.link)));
    if let Some((text, color)) = footer_text {
        let footer = panel.footer_rect;
        let footer_clip = Clip::from_rect(footer, canvas);
        fill_rect(
            canvas,
            footer.x,
            footer.y,
            footer.width,
            footer.height,
            theme.menu_hover_bg,
            &footer_clip,
        );
        draw_aligned(
            fonts,
            canvas,
            Rect::new(
                footer.x + style.padding * 0.5,
                footer.y,
                footer.width - style.padding,
                footer.height,
            ),
            text,
            style.font_size,
            color,
            TextAlign::Left,
            Rect::new(
                footer.x + style.padding * 0.5,
                footer.y,
                (footer.width - style.padding).max(0.0),
                footer.height,
            ),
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

fn startup_mode_label(mode: StartupMode) -> &'static str {
    match mode {
        StartupMode::Recent => "最近のアクセス",
        StartupMode::Empty => "ディレクトリなし",
    }
}

fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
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
            // Buttons and rows are clipped to the scrollable content area.
            clip,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn chapter_badge_toggle_is_present_for_both_states() {
        let panel = panel(0.0);
        let on = item_action(&panel, &SettingsAction::SetChapterBadge(true));
        let off = item_action(&panel, &SettingsAction::SetChapterBadge(false));
        assert!(on.width > 0.0 && off.width > 0.0);
        assert!((on.y - off.y).abs() < 0.01, "buttons share a row");
        assert!(on.x < off.x, "ON is the left button");
    }

    #[test]
    fn smooth_scroll_toggle_is_present_for_both_states() {
        let panel = panel(0.0);
        let on = item_action(&panel, &SettingsAction::SetSmoothScroll(true));
        let off = item_action(&panel, &SettingsAction::SetSmoothScroll(false));
        assert!(on.width > 0.0 && off.width > 0.0);
        assert!((on.y - off.y).abs() < 0.01, "buttons share a row");
        assert!(on.x < off.x, "ON is the left button");
        // The label sits on the row above the buttons.
        let label = panel
            .texts
            .iter()
            .find(|row| row.text == "スクロールモーション")
            .expect("scroll motion label");
        assert!(label.rect.y < on.y);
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
        assert!(panel.max_scroll > 0.0, "19 shortcuts need scrolling");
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
    fn footer_has_a_clear_cache_button() {
        // The footer sits below the fold on an 800px panel; scroll to it.
        let scroll = panel(0.0).max_scroll;
        let panel = panel(scroll);
        for action in [
            SettingsAction::OpenConfig,
            SettingsAction::ClearCache,
            SettingsAction::Close,
        ] {
            let rect = item_action(&panel, &action);
            let x = rect.x + rect.width * 0.5;
            let y = rect.y + rect.height * 0.5 - panel.scroll;
            assert_eq!(panel.hit_test(x, y), action);
        }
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
            let rect = item_action(&panel, &SettingsAction::SetTheme(mode));
            let x = rect.x + rect.width * 0.5;
            let y = rect.y + rect.height * 0.5 - panel.scroll;
            assert_eq!(panel.hit_test(x, y), SettingsAction::SetTheme(mode));
        }
    }

    #[test]
    fn startup_mode_buttons_report_their_mode() {
        let panel = panel(0.0);
        for mode in [StartupMode::Recent, StartupMode::Empty] {
            let rect = item_action(&panel, &SettingsAction::SetStartupMode(mode));
            let x = rect.x + rect.width * 0.5;
            let y = rect.y + rect.height * 0.5 - panel.scroll;
            assert_eq!(panel.hit_test(x, y), SettingsAction::SetStartupMode(mode));
        }
        // The two buttons sit side by side without overlapping.
        let recent = item_action(&panel, &SettingsAction::SetStartupMode(StartupMode::Recent));
        let empty = item_action(&panel, &SettingsAction::SetStartupMode(StartupMode::Empty));
        assert!(empty.x >= recent.x + recent.width);
    }

    #[test]
    fn numeric_and_footer_buttons_are_hit_testable() {
        let panel = panel(0.0);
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
            let rect = item_action(&panel, &action);
            let x = rect.x + rect.width * 0.5;
            let y = rect.y + rect.height * 0.5 - panel.scroll;
            assert_eq!(panel.hit_test(x, y), action);
        }
        // Footer buttons require scrolling to the bottom.
        let scrolled = panel.max_scroll;
        let panel = SettingsPanel::compute(
            1000.0,
            800.0,
            &Theme::light(),
            &Settings::default(),
            scrolled,
        );
        for action in [SettingsAction::OpenConfig, SettingsAction::Close] {
            let rect = item_action(&panel, &action);
            let x = rect.x + rect.width * 0.5;
            let y = rect.y + rect.height * 0.5 - panel.scroll;
            assert_eq!(panel.hit_test(x, y), action);
        }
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
        assert!(panel.rect.width <= 420.0 * 2.0 + 0.01);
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
        assert!(
            theme_buttons[3].rect.x + theme_buttons[3].rect.width
                <= left + panel.rect.width - panel.style.padding + 0.01
        );
    }

    #[test]
    fn capture_hint_replaces_only_the_key_column() {
        let panel =
            SettingsPanel::compute(1000.0, 800.0, &Theme::light(), &Settings::default(), 0.0);
        let label = panel
            .texts
            .iter()
            .find(|row| row.text == "設定")
            .expect("settings shortcut row");
        assert_eq!(
            label.command, None,
            "the command name is not a capture slot"
        );
        let keys = panel
            .texts
            .iter()
            .find(|row| row.command.as_deref() == Some("settings"))
            .expect("key column");
        assert_eq!(keys.text, "Ctrl+,");
        // While capturing, only the right column would show the hint.
        assert!(
            panel
                .texts
                .iter()
                .filter(|row| row.command.as_deref() == Some("settings"))
                .count()
                == 1
        );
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
}
