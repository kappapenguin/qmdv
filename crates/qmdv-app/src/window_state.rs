//! Per-window state, layout, scrolling, rendering, selection, and tab UI.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use qmdv_core::chunks::ChunkedMarkdown;
use qmdv_core::doc::{Block, BlockKind, Document};
use qmdv_core::recent::RecentEntry;
use qmdv_core::search::{TextIndex, text_index};
use qmdv_core::settings::{
    AUTOSCROLL_SPEED_MAX, AUTOSCROLL_SPEED_MIN, BaseTheme, PageWidthMode, Settings, ThemeMode,
    parse_hex_color, sanitize_tab_width,
};
use qmdv_core::tabs::{TabId, TabKind, TabSet};
use qmdv_core::tree::{TreeState, path_starts_with};
use qmdv_highlight::HighlightJob;
use qmdv_render::canvas::CanvasMut;
use qmdv_render::context_menu::{ContextMenu, ContextMenuStyle, draw_context_menu};
use qmdv_render::icons::{Icon, draw_icon};
use qmdv_render::image_view::{draw_image_view, draw_image_view_at};
use qmdv_render::overlay::{AUTOSCROLL_INDICATOR_RADIUS, draw_autoscroll_indicator_in};
use qmdv_render::recent_view::{RecentHit, RecentView, RecentViewStyle, draw_recent_view};
use qmdv_render::scrollbar::{
    HSCROLLBAR_HEIGHT, HScrollbarGeometry, SCROLLBAR_HOVER_MARGIN, SCROLLBAR_WIDTH,
    ScrollbarGeometry, ScrollbarHit, draw_hscrollbar, draw_scrollbar,
};
use qmdv_render::searchbar::{SearchBarAction, SearchBarLayout, SearchBarStyle, draw_search_bar};
use qmdv_render::settings_panel::{SettingsPanel, draw_settings_panel};
use qmdv_render::sidebar::{
    OutlineRow, SIDEBAR_TOGGLE_WIDTH, SidebarMode, SidebarStyle, draw_outline, draw_sidebar,
    outline_row_at, sidebar_content_rect, sidebar_tab_hit,
};
use qmdv_render::tabs::{TabBarItem, TabBarLayout, TabBarStyle, TabHit, draw_tab_bar_at};
use qmdv_render::toolbar::{ToolbarAction, ToolbarLayout, ToolbarStyle, draw_toolbar};
use qmdv_render::tooltip::{TooltipStyle, compute as compute_tooltip, draw_tooltip};
use qmdv_render::{
    ChapterBadgeStyle, CodeFrame, Fonts, Frame, Highlights, ImageKey, ImageRequest, ImageSource,
    ImageView, LayoutKey, MediaContext, Rect, Renderer, Selection, SharedImages, Theme,
    draw_body_hint, draw_chapter_badge, estimate_block_height_with_options,
    estimate_document_height_with_options, fill_area, page_layout,
};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{MouseButton, MouseScrollDelta};
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, Window};

use crate::search_ui::SearchUi;
use crate::task_toggle::{offset_task_checkboxes, task_checkbox_tooltip};

pub(crate) const INITIAL_WIDTH: f64 = 1000.0;
pub(crate) const INITIAL_HEIGHT: f64 = 800.0;
/// Drawer metrics in logical pixels. The window itself works in physical
/// pixels, so these are multiplied by the window scale before use.
pub(crate) const SIDEBAR_DEFAULT_WIDTH: f32 = 220.0;
pub(crate) const SIDEBAR_MIN_WIDTH: f32 = 150.0;
pub(crate) const SIDEBAR_MAX_RATIO: f32 = 0.6;
/// Minimum logical width kept for the document body. Even in a very narrow
/// window the drawer may never squeeze the body below this (or the window
/// width), so `content_rect` can never become negative.
pub(crate) const BODY_MIN_WIDTH: f32 = 160.0;
pub(crate) const SPLITTER_WIDTH: f32 = 4.0;
/// Logical size of the document body margin / block gap before DPI scaling.
pub(crate) const BODY_MARGIN: f32 = 24.0;
pub(crate) const BODY_BLOCK_GAP: f32 = 8.0;
/// Small offset used when scrolling to a heading / search match (logical px).
pub(crate) const SCROLL_MARGIN: f32 = 8.0;
pub(crate) const ZOOM_MIN: f32 = 0.5;
pub(crate) const ZOOM_MAX: f32 = 3.0;
pub(crate) const ZOOM_STEP: f32 = 0.1;

/// Keep the overlay scrollbar visible this long after a wheel/key scroll.
pub(crate) const SCROLLBAR_LINGER_MS: u64 = 700;
/// Middle-click autoscroll: pointer travel ignored around the anchor (px).
pub(crate) const AUTOSCROLL_DEAD_ZONE: f32 = 8.0;
/// Autoscroll speed per pixel of distance from the anchor (px/s per px).
pub(crate) const AUTOSCROLL_GAIN: f32 = 6.0;
/// Maximum autoscroll speed (px/s).
pub(crate) const AUTOSCROLL_MAX_SPEED: f32 = 1500.0;
/// Autoscroll timer period (~60 fps, browser style).
pub(crate) const AUTOSCROLL_TICK: Duration = Duration::from_millis(16);
/// Shortest / longest eased scroll motion. Small wheel notches stay snappy;
/// long jumps stretch out so the text does not blur.
pub(crate) const SCROLL_MOTION_MIN_DURATION: Duration = Duration::from_millis(90);
pub(crate) const SCROLL_MOTION_MAX_DURATION: Duration = Duration::from_millis(280);
/// Apparent scroll speed cap (px per ms) used to size the motion duration.
pub(crate) const SCROLL_MOTION_PX_PER_MS: f32 = 7.0;
/// Redraw cadence while a scroll motion is running (~60 fps).
pub(crate) const SCROLL_MOTION_TICK: Duration = Duration::from_millis(16);

/// Hover time before a tooltip appears.
pub(crate) const TOOLTIP_DELAY: Duration = Duration::from_millis(350);
/// How long the "copied" toast stays visible.
pub(crate) const CODE_NOTICE_MS: u64 = 1500;
/// Below this vertical wheel/trackpad amount nothing scrolls. Horizontal-only
/// gestures must not cancel a running vertical motion or mark a scroll.
pub(crate) const WHEEL_DELTA_EPSILON: f32 = 1e-4;
/// Window title / body hint while the recent-access view is the whole window.
pub(crate) const RECENT_VIEW_TITLE: &str = "最近のアクセス";
pub(crate) const EMPTY_BODY_HINT: &str = "左のツリーからファイルを選択してください";

/// An in-progress overlay-scrollbar drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollbarDrag {
    /// Distance from the top of the thumb to the grab point.
    pub(crate) grab_offset: f32,
}

/// What owns a horizontal scroll offset: the active code tab or a Markdown
/// block region keyed by its stable block id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HScrollTarget {
    Code,
    Region(usize),
    /// Document-level horizontal scroll (FixedScroll page width).
    Doc,
}

/// An in-progress horizontal scrollbar drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HScrollDrag {
    pub(crate) target: HScrollTarget,
    /// Distance from the thumb's left edge to the grab point.
    pub(crate) grab_offset: f32,
}

/// Horizontal-scroll surface targeted by Shift+wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShiftWheelTarget {
    Code,
    Region(usize),
    Image,
    /// Document-level horizontal scroll (FixedScroll page width).
    Doc,
}

/// Result of routing one Shift+wheel gesture.
///
/// `consumed` is true whenever the gesture targeted a horizontal-scroll
/// surface even if the offset was already clamped at an edge (`moved` false),
/// so Shift+wheel never falls back to vertical scrolling there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShiftWheelOutcome {
    pub(crate) consumed: bool,
    pub(crate) moved: bool,
}

impl ShiftWheelOutcome {
    pub(crate) fn ignored() -> Self {
        Self {
            consumed: false,
            moved: false,
        }
    }

    pub(crate) fn consumed(moved: bool) -> Self {
        Self {
            consumed: true,
            moved,
        }
    }
}

#[cfg(test)]
pub(crate) fn shift_wheel_target_for(
    kind: TabKind,
    wrap: bool,
    image_zoomed: bool,
    hovered_region: Option<usize>,
) -> Option<ShiftWheelTarget> {
    shift_wheel_target_with_doc(kind, wrap, image_zoomed, hovered_region, false)
}

pub(crate) fn shift_wheel_target_with_doc(
    kind: TabKind,
    wrap: bool,
    image_zoomed: bool,
    hovered_region: Option<usize>,
    doc_scrollable: bool,
) -> Option<ShiftWheelTarget> {
    match kind {
        TabKind::Image => image_zoomed.then_some(ShiftWheelTarget::Image),
        TabKind::Code => (!wrap).then_some(ShiftWheelTarget::Code),
        _ => hovered_region
            .map(ShiftWheelTarget::Region)
            .or_else(|| doc_scrollable.then_some(ShiftWheelTarget::Doc)),
    }
}

pub(crate) fn renderer_for_settings(
    wrap_lines: bool,
    page_width: PageWidthMode,
    hard_breaks: bool,
    load_remote_images: bool,
    tab_width: usize,
) -> Renderer {
    let mut renderer = Renderer::new();
    renderer.set_wrap_lines(wrap_lines);
    renderer.set_page_width(page_width);
    renderer.set_hard_breaks(hard_breaks);
    renderer.set_load_remote_images(load_remote_images);
    renderer.set_tab_width(sanitize_tab_width(tab_width));
    renderer
}

/// Horizontal scrollbars visible for one tab's current renderer state.
pub(crate) fn horizontal_scrollbars_for(
    kind: TabKind,
    renderer: &Renderer,
    rect: Rect,
    bar_h: f32,
) -> Vec<(HScrollTarget, HScrollbarGeometry)> {
    match kind {
        TabKind::Code => {
            let max = renderer.code_max_h_scroll();
            if max <= 0.0 || bar_h <= 0.0 || rect.width <= 0.0 {
                return Vec::new();
            }
            let track = Rect::new(rect.x, rect.y + rect.height - bar_h, rect.width, bar_h);
            HScrollbarGeometry::compute_with_height(
                rect.width + max,
                rect.width,
                renderer.code_h_scroll(),
                track,
                bar_h,
            )
            .map(|geometry| vec![(HScrollTarget::Code, geometry)])
            .unwrap_or_default()
        }
        TabKind::Image => Vec::new(),
        _ => {
            // FixedScroll can put its own document bar along the viewport's
            // bottom edge. Reserve that strip so Markdown region bars clamp
            // above it instead of overlapping the top-most bar.
            let doc_geometry = renderer.doc_hscrollbar_geometry(rect, bar_h);
            let region_viewport = if doc_geometry.is_some() {
                Rect::new(rect.x, rect.y, rect.width, (rect.height - bar_h).max(0.0))
            } else {
                rect
            };
            let mut bars: Vec<(HScrollTarget, HScrollbarGeometry)> = renderer
                .markdown_h_scrollbars(region_viewport, bar_h)
                .into_iter()
                .map(|(region, geometry)| (HScrollTarget::Region(region), geometry))
                .collect();
            if let Some(geometry) = doc_geometry {
                bars.push((HScrollTarget::Doc, geometry));
            }
            bars
        }
    }
}

/// Hit test horizontal scrollbars in reverse draw order (top-most bar first).
pub(crate) fn hscrollbar_hit_in(
    bars: &[(HScrollTarget, HScrollbarGeometry)],
    x: f32,
    y: f32,
) -> Option<(HScrollTarget, HScrollbarGeometry, ScrollbarHit)> {
    bars.iter()
        .rev()
        .find_map(|(target, geometry)| geometry.hit_test(x, y).map(|hit| (*target, *geometry, hit)))
}

/// A browser-style middle-click autoscroll session.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Autoscroll {
    /// Window physical-pixel position of the middle-button press.
    pub(crate) anchor: (f32, f32),
    /// Time of the last scroll integration step.
    pub(crate) last_tick: Instant,
    /// Time the middle button was pressed (long-press detection).
    pub(crate) started_at: Instant,
    /// The middle button that started this session is still held.
    pub(crate) middle_held: bool,
    /// The pointer moved outside the dead zone since the press.
    pub(crate) moved: bool,
}

/// An in-flight smooth scroll animation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollMotion {
    /// Scroll offset when the motion started.
    pub(crate) from: f32,
    /// Target offset (already clamped to the scroll range).
    pub(crate) to: f32,
    /// Time the motion started.
    pub(crate) started: Instant,
    /// How long this motion should take (distance dependent).
    pub(crate) duration: Duration,
    /// Last time the position was advanced (16ms frame throttle).
    pub(crate) last_tick: Instant,
}

/// Whether releasing the middle button should end the autoscroll session.
///
/// A long press (or any press that moved the pointer) stops on release; a short
/// click without movement keeps the session alive as a toggle.
pub(crate) fn autoscroll_release_stops(held: Duration, moved: bool) -> bool {
    held >= Duration::from_millis(250) || moved
}

/// Cursor icon for the document area: the resize handle wins over a clickable
/// target, everything else follows the interactive hit.
pub(crate) fn cursor_for_hover(over_splitter: bool, interactive: bool) -> CursorIcon {
    if over_splitter {
        CursorIcon::EwResize
    } else if interactive {
        CursorIcon::Pointer
    } else {
        CursorIcon::Default
    }
}

/// Autoscroll speed for a vertical pointer offset from the anchor (px/s).
///
/// Positive `dy` (pointer below the anchor) scrolls down. Travel inside the
/// dead zone stops the scroll, and non-finite input is treated as no motion.
/// The dead zone and the speed cap are in physical pixels, so both follow the
/// window DPI (a 200% window needs twice the pixel travel for the same feel).
pub(crate) fn autoscroll_velocity(dy: f32, scale: f32, speed: f32) -> f32 {
    let scale = sanitized_scale(scale);
    if !dy.is_finite() || dy.abs() <= AUTOSCROLL_DEAD_ZONE * scale {
        return 0.0;
    }
    let speed = if speed.is_finite() {
        speed.clamp(AUTOSCROLL_SPEED_MIN, AUTOSCROLL_SPEED_MAX)
    } else {
        1.0
    };
    let gain = AUTOSCROLL_GAIN * speed;
    let max = AUTOSCROLL_MAX_SPEED * speed * scale;
    (dy * gain).clamp(-max, max)
}

/// One integration step of an autoscroll session.
///
/// Returns the new scroll offset and whether it actually moved. At the top or
/// bottom edge the requested velocity no longer changes the offset, and the
/// caller must not schedule a redraw for an idle timer.
pub(crate) fn autoscroll_step(
    scroll_y: f32,
    max_scroll: f32,
    velocity: f32,
    dt: f32,
) -> (f32, bool) {
    if !scroll_y.is_finite() || !max_scroll.is_finite() || !velocity.is_finite() || !dt.is_finite()
    {
        return (scroll_y, false);
    }
    let next = (scroll_y + velocity * dt).clamp(0.0, max_scroll.max(0.0));
    let moved = (next - scroll_y).abs() > 0.0001;
    (next, moved)
}

/// Physical-pixel scale with a safe fallback for non-finite / zero values.
pub(crate) fn sanitized_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.max(0.1)
    } else {
        1.0
    }
}

/// Scroll motion duration for a given travel distance.
///
/// A single wheel notch finishes in the minimum 90ms; a long jump is capped at
/// 280ms so it cannot look like a blur but still feels immediate.
pub(crate) fn scroll_motion_duration(distance: f32) -> Duration {
    let min = SCROLL_MOTION_MIN_DURATION.as_millis() as f32;
    let max = SCROLL_MOTION_MAX_DURATION.as_millis() as f32;
    if !distance.is_finite() {
        return SCROLL_MOTION_MIN_DURATION;
    }
    let ms = (distance.abs() / SCROLL_MOTION_PX_PER_MS).clamp(min, max);
    Duration::from_millis(ms.round() as u64)
}

/// Scroll motion duration for a *physical* travel distance.
///
/// A high-DPI window moves twice the physical pixels for the same logical
/// distance; dividing by the scale keeps the animation timing identical.
pub(crate) fn scroll_motion_duration_for(physical_distance: f32, scale: f32) -> Duration {
    let scale = sanitized_scale(scale);
    scroll_motion_duration(physical_distance / scale)
}

/// Raw vertical component of a wheel / trackpad event (positive = content up).
pub(crate) fn wheel_vertical_amount(delta: MouseScrollDelta) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => y,
        MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
    }
}

/// Raw horizontal component of a wheel / trackpad event (positive = right).
pub(crate) fn wheel_horizontal_amount(delta: MouseScrollDelta) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(x, _) => x,
        MouseScrollDelta::PixelDelta(pos) => pos.x as f32,
    }
}

/// Horizontal wheel delta in physical pixels (positive scrolls content right).
///
/// `winit` reports both horizontal axes inverted relative to the natural
/// direction: Windows turns `WM_MOUSEHWHEEL` right into `LineDelta(-1.0, 0.0)`,
/// and vertical notches use `-y` for scrolling down. Negating both components
/// keeps horizontal wheel / trackpad gestures and the `Shift + vertical wheel`
/// fallback consistent (positive = content moves right).
pub(crate) fn wheel_horizontal_delta(
    delta: MouseScrollDelta,
    line_height: f32,
    scroll_lines: f32,
) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(x, _) => -x * line_height * scroll_lines,
        MouseScrollDelta::PixelDelta(pos) => -pos.x as f32,
    }
}

/// Left inset reserved for the sidebar toggle in the main tab bar.
///
/// The button lives in the tab bar in both drawer states, so only its
/// availability matters; `sidebar_open` is taken so callers document that the
/// open/closed state must not change the position.
pub(crate) fn tab_toggle_inset(sidebar_available: bool, sidebar_open: bool, scale: f32) -> f32 {
    let _ = sidebar_open;
    if sidebar_available {
        SIDEBAR_TOGGLE_WIDTH * sanitized_scale(scale)
    } else {
        0.0
    }
}

/// Tab-bar toggle rectangle for a given inset (None when the sidebar is
/// unavailable and nothing is reserved).
pub(crate) fn tab_toggle_rect_for(
    inset: f32,
    tab_bar_top: f32,
    tab_bar_height: f32,
) -> Option<Rect> {
    (inset > 0.0 && inset.is_finite())
        .then(|| Rect::new(0.0, tab_bar_top, inset, tab_bar_height.max(0.0)))
}

/// Icon for the tab-bar sidebar button: close while open, open while closed.
pub(crate) fn tab_toggle_icon(sidebar_open: bool) -> Icon {
    if sidebar_open {
        Icon::PanelLeftClose
    } else {
        Icon::PanelLeftOpen
    }
}

/// Whether a click at `(x, y)` lands on the tab-bar sidebar button.
pub(crate) fn tab_toggle_click_hits(rect: Option<Rect>, x: f32, y: f32) -> bool {
    rect.is_some_and(|rect| rect_contains(rect, x, y))
}

/// State after activating the sidebar toggle.
pub(crate) fn toggled_sidebar_state(sidebar_open: bool) -> bool {
    !sidebar_open
}

/// New `wrap_lines` value after Alt+Z: toggle the active code tab's state when
/// one is active, otherwise flip the persisted setting.
pub(crate) fn toggled_wrap_setting(active_code_wrap: Option<bool>, setting: bool) -> bool {
    match active_code_wrap {
        Some(wrap) => !wrap,
        None => !setting,
    }
}

/// Map a recent-view hit back to the entry to open.
///
/// Entry rows use their original index into `entries`; a directory group
/// header opens the group directory itself.
pub(crate) fn recent_hit_entry(
    hit: Option<RecentHit>,
    entries: &[RecentEntry],
) -> Option<RecentEntry> {
    match hit? {
        RecentHit::Entry { index } => entries.get(index).cloned(),
        RecentHit::Group { directory, .. } => Some(RecentEntry {
            path: directory,
            is_dir: true,
        }),
    }
}

/// Whether the active heading has actually scrolled above the viewport.
///
/// The floating chapter pill used to appear after a fixed 24px scroll, which
/// still showed the heading right below it. Using the heading's document top
/// and height keeps the pill hidden until that heading is gone.
pub(crate) fn chapter_above_viewport(top: Option<f32>, height: f32, scroll_y: f32) -> bool {
    match top {
        Some(top) if top.is_finite() && height.is_finite() && scroll_y.is_finite() => {
            top + height.max(0.0) <= scroll_y + 0.5
        }
        _ => false,
    }
}

/// Whether a background result belongs to the current cache generation.
pub(crate) fn generation_is_current(current: u64, job: u64) -> bool {
    current == job
}

/// Scroll offset `elapsed` into an ease-out cubic motion from `from` to `to`.
///
/// The curve is `1 - (1 - t)^3` with `t` clamped to `0..=1`, which starts
/// quickly and settles softly. Endpoints are exact, so a finished motion snaps
/// to `to` without a residual fraction.
pub(crate) fn eased_scroll(from: f32, to: f32, elapsed: Duration, duration: Duration) -> f32 {
    if !from.is_finite() || !to.is_finite() {
        return to;
    }
    let total = duration.as_secs_f32();
    if !total.is_finite() || total <= 0.0 {
        return to;
    }
    let t = (elapsed.as_secs_f32() / total).clamp(0.0, 1.0);
    if t >= 1.0 {
        return to;
    }
    let inv = 1.0 - t;
    let eased = 1.0 - inv * inv * inv;
    from + (to - from) * eased
}

/// Rescale every tab's scroll offset by `ratio` (DPI changes).
///
/// Inactive tabs must keep their relative position too; scaling only the active
/// tab leaves background tabs at a stale physical offset.
pub(crate) fn rescale_tab_scrolls(tabs: &mut TabSet, ratio: f32) {
    if !ratio.is_finite() || ratio <= 0.0 {
        return;
    }
    for tab in tabs.tabs_mut() {
        if tab.scroll_y.is_finite() {
            tab.scroll_y *= ratio;
        } else {
            tab.scroll_y = 0.0;
        }
    }
}

/// Whether pressing `button` ends an active autoscroll session.
pub(crate) fn autoscroll_stops_on_button(button: MouseButton) -> bool {
    matches!(
        button,
        MouseButton::Left | MouseButton::Right | MouseButton::Middle
    )
}

/// Whether `(x, y)` lies inside `rect` (left/top inclusive, right/bottom
/// exclusive). Non-finite values never hit.
pub(crate) fn rect_contains(rect: Rect, x: f32, y: f32) -> bool {
    x.is_finite()
        && y.is_finite()
        && x >= rect.x
        && x < rect.x + rect.width
        && y >= rect.y
        && y < rect.y + rect.height
}

/// Convert a vertical wheel delta into a sidebar scroll amount.
///
/// `dy` uses the document scroll convention (positive = scroll down / wheel
/// down). One wheel notch scrolls three tree rows in the same direction.
pub(crate) fn sidebar_scroll_delta(dy: f32, row_height: f32) -> f32 {
    if dy == 0.0 {
        0.0
    } else {
        dy.signum() * row_height * 3.0
    }
}

/// Effective light/dark choice for a theme mode.
pub(crate) fn resolve_theme_dark(
    mode: ThemeMode,
    custom: &qmdv_core::settings::CustomTheme,
    os_dark: bool,
) -> bool {
    match mode {
        ThemeMode::System => os_dark,
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::Custom => custom.base == BaseTheme::Dark,
    }
}

/// Build the render theme for the current settings, zoom and window scale.
///
/// Everything the renderer draws is in physical pixels, so the body font size
/// is `font_size × zoom × window_scale`.
pub(crate) fn build_theme(settings: &Settings, os_dark: bool, zoom: f32, scale: f32) -> Theme {
    let dark = resolve_theme_dark(settings.theme, &settings.custom_theme, os_dark);
    let mut theme = Theme::for_dark(dark);
    if settings.theme == ThemeMode::Custom {
        apply_custom_colors(&mut theme, &settings.custom_theme);
    }
    apply_physical_metrics(
        &mut theme,
        settings.font_size,
        settings.font_weight,
        zoom,
        scale,
    );
    theme
}

/// Translate the logical typography metrics into the physical pixel space.
///
/// The body font size follows both the zoom and the window DPI. The page
/// margins only follow the DPI: zooming a page should not change its margins.
pub(crate) fn apply_physical_metrics(
    theme: &mut Theme,
    font_size: f32,
    font_weight: u16,
    zoom: f32,
    scale: f32,
) {
    let scale = if scale.is_finite() {
        scale.max(0.1)
    } else {
        1.0
    };
    theme.font_weight = font_weight;
    theme.base_font_size = font_size * zoom * scale;
    theme.margin = BODY_MARGIN * scale;
    theme.block_gap = BODY_BLOCK_GAP * scale;
}

/// Resolve the window scale with an optional `QMDV_FORCE_SCALE` debug override.
///
/// `QMDV_FORCE_SCALE` (1.0..=4.0) lets the app lay out and shape text for a
/// simulated DPI without changing the real window DPI, which is how high-DPI
/// sharpness is verified on a 100% display. Invalid values keep the real scale.
pub(crate) fn scale_with_override(window_scale: f32, forced: Option<f32>) -> f32 {
    let real = if window_scale.is_finite() {
        window_scale.max(0.1)
    } else {
        1.0
    };
    forced
        .filter(|scale| scale.is_finite() && (1.0..=4.0).contains(scale))
        .unwrap_or(real)
}

/// `QMDV_FORCE_SCALE` parsed once per process for the debug override.
///
/// Reading the environment on every frame (and every new window) is
/// unnecessary work and can be slow on some platforms; the value cannot change
/// meaningfully while the app runs.
pub(crate) fn forced_scale_override() -> Option<f32> {
    static FORCED: OnceLock<Option<f32>> = OnceLock::new();
    *FORCED.get_or_init(|| {
        std::env::var("QMDV_FORCE_SCALE")
            .ok()
            .and_then(|value| value.trim().parse::<f32>().ok())
    })
}

pub(crate) fn effective_scale(window_scale: f32) -> f32 {
    scale_with_override(window_scale, forced_scale_override())
}

/// Ratio applied to physical scroll offsets / drawer width on a DPI change.
pub(crate) fn dpi_ratio(new_scale: f32, old_scale: f32) -> f32 {
    if new_scale.is_finite() && old_scale.is_finite() && old_scale > 0.0 {
        new_scale / old_scale
    } else {
        1.0
    }
}

/// Window size in device (physical) pixels. The viewer lays out, draws and hit
/// tests in this single coordinate space.
pub(crate) fn ui_size(physical_w: u32, physical_h: u32) -> (f32, f32) {
    (physical_w as f32, physical_h as f32)
}

/// Physical drawer width limits for a physical window width and scale.
///
/// The drawer can never consume the whole window: even in an extremely narrow
/// window it leaves [`BODY_MIN_WIDTH`] (or whatever width exists) for the body,
/// so `content_rect` never gets a negative width.
pub(crate) fn sidebar_limits_for(width: f32, scale: f32) -> (f32, f32) {
    let scale = sanitized_scale(scale);
    let width = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let available = (width - BODY_MIN_WIDTH * scale).max(0.0);
    let preferred_min = SIDEBAR_MIN_WIDTH * scale;
    let min = preferred_min.min(available);
    let max = (width * SIDEBAR_MAX_RATIO).clamp(min, available.max(min));
    (min, max)
}

/// Convert a wheel event into a document scroll delta in physical pixels.
///
/// `LineDelta` is in notches, so it is multiplied by the current physical line
/// height. `PixelDelta` is already in physical pixels on every platform.
pub(crate) fn wheel_scroll_delta(
    delta: MouseScrollDelta,
    line_height: f32,
    scroll_lines: f32,
) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => -y * line_height * scroll_lines,
        MouseScrollDelta::PixelDelta(pos) => -pos.y as f32,
    }
}

/// Overlay the custom-theme color map onto a base palette. Unknown keys and
/// unparsable values are ignored.
pub(crate) fn apply_custom_colors(theme: &mut Theme, custom: &qmdv_core::settings::CustomTheme) {
    fn color(custom: &qmdv_core::settings::CustomTheme, key: &str) -> Option<qmdv_render::Color> {
        custom
            .colors
            .get(key)
            .and_then(|value| parse_hex_color(value))
            .map(|(r, g, b, a)| qmdv_render::Color::rgba(r, g, b, a))
    }
    macro_rules! apply {
        ($($key:literal => $field:ident),* $(,)?) => {
            $(
                if let Some(value) = color(custom, $key) {
                    theme.$field = value;
                }
            )*
        };
    }
    apply!(
        "background" => background,
        "text" => text,
        "heading" => heading,
        "link" => link,
        "code_text" => code_text,
        "code_bg" => code_bg,
        "inline_code_bg" => inline_code_bg,
        "inline_code_fg" => inline_code_fg,
        "code_line_number" => code_line_number,
        "quote_text" => quote_text,
        "quote_bar" => quote_bar,
        "rule" => rule,
        "marker" => marker,
        "table_header_bg" => table_header_bg,
        "table_border" => table_border,
        "task_checked" => task_checked,
        "task_unchecked" => task_unchecked,
        "kbd_bg" => kbd_bg,
        "kbd_border" => kbd_border,
        "kbd_text" => kbd_text,
        "image_bg" => image_bg,
        "image_border" => image_border,
        "image_text" => image_text,
        "details_marker" => details_marker,
        "tab_bar_bg" => tab_bar_bg,
        "tab_active_bg" => tab_active_bg,
        "tab_inactive_bg" => tab_inactive_bg,
        "tab_text" => tab_text,
        "tab_active_text" => tab_active_text,
        "tab_border" => tab_border,
        "tab_close" => tab_close,
        "tab_updated" => tab_updated,
        "tab_error" => tab_error,
        "toolbar_bg" => toolbar_bg,
        "toolbar_border" => toolbar_border,
        "toolbar_text" => toolbar_text,
        "toolbar_icon" => toolbar_text,
        "toolbar_active_text" => toolbar_active_text,
        "toolbar_disabled" => toolbar_disabled,
        "toolbar_hover_bg" => toolbar_hover_bg,
        "toolbar_active_bg" => toolbar_active_bg,
        "sidebar_tab_bg" => sidebar_tab_bg,
        "sidebar_tab_active_bg" => sidebar_tab_active_bg,
        "sidebar_tab_text" => sidebar_tab_text,
        "sidebar_tab_active_text" => sidebar_tab_active_text,
        "scrollbar_track" => scrollbar_track,
        "scrollbar_thumb" => scrollbar_thumb,
        "scrollbar_thumb_hover" => scrollbar_thumb_hover,
        "menu_bg" => menu_bg,
        "menu_border" => menu_border,
        "menu_text" => menu_text,
        "menu_disabled" => menu_disabled,
        "menu_hover_bg" => menu_hover_bg,
        "sidebar_bg" => sidebar_bg,
        "sidebar_text" => sidebar_text,
        "sidebar_dir" => sidebar_dir,
        "sidebar_selected_bg" => sidebar_selected_bg,
        "sidebar_border" => sidebar_border,
        "splitter" => splitter,
        "search_bar_bg" => search_bar_bg,
        "search_bar_text" => search_bar_text,
        "search_bar_border" => search_bar_border,
        "selection_bg" => selection_bg,
        "search_highlight" => search_highlight,
        "search_highlight_current" => search_highlight_current,
    );
}

/// Whether the right-click "コピー" item should be enabled for a normal
/// text selection.
///
/// A selection whose anchor and focus coincide, or whose extracted text is
/// empty (e.g. a drag over whitespace), copies nothing and must be disabled.
pub(crate) fn copy_is_available(
    selection: Option<Selection>,
    extracted_text: Option<&str>,
) -> bool {
    selection.is_some_and(|selection| !selection.is_empty())
        && extracted_text.is_some_and(|text| !text.is_empty())
}

/// Scroll offset that keeps the document fraction at the viewport center
/// after the total height and viewport height changed (zoom).
pub(crate) fn zoom_anchor(
    scroll: f32,
    viewport_before: f32,
    total_before: f32,
    viewport_after: f32,
    total_after: f32,
) -> f32 {
    let fraction = if total_before > 0.0 {
        (scroll + viewport_before * 0.5) / total_before
    } else {
        0.0
    };
    (fraction * total_after - viewport_after * 0.5).max(0.0)
}

/// How many parsed sections the chunk view keeps between composite rebuilds.
pub(crate) const CHUNK_CACHE_SECTIONS: usize = 8;

/// The visible slice of a chunked Markdown document as one temporary AST.
///
/// Block ids are renumbered densely for the slice; the renderer's height cache
/// is cleared whenever the range changes so ids never alias an older slice.
#[derive(Debug)]
pub(crate) struct ChunkComposite {
    /// First section index included.
    pub(crate) first: usize,
    /// One past the last section index included.
    pub(crate) end: usize,
    /// Whole-document Y where this slice starts.
    pub(crate) start_y: f32,
    pub(crate) doc: Document,
    /// `(section index, number of top-level blocks contributed)` in order.
    pub(crate) section_blocks: Vec<(usize, usize)>,
}

/// Per-tab lazy AST + measured heights for chunked Markdown.
#[derive(Debug, Default)]
pub(crate) struct ChunkView {
    /// Content hash and layout metrics these caches were built for.
    pub(crate) key: Option<(u64, LayoutKey)>,
    /// Best-known height of every section (whole-document scroll space).
    pub(crate) heights: Vec<f32>,
    /// Parsed sections, bounded by [`CHUNK_CACHE_SECTIONS`] (LRU).
    pub(crate) parsed: HashMap<usize, Document>,
    pub(crate) order: VecDeque<usize>,
    pub(crate) composite: Option<ChunkComposite>,
    /// Cached cumulative section tops (invalidated whenever heights change).
    pub(crate) tops_cache: Option<Arc<[f32]>>,
    /// Measured monospace cell width from the last redraw (used by wrapped
    /// code block height estimates).
    pub(crate) mono_cell_w: Option<f32>,
    /// Cell width the current height estimates were computed with.
    pub(crate) estimated_mono_cell_w: Option<f32>,
}

impl ChunkView {
    /// Supply the measured monospace cell width for code block estimates.
    pub(crate) fn set_mono_cell_w(&mut self, mono_cell_w: Option<f32>) {
        if let Some(width) = mono_cell_w.filter(|w| w.is_finite() && *w > 0.0) {
            self.mono_cell_w = Some(width);
        }
    }

    pub(crate) fn initial_heights(chunked: &ChunkedMarkdown, theme: &Theme) -> Vec<f32> {
        let line_height = theme.line_height_for(theme.base_font_size).max(1.0);
        chunked
            .sections()
            .iter()
            .map(|section| {
                (section.estimated_lines as f32 * line_height + theme.block_gap).max(line_height)
            })
            .collect()
    }

    /// Drop cached layout for a new width / theme / document, keeping parsed
    /// section ASTs (they are width independent).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_with_options(
        &mut self,
        chunked: &ChunkedMarkdown,
        content_hash: u64,
        width: f32,
        theme: &Theme,
        wrap: bool,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) {
        let key = (
            content_hash,
            LayoutKey::new_with_options(width, theme, wrap, page_width, hard_breaks),
        );
        let count = chunked.sections().len();
        let hash_changed = match self.key.as_ref() {
            Some((hash, _)) => *hash != content_hash,
            None => true,
        };
        if hash_changed {
            self.parsed.clear();
            self.order.clear();
            self.composite = None;
        }
        let mono = self.mono_cell_w;
        let layout_changed = self.key.as_ref() != Some(&key) || self.estimated_mono_cell_w != mono;
        if layout_changed {
            self.key = Some(key);
            self.estimated_mono_cell_w = mono;
            self.heights = Self::initial_heights(chunked, theme);
            self.tops_cache = None;
            // Split the borrows: parsed sections only need a shared borrow
            // while their measured heights are written back, so the whole
            // cache does not have to be cloned on every resize.
            for (&index, doc) in &self.parsed {
                if let Some(height) = self.heights.get_mut(index) {
                    *height = estimate_document_height_with_options(
                        doc,
                        width,
                        theme,
                        None,
                        wrap,
                        mono,
                        page_width,
                        hard_breaks,
                    )
                    .max(theme.line_height_for(theme.base_font_size));
                }
            }
            self.composite = None;
        } else if self.heights.len() != count {
            self.heights = Self::initial_heights(chunked, theme);
            self.tops_cache = None;
            self.composite = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn total(
        &mut self,
        chunked: &ChunkedMarkdown,
        hash: u64,
        width: f32,
        theme: &Theme,
        wrap: bool,
    ) -> f32 {
        self.total_with_options(
            chunked,
            hash,
            width,
            theme,
            wrap,
            PageWidthMode::Auto,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn total_with_options(
        &mut self,
        chunked: &ChunkedMarkdown,
        hash: u64,
        width: f32,
        theme: &Theme,
        wrap: bool,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> f32 {
        self.ensure_with_options(chunked, hash, width, theme, wrap, page_width, hard_breaks);
        self.heights.iter().sum()
    }

    /// Whole-document Y where section `index` starts.
    pub(crate) fn section_top(&self, index: usize) -> f32 {
        self.heights.iter().take(index).sum()
    }

    /// One-pass cumulative start offset of every section.
    ///
    /// Callers that need many section tops (the outline asks for every
    /// heading) use this instead of `section_top`, which would rescan the
    /// heights array once per heading (O(headings × sections)).
    pub(crate) fn cumulative_tops(&self) -> Vec<f32> {
        let mut tops = Vec::with_capacity(self.heights.len());
        let mut top = 0.0;
        for height in &self.heights {
            tops.push(top);
            top += *height;
        }
        tops
    }

    /// Cached [`ChunkView::cumulative_tops`], rebuilt only after heights change.
    ///
    /// The outline / chapter path asks for this every frame while the sidebar is
    /// open; caching keeps a document with thousands of sections from
    /// reallocating the offset table on every redraw.
    pub(crate) fn cumulative_tops_cached(&mut self) -> Arc<[f32]> {
        if self.tops_cache.is_none() {
            self.tops_cache = Some(Arc::from(self.cumulative_tops()));
        }
        self.tops_cache
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::from(Vec::new()))
    }

    /// Section containing whole-document Y `y`.
    pub(crate) fn section_at_y(&self, y: f32) -> usize {
        let mut top = 0.0;
        for (index, height) in self.heights.iter().enumerate() {
            if top + height > y {
                return index;
            }
            top += height;
        }
        self.heights.len().saturating_sub(1)
    }

    pub(crate) fn touch(&mut self, index: usize) {
        if let Some(position) = self.order.iter().position(|item| *item == index) {
            self.order.remove(position);
        }
        self.order.push_back(index);
    }

    #[cfg(test)]
    pub(crate) fn parse_section(
        &mut self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
        protect: (usize, usize),
    ) {
        self.parse_section_with_options(
            chunked,
            index,
            width,
            theme,
            wrap,
            protect,
            PageWidthMode::Auto,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_section_with_options(
        &mut self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
        protect: (usize, usize),
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) {
        if self.parsed.contains_key(&index) {
            self.touch(index);
            return;
        }
        let Some(section) = chunked.sections().get(index) else {
            return;
        };
        let mut doc = Document::parse(section.slice(chunked.source()));
        offset_task_checkboxes(&mut doc.blocks, section.byte_range.start);
        if let Some(height) = self.heights.get_mut(index) {
            *height = estimate_document_height_with_options(
                &doc,
                width,
                theme,
                None,
                wrap,
                self.mono_cell_w,
                page_width,
                hard_breaks,
            )
            .max(theme.line_height_for(theme.base_font_size));
            self.tops_cache = None;
        }
        self.parsed.insert(index, doc);
        self.order.push_back(index);
        self.trim_cache(protect);
    }

    /// Evict least-recently-used sections outside `protect` (and outside the
    /// current composite) until the cache fits.
    ///
    /// The old composite and the range currently being built are both
    /// protected: evicting them mid-build used to drop sections that the
    /// composite still needed (visible as missing content when 9+ sections were
    /// requested at once).
    pub(crate) fn trim_cache(&mut self, protect: (usize, usize)) {
        let composite = self
            .composite
            .as_ref()
            .map(|composite| (composite.first, composite.end));
        while self.order.len() > CHUNK_CACHE_SECTIONS {
            let victim = self.order.iter().position(|index| {
                let protected = (*index >= protect.0 && *index < protect.1)
                    || composite.is_some_and(|(first, end)| *index >= first && *index < end);
                !protected
            });
            let Some(position) = victim else {
                // Everything cached is currently needed; keep it.
                break;
            };
            if let Some(index) = self.order.remove(position) {
                self.parsed.remove(&index);
            }
        }
    }

    /// Ensure a composite covering the viewport (± prefetch) exists.
    ///
    /// Returns `true` when the slice was (re)built, so the caller must clear
    /// the renderer's block-id keyed caches before drawing it.
    #[cfg(test)]
    pub(crate) fn ensure_composite(
        &mut self,
        chunked: &ChunkedMarkdown,
        scroll_y: f32,
        viewport_h: f32,
        width: f32,
        theme: &Theme,
        wrap: bool,
    ) -> bool {
        self.ensure_composite_with_options(
            chunked,
            scroll_y,
            viewport_h,
            width,
            theme,
            wrap,
            PageWidthMode::Auto,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_composite_with_options(
        &mut self,
        chunked: &ChunkedMarkdown,
        scroll_y: f32,
        viewport_h: f32,
        width: f32,
        theme: &Theme,
        wrap: bool,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> bool {
        if self.heights.is_empty() {
            return false;
        }
        let viewport_h = viewport_h.max(1.0);
        let top = (scroll_y - viewport_h * 0.5).max(0.0);
        let bottom = scroll_y + viewport_h * 2.0;
        let desired_first = self.section_at_y(top);
        let mut desired_end = desired_first + 1;
        let mut y = self.section_top(desired_first) + self.heights[desired_first];
        while desired_end < self.heights.len() && y < bottom {
            y += self.heights[desired_end];
            desired_end += 1;
        }
        if let Some(composite) = self.composite.as_ref() {
            let start_ok = (composite.start_y - self.section_top(composite.first)).abs() < 0.1;
            if start_ok && composite.first <= desired_first && composite.end >= desired_end {
                return false;
            }
        }

        for index in desired_first..desired_end {
            self.parse_section_with_options(
                chunked,
                index,
                width,
                theme,
                wrap,
                (desired_first, desired_end),
                page_width,
                hard_breaks,
            );
        }

        let mut doc = Document::default();
        let mut section_blocks = Vec::with_capacity(desired_end - desired_first);
        let mut next_id = 0usize;
        for index in desired_first..desired_end {
            let Some(section_doc) = self.parsed.get(&index) else {
                continue;
            };
            let before = doc.blocks.len();
            for block in &section_doc.blocks {
                let mut block = block.clone();
                renumber_block(&mut block, &mut next_id);
                doc.blocks.push(block);
            }
            doc.has_code |= section_doc.has_code;
            section_blocks.push((index, doc.blocks.len() - before));
        }
        doc.block_count = next_id;
        let start_y = self.section_top(desired_first);
        self.composite = Some(ChunkComposite {
            first: desired_first,
            end: desired_end,
            start_y,
            doc,
            section_blocks,
        });
        // The old composite is gone: release sections that are neither in the
        // new range nor needed by the next prefetch.
        self.trim_cache((desired_first, desired_end));
        true
    }

    /// Whole-document scroll correction that keeps the viewport anchored when
    /// section heights above it change (estimate → parsed/measured).
    ///
    /// `anchor_section` / `anchor_offset` must be captured *before* the heights
    /// are updated: the same point in the document is then restored at its new
    /// Y, so the text under the cursor does not jump while scrolling.
    pub(crate) fn anchored_scroll(
        &self,
        scroll_y: f32,
        anchor_section: usize,
        anchor_offset: f32,
    ) -> f32 {
        if self.heights.is_empty() || anchor_section >= self.heights.len() {
            return 0.0;
        }
        let desired = self.section_top(anchor_section) + anchor_offset;
        let correction = desired - scroll_y;
        if correction.is_finite() {
            correction
        } else {
            0.0
        }
    }

    /// Replace section height estimates with the heights shaped this frame.
    pub(crate) fn apply_measured(&mut self, renderer: &Renderer) {
        let Some(composite) = self.composite.as_ref() else {
            return;
        };
        let block_heights = renderer.top_block_heights(&composite.doc);
        let mut cursor = 0usize;
        let mut changed = false;
        for (section, count) in &composite.section_blocks {
            let end = (cursor + count).min(block_heights.len());
            if end > cursor {
                let sum: f32 = block_heights[cursor..end].iter().sum();
                if sum > 0.0 {
                    if let Some(height) = self.heights.get_mut(*section) {
                        *height = sum;
                        changed = true;
                    }
                }
            }
            cursor += count;
        }
        if changed {
            self.tops_cache = None;
        }
    }

    /// Prepare a jump to heading `index` and return its whole-document top.
    ///
    /// The destination section and the one above it are parsed first: the
    /// previous section is likely part of the composite's prefetch and its
    /// coarse line estimate would otherwise shift the jump by a screen or two.
    #[cfg(test)]
    pub(crate) fn prepare_heading(
        &mut self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
    ) -> Option<f32> {
        self.prepare_heading_with_options(
            chunked,
            index,
            width,
            theme,
            wrap,
            PageWidthMode::Auto,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_heading_with_options(
        &mut self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> Option<f32> {
        let section = chunked.headings().get(index)?.section;
        self.parse_section_with_options(
            chunked,
            section,
            width,
            theme,
            wrap,
            (section.saturating_sub(1), section + 1),
            page_width,
            hard_breaks,
        );
        if section > 0 {
            self.parse_section_with_options(
                chunked,
                section - 1,
                width,
                theme,
                wrap,
                (section - 1, section + 1),
                page_width,
                hard_breaks,
            );
        }
        self.heading_top_with_options(chunked, index, width, theme, wrap, page_width, hard_breaks)
    }

    /// Whole-document top of heading `index`.
    ///
    /// Parsed sections use the estimated heights of the top-level blocks before
    /// the heading's block (the same estimates the renderer lays out with), so
    /// outline jumps land on the heading instead of a screen or two away. An
    /// unparsed section falls back to interpolating inside its line span.
    #[cfg(test)]
    pub(crate) fn heading_top(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
    ) -> Option<f32> {
        self.heading_top_with_options(
            chunked,
            index,
            width,
            theme,
            wrap,
            PageWidthMode::Auto,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn heading_top_with_options(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> Option<f32> {
        let tops = self.cumulative_tops();
        self.heading_top_in_with_options(
            chunked,
            index,
            width,
            theme,
            wrap,
            &tops,
            page_width,
            hard_breaks,
        )
    }

    /// [`ChunkView::heading_top`] with precomputed cumulative section tops.
    #[cfg(test)]
    pub(crate) fn heading_top_in(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
        tops: &[f32],
    ) -> Option<f32> {
        self.heading_top_in_with_options(
            chunked,
            index,
            width,
            theme,
            wrap,
            tops,
            PageWidthMode::Auto,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn heading_top_in_with_options(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
        tops: &[f32],
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> Option<f32> {
        self.heading_span_in_with_options(
            chunked,
            index,
            width,
            theme,
            wrap,
            tops,
            page_width,
            hard_breaks,
        )
        .map(|(top, _)| top)
    }

    /// Whole-document `(top, height)` of heading `index`.
    ///
    /// The chapter pill needs the heading's height as well as its top to know
    /// when the (possibly empty) heading block has scrolled above the viewport.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn heading_span_in_with_options(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        wrap: bool,
        tops: &[f32],
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> Option<(f32, f32)> {
        let heading = chunked.headings().get(index)?;
        let section = chunked.sections().get(heading.section)?;
        // `estimate_block_height` expects the text width *inside* the page
        // margins (the same width `estimate_document_height` uses).
        let layout_width = page_layout(width, theme, page_width).content_width;
        let content_width = (layout_width - theme.margin * 2.0).max(1.0);
        let start = tops.get(heading.section).copied().unwrap_or(0.0);
        if let Some(doc) = self.parsed.get(&heading.section) {
            // Parsed section block line numbers are 1-based *inside the slice*.
            let line_offset = section.start_line.saturating_sub(1);
            let mut y = start;
            for block in &doc.blocks {
                let first = block.start_line + line_offset;
                let last = block.end_line + line_offset;
                if first <= heading.line && heading.line <= last {
                    let height = estimate_block_height_with_options(
                        block,
                        content_width,
                        theme,
                        None,
                        wrap,
                        self.mono_cell_w,
                        hard_breaks,
                    );
                    return Some((y, height));
                }
                y += estimate_block_height_with_options(
                    block,
                    content_width,
                    theme,
                    None,
                    wrap,
                    self.mono_cell_w,
                    hard_breaks,
                );
            }
            let height = theme.line_height_for(theme.base_font_size).max(1.0);
            return Some((y, height));
        }
        let height = self.heights.get(heading.section).copied().unwrap_or(0.0);
        let fraction = if section.line_count > 1 {
            (heading.line.saturating_sub(section.start_line)) as f32
                / (section.line_count - 1) as f32
        } else {
            0.0
        };
        // An unparsed section can only be interpolated; assume one text line
        // for the heading so the pill still appears once it is fully scrolled
        // away rather than a screen early.
        let heading_height = theme.line_height_for(theme.base_font_size).max(1.0);
        Some((start + (height * fraction.clamp(0.0, 1.0)), heading_height))
    }
}

/// Renumber every block id in `block` (including nested containers) densely.
pub(crate) fn renumber_block(block: &mut Block, next: &mut usize) {
    block.id = *next;
    *next += 1;
    match &mut block.kind {
        BlockKind::List { items, .. } => {
            for item in items {
                for child in &mut item.blocks {
                    renumber_block(child, next);
                }
            }
        }
        BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
            for child in blocks {
                renumber_block(child, next);
            }
        }
        _ => {}
    }
}

/// Heading position returned by an outline click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutlineTarget {
    /// Top-level block index of a fully parsed document.
    Block(usize),
    /// Heading index of a chunked document.
    Chunk(usize),
}

/// The outline heading at the current reading position, if any.
#[derive(Debug, Default)]
pub(crate) struct ActiveOutline {
    /// Index into `Document::outline()` or `ChunkedMarkdown::headings()`.
    pub(crate) index: Option<usize>,
    /// Heading text for the floating chapter pill.
    pub(crate) text: Option<String>,
    /// Whole-document top of the active heading.
    pub(crate) top: Option<f32>,
    /// Approximate height of the active heading in document pixels.
    pub(crate) height: f32,
}

/// Cached outline rows for the active tab.
///
/// Heading strings are shared (`Arc<str>`), so a frame clones cheap handles and
/// only flips the `active` flag instead of allocating one `String` per heading.
#[derive(Debug, Clone)]
pub(crate) struct OutlineCache {
    pub(crate) tab: TabId,
    pub(crate) content_hash: u64,
    pub(crate) chunked: bool,
    pub(crate) rows: Arc<[OutlineRow]>,
}

impl OutlineCache {
    pub(crate) fn matches(&self, tab: TabId, content_hash: u64, chunked: bool) -> bool {
        self.tab == tab && self.content_hash == content_hash && self.chunked == chunked
    }
}

/// Cached tab-bar metadata.
///
/// Titles are `Arc<str>` copies of `Tab::title`, refreshed only when a tab is
/// added/removed, renamed, or changes its updated/error flag. Per-frame work is
/// then a cheap handle clone plus the active flag.
#[derive(Debug, Default)]
pub(crate) struct TabItemsCache {
    pub(crate) rows: Vec<(TabId, Arc<str>, bool, bool)>,
}

impl TabItemsCache {
    pub(crate) fn refresh(&mut self, tabs: &TabSet) {
        let same = self.rows.len() == tabs.len()
            && self
                .rows
                .iter()
                .zip(tabs.tabs())
                .all(|((id, title, updated, error), tab)| {
                    *id == tab.id
                        && title.as_ref() == tab.title
                        && *updated == tab.updated
                        && *error == tab.error.is_some()
                });
        if same {
            return;
        }
        self.rows = tabs
            .tabs()
            .iter()
            .map(|tab| {
                (
                    tab.id,
                    Arc::from(tab.title.as_str()),
                    tab.updated,
                    tab.error.is_some(),
                )
            })
            .collect();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoverKey {
    Toolbar(ToolbarAction),
    SidebarToggle,
    SidebarTab(SidebarMode),
    TabClose(usize),
    Search(SearchBarAction),
    CodeCopy,
    TaskCheckbox { checked: bool },
}

/// A hover target and the anchor rectangle its tooltip points at.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HoverTarget {
    pub(crate) key: HoverKey,
    pub(crate) rect: Rect,
}

/// A body action performed on a click *release* without a drag.
///
/// Deferring link navigation / `<details>` toggles / copy buttons until the
/// release means a drag that starts on top of them can still select text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BodyAction {
    Link(String),
    Details(usize),
    CodeCopy(usize),
    TaskCheckbox { byte_offset: usize, checked: bool },
}

/// Per-tab standalone image view state (zoom and horizontal pan).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImageZoomState {
    pub(crate) zoom: f32,
    pub(crate) scroll_x: f32,
}

impl Default for ImageZoomState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            scroll_x: 0.0,
        }
    }
}

/// In-progress left-button drag panning of a standalone image tab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImageDrag {
    pub(crate) start_cursor: (f32, f32),
    pub(crate) start_scroll: (f32, f32),
}

impl ImageDrag {
    /// Scroll offsets after dragging `cursor` relative to the press position.
    /// The image follows the pointer, so the scroll offset moves opposite to
    /// the cursor delta and stays clamped to the view's pan range.
    pub(crate) fn pan_to(&self, cursor: (f32, f32), max_scroll: (f32, f32)) -> (f32, f32) {
        let dx = cursor.0 - self.start_cursor.0;
        let dy = cursor.1 - self.start_cursor.1;
        let axis = |start: f32, delta: f32, max: f32| {
            let target = start - delta;
            if target.is_finite() {
                target.clamp(0.0, max.max(0.0))
            } else {
                0.0
            }
        };
        (
            axis(self.start_scroll.0, dx, max_scroll.0),
            axis(self.start_scroll.1, dy, max_scroll.1),
        )
    }
}

/// Draw the active standalone image tab (or loading / decode error) into the
/// body viewport, queueing a background decode when needed.
///
/// Free function so `redraw` can call it while the softbuffer `surface` is
/// mutably borrowed through its pixel buffer; the remaining fields are passed
/// as disjoint borrows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_image_tab(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    tabs: &TabSet,
    theme: &Theme,
    images: &SharedImages,
    image_views: &mut HashMap<TabId, ImageZoomState>,
    image_requests: &mut Vec<ImageRequest>,
    id: TabId,
    content_rect: Rect,
) -> Option<ImageKey> {
    let path = tabs.tab(id).and_then(|tab| tab.path.clone())?;
    let scroll_y = tabs.tab(id).map(|tab| tab.scroll_y).unwrap_or(0.0);
    let source = ImageSource::Local(path);
    let natural = match images.probe(&source) {
        Ok(dimensions) => dimensions,
        Err(reason) => {
            let view = ImageView::compute(content_rect, (1, 1), 1.0, 0.0, 0.0);
            draw_image_view(fonts, canvas, &view, None, Some(&reason), theme);
            return None;
        }
    };
    let state = image_views.get(&id).copied().unwrap_or_default();
    let view = ImageView::compute(content_rect, natural, state.zoom, state.scroll_x, scroll_y);
    // Persist clamped pan/zoom so subsequent frames stay consistent.
    image_views.insert(
        id,
        ImageZoomState {
            zoom: view.zoom,
            scroll_x: view.scroll_x,
        },
    );
    let (target_width, target_height) = view.decode_target();
    let mut animated_key = None;
    let (decoded, error) = match images.key_for(&source, target_width, target_height) {
        Ok(key) => {
            if let Some(decoded) = images.cached(&key) {
                if decoded.is_animated() {
                    animated_key = Some(key);
                }
                (Some(decoded), None)
            } else if let Some(reason) = images.failure(&key) {
                (None, Some(reason))
            } else {
                if let Some(request) = images.request_decode(&source, target_width, target_height) {
                    image_requests.push(request);
                }
                (None, None)
            }
        }
        Err(reason) => (None, Some(reason)),
    };
    let anim_elapsed_ms = images.animation_elapsed_ms(Instant::now());
    draw_image_view_at(
        fonts,
        canvas,
        &view,
        decoded.as_deref(),
        error.as_deref(),
        theme,
        anim_elapsed_ms,
    );
    animated_key
}

/// First and last chunk section indices spanned by `[top_y, bottom_y]`.
pub(crate) fn chunked_section_span(
    view: &ChunkView,
    composite: &ChunkComposite,
    top_y: f32,
    bottom_y: f32,
) -> Option<(usize, usize)> {
    let mut first = None;
    let mut last = None;
    for index in composite.first..composite.end {
        let sec_top = view.section_top(index);
        let sec_h = view.heights.get(index).copied().unwrap_or(0.0);
        let sec_bottom = sec_top + sec_h;
        if sec_bottom >= top_y && sec_top <= bottom_y {
            first.get_or_insert(index);
            last = Some(index);
        }
    }
    Some((first?, last?))
}

/// Resolve a document-space selection across the active chunked-Markdown
/// slice with the full-copy layout (no horizontal column window), offsetting
/// whole-document coordinates into the slice's local document space.
pub(crate) fn chunked_selection_text(
    renderer: &mut Renderer,
    fonts: &mut Fonts,
    composite: Option<&ChunkComposite>,
    width: f32,
    theme: &Theme,
    anchor: (f32, f32),
    focus: (f32, f32),
) -> Option<String> {
    let composite = composite?;
    let start_y = composite.start_y;
    renderer.selection_text_full(
        fonts,
        &composite.doc,
        width,
        theme,
        (anchor.0, anchor.1 - start_y),
        (focus.0, focus.1 - start_y),
    )
}

/// Clear hover/drag state for horizontal scrollbars whenever the visible
/// surface changes, so a drag cannot leak into another tab or overlay.
pub(crate) fn clear_hscroll_interaction(
    drag: &mut Option<HScrollDrag>,
    hover: &mut Option<HScrollTarget>,
) {
    *drag = None;
    *hover = None;
}

/// Whether a zoom shortcut should scale the standalone image tab. A hidden
/// image tab under the recent overlay must not swallow the zoom.
pub(crate) fn active_image_accepts_zoom(kind: Option<TabKind>, show_recent: bool) -> bool {
    !show_recent && kind == Some(TabKind::Image)
}

pub(crate) struct WindowState {
    pub(crate) window: Arc<Window>,
    /// Kept alive for the lifetime of the surface.
    pub(crate) _context: softbuffer::Context<Arc<Window>>,
    pub(crate) surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    pub(crate) tabs: TabSet,
    /// Layout caches keyed by stable tab id (removed when a tab closes).
    pub(crate) renderers: HashMap<TabId, Renderer>,
    /// Lazily parsed section cache for chunked Markdown tabs.
    pub(crate) chunk_views: HashMap<TabId, ChunkView>,
    /// Shared outline rows (heading text allocations are reused per document).
    pub(crate) outline_cache: Option<OutlineCache>,
    /// Shared tab-bar titles (interior mutability keeps `tab_items(&self)`).
    pub(crate) tab_items_cache: RefCell<TabItemsCache>,
    /// Prepared syntax highlighting for code tabs (background jobs).
    pub(crate) code_highlights: HashMap<TabId, Arc<HighlightJob>>,
    /// Shared decoded-image cache used by standalone image tabs.
    pub(crate) images: SharedImages,
    /// Zoom and horizontal pan for standalone image tabs (keyed by tab id).
    pub(crate) image_views: HashMap<TabId, ImageZoomState>,
    /// In-progress left-button drag panning of the active standalone image.
    pub(crate) image_drag: Option<ImageDrag>,
    /// Decode jobs discovered while laying out the active standalone image.
    pub(crate) image_requests: Vec<ImageRequest>,
    pub(crate) theme: Theme,
    /// Measured monospace cell width from the latest redraw (used by wrapped
    /// code block height estimates).
    pub(crate) mono_cell_w: f32,
    pub(crate) dark: bool,
    /// Theme mode from the user settings (System follows the OS theme).
    pub(crate) theme_mode: ThemeMode,
    pub(crate) custom_theme: qmdv_core::settings::CustomTheme,
    /// OS dark-mode preference reported by the window.
    pub(crate) os_dark: bool,
    pub(crate) font_size: f32,
    pub(crate) font_weight: u16,
    /// Wheel notches scroll this many text lines.
    pub(crate) scroll_lines: f32,
    /// Middle-click autoscroll speed multiplier.
    pub(crate) autoscroll_speed: f32,
    /// Animate wheel / keyboard scrolling with an ease-out motion.
    pub(crate) smooth_scroll: bool,
    /// Current persisted code-wrap setting (new code tabs inherit it).
    pub(crate) wrap_lines: bool,
    /// Horizontal page width of Markdown documents.
    pub(crate) page_width: PageWidthMode,
    /// Render single newlines as real line breaks.
    pub(crate) hard_breaks: bool,
    /// Tab stop width in columns for code views and fenced code blocks.
    pub(crate) tab_width: usize,
    /// Fetch and display remote Markdown images (setting).
    pub(crate) load_remote_images: bool,
    pub(crate) zoom: f32,
    pub(crate) toolbar_style: ToolbarStyle,
    pub(crate) tab_style: TabBarStyle,
    pub(crate) sidebar_style: SidebarStyle,
    pub(crate) search_style: SearchBarStyle,
    pub(crate) scale: f32,
    /// Scale used by the last frame (DPI-change detection).
    pub(crate) last_scale: f32,
    pub(crate) physical_w: u32,
    pub(crate) physical_h: u32,
    pub(crate) surface_size: (u32, u32),
    pub(crate) cursor: (f32, f32),
    pub(crate) modifiers: ModifiersState,
    /// Toolbar button under the pointer (hover highlight).
    pub(crate) toolbar_hover: Option<ToolbarAction>,
    /// Search-bar button under the pointer.
    pub(crate) search_hover: Option<SearchBarAction>,
    /// Hoverable target under the pointer (tooltip anchor).
    pub(crate) hover: Option<HoverTarget>,
    /// When the current hover target was entered.
    pub(crate) hover_since: Instant,
    /// The hover tooltip is currently painted (avoids redraw loops).
    pub(crate) tooltip_visible: bool,

    // Directory sidebar.
    pub(crate) sidebar: TreeState,
    /// Configured tree root; `None` means the sidebar is unavailable.
    pub(crate) tree_root: Option<PathBuf>,
    pub(crate) sidebar_mode: SidebarMode,
    /// The drawer is shown. Ctrl+B / the toolbar button flips it.
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_width: f32,
    pub(crate) tree_scroll: f32,
    pub(crate) splitter_drag: bool,
    /// Cursor icon currently applied to the window.
    pub(crate) cursor_icon: CursorIcon,

    // Recent view.
    /// Draw the "最近のアクセス" view over the document body.
    pub(crate) show_recent: bool,
    pub(crate) recent_scroll: f32,
    pub(crate) recent_max_scroll: f32,
    pub(crate) recent_row_rects: Vec<Rect>,
    pub(crate) recent_hover: Option<usize>,

    // Floating chapter pill. The drawn rect consumes presses / hover so the
    // document links underneath the pill cannot be activated.
    pub(crate) chapter_badge_rect: Option<Rect>,

    // Code-block copy feedback.
    pub(crate) code_notice: Option<(String, Instant)>,

    // Animated image keys visible in the last rendered frame.
    pub(crate) visible_animations: Vec<ImageKey>,

    // Overlay scrollbar.
    pub(crate) scrollbar_hover: bool,
    pub(crate) scrollbar_drag: Option<ScrollbarDrag>,
    pub(crate) scrollbar_visible_until: Instant,
    /// Whether the last frame painted a visible scrollbar (for expiry redraws).
    pub(crate) scrollbar_drawn: bool,

    // Horizontal scrollbars (code tabs + Markdown code blocks / tables).
    pub(crate) hscroll_hover: Option<HScrollTarget>,
    pub(crate) hscroll_drag: Option<HScrollDrag>,

    // Middle-click autoscroll.
    pub(crate) autoscroll: Option<Autoscroll>,

    // Smooth wheel / keyboard scrolling.
    pub(crate) scroll_motion: Option<ScrollMotion>,

    // Right-click context menu.
    /// The menu and the tab its actions apply to.
    pub(crate) context_menu: Option<(ContextMenu, TabId)>,

    // Settings panel overlay.
    pub(crate) settings_open: bool,
    pub(crate) settings_scroll: f32,
    /// Pointer grab offset (from the scrollbar thumb top) while dragging.
    pub(crate) settings_scroll_drag: Option<f32>,
    /// Command id waiting for the next key press.
    pub(crate) settings_capture: Option<String>,

    // Search.
    pub(crate) search: SearchUi,

    // Selection.
    pub(crate) selection: Option<Selection>,
    /// Scroll-stable selection anchor/focus in document coordinates.
    pub(crate) selection_anchor: Option<(f32, f32)>,
    pub(crate) selection_focus: Option<(f32, f32)>,
    pub(crate) last_click: Option<(Instant, f32, f32)>,
    pub(crate) click_count: u32,
    pub(crate) whole_document_selected: bool,
    pub(crate) selecting: bool,
    /// Action to run on release if the press did not turn into a drag.
    pub(crate) pending_body_action: Option<BodyAction>,
    /// Last edge auto-scroll tick for a drag selection (16 ms throttle).
    pub(crate) selection_autoscroll_last: Option<Instant>,

    // IME state for the search bar.
    pub(crate) ime_enabled: bool,
}

impl WindowState {
    pub(crate) fn new(
        window: Arc<Window>,
        mut tabs: TabSet,
        dark: bool,
        tree_root: Option<PathBuf>,
        show_recent: bool,
        settings: &Settings,
    ) -> Result<Self, String> {
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| format!("failed to create softbuffer context: {e}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|e| format!("failed to create softbuffer surface: {e}"))?;
        let scale = effective_scale(window.scale_factor() as f32);
        let size = window.inner_size();
        tabs.set_wrap_default(settings.wrap_lines);
        let mut renderers = HashMap::new();
        for tab in tabs.tabs() {
            renderers.insert(
                tab.id,
                renderer_for_settings(
                    settings.wrap_lines,
                    settings.page_width,
                    settings.hard_breaks,
                    settings.load_remote_images,
                    settings.tab_width,
                ),
            );
        }

        let theme = build_theme(settings, dark, 1.0, scale);
        // An explicit launch root (directory argument / current dir) wins,
        // then the active file's parent, then the process working directory.
        // `tree_root` is kept as the flag that enables the file tree; without
        // one the drawer only offers the outline, so no directory is scanned.
        let sidebar_open = tree_root.is_some();
        let sidebar = if tree_root.is_some() {
            let root = tree_root
                .clone()
                .or_else(|| {
                    tabs.active()
                        .and_then(|tab| tab.path.as_deref())
                        .and_then(Path::parent)
                        .map(Path::to_path_buf)
                })
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default();
            let mut sidebar = TreeState::new_with_options(root, settings.show_hidden_files);
            if let Some(path) = tabs.active().and_then(|tab| tab.path.clone()) {
                sidebar.focus_path(&path);
            }
            sidebar
        } else {
            let mut sidebar = TreeState::default();
            sidebar.set_show_hidden(settings.show_hidden_files);
            sidebar
        };
        // IME is only needed while the search bar is open; enabling it for the
        // read-only document would intercept composition keys needlessly.
        window.set_ime_allowed(false);

        Ok(Self {
            window,
            _context: context,
            surface,
            tabs,
            renderers,
            chunk_views: HashMap::new(),
            outline_cache: None,
            tab_items_cache: RefCell::new(TabItemsCache::default()),
            code_highlights: HashMap::new(),
            images: SharedImages::default(),
            image_views: HashMap::new(),
            image_drag: None,
            image_requests: Vec::new(),
            theme,
            mono_cell_w: 0.0,
            dark,
            theme_mode: settings.theme,
            custom_theme: settings.custom_theme.clone(),
            os_dark: dark,
            font_size: settings.font_size,
            font_weight: settings.font_weight,
            scroll_lines: settings.scroll_lines,
            autoscroll_speed: settings.autoscroll_speed,
            smooth_scroll: settings.smooth_scroll,
            wrap_lines: settings.wrap_lines,
            page_width: settings.page_width,
            hard_breaks: settings.hard_breaks,
            tab_width: sanitize_tab_width(settings.tab_width),
            load_remote_images: settings.load_remote_images,
            zoom: 1.0,
            toolbar_style: ToolbarStyle::from_theme(&theme),
            tab_style: TabBarStyle::from_theme(&theme),
            sidebar_style: SidebarStyle::from_theme(&theme),
            search_style: SearchBarStyle::from_theme(&theme),
            scale,
            last_scale: scale,
            physical_w: size.width.max(1),
            physical_h: size.height.max(1),
            surface_size: (0, 0),
            cursor: (0.0, 0.0),
            modifiers: ModifiersState::default(),
            toolbar_hover: None,
            search_hover: None,
            hover: None,
            hover_since: Instant::now(),
            tooltip_visible: false,
            sidebar,
            tree_root,
            sidebar_mode: SidebarMode::Tree,
            sidebar_open,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH * scale,
            tree_scroll: 0.0,
            splitter_drag: false,
            cursor_icon: CursorIcon::Default,
            show_recent,
            recent_scroll: 0.0,
            recent_max_scroll: 0.0,
            recent_row_rects: Vec::new(),
            recent_hover: None,
            chapter_badge_rect: None,
            code_notice: None,
            visible_animations: Vec::new(),
            scrollbar_hover: false,
            scrollbar_drag: None,
            scrollbar_visible_until: Instant::now(),
            scrollbar_drawn: false,
            hscroll_hover: None,
            hscroll_drag: None,
            autoscroll: None,
            scroll_motion: None,
            context_menu: None,
            settings_open: false,
            settings_scroll: 0.0,
            settings_scroll_drag: None,
            settings_capture: None,
            search: SearchUi::default(),
            selection: None,
            selection_anchor: None,
            selection_focus: None,
            last_click: None,
            click_count: 0,
            whole_document_selected: false,
            selecting: false,
            pending_body_action: None,
            selection_autoscroll_last: None,
            ime_enabled: false,
        })
    }

    /// Window width in device (physical) pixels.
    pub(crate) fn ui_width(&self) -> f32 {
        ui_size(self.physical_w, self.physical_h).0
    }

    /// Window height in device (physical) pixels.
    pub(crate) fn ui_height(&self) -> f32 {
        ui_size(self.physical_w, self.physical_h).1
    }

    /// Physical drawer width limits (minimum 150 logical px, at most 60%).
    pub(crate) fn sidebar_limits(&self) -> (f32, f32) {
        sidebar_limits_for(self.ui_width(), self.scale)
    }

    pub(crate) fn clamped_sidebar_width(&self) -> f32 {
        let (min, max) = self.sidebar_limits();
        self.sidebar_width.clamp(min, max)
    }

    pub(crate) fn set_sidebar_width(&mut self, width: f32) {
        if !width.is_finite() {
            return;
        }
        let (min, max) = self.sidebar_limits();
        self.sidebar_width = width.clamp(min, max);
        // Body width changed: selection offsets and scroll extent are stale.
        self.cancel_scroll_motion();
        self.clear_selection();
        self.clamp_scroll();
    }

    /// Splitter width in physical pixels.
    pub(crate) fn splitter_width(&self) -> f32 {
        SPLITTER_WIDTH * self.scale
    }

    /// Overlay scrollbar width in physical pixels.
    pub(crate) fn scrollbar_width(&self) -> f32 {
        SCROLLBAR_WIDTH * self.scale
    }

    /// Hover band width that reveals the overlay scrollbar (physical px).
    pub(crate) fn scrollbar_hover_margin(&self) -> f32 {
        SCROLLBAR_HOVER_MARGIN * self.scale
    }

    pub(crate) fn toolbar_height(&self) -> f32 {
        self.toolbar_style.height
    }

    pub(crate) fn tab_bar_height(&self) -> f32 {
        self.tab_style.height
    }

    /// Y of the first row below the toolbar and the tab bar.
    pub(crate) fn body_top(&self) -> f32 {
        self.toolbar_height() + self.tab_bar_height()
    }

    pub(crate) fn toolbar_layout(&self) -> ToolbarLayout {
        ToolbarLayout::compute(self.ui_width(), self.toolbar_style)
    }

    /// Y of the top of the tab bar strip.
    pub(crate) fn tab_bar_top(&self) -> f32 {
        self.body_top() - self.tab_bar_height()
    }

    /// Width reserved at the left of the tab bar for the sidebar toggle.
    ///
    /// Unified in both drawer states: the button always sits at the left end of
    /// the main tab bar (the sidebar strip no longer owns a toggle).
    pub(crate) fn tab_bar_inset(&self) -> f32 {
        tab_toggle_inset(self.sidebar_available(), self.sidebar_open, self.scale)
    }

    /// The tab-bar sidebar toggle square (open and closed states alike).
    pub(crate) fn tab_toggle_rect(&self) -> Option<Rect> {
        tab_toggle_rect_for(
            self.tab_bar_inset(),
            self.tab_bar_top(),
            self.tab_bar_height(),
        )
    }

    /// Tab-bar layout including the sidebar-open inset.
    pub(crate) fn tab_layout(&self) -> TabBarLayout {
        let items = self.tab_items();
        TabBarLayout::compute_with_inset(
            &items,
            self.ui_width(),
            self.tab_style,
            self.tab_bar_inset(),
        )
    }

    /// Whether a modal overlay is open (tooltips and hover edits are disabled).
    pub(crate) fn modal_open(&self) -> bool {
        self.settings_open || self.context_menu.is_some()
    }

    /// Apply a cursor icon, touching the window only when it changes.
    pub(crate) fn apply_cursor(&mut self, icon: CursorIcon) {
        if self.cursor_icon != icon {
            self.cursor_icon = icon;
            self.window.set_cursor(icon);
        }
    }

    /// Hoverable target under a window-space point.
    pub(crate) fn hover_target_at(&self, x: f32, y: f32) -> Option<HoverTarget> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        // Toolbar buttons.
        if y >= 0.0 && y < self.toolbar_height() {
            for item in self.toolbar_layout().items {
                if rect_contains(item.rect, x, y) {
                    return Some(HoverTarget {
                        key: HoverKey::Toolbar(item.action),
                        rect: item.rect,
                    });
                }
            }
        }
        // Sidebar toggle at the left of the tab bar (both drawer states).
        if let Some(rect) = self.tab_toggle_rect() {
            if rect_contains(rect, x, y) {
                return Some(HoverTarget {
                    key: HoverKey::SidebarToggle,
                    rect,
                });
            }
        }
        // Sidebar mode halves ("ファイル" / "目次").
        if self.sidebar_visible_width() > 0.0 {
            let rect = self.sidebar_rect();
            if let Some(mode) = sidebar_tab_hit(x, y, rect, self.sidebar_style) {
                let strip_height = self.sidebar_style.tab_height.min(rect.height);
                let half = rect.width * 0.5;
                let anchor = match mode {
                    SidebarMode::Tree => Rect::new(rect.x, rect.y, half, strip_height),
                    SidebarMode::Outline => Rect::new(rect.x + half, rect.y, half, strip_height),
                };
                return Some(HoverTarget {
                    key: HoverKey::SidebarTab(mode),
                    rect: anchor,
                });
            }
        }
        // Tab close buttons.
        let tab_top = self.tab_bar_top();
        if y >= tab_top && y < self.body_top() {
            let layout = self.tab_layout();
            if let TabHit::Close(index) = layout.hit_test(x, y - tab_top) {
                if let Some(tab) = layout.tabs.get(index) {
                    let mut close = tab.close;
                    close.y += tab_top;
                    return Some(HoverTarget {
                        key: HoverKey::TabClose(index),
                        rect: close,
                    });
                }
            }
        }
        // Search-bar buttons.
        if self.search.open {
            let rect = self.search_rect();
            if rect_contains(rect, x, y) {
                let has_matches = self.search.has_matches();
                let layout = SearchBarLayout::compute_with_options(
                    rect,
                    self.search_style,
                    &self.search.status(),
                    has_matches,
                    self.search.options,
                    self.search.error.as_deref(),
                );
                if let Some(action) = layout.hit(x, y, has_matches) {
                    if let Some((_, button)) = layout.buttons.iter().find(|(a, _)| *a == action) {
                        return Some(HoverTarget {
                            key: HoverKey::Search(action),
                            rect: *button,
                        });
                    }
                }
            }
        }
        // Markdown code-block copy button.
        if !self.show_recent {
            let rect = self.content_rect();
            if rect_contains(rect, x, y) {
                if let Some(id) = self.tabs.active_id() {
                    if self
                        .tabs
                        .tab(id)
                        .is_some_and(|tab| tab.kind == TabKind::Markdown)
                    {
                        if let Some(renderer) = self.renderers.get(&id) {
                            if renderer.code_copy_at(x, y).is_some() {
                                return Some(HoverTarget {
                                    key: HoverKey::CodeCopy,
                                    rect: Rect::new(x - 8.0, y - 8.0, 16.0, 16.0),
                                });
                            }
                        }
                    }
                    if let Some((_, checked)) = self.task_checkbox_at(x, y) {
                        return Some(HoverTarget {
                            key: HoverKey::TaskCheckbox { checked },
                            rect: Rect::new(x - 8.0, y - 8.0, 16.0, 16.0),
                        });
                    }
                }
            }
        }
        None
    }

    /// Active binding for a command id, or a fallback when unbound.
    pub(crate) fn shortcut_text(&self, settings: &Settings, id: &str, fallback: &str) -> String {
        settings
            .shortcuts
            .get(id)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| fallback.to_owned())
    }

    /// Tooltip / hint text for a hover key, using the user's active bindings.
    pub(crate) fn hover_text(&self, key: HoverKey, settings: &Settings) -> String {
        match key {
            HoverKey::Toolbar(action) => {
                let id = match action {
                    ToolbarAction::OpenFile => "open_file",
                    ToolbarAction::OpenFolder => "open_folder",
                    ToolbarAction::Recent => "open_recent",
                    ToolbarAction::DuplicateWindow => "new_window",
                    ToolbarAction::Settings => "settings",
                };
                format!(
                    "{} ({})",
                    action.label(),
                    self.shortcut_text(settings, id, action.shortcut())
                )
            }
            HoverKey::SidebarToggle => {
                let label = if self.sidebar_open {
                    "サイドバーを閉じる"
                } else {
                    "サイドバーを開く"
                };
                format!(
                    "{label} ({})",
                    self.shortcut_text(settings, "toggle_sidebar", "Ctrl+B")
                )
            }
            HoverKey::SidebarTab(mode) => match mode {
                SidebarMode::Tree => "ファイル".to_owned(),
                SidebarMode::Outline => "目次".to_owned(),
            },
            HoverKey::TabClose(_) => format!(
                "タブを閉じる ({})",
                self.shortcut_text(settings, "close_tab", "Ctrl+W")
            ),
            HoverKey::Search(action) => match action {
                SearchBarAction::ToggleCaseSensitive => "大文字と小文字を区別".to_owned(),
                SearchBarAction::ToggleWholeWord => "単語単位で一致".to_owned(),
                SearchBarAction::ToggleRegex => "正規表現を使用".to_owned(),
                SearchBarAction::Prev => format!(
                    "前の一致 ({})",
                    self.shortcut_text(settings, "find_prev", "Shift+F3")
                ),
                SearchBarAction::Next => format!(
                    "次の一致 ({})",
                    self.shortcut_text(settings, "find_next", "F3")
                ),
                SearchBarAction::Close => "検索を閉じる".to_owned(),
            },
            HoverKey::CodeCopy => "コードをコピー".to_owned(),
            HoverKey::TaskCheckbox { checked } => task_checkbox_tooltip(checked).to_owned(),
        }
    }

    /// Whether the drawer has anything to show: a directory tree or the
    /// active Markdown document's outline. Opening a single file (or starting
    /// with the welcome tab) must still allow the outline to be opened even
    /// when no folder root is configured.
    pub(crate) fn sidebar_available(&self) -> bool {
        self.tree_root.is_some()
            || self
                .tabs
                .active()
                .is_some_and(|tab| tab.kind == TabKind::Markdown)
    }

    /// Open/close the drawer. Inert when there is neither a tree nor an
    /// outline to show.
    pub(crate) fn toggle_sidebar(&mut self) {
        if !self.sidebar_available() {
            return;
        }
        // Toggling changes the body width (and therefore line wrapping); a
        // motion anchored in the old layout would jump when it resumes.
        self.cancel_scroll_motion();
        self.sidebar_open = toggled_sidebar_state(self.sidebar_open);
        // Opening without a folder root can only show the outline.
        if self.sidebar_open && self.tree_root.is_none() {
            self.sidebar_mode = SidebarMode::Outline;
        }
        self.splitter_drag = false;
        self.context_menu = None;
        self.hover = None;
        self.tooltip_visible = false;
        self.clear_selection();
        self.clamp_scroll();
        self.clamp_tree_scroll();
    }

    /// Width actually occupied by the drawer (0 while closed / unavailable).
    pub(crate) fn sidebar_visible_width(&self) -> f32 {
        if self.sidebar_available() && self.sidebar_open {
            self.clamped_sidebar_width()
        } else {
            0.0
        }
    }

    pub(crate) fn search_bar_height(&self) -> f32 {
        if self.search.open {
            self.search_style.height
        } else {
            0.0
        }
    }

    pub(crate) fn content_rect(&self) -> Rect {
        let (width, height) = (self.ui_width(), self.ui_height());
        let sidebar = self.sidebar_visible_width();
        let splitter = if self.sidebar_available() && self.sidebar_open {
            self.splitter_width()
        } else {
            0.0
        };
        let x = sidebar + splitter;
        let y = self.body_top();
        let h = (height - y - self.search_bar_height()).max(1.0);
        Rect::new(x, y, (width - x).max(1.0), h)
    }

    pub(crate) fn sidebar_rect(&self) -> Rect {
        let height = self.ui_height();
        let y = self.body_top();
        let width = self.sidebar_visible_width();
        Rect::new(0.0, y, width, (height - y).max(0.0))
    }

    /// The sidebar area below the "ファイル / 目次" switcher.
    pub(crate) fn sidebar_content_rect(&self) -> Rect {
        sidebar_content_rect(self.sidebar_rect(), self.sidebar_style)
    }

    pub(crate) fn splitter_rect(&self) -> Rect {
        let height = self.ui_height();
        let y = self.body_top();
        let x = self.sidebar_visible_width();
        let width = if self.sidebar_available() && self.sidebar_open {
            self.splitter_width()
        } else {
            0.0
        };
        Rect::new(x, y, width, (height - y).max(1.0))
    }

    pub(crate) fn search_rect(&self) -> Rect {
        let (width, height) = (self.ui_width(), self.ui_height());
        let h = self.search_bar_height();
        let x = self.content_rect().x;
        Rect::new(x, height - h, (width - x).max(1.0), h)
    }

    /// Size of the document body (window minus tab bar, sidebar and search bar).
    pub(crate) fn content_size(&self) -> (f32, f32) {
        let rect = self.content_rect();
        (rect.width, rect.height)
    }

    /// Measured monospace cell width from the latest redraw, when available.
    pub(crate) fn measured_mono_cell_w(&self) -> Option<f32> {
        (self.mono_cell_w.is_finite() && self.mono_cell_w > 0.0).then_some(self.mono_cell_w)
    }

    pub(crate) fn request_redraw(&self) {
        self.window.request_redraw();
    }

    pub(crate) fn update_title(&self) {
        let title = match self.tabs.active() {
            Some(tab) => format!("{} \u{2014} qmdv", tab.display_title()),
            // The recent list itself is the window content at startup.
            None if self.show_recent => format!("{RECENT_VIEW_TITLE} \u{2014} qmdv"),
            None => "qmdv".to_owned(),
        };
        self.window.set_title(&title);
    }

    pub(crate) fn tab_items(&self) -> Vec<TabBarItem> {
        let mut cache = self.tab_items_cache.borrow_mut();
        cache.refresh(&self.tabs);
        let active = self.tabs.active_id();
        cache
            .rows
            .iter()
            .map(|(id, title, updated, error)| TabBarItem {
                title: Arc::clone(title),
                active: Some(*id) == active,
                updated: *updated,
                error: *error,
            })
            .collect()
    }

    pub(crate) fn max_scroll(&mut self) -> f32 {
        let width = self.content_size().0;
        let Some(id) = self.tabs.active_id() else {
            return 0.0;
        };
        if self
            .tabs
            .tab(id)
            .is_some_and(|tab| tab.kind == TabKind::Image)
        {
            return self
                .image_view_for(id)
                .map(|view| view.max_scroll_y)
                .unwrap_or(0.0);
        }
        if self.tabs.tab(id).is_some_and(|tab| tab.chunked.is_some()) {
            let height = self.chunk_total_height(id).unwrap_or(0.0);
            return (height - self.content_size().1).max(0.0);
        }
        let Some(tab) = self.tabs.tab(id) else {
            return 0.0;
        };
        let height = if tab.kind == TabKind::Code {
            match (tab.code.as_ref(), self.renderers.get_mut(&id)) {
                (Some(code), Some(renderer)) => {
                    renderer.code_total_height(code, width, &self.theme, tab.wrap)
                }
                _ => 0.0,
            }
        } else {
            match self.renderers.get_mut(&id) {
                Some(renderer) => renderer.total_height(&tab.document, width, &self.theme),
                None => 0.0,
            }
        };
        (height - self.content_size().1).max(0.0)
    }

    /// Total scroll height of a chunked tab (lazily initializing estimates).
    pub(crate) fn chunk_total_height(&mut self, id: TabId) -> Option<f32> {
        let width = self.content_size().0;
        let (chunked, hash) = {
            let tab = self.tabs.tab(id)?;
            (tab.chunked.clone()?, tab.content_hash)
        };
        let theme = self.theme;
        let wrap = self
            .renderers
            .get(&id)
            .map(|renderer| renderer.wrap_lines())
            .unwrap_or(self.wrap_lines);
        let page_width = self.page_width;
        let hard_breaks = self.hard_breaks;
        let mono = self.measured_mono_cell_w();
        let view = self.chunk_views.entry(id).or_default();
        view.set_mono_cell_w(mono);
        Some(view.total_with_options(&chunked, hash, width, &theme, wrap, page_width, hard_breaks))
    }

    pub(crate) fn clamp_scroll(&mut self) {
        let max = self.max_scroll();
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = tab.scroll_y.clamp(0.0, max);
        }
        // Keep the standalone image pan/zoom clamped after layout changes.
        if let Some(id) = self.tabs.active_id() {
            if self
                .tabs
                .tab(id)
                .is_some_and(|tab| tab.kind == TabKind::Image)
            {
                if let Some(view) = self.image_view_for(id) {
                    if let Some(state) = self.image_views.get_mut(&id) {
                        state.scroll_x = view.scroll_x;
                        state.zoom = view.zoom;
                    }
                }
            }
        }
        // Layout changes (resize, search bar, sidebar) shrink or grow the
        // scroll range under a running motion. Re-anchor its endpoints instead
        // of letting the next tick snap back to a stale coordinate space.
        if let Some(motion) = self.scroll_motion.as_mut() {
            if motion.from.is_finite() {
                motion.from = motion.from.clamp(0.0, max);
            }
            if motion.to.is_finite() {
                motion.to = motion.to.clamp(0.0, max);
            }
        }
    }

    /// Drop any in-flight eased scroll (a direct manipulation or layout change
    /// owns the viewport now).
    pub(crate) fn cancel_scroll_motion(&mut self) {
        self.scroll_motion = None;
    }

    pub(crate) fn scroll_by(&mut self, dy: f32) {
        if !dy.is_finite() {
            return;
        }
        let max = self.max_scroll();
        if self.smooth_scroll {
            let current = self.active_scroll_y();
            // Chain wheel/key steps onto the in-flight target so a burst of
            // wheel notches keeps its speed instead of restarting from the
            // already-eased position.
            let base = self
                .scroll_motion
                .as_ref()
                .map(|motion| motion.to)
                // A wheel reversal must respond from the current position, not
                // keep travelling toward the old target.
                .filter(|to| (*to - current) * dy >= 0.0)
                .unwrap_or(current);
            let to = (base + dy).clamp(0.0, max);
            if (to - current).abs() < 0.01 {
                // Already at the target (for example at an edge): stop instead
                // of animating a motion that cannot move the view.
                self.scroll_motion = None;
                self.mark_scrolled();
                return;
            }
            let now = Instant::now();
            // Pretend the motion started one frame ago and run the first step
            // immediately: otherwise the frame that received the wheel event
            // still draws at 0px and the next tick waits a full 16ms.
            let started = now.checked_sub(SCROLL_MOTION_TICK).unwrap_or(now);
            self.scroll_motion = Some(ScrollMotion {
                from: current,
                to,
                started,
                duration: scroll_motion_duration_for(to - current, self.scale),
                last_tick: started,
            });
            self.mark_scrolled();
            self.advance_scroll_motion(now);
            self.request_redraw();
            return;
        }
        self.scroll_by_instant(dy);
    }

    /// Immediate scroll step with no smooth motion (the old `scroll_by`
    /// behaviour and edge auto-scroll).
    pub(crate) fn scroll_by_instant(&mut self, dy: f32) {
        let max = self.max_scroll();
        let mut new_scroll = None;
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = (tab.scroll_y + dy).clamp(0.0, max);
            new_scroll = Some(tab.scroll_y);
        }
        if let Some(scroll) = new_scroll {
            self.extend_focus_for_scroll(scroll);
        }
        self.mark_scrolled();
    }

    /// High-resolution trackpad deltas already carry OS inertia; animating
    /// them again feels laggy, so apply them immediately.
    pub(crate) fn scroll_by_trackpad(&mut self, dy: f32) {
        self.scroll_motion = None;
        self.scroll_by_instant(dy);
    }

    /// PageUp / PageDown are discrete jumps. Easing a whole page feels
    /// disorienting, so they stay instant (Arrow keys keep the easing).
    pub(crate) fn scroll_page(&mut self, dy: f32) {
        self.scroll_motion = None;
        self.scroll_by_instant(dy);
    }

    /// Jump the body to an absolute scroll offset (scrollbar clicks/drags).
    pub(crate) fn set_body_scroll(&mut self, scroll: f32) {
        if !scroll.is_finite() {
            return;
        }
        // A scrollbar drag/click is a direct manipulation: it must win over an
        // in-flight eased motion.
        self.scroll_motion = None;
        let max = self.max_scroll();
        let mut new_scroll = None;
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = scroll.clamp(0.0, max);
            new_scroll = Some(tab.scroll_y);
        }
        if let Some(scroll) = new_scroll {
            self.extend_focus_for_scroll(scroll);
        }
        self.mark_scrolled();
    }

    /// Advance the active tab's smooth scroll motion.
    ///
    /// Returns the next timer deadline while the motion is still running, or
    /// `None` once it settles. A redraw is requested only when the offset
    /// actually changes, so a motion pinned at an edge does not spin.
    pub(crate) fn advance_scroll_motion(&mut self, now: Instant) -> Option<Instant> {
        let mut motion = self.scroll_motion?;
        let max = self.max_scroll();
        let to = motion.to.clamp(0.0, max);
        let elapsed = now.saturating_duration_since(motion.started);
        let finished = elapsed >= motion.duration;
        // `about_to_wait` runs after every event (including redraws); without
        // this gate the motion would redraw in a tight loop instead of once
        // per 16ms frame.
        // once per 16ms frame.
        if !finished && now < motion.last_tick + SCROLL_MOTION_TICK {
            return Some(motion.last_tick + SCROLL_MOTION_TICK);
        }
        motion.last_tick = now;
        let value = eased_scroll(motion.from, to, elapsed, motion.duration);
        let target = if finished { to } else { value.clamp(0.0, max) };
        let current = self.active_scroll_y();
        if (target - current).abs() > 0.0001 {
            if let Some(tab) = self.tabs.active_mut() {
                tab.scroll_y = target;
            }
            self.extend_focus_for_scroll(target);
            self.mark_scrolled();
            self.request_redraw();
        }
        if finished {
            if let Some(tab) = self.tabs.active_mut() {
                tab.scroll_y = to;
            }
            self.scroll_motion = None;
            return None;
        }
        self.scroll_motion = Some(motion);
        Some(now + SCROLL_MOTION_TICK)
    }

    /// Keep an active drag selection anchored to the pointer after scrolling.
    pub(crate) fn extend_focus_for_scroll(&mut self, scroll_y: f32) {
        if !self.selecting {
            return;
        }
        let Some(point) = self.active_renderer().and_then(|renderer| {
            renderer.document_point_clamped_at_scroll(self.cursor.0, self.cursor.1, scroll_y)
        }) else {
            return;
        };
        self.selection_focus = Some(point);
        self.refresh_selection_cache();
    }

    /// While a drag selection is held outside the body, scroll toward the
    /// pointer. Returns the next timer deadline.
    pub(crate) fn selection_autoscroll_tick(&mut self) -> Option<Instant> {
        if !self.selecting {
            self.selection_autoscroll_last = None;
            return None;
        }
        let now = Instant::now();
        if let Some(last) = self.selection_autoscroll_last {
            let due = last + Duration::from_millis(16);
            if now < due {
                return Some(due);
            }
        }
        let content = self.content_rect();
        let step = self.theme.line_height_for(self.theme.base_font_size) * 0.6;
        let dy = if self.cursor.1 < content.y {
            -step
        } else if self.cursor.1 > content.y + content.height {
            step
        } else {
            self.selection_autoscroll_last = None;
            return None;
        };
        let before = self.tabs.active().map(|tab| tab.scroll_y).unwrap_or(0.0);
        // Edge auto-scroll is a continuous drag gesture: keep it instant and
        // stop any eased wheel motion so the two cannot fight.
        self.scroll_motion = None;
        self.scroll_by_instant(dy);
        let after = self.tabs.active().map(|tab| tab.scroll_y).unwrap_or(0.0);
        if (after - before).abs() < 0.01 {
            self.selection_autoscroll_last = None;
            return None;
        }
        self.selection_autoscroll_last = Some(now);
        self.request_redraw();
        Some(now + Duration::from_millis(16))
    }

    /// Keep the overlay scrollbar visible for a short while after scrolling.
    pub(crate) fn mark_scrolled(&mut self) {
        self.scrollbar_visible_until = Instant::now() + Duration::from_millis(SCROLLBAR_LINGER_MS);
    }

    /// Whether a middle-click autoscroll session is running.
    pub(crate) fn autoscroll_active(&self) -> bool {
        self.autoscroll.is_some()
    }

    /// Begin autoscrolling from `(x, y)` in window physical pixels.
    pub(crate) fn start_autoscroll(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        self.clear_selection();
        self.selecting = false;
        // A middle-click starts a new scroll session; drop any eased wheel
        // motion so the two do not fight.
        self.scroll_motion = None;
        let now = Instant::now();
        self.autoscroll = Some(Autoscroll {
            anchor: (x, y),
            last_tick: now,
            started_at: now,
            middle_held: true,
            moved: false,
        });
        self.hover = None;
        self.tooltip_visible = false;
        self.search_hover = None;
        self.recent_hover = None;
        self.apply_cursor(CursorIcon::Default);
    }

    /// Stop autoscrolling. Returns `true` when a session was active.
    pub(crate) fn stop_autoscroll(&mut self) -> bool {
        self.autoscroll.take().is_some()
    }

    /// Advance the autoscroll integration. Returns the next timer deadline
    /// while a session is active (used to drive `ControlFlow::WaitUntil`).
    ///
    /// A redraw is requested only when the scroll offset actually moved: at an
    /// edge the velocity can stay non-zero while the view is pinned, and an
    /// unconditional redraw would spin the CPU at 60 fps for nothing.
    pub(crate) fn autoscroll_tick(&mut self, now: Instant) -> Option<Instant> {
        let mut session = self.autoscroll?;
        let due = session.last_tick + AUTOSCROLL_TICK;
        if now < due {
            return Some(due);
        }
        // Cap the step so a suspended process does not jump on resume.
        let dt = now
            .saturating_duration_since(session.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        session.last_tick = now;
        self.autoscroll = Some(session);
        let velocity = autoscroll_velocity(
            self.cursor.1 - session.anchor.1,
            self.scale,
            self.autoscroll_speed,
        );
        if velocity != 0.0 {
            let max = self.max_scroll();
            let current = self.active_scroll_y();
            let (next, moved) = autoscroll_step(current, max, velocity, dt);
            if moved {
                self.set_active_scroll(next);
                self.request_redraw();
            }
        }
        Some(now + AUTOSCROLL_TICK)
    }

    /// Scroll offset of the active tab (0 without a tab).
    pub(crate) fn active_scroll_y(&self) -> f32 {
        self.tabs.active().map(|tab| tab.scroll_y).unwrap_or(0.0)
    }

    /// Move the active tab to an absolute scroll offset without touching the
    /// overlay-scrollbar linger timer.
    pub(crate) fn set_active_scroll(&mut self, scroll: f32) {
        if !scroll.is_finite() {
            return;
        }
        // Autoscroll / edge scrolling drives the offset directly.
        self.scroll_motion = None;
        self.clear_selection();
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = scroll;
        }
        self.mark_scrolled();
    }

    /// The overlay scrollbar for the active tab, if the content overflows.
    pub(crate) fn scrollbar_geometry(&mut self) -> Option<ScrollbarGeometry> {
        let rect = self.content_rect();
        let total = self.total_height_current();
        let scroll_y = self.tabs.active().map(|tab| tab.scroll_y).unwrap_or(0.0);
        ScrollbarGeometry::compute_with_width(
            total,
            rect.height,
            scroll_y,
            rect,
            self.scrollbar_width(),
        )
    }

    pub(crate) fn scrollbar_visible(&self) -> bool {
        self.scrollbar_drag.is_some()
            || self.scrollbar_hover
            || Instant::now() < self.scrollbar_visible_until
    }

    /// Expire the linger timer: returns the next deadline or redraws to hide
    /// a scrollbar whose timer just ran out.
    pub(crate) fn scrollbar_tick(&mut self) -> Option<Instant> {
        if self.scrollbar_hover || self.scrollbar_drag.is_some() {
            return None;
        }
        let now = Instant::now();
        if now < self.scrollbar_visible_until {
            return Some(self.scrollbar_visible_until);
        }
        if self.scrollbar_drawn {
            self.scrollbar_drawn = false;
            self.request_redraw();
        }
        None
    }

    pub(crate) fn max_tree_scroll(&self) -> f32 {
        let height = match self.sidebar_mode {
            SidebarMode::Tree => self.sidebar.content_height(self.sidebar_style.row_height),
            SidebarMode::Outline => {
                let rows = self
                    .tabs
                    .active()
                    .filter(|tab| tab.kind == TabKind::Markdown)
                    .map(|tab| match &tab.chunked {
                        Some(chunked) => chunked.headings().len(),
                        None => tab.document.heading_count(),
                    })
                    .unwrap_or(0);
                rows as f32 * self.sidebar_style.row_height
            }
        };
        (height - self.sidebar_content_rect().height).max(0.0)
    }

    /// Switch the sidebar between the file tree and the document outline.
    /// When the drawer is closed, the outline command opens it directly.
    pub(crate) fn toggle_sidebar_mode(&mut self) {
        if !self.sidebar_available() {
            return;
        }
        if !self.sidebar_open {
            // The body width changes when the drawer opens.
            self.cancel_scroll_motion();
            self.clear_selection();
            self.sidebar_open = true;
            self.sidebar_mode = SidebarMode::Outline;
            self.clamp_scroll();
        } else {
            self.sidebar_mode = match self.sidebar_mode {
                SidebarMode::Tree => SidebarMode::Outline,
                SidebarMode::Outline => SidebarMode::Tree,
            };
        }
        self.tree_scroll = 0.0;
        self.clamp_tree_scroll();
    }

    /// Outline heading at the current reading position.
    ///
    /// Shared by the outline sidebar (active row) and the floating chapter
    /// pill, so both always agree on the current chapter.
    pub(crate) fn active_outline(&mut self) -> ActiveOutline {
        let Some(id) = self.tabs.active_id() else {
            return ActiveOutline::default();
        };
        let width = self.content_size().0;
        let theme = self.theme;
        let (chunked, hash, scroll_y) = match self.tabs.tab(id) {
            Some(tab) if tab.kind == TabKind::Markdown => {
                (tab.chunked.clone(), tab.content_hash, tab.scroll_y)
            }
            _ => return ActiveOutline::default(),
        };
        let target = scroll_y + SCROLL_MARGIN * self.scale;

        if let Some(chunked) = chunked {
            if chunked.headings().is_empty() {
                return ActiveOutline::default();
            }
            let wrap = self
                .renderers
                .get(&id)
                .map(|renderer| renderer.wrap_lines())
                .unwrap_or(self.wrap_lines);
            let page_width = self.page_width;
            let hard_breaks = self.hard_breaks;
            let mono = self.measured_mono_cell_w();
            let view = self.chunk_views.entry(id).or_default();
            view.set_mono_cell_w(mono);
            view.ensure_with_options(&chunked, hash, width, &theme, wrap, page_width, hard_breaks);
            // Compute the section offsets once (O(headings), not O(headings ×
            // sections) as the previous per-row summation was).
            let tops = view.cumulative_tops_cached();
            // Only headings in or before the visible section can be active.
            // Walking backwards means the usual case inspects one or two
            // headings instead of O(headings × blocks in every cached section).
            let section = view.section_at_y(target);
            let end = chunked
                .headings()
                .partition_point(|heading| heading.section <= section);
            let mut active = None;
            for index in (0..end).rev() {
                let top = view
                    .heading_top_in_with_options(
                        &chunked,
                        index,
                        width,
                        &theme,
                        wrap,
                        tops.as_ref(),
                        page_width,
                        hard_breaks,
                    )
                    .unwrap_or(0.0);
                if top <= target {
                    active = Some(index);
                    break;
                }
            }
            let text = active.map(|index| chunked.headings()[index].text.clone());
            let (top, height) = active
                .and_then(|index| {
                    view.heading_span_in_with_options(
                        &chunked,
                        index,
                        width,
                        &theme,
                        wrap,
                        tops.as_ref(),
                        page_width,
                        hard_breaks,
                    )
                })
                .map(|(top, height)| (Some(top), height))
                .unwrap_or((None, 0.0));
            return ActiveOutline {
                index: active,
                text,
                top,
                height,
            };
        }

        let Some(tab) = self.tabs.tab(id) else {
            return ActiveOutline::default();
        };
        if tab.document.outline().is_empty() {
            return ActiveOutline::default();
        }
        let Some(renderer) = self.renderers.get_mut(&id) else {
            return ActiveOutline::default();
        };
        let (active, top, height) =
            match renderer.outline_span_at(&tab.document, width, &theme, target) {
                Some((index, top, height)) => (Some(index), Some(top), height),
                None => (None, None, 0.0),
            };
        let text = active.map(|index| tab.document.outline()[index].text.clone());
        ActiveOutline {
            index: active,
            text,
            top,
            height,
        }
    }

    /// Outline rows for the active tab (empty for code/error tabs).
    ///
    /// `active` is the already-computed index from [`WindowState::active_outline`],
    /// so the badge and the sidebar share one scan per frame.
    ///
    /// Heading text lives in a per-document [`OutlineCache`]; every frame only
    /// clones the cached `Arc<str>` handles and sets the active flag. A document
    /// with thousands of headings therefore performs no string allocations.
    pub(crate) fn outline_rows(&mut self, active: Option<usize>) -> Vec<OutlineRow> {
        let Some(id) = self.tabs.active_id() else {
            return Vec::new();
        };
        let Some(tab) = self.tabs.tab(id) else {
            return Vec::new();
        };
        if tab.kind != TabKind::Markdown {
            return Vec::new();
        }
        let content_hash = tab.content_hash;
        let chunked = tab.chunked.is_some();
        let cache_hit = self
            .outline_cache
            .as_ref()
            .is_some_and(|cache| cache.matches(id, content_hash, chunked));
        if !cache_hit {
            let rows: Vec<OutlineRow> = if let Some(chunked) = &tab.chunked {
                chunked
                    .headings()
                    .iter()
                    .map(|heading| OutlineRow {
                        text: Arc::from(heading.text.as_str()),
                        depth: heading.level.saturating_sub(1),
                        active: false,
                    })
                    .collect()
            } else {
                tab.document
                    .outline()
                    .iter()
                    .map(|item| OutlineRow {
                        text: Arc::from(item.text.as_str()),
                        depth: item.level.saturating_sub(1),
                        active: false,
                    })
                    .collect()
            };
            self.outline_cache = Some(OutlineCache {
                tab: id,
                content_hash,
                chunked,
                rows: rows.into(),
            });
        }
        let mut rows = self
            .outline_cache
            .as_ref()
            .map(|cache| cache.rows.to_vec())
            .unwrap_or_default();
        if let Some(index) = active {
            if let Some(row) = rows.get_mut(index) {
                row.active = true;
            }
        }
        rows
    }

    /// Outline target at window-space `y` (block or chunk heading index).
    pub(crate) fn outline_target_at(&self, y: f32) -> Option<OutlineTarget> {
        let tab = self.tabs.active()?;
        if tab.kind != TabKind::Markdown {
            return None;
        }
        let (count, chunked) = match &tab.chunked {
            Some(chunked) => (chunked.headings().len(), true),
            None => (tab.document.outline().len(), false),
        };
        let index = outline_row_at(
            y,
            self.sidebar_content_rect().y,
            self.tree_scroll,
            self.sidebar_style.row_height,
            count,
        )?;
        if chunked {
            Some(OutlineTarget::Chunk(index))
        } else {
            tab.document
                .outline()
                .get(index)
                .map(|item| OutlineTarget::Block(item.block))
        }
    }

    /// Jump to an outline row (parsed document block or chunked heading).
    pub(crate) fn scroll_to_outline(&mut self, target: OutlineTarget) {
        match target {
            OutlineTarget::Block(index) => self.scroll_to_block(index),
            OutlineTarget::Chunk(index) => self.scroll_to_chunk_heading(index),
        }
    }

    /// Scroll to a heading of the active chunked tab.
    pub(crate) fn scroll_to_chunk_heading(&mut self, index: usize) {
        let Some(id) = self.tabs.active_id() else {
            return;
        };
        let width = self.content_size().0;
        let theme = self.theme;
        let (chunked, hash) = match self.tabs.tab(id) {
            Some(tab) => match &tab.chunked {
                Some(chunked) => (chunked.clone(), tab.content_hash),
                None => return,
            },
            None => return,
        };
        let wrap = self
            .renderers
            .get(&id)
            .map(|renderer| renderer.wrap_lines())
            .unwrap_or(self.wrap_lines);
        let page_width = self.page_width;
        let hard_breaks = self.hard_breaks;
        let mono = self.measured_mono_cell_w();
        let view = self.chunk_views.entry(id).or_default();
        view.set_mono_cell_w(mono);
        view.ensure_with_options(&chunked, hash, width, &theme, wrap, page_width, hard_breaks);
        let Some(top) = view.prepare_heading_with_options(
            &chunked,
            index,
            width,
            &theme,
            wrap,
            page_width,
            hard_breaks,
        ) else {
            return;
        };
        self.scroll_motion = None;
        self.clear_selection();
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = (top - SCROLL_MARGIN * self.scale).max(0.0);
        }
        self.clamp_scroll();
    }

    /// Scroll so that the top-level block `index` is visible near the top.
    pub(crate) fn scroll_to_block(&mut self, index: usize) {
        let Some(id) = self.tabs.active_id() else {
            return;
        };
        let width = self.content_size().0;
        let Some(tab) = self.tabs.tab(id) else {
            return;
        };
        let Some(renderer) = self.renderers.get_mut(&id) else {
            return;
        };
        let top = renderer.block_top(&tab.document, index, width, &self.theme);
        if let Some(top) = top {
            self.scroll_motion = None;
            self.clear_selection();
            if let Some(tab) = self.tabs.active_mut() {
                tab.scroll_y = (top - SCROLL_MARGIN * self.scale).max(0.0);
            }
            self.clamp_scroll();
        }
    }

    /// Scroll to an in-document anchor (`#slug` or a `#fn-N` footnote).
    pub(crate) fn scroll_to_fragment(&mut self, fragment: &str) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        if let Some(chunked) = tab.chunked.clone() {
            if !fragment.starts_with("fn-") {
                if let Some(index) = chunked
                    .headings()
                    .iter()
                    .position(|heading| heading.matches(fragment))
                {
                    self.scroll_to_chunk_heading(index);
                }
            }
            return;
        }
        let target = if let Some(number) = fragment.strip_prefix("fn-") {
            number
                .parse::<usize>()
                .ok()
                .and_then(|number| tab.document.footnote_index(number))
        } else {
            tab.document.find_heading(fragment)
        };
        if let Some(index) = target {
            self.scroll_to_block(index);
        }
    }

    /// Link destination under a window-space point (logical pixels).
    pub(crate) fn link_at(&self, x: f32, y: f32) -> Option<String> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)?.link_at(x, y)
    }

    /// `<details>` block id under a window-space point.
    pub(crate) fn details_at(&self, x: f32, y: f32) -> Option<usize> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)?.details_at(x, y)
    }

    /// Whether the active tab is a local file-backed Markdown document that
    /// can persist checkbox toggles.
    pub(crate) fn task_checkbox_available(&self) -> bool {
        self.tabs.active().is_some_and(|tab| {
            tab.kind == TabKind::Markdown
                && tab.path.is_some()
                && tab.error.is_none()
                && !tab.loading
                && !tab.placeholder
        })
    }

    /// Task-list checkbox `(byte_offset, checked)` under a window-space point,
    /// only for file-backed local Markdown tabs (Welcome / Error / Code /
    /// Image tabs are read-only / not editable).
    pub(crate) fn task_checkbox_at(&self, x: f32, y: f32) -> Option<(usize, bool)> {
        if !self.task_checkbox_available() {
            return None;
        }
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)?.task_checkbox_at(x, y)
    }

    /// Source text of the Markdown code block whose stable id is `block`.
    ///
    /// Chunked documents look the id up in the currently rendered slice; full
    /// documents use the parsed AST directly.
    pub(crate) fn code_block_text(&self, block: usize) -> Option<String> {
        let id = self.tabs.active_id()?;
        // A stale `ChunkView` can survive a reload that shrank the file below
        // the chunk threshold; only consult it while the tab is chunked.
        let chunked = self.tabs.tab(id).is_some_and(|tab| tab.chunked.is_some());
        if chunked {
            if let Some(composite) = self
                .chunk_views
                .get(&id)
                .and_then(|view| view.composite.as_ref())
            {
                if let Some(text) = composite.doc.code_block_text(block) {
                    return Some(text.to_owned());
                }
            }
        }
        self.tabs
            .active()?
            .document
            .code_block_text(block)
            .map(str::to_owned)
    }

    /// Markdown code-block copy target under a window-space point (block id).
    pub(crate) fn code_copy_at(&self, x: f32, y: f32) -> Option<usize> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)?.code_copy_at(x, y)
    }

    /// Toggle a disclosure block (per-tab state lives in the parsed document).
    pub(crate) fn toggle_details(&mut self, block_id: usize) -> bool {
        let Some(id) = self.tabs.active_id() else {
            return false;
        };
        let Some(tab) = self.tabs.tab_mut(id) else {
            return false;
        };
        if tab.chunked.is_some() {
            // `<details>` blocks in a chunked document live in the temporary
            // visible-section AST; keep the read-only behaviour rather than
            // rebuilding and losing the open state on scroll.
            return false;
        }
        if tab.document.toggle_details(block_id).is_none() {
            return false;
        }
        if let Some(renderer) = self.renderers.get_mut(&id) {
            // Open/closed changes the block heights; drop the measurements and
            // snapshot, but keep the code-block highlight cache (token colors
            // do not depend on the disclosure state).
            renderer.clear_layout();
        }
        self.cancel_scroll_motion();
        self.clear_selection();
        self.clamp_scroll();
        true
    }

    /// Point every tab's renderer at its document directory and the shared
    /// image cache. Called when a window is created or a tab is (re)loaded.
    ///
    /// `Renderer::set_media` is a no-op when the context is unchanged, so this
    /// never discards the other tabs' measured heights or snapshots.
    pub(crate) fn sync_media(&mut self, images: &SharedImages) {
        self.images = images.clone();
        for tab in self.tabs.tabs() {
            let Some(renderer) = self.renderers.get_mut(&tab.id) else {
                continue;
            };
            let media = tab.path.as_deref().and_then(Path::parent).map(|dir| {
                MediaContext::with_load_remote_images(
                    dir.to_path_buf(),
                    images.clone(),
                    self.load_remote_images,
                )
            });
            renderer.set_media(media);
        }
    }

    pub(crate) fn clamp_tree_scroll(&mut self) {
        let max = self.max_tree_scroll();
        self.tree_scroll = self.tree_scroll.clamp(0.0, max);
    }

    pub(crate) fn tree_scroll_by(&mut self, dy: f32) {
        let max = self.max_tree_scroll();
        self.tree_scroll = (self.tree_scroll + dy).clamp(0.0, max);
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_anchor = None;
        self.selection_focus = None;
        self.whole_document_selected = false;
        self.selecting = false;
        self.pending_body_action = None;
    }

    pub(crate) fn sync_tree_selection(&mut self) {
        // Without a tree root the drawer only shows the outline; focusing the
        // active file would scan (and root) a directory the user never opened.
        if self.tree_root.is_some() {
            if let Some(path) = self.tabs.active().and_then(|tab| tab.path.clone()) {
                self.sidebar.focus_path(&path);
            }
        }
        self.clamp_tree_scroll();
    }

    /// Switch the sidebar to a new root directory, keeping every open tab and
    /// its file watcher untouched. The active file stays selected only when it
    /// lives inside the new tree (focusing an outside path would switch the
    /// root straight back).
    pub(crate) fn set_tree_root(&mut self, root: PathBuf) {
        // The drawer opens and the body width changes.
        self.cancel_scroll_motion();
        self.tree_root = Some(root.clone());
        self.sidebar.set_root(root);
        self.sidebar_open = true;
        self.show_recent = false;
        self.sidebar_mode = SidebarMode::Tree;
        self.tree_scroll = 0.0;
        if let Some(path) = self.tabs.active().and_then(|tab| tab.path.clone()) {
            if path_starts_with(&path, self.sidebar.root()) {
                self.sidebar.focus_path(&path);
            }
        }
        self.clamp_tree_scroll();
        // Leaving the recent view with no tab changes the "qmdv" fallback title.
        self.update_title();
    }

    /// Called after the active tab changes (activate/select/close/open).
    pub(crate) fn on_active_changed(&mut self) {
        // Autoscroll belongs to the previous tab's content; activating any tab
        // (including the Welcome tab) dismisses the recent-access overlay.
        self.autoscroll = None;
        self.scroll_motion = None;
        self.image_drag = None;
        clear_hscroll_interaction(&mut self.hscroll_drag, &mut self.hscroll_hover);
        self.show_recent = false;
        self.clear_selection();
        self.sync_tree_selection();
        // The search index belongs to the previous document. Release it; an
        // open bar rebuilds it for the newly active tab, a closed bar keeps
        // only the query and rebuilds lazily when F3 is pressed.
        self.search.invalidate();
        if self.search.open {
            self.refresh_search();
        }
        self.release_inactive_snapshots();
        self.clamp_scroll();
    }

    /// Drop the per-line layout snapshot *and* the code-block highlight cache
    /// of tabs that are not visible. The measured height cache is kept, so
    /// re-activating a tab is still cheap; its code highlighter is rebuilt on
    /// the next activation.
    pub(crate) fn release_inactive_snapshots(&mut self) {
        let active = self.tabs.active_id();
        for (id, renderer) in self.renderers.iter_mut() {
            if Some(*id) != active {
                renderer.release_inactive();
            }
        }
        self.code_highlights.retain(|tab, _| Some(*tab) == active);
    }

    pub(crate) fn total_height_current(&mut self) -> f32 {
        let width = self.content_size().0;
        let Some(id) = self.tabs.active_id() else {
            return 0.0;
        };
        if self
            .tabs
            .tab(id)
            .is_some_and(|tab| tab.kind == TabKind::Image)
        {
            return self
                .image_view_for(id)
                .map(|view| view.viewport.height + view.max_scroll_y)
                .unwrap_or(self.content_size().1);
        }
        if self.tabs.tab(id).is_some_and(|tab| tab.chunked.is_some()) {
            return self.chunk_total_height(id).unwrap_or(0.0);
        }
        let Some(tab) = self.tabs.tab(id) else {
            return 0.0;
        };
        let Some(renderer) = self.renderers.get_mut(&id) else {
            return 0.0;
        };
        if tab.kind == TabKind::Code {
            tab.code
                .as_ref()
                .map(|code| renderer.code_total_height(code, width, &self.theme, tab.wrap))
                .unwrap_or(0.0)
        } else {
            renderer.total_height(&tab.document, width, &self.theme)
        }
    }

    pub(crate) fn apply_theme(&mut self) {
        self.dark = resolve_theme_dark(self.theme_mode, &self.custom_theme, self.os_dark);
        let mut theme = Theme::for_dark(self.dark);
        if self.theme_mode == ThemeMode::Custom {
            apply_custom_colors(&mut theme, &self.custom_theme);
        }
        // The theme metrics are physical pixels: body font follows zoom × DPI.
        apply_physical_metrics(
            &mut theme,
            self.font_size,
            self.font_weight,
            self.zoom,
            self.scale,
        );
        let dark_changed = self.theme.dark != theme.dark;
        self.theme = theme;
        self.toolbar_style = ToolbarStyle::from_theme(&theme);
        self.tab_style = TabBarStyle::from_theme(&theme);
        self.sidebar_style = SidebarStyle::from_theme(&theme);
        self.search_style = SearchBarStyle::from_theme(&theme);
        self.context_menu = None;
        for renderer in self.renderers.values_mut() {
            renderer.reset();
        }
        // Token colors are theme-specific; only a light/dark switch discards
        // highlight jobs (zoom keeps them, only the glyph size changes).
        if dark_changed {
            self.code_highlights.clear();
        }
        // Theme / font / zoom metrics changed: a running eased motion is in the
        // old coordinate space.
        self.cancel_scroll_motion();
        self.clear_selection();
        self.clamp_scroll();
        self.clamp_tree_scroll();
    }

    /// Re-read the window scale (real DPI or the `QMDV_FORCE_SCALE` debug
    /// override). Returns `true` when the scale changed, so the caller can drop
    /// glyph rasters shaped for the old physical size.
    pub(crate) fn refresh_scale(&mut self) -> bool {
        let scale = effective_scale(self.window.scale_factor() as f32);
        // Compare against the scale the last frame was laid out for: this also
        // catches changes that arrive between two `ScaleFactorChanged` events.
        let changed = (scale - self.last_scale).abs() > 0.0005;
        if changed {
            self.set_scale(scale);
        } else {
            self.scale = scale;
        }
        self.last_scale = scale;
        changed
    }

    /// Move the physical coordinate space to `new_scale`, keeping the visible
    /// document position and the drawer width identical on screen.
    pub(crate) fn set_scale(&mut self, new_scale: f32) {
        if !new_scale.is_finite() || new_scale <= 0.0 {
            return;
        }
        let ratio = dpi_ratio(new_scale, self.scale);
        self.scale = new_scale;
        // Every tab (not only the active one) keeps its relative position.
        rescale_tab_scrolls(&mut self.tabs, ratio);
        for view in self.image_views.values_mut() {
            view.scroll_x *= ratio;
        }
        self.tree_scroll *= ratio;
        // `ScaleFactorChanged` can arrive before the matching `Resized`, so the
        // physical window size here may still be the old one. Rescale now and
        // let `redraw` / `Resized` clamp the drawer once the new width is known.
        if self.sidebar_width.is_finite() {
            self.sidebar_width = (self.sidebar_width * ratio).max(0.0);
        } else {
            self.sidebar_width = SIDEBAR_DEFAULT_WIDTH * new_scale;
        }
        self.clear_selection();
        self.splitter_drag = false;
        self.scrollbar_drag = None;
        // The motion's from/to are in the old physical scale.
        self.scroll_motion = None;
        // Rebuild the theme / UI styles for the new physical metrics and drop
        // every height cache (fonts, margins and scroll sizes all changed).
        self.apply_theme();
        self.last_scale = new_scale;
    }

    /// Radius of the middle-click autoscroll indicator in physical pixels.
    pub(crate) fn autoscroll_indicator_radius(&self) -> f32 {
        AUTOSCROLL_INDICATOR_RADIUS * self.scale
    }

    /// Adopt new settings values (the app owns the canonical copy).
    ///
    /// `appearance` is false for changes that do not affect layout or colors
    /// (e.g. the wheel scroll amount) so the expensive cache reset is skipped.
    pub(crate) fn set_settings(&mut self, settings: &Settings, appearance: bool) {
        self.scroll_lines = settings.scroll_lines;
        self.autoscroll_speed = settings.autoscroll_speed;
        self.smooth_scroll = settings.smooth_scroll;
        if !self.smooth_scroll {
            // Turning the animation off must not leave a motion running.
            self.scroll_motion = None;
        }
        // Toggling hidden files refreshes the directory tree immediately.
        if self.sidebar.show_hidden() != settings.show_hidden_files
            && self.sidebar.set_show_hidden(settings.show_hidden_files)
        {
            self.clamp_tree_scroll();
        }
        // `wrap_lines` applies to every open Markdown and code tab at once.
        if self.wrap_lines != settings.wrap_lines {
            self.wrap_lines = settings.wrap_lines;
            self.tabs.set_wrap_default(settings.wrap_lines);
            self.apply_wrap_lines(settings.wrap_lines);
        }
        // Page width / hard breaks re-layout Markdown and invalidate the
        // chunked section height caches.
        if self.page_width != settings.page_width || self.hard_breaks != settings.hard_breaks {
            self.page_width = settings.page_width;
            self.hard_breaks = settings.hard_breaks;
            self.apply_page_layout_options();
        }
        // Tab stop width re-expands tabs in code views and fenced code blocks.
        let tab_width = sanitize_tab_width(settings.tab_width);
        if self.tab_width != tab_width {
            self.tab_width = tab_width;
            for renderer in self.renderers.values_mut() {
                renderer.set_tab_width(tab_width);
            }
            self.code_highlights.clear();
            self.chunk_views.clear();
            self.cancel_scroll_motion();
            self.clear_selection();
            self.clamp_scroll();
        }
        // Remote image loading changes placeholder/image sizes in every tab.
        if self.load_remote_images != settings.load_remote_images {
            self.load_remote_images = settings.load_remote_images;
            for renderer in self.renderers.values_mut() {
                renderer.set_load_remote_images(settings.load_remote_images);
            }
            self.chunk_views.clear();
            self.cancel_scroll_motion();
            self.clear_selection();
            self.clamp_scroll();
        }
        let dark = resolve_theme_dark(settings.theme, &settings.custom_theme, self.os_dark);
        let changed = appearance
            || self.theme_mode != settings.theme
            || self.custom_theme != settings.custom_theme
            || (self.font_size - settings.font_size).abs() > f32::EPSILON
            || self.font_weight != settings.font_weight
            || self.dark != dark;
        self.theme_mode = settings.theme;
        self.custom_theme = settings.custom_theme.clone();
        self.font_size = settings.font_size;
        self.font_weight = settings.font_weight;
        if changed {
            self.apply_theme();
        }
    }

    pub(crate) fn apply_os_theme(&mut self, dark: bool) {
        self.os_dark = dark;
        if self.theme_mode == ThemeMode::System && self.dark != dark {
            self.apply_theme();
        }
    }

    /// Open/close the settings overlay.
    pub(crate) fn toggle_settings_panel(&mut self) {
        // The overlay is modal: an active autoscroll / eased scroll would keep
        // moving the body behind it.
        self.stop_autoscroll();
        self.cancel_scroll_motion();
        self.settings_open = !self.settings_open;
        self.settings_capture = None;
        self.settings_scroll_drag = None;
        self.context_menu = None;
        self.hover = None;
        self.tooltip_visible = false;
        if self.settings_open {
            self.settings_scroll = 0.0;
            self.clear_selection();
            clear_hscroll_interaction(&mut self.hscroll_drag, &mut self.hscroll_hover);
        }
    }

    pub(crate) fn settings_panel(&self, settings: &Settings) -> SettingsPanel {
        let (width, height) = (self.ui_width(), self.ui_height());
        SettingsPanel::compute(width, height, &self.theme, settings, self.settings_scroll)
    }

    /// Apply a new zoom, keeping the document fraction at the viewport center.
    /// Returns `true` when the zoom actually changed (the caller can then drop
    /// the glyph cache, whose sizes are all for the old scale).
    pub(crate) fn set_zoom(&mut self, zoom: f32) -> bool {
        let zoom = ((zoom / ZOOM_STEP).round() * ZOOM_STEP).clamp(ZOOM_MIN, ZOOM_MAX);
        if (zoom - self.zoom).abs() < 0.001 {
            return false;
        }
        let viewport_before = self.content_size().1;
        let before = self.total_height_current();
        let scroll = self.tabs.active().map(|tab| tab.scroll_y).unwrap_or(0.0);

        self.zoom = zoom;
        self.apply_theme();

        // The search bar scales with the zoom too, so the viewport height may
        // change: the anchor must use the *post-zoom* viewport and height.
        let viewport_after = self.content_size().1;
        let after = self.total_height_current();
        let target = zoom_anchor(scroll, viewport_before, before, viewport_after, after);
        // The anchor jump replaces any in-flight eased motion.
        self.scroll_motion = None;
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = target;
        }
        self.clamp_scroll();
        true
    }

    pub(crate) fn zoom_in(&mut self) -> bool {
        self.set_zoom(self.zoom + ZOOM_STEP)
    }

    pub(crate) fn zoom_out(&mut self) -> bool {
        self.set_zoom(self.zoom - ZOOM_STEP)
    }

    pub(crate) fn reset_zoom(&mut self) -> bool {
        self.set_zoom(1.0)
    }

    // ------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------

    /// Build a searchable text index for the active tab.
    ///
    /// Markdown tabs use the document projection; code tabs search their raw
    /// line text so the code viewer is searchable too.
    pub(crate) fn search_index(&self) -> Option<TextIndex> {
        let tab = self.tabs.active()?;
        if let Some(chunked) = &tab.chunked {
            // Reuse the Arc; giant CJK documents skip the folded copy (which
            // can be several times the source) and match case-sensitively.
            if chunked.len() > 1024 * 1024 && !chunked.source().is_ascii() {
                return Some(TextIndex::from_shared_plain(chunked.shared_source()));
            }
            return Some(TextIndex::from_shared(chunked.shared_source()));
        }
        match tab.kind {
            TabKind::Code => tab
                .code
                .as_ref()
                .map(|code| TextIndex::from_text(code.text())),
            _ => Some(text_index(&tab.document)),
        }
    }

    pub(crate) fn refresh_search(&mut self) {
        let index = self.search_index();
        self.search.refresh_index(index);
    }

    /// Build the active tab's search index if it was released (F3 after tab
    /// switch / after the bar was closed).
    pub(crate) fn ensure_search_index(&mut self) {
        if self.search.index.is_some() {
            return;
        }
        let needs_source_index = self
            .tabs
            .active()
            .is_some_and(|tab| tab.kind == TabKind::Code || tab.chunked.is_some());
        if needs_source_index {
            let index = self.search_index();
            self.search.refresh_index(index);
        } else {
            let document = self.tabs.active().map(|tab| &tab.document);
            self.search.ensure_index(document);
        }
    }

    /// Replace the per-tab code-wrap toggle (Alt+Z). The command now edits
    /// `Settings::wrap_lines` and lets `set_settings` sync the active code tab;
    /// this helper reports the active code tab's current wrap value.
    pub(crate) fn active_code_wrap(&self) -> Option<bool> {
        let id = self.tabs.active_id()?;
        let tab = self.tabs.tab(id)?;
        (tab.kind == TabKind::Code).then_some(tab.wrap)
    }

    /// Apply `wrap_lines` to every open tab and renderer.
    ///
    /// Code tabs update their per-tab wrap flag; Markdown renderers re-layout
    /// their code blocks and tables and clear obsolete horizontal scroll
    /// offsets. Returns `true` when anything changed.
    pub(crate) fn apply_wrap_lines(&mut self, wrap: bool) -> bool {
        let mut changed = false;
        let ids: Vec<TabId> = self.tabs.tabs().iter().map(|tab| tab.id).collect();
        for id in ids {
            if let Some(tab) = self.tabs.tab_mut(id) {
                if tab.kind == TabKind::Code && tab.wrap != wrap {
                    tab.wrap = wrap;
                    changed = true;
                }
            }
            if let Some(renderer) = self.renderers.get_mut(&id) {
                if renderer.wrap_lines() != wrap {
                    renderer.set_wrap_lines(wrap);
                    changed = true;
                }
            }
        }
        if changed {
            self.cancel_scroll_motion();
            self.clear_selection();
            self.hscroll_drag = None;
            self.hscroll_hover = None;
            self.chunk_views.clear();
            self.clamp_scroll();
        }
        changed
    }

    /// Apply the current page width / hard-break settings to every renderer
    /// and drop cached chunked section heights. Returns `true` when anything
    /// changed.
    pub(crate) fn apply_page_layout_options(&mut self) -> bool {
        let page_width = self.page_width;
        let hard_breaks = self.hard_breaks;
        let mut changed = false;
        for renderer in self.renderers.values_mut() {
            if renderer.page_width() != page_width {
                renderer.set_page_width(page_width);
                changed = true;
            }
            if renderer.hard_breaks() != hard_breaks {
                renderer.set_hard_breaks(hard_breaks);
                changed = true;
            }
            renderer.set_doc_h_scroll(0.0);
        }
        if changed {
            self.cancel_scroll_motion();
            self.clear_selection();
            self.hscroll_drag = None;
            self.hscroll_hover = None;
            self.chunk_views.clear();
            self.clamp_scroll();
        }
        changed
    }

    /// Geometry of the active standalone image tab, or `None` for other tabs
    /// (or when its header cannot be probed).
    pub(crate) fn image_view_for(&self, id: TabId) -> Option<ImageView> {
        let tab = self.tabs.tab(id)?;
        if tab.kind != TabKind::Image {
            return None;
        }
        let path = tab.path.as_deref()?;
        let source = ImageSource::Local(path.to_path_buf());
        let natural = self.images.probe(&source).ok()?;
        let state = self.image_views.get(&id).copied().unwrap_or_default();
        Some(ImageView::compute(
            self.content_rect(),
            natural,
            state.zoom,
            state.scroll_x,
            tab.scroll_y,
        ))
    }

    /// Apply an image-viewer zoom command (`1` in, `-1` out, `0` reset) to
    /// the active standalone image tab. Returns `true` when zoom changed.
    pub(crate) fn image_zoom_command(&mut self, command: i32) -> bool {
        let Some(id) = self.tabs.active_id() else {
            return false;
        };
        if !self
            .tabs
            .tab(id)
            .is_some_and(|tab| tab.kind == TabKind::Image)
        {
            return false;
        }
        self.image_drag = None;
        let current = self
            .image_views
            .get(&id)
            .map(|state| state.zoom)
            .unwrap_or(1.0);
        let next = qmdv_render::image_view::zoom_for_command(current, command);
        if (next - current).abs() < 0.001 {
            return false;
        }
        self.image_views.entry(id).or_default().zoom = next;
        self.cancel_scroll_motion();
        self.clamp_scroll();
        true
    }

    /// Update the active standalone image drag pan from a new cursor position.
    /// Returns `true` when either pan offset changed.
    pub(crate) fn update_image_drag(&mut self, cursor_x: f32, cursor_y: f32) -> bool {
        let Some(drag) = self.image_drag else {
            return false;
        };
        let Some(id) = self.tabs.active_id() else {
            self.image_drag = None;
            return false;
        };
        let Some(view) = self.image_view_for(id) else {
            return false;
        };
        let (scroll_x, scroll_y) =
            drag.pan_to((cursor_x, cursor_y), (view.max_scroll_x, view.max_scroll_y));
        let state = self.image_views.entry(id).or_default();
        state.zoom = view.zoom;
        let mut changed = (state.scroll_x - scroll_x).abs() > 0.001;
        state.scroll_x = scroll_x;
        if let Some(tab) = self.tabs.tab_mut(id) {
            if (tab.scroll_y - scroll_y).abs() > 0.001 {
                tab.scroll_y = scroll_y;
                changed = true;
            }
        }
        changed
    }

    /// Pan the active standalone image tab horizontally. Returns `true` when
    /// the pan offset changed.
    pub(crate) fn image_scroll_horizontal(&mut self, dx: f32) -> bool {
        if !dx.is_finite() || dx == 0.0 {
            return false;
        }
        let Some(id) = self.tabs.active_id() else {
            return false;
        };
        if !self
            .tabs
            .tab(id)
            .is_some_and(|tab| tab.kind == TabKind::Image)
        {
            return false;
        }
        let Some(view) = self.image_view_for(id) else {
            return false;
        };
        let next = (view.scroll_x + dx).clamp(0.0, view.max_scroll_x);
        let state = self.image_views.entry(id).or_default();
        state.zoom = view.zoom;
        let changed = (next - view.scroll_x).abs() > 0.001;
        state.scroll_x = next;
        changed
    }

    /// Decode jobs emitted by the last render pass of this window: the active
    /// standalone image plus Markdown images discovered by the renderer.
    pub(crate) fn take_image_requests(&mut self) -> Vec<ImageRequest> {
        let mut requests = std::mem::take(&mut self.image_requests);
        if let Some(active) = self.tabs.active_id() {
            if let Some(renderer) = self.renderers.get_mut(&active) {
                requests.extend(renderer.take_image_requests());
            }
        }
        requests
    }

    /// Height of the slim horizontal scrollbar in physical pixels.
    pub(crate) fn hscrollbar_height(&self) -> f32 {
        HSCROLLBAR_HEIGHT * sanitized_scale(self.scale)
    }

    /// Visible horizontal scrollbars for the active tab (code tab or Markdown
    /// code block / table regions), in draw order.
    pub(crate) fn horizontal_scrollbars(&self) -> Vec<(HScrollTarget, HScrollbarGeometry)> {
        if self.show_recent {
            return Vec::new();
        }
        let Some(id) = self.tabs.active_id() else {
            return Vec::new();
        };
        let Some(tab) = self.tabs.tab(id) else {
            return Vec::new();
        };
        let Some(renderer) = self.renderers.get(&id) else {
            return Vec::new();
        };
        horizontal_scrollbars_for(
            tab.kind,
            renderer,
            self.content_rect(),
            self.hscrollbar_height(),
        )
    }

    /// Hit test the horizontal scrollbar under `(x, y)`.
    pub(crate) fn hscrollbar_hit(
        &self,
        x: f32,
        y: f32,
    ) -> Option<(HScrollTarget, HScrollbarGeometry, ScrollbarHit)> {
        let bars = self.horizontal_scrollbars();
        hscrollbar_hit_in(&bars, x, y)
    }

    pub(crate) fn hscroll_geometry_for(&self, target: HScrollTarget) -> Option<HScrollbarGeometry> {
        self.horizontal_scrollbars()
            .into_iter()
            .find(|(candidate, _)| *candidate == target)
            .map(|(_, geometry)| geometry)
    }

    /// Apply an absolute horizontal scroll offset to `target`.
    pub(crate) fn set_hscroll_target_scroll(
        &mut self,
        target: HScrollTarget,
        scroll_x: f32,
    ) -> bool {
        let Some(id) = self.tabs.active_id() else {
            return false;
        };
        match target {
            HScrollTarget::Code => {
                let movable = self
                    .tabs
                    .tab(id)
                    .is_some_and(|tab| tab.kind == TabKind::Code && !tab.wrap);
                if !movable {
                    return false;
                }
                let changed = self
                    .renderers
                    .get_mut(&id)
                    .is_some_and(|renderer| renderer.set_code_h_scroll(scroll_x));
                if changed {
                    self.clear_selection();
                }
                changed
            }
            HScrollTarget::Region(region) => self
                .renderers
                .get_mut(&id)
                .is_some_and(|renderer| renderer.set_h_region_scroll(region, scroll_x)),
            HScrollTarget::Doc => {
                let movable = self
                    .tabs
                    .tab(id)
                    .is_some_and(|tab| tab.kind == TabKind::Markdown);
                if !movable {
                    return false;
                }
                self.renderers
                    .get_mut(&id)
                    .is_some_and(|renderer| renderer.set_doc_h_scroll(scroll_x))
            }
        }
    }

    /// Start dragging or track-jumping a horizontal scrollbar.
    pub(crate) fn begin_hscroll_click(
        &mut self,
        target: HScrollTarget,
        geometry: HScrollbarGeometry,
        hit: ScrollbarHit,
        x: f32,
    ) {
        let grab_offset = match hit {
            ScrollbarHit::Thumb => x - geometry.thumb.x,
            ScrollbarHit::Track => {
                let grab = geometry.thumb.width * 0.5;
                let scroll = geometry.scroll_for_thumb_x(x - grab);
                self.set_hscroll_target_scroll(target, scroll);
                grab
            }
        };
        self.hscroll_drag = Some(HScrollDrag {
            target,
            grab_offset,
        });
        self.hscroll_hover = Some(target);
    }

    /// Update the active horizontal scrollbar drag for pointer `x`.
    pub(crate) fn update_hscroll_drag(&mut self, x: f32) -> bool {
        let Some(drag) = self.hscroll_drag else {
            return false;
        };
        let Some(geometry) = self.hscroll_geometry_for(drag.target) else {
            return false;
        };
        let scroll = geometry.scroll_for_grab(drag.grab_offset, x);
        self.set_hscroll_target_scroll(drag.target, scroll)
    }

    /// Scroll `target` horizontally by `dx` pixels.
    pub(crate) fn scroll_hscroll_target(&mut self, target: HScrollTarget, dx: f32) -> bool {
        if !dx.is_finite() || dx == 0.0 {
            return false;
        }
        let Some(id) = self.tabs.active_id() else {
            return false;
        };
        match target {
            HScrollTarget::Code => {
                let movable = self
                    .tabs
                    .tab(id)
                    .is_some_and(|tab| tab.kind == TabKind::Code && !tab.wrap);
                if !movable {
                    return false;
                }
                self.clear_selection();
                self.renderers
                    .get_mut(&id)
                    .is_some_and(|renderer| renderer.scroll_code_horizontal(dx))
            }
            HScrollTarget::Region(region) => self
                .renderers
                .get_mut(&id)
                .is_some_and(|renderer| renderer.scroll_h_region(region, dx)),
            HScrollTarget::Doc => {
                let movable = self
                    .tabs
                    .tab(id)
                    .is_some_and(|tab| tab.kind == TabKind::Markdown);
                if !movable {
                    return false;
                }
                self.renderers
                    .get_mut(&id)
                    .is_some_and(|renderer| renderer.scroll_doc_horizontal(dx))
            }
        }
    }

    /// Route a horizontal scroll delta at the cursor: Markdown region under
    /// the cursor (falling back to the document scroll when clamped or
    /// outside), an unwrapped code tab, or a standalone image pan.
    pub(crate) fn scroll_horizontal_at_cursor(&mut self, x: f32, y: f32, dx: f32) -> bool {
        if !dx.is_finite() || dx == 0.0 || self.show_recent {
            return false;
        }
        let rect = self.content_rect();
        if !rect_contains(rect, x, y) {
            return false;
        }
        let Some(id) = self.tabs.active_id() else {
            return false;
        };
        let Some(tab) = self.tabs.tab(id) else {
            return false;
        };
        let kind = tab.kind;
        let wrap = tab.wrap;
        match kind {
            TabKind::Image => self.image_scroll_horizontal(dx),
            TabKind::Code => {
                if wrap {
                    false
                } else {
                    self.scroll_hscroll_target(HScrollTarget::Code, dx)
                }
            }
            _ => {
                let region = self.renderers.get(&id).and_then(|r| r.h_region_at(x, y));
                if let Some(region) = region {
                    if self.scroll_hscroll_target(HScrollTarget::Region(region), dx) {
                        return true;
                    }
                }
                let doc_scrollable = self
                    .renderers
                    .get(&id)
                    .is_some_and(|renderer| renderer.doc_max_h_scroll() > 0.0);
                if doc_scrollable {
                    return self.scroll_hscroll_target(HScrollTarget::Doc, dx);
                }
                false
            }
        }
    }

    /// Route Shift+wheel horizontal scrolling: Markdown region under the
    /// cursor, an unwrapped code tab, or a zoomed image tab.
    ///
    /// A targeted horizontal-scroll surface is always consumed, even when its
    /// offset is already clamped at an edge, so the wheel never falls through
    /// to vertical scrolling.
    pub(crate) fn scroll_horizontal_shift_wheel(
        &mut self,
        x: f32,
        y: f32,
        dx: f32,
    ) -> ShiftWheelOutcome {
        let Some(id) = self.tabs.active_id() else {
            return ShiftWheelOutcome::ignored();
        };
        let Some(tab) = self.tabs.tab(id) else {
            return ShiftWheelOutcome::ignored();
        };
        let kind = tab.kind;
        let wrap = tab.wrap;
        let image_zoomed = kind == TabKind::Image
            && self
                .image_view_for(id)
                .is_some_and(|view| view.zoom > 1.0 + f32::EPSILON);
        let hovered_region = match kind {
            TabKind::Code | TabKind::Image => None,
            _ => self
                .renderers
                .get(&id)
                .and_then(|renderer| renderer.h_region_at(x, y)),
        };
        let doc_scrollable = kind == TabKind::Markdown
            && rect_contains(self.content_rect(), x, y)
            && self
                .renderers
                .get(&id)
                .is_some_and(|renderer| renderer.doc_max_h_scroll() > 0.0);
        let Some(target) =
            shift_wheel_target_with_doc(kind, wrap, image_zoomed, hovered_region, doc_scrollable)
        else {
            return ShiftWheelOutcome::ignored();
        };
        let moved = if !dx.is_finite() || dx == 0.0 {
            false
        } else {
            match target {
                ShiftWheelTarget::Image => self.image_scroll_horizontal(dx),
                ShiftWheelTarget::Code => self.scroll_hscroll_target(HScrollTarget::Code, dx),
                ShiftWheelTarget::Region(region) => {
                    let moved = self.scroll_hscroll_target(HScrollTarget::Region(region), dx);
                    if !moved && doc_scrollable {
                        self.scroll_hscroll_target(HScrollTarget::Doc, dx)
                    } else {
                        moved
                    }
                }
                ShiftWheelTarget::Doc => self.scroll_hscroll_target(HScrollTarget::Doc, dx),
            }
        };
        ShiftWheelOutcome::consumed(moved)
    }

    /// Target for Shift+Left/Right: hovered region, else the first visible
    /// scrollable Markdown region, or the active unwrapped code tab.
    pub(crate) fn horizontal_key_target(&self, x: f32, y: f32) -> Option<HScrollTarget> {
        if self.show_recent {
            return None;
        }
        let rect = self.content_rect();
        if !rect_contains(rect, x, y) {
            return None;
        }
        let id = self.tabs.active_id()?;
        let tab = self.tabs.tab(id)?;
        let renderer = self.renderers.get(&id)?;
        match tab.kind {
            TabKind::Image => None,
            TabKind::Code => {
                (!tab.wrap && renderer.code_max_h_scroll() > 0.0).then_some(HScrollTarget::Code)
            }
            _ => {
                if let Some(region) = renderer.h_region_at(x, y) {
                    return Some(HScrollTarget::Region(region));
                }
                if renderer.doc_max_h_scroll() > 0.0 {
                    return Some(HScrollTarget::Doc);
                }
                let rect = self.content_rect();
                renderer
                    .markdown_h_scrollbars(rect, self.hscrollbar_height())
                    .first()
                    .map(|(region, _)| HScrollTarget::Region(*region))
            }
        }
    }

    /// Shift+Left/Right horizontal scroll for the active/hovered target.
    pub(crate) fn scroll_horizontal_key(&mut self, dx: f32) {
        let id = self.tabs.active_id();
        let image = id.is_some_and(|id| {
            self.tabs
                .tab(id)
                .is_some_and(|tab| tab.kind == TabKind::Image)
        });
        if image {
            self.image_scroll_horizontal(dx);
            return;
        }
        if let Some(target) = self.horizontal_key_target(self.cursor.0, self.cursor.1) {
            let moved = self.scroll_hscroll_target(target, dx);
            if !moved && matches!(target, HScrollTarget::Region(_)) {
                let doc_scrollable = self.tabs.active_id().is_some_and(|id| {
                    self.tabs
                        .tab(id)
                        .is_some_and(|tab| tab.kind == TabKind::Markdown)
                        && self
                            .renderers
                            .get(&id)
                            .is_some_and(|renderer| renderer.doc_max_h_scroll() > 0.0)
                });
                if doc_scrollable {
                    self.scroll_hscroll_target(HScrollTarget::Doc, dx);
                }
            }
        }
    }

    /// Place the IME candidate window at the search bar caret.
    pub(crate) fn update_ime_cursor_area(&self) {
        if !self.search.open {
            return;
        }
        let rect = self.search_rect();
        let query_chars = self.search.query().chars().count();
        let preedit_chars = self.search.preedit.chars().count();
        let label_chars = if query_chars == 0 && preedit_chars == 0 {
            0
        } else {
            // "検索: " prefix.
            "検索: ".chars().count() + query_chars + preedit_chars
        };
        let x = rect.x
            + self.search_style.padding
            + label_chars as f32 * self.search_style.font_size * 0.75;
        let y = rect.y + rect.height * 0.5;
        // The layout is in physical pixels; tell winit the same space so no
        // DPI round-trip is needed.
        self.window.set_ime_cursor_area(
            PhysicalPosition::new(x.round() as i32, y.round() as i32),
            PhysicalSize::new(2, self.search_style.font_size.max(1.0).round() as u32),
        );
    }

    pub(crate) fn scroll_to_match(&mut self, range: Range<usize>) {
        let Some(tab_id) = self.tabs.active_id() else {
            return;
        };
        // Search navigation jumps directly; cancel any eased wheel motion.
        self.scroll_motion = None;
        if let Some(chunked) = self.tabs.tab(tab_id).and_then(|tab| tab.chunked.clone()) {
            let Some(section_index) = chunked.section_at_byte(range.start) else {
                return;
            };
            let width = self.content_size().0;
            let theme = self.theme;
            let hash = self
                .tabs
                .tab(tab_id)
                .map(|tab| tab.content_hash)
                .unwrap_or(0);
            let wrap = self
                .renderers
                .get(&tab_id)
                .map(|renderer| renderer.wrap_lines())
                .unwrap_or(self.wrap_lines);
            let page_width = self.page_width;
            let hard_breaks = self.hard_breaks;
            let mono = self.measured_mono_cell_w();
            let view = self.chunk_views.entry(tab_id).or_default();
            view.set_mono_cell_w(mono);
            view.ensure_with_options(&chunked, hash, width, &theme, wrap, page_width, hard_breaks);
            let Some(section) = chunked.sections().get(section_index) else {
                return;
            };
            // Use the parsed block height when the target section has not been
            // displayed yet (the coarse line estimate is inaccurate enough to
            // land a screen or two away in long sections).
            view.parse_section_with_options(
                &chunked,
                section_index,
                width,
                &theme,
                wrap,
                (section_index.saturating_sub(1), section_index + 1),
                page_width,
                hard_breaks,
            );
            if section_index > 0 {
                view.parse_section_with_options(
                    &chunked,
                    section_index - 1,
                    width,
                    &theme,
                    wrap,
                    (section_index - 1, section_index + 1),
                    page_width,
                    hard_breaks,
                );
            }
            let bytes = section.byte_range.len().max(1) as f32;
            let fraction = (range.start.saturating_sub(section.byte_range.start) as f32 / bytes)
                .clamp(0.0, 1.0);
            let height = view.heights.get(section_index).copied().unwrap_or(0.0);
            let top = view.section_top(section_index) + height * fraction;
            self.clear_selection();
            if let Some(tab) = self.tabs.active_mut() {
                tab.scroll_y = (top - SCROLL_MARGIN * self.scale).max(0.0);
            }
            self.clamp_scroll();
            return;
        }
        let is_code = self
            .tabs
            .tab(tab_id)
            .is_some_and(|tab| tab.kind == TabKind::Code);
        let top = if is_code {
            // Code search offsets map directly to logical lines. The code
            // metrics may not be prepared yet (first search before a frame),
            // so prepare them from the current width first.
            let code = self.tabs.tab(tab_id).and_then(|tab| tab.code.clone());
            let wrap = self.tabs.tab(tab_id).map(|tab| tab.wrap).unwrap_or(true);
            let width = self.content_size().0;
            match code {
                Some(code) => {
                    let line = code.line_of_offset(range.start).saturating_sub(1);
                    self.renderers.get_mut(&tab_id).and_then(|renderer| {
                        renderer.code_total_height(&code, width, &self.theme, wrap);
                        renderer.code_line_top(line)
                    })
                }
                None => None,
            }
        } else {
            let Some(block_index) = self
                .search
                .index
                .as_ref()
                .and_then(|index| index.block_at(range.start))
            else {
                return;
            };
            let width = self.content_size().0;
            let Some(tab) = self.tabs.tab(tab_id) else {
                return;
            };
            let Some(renderer) = self.renderers.get_mut(&tab_id) else {
                return;
            };
            renderer.block_top(&tab.document, block_index, width, &self.theme)
        };
        if let Some(top) = top {
            if let Some(tab) = self.tabs.active_mut() {
                tab.scroll_y = (top - SCROLL_MARGIN * self.scale).max(0.0);
            }
            self.clear_selection();
            self.clamp_scroll();
        }
    }

    pub(crate) fn scroll_to_search_current(&mut self) {
        if let Some(range) = self.search.current_range() {
            self.scroll_to_match(range);
        }
    }

    pub(crate) fn open_search(&mut self) {
        // Keyboard focus moves to the search bar: stop the autoscroll session
        // so it cannot fight with typing / arrow navigation.
        self.stop_autoscroll();
        if !self.search.begin() {
            // Already open: Ctrl+F only refocuses, keeping the match cursor.
            self.update_ime_cursor_area();
            return;
        }
        // The search bar shrinks the body: a motion anchored in the old
        // viewport would jump upward when it resumes.
        self.cancel_scroll_motion();
        self.window.set_ime_allowed(true);
        self.refresh_search();
        self.update_ime_cursor_area();
        self.scroll_to_search_current();
    }

    pub(crate) fn close_search(&mut self) {
        self.search.close();
        self.cancel_scroll_motion();
        self.window.set_ime_allowed(false);
    }

    pub(crate) fn search_step(&mut self, forward: bool) {
        if let Some(range) = self.search.step(forward) {
            self.scroll_to_match(range);
        }
    }

    /// F3 outside the search bar: rebuild the index lazily if the query is
    /// non-empty, then move to the next/previous match.
    pub(crate) fn search_step_lazy(&mut self, forward: bool) {
        if self.search.query().is_empty() {
            return;
        }
        self.ensure_search_index();
        self.search_step(forward);
    }

    pub(crate) fn push_search_char(&mut self, ch: char) {
        self.ensure_search_index();
        self.search.push(ch);
        self.scroll_to_search_current();
        self.update_ime_cursor_area();
    }

    pub(crate) fn pop_search_char(&mut self) {
        self.ensure_search_index();
        self.search.pop();
        self.scroll_to_search_current();
        self.update_ime_cursor_area();
    }

    /// Append the committed IME text (the preedit is cleared by the caller).
    pub(crate) fn commit_search_text(&mut self, text: &str) {
        self.ensure_search_index();
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            self.search.push(ch);
        }
        self.scroll_to_search_current();
        self.update_ime_cursor_area();
    }

    // ------------------------------------------------------------------
    // Selection / clipboard
    // ------------------------------------------------------------------

    pub(crate) fn active_renderer(&self) -> Option<&Renderer> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)
    }

    /// Scroll-stable selection in document coordinates.
    pub(crate) fn selection_doc(&self) -> Option<((f32, f32), (f32, f32))> {
        Some((self.selection_anchor?, self.selection_focus?))
    }

    /// Resolve the document-space selection against the current layout.
    pub(crate) fn refresh_selection_cache(&mut self) {
        let Some((anchor, focus)) = self.selection_doc() else {
            self.selection = None;
            return;
        };
        self.selection = self
            .active_renderer()
            .and_then(|renderer| renderer.selection_at_document(anchor, focus));
    }

    /// 1-based click count (single / double / triple) for the body.
    pub(crate) fn register_click(&mut self, x: f32, y: f32) -> u32 {
        let now = Instant::now();
        let scale = sanitized_scale(self.scale);
        let repeat = self.last_click.is_some_and(|(at, px, py)| {
            now.duration_since(at) <= Duration::from_millis(500)
                && (x - px).abs() <= 6.0 * scale
                && (y - py).abs() <= 6.0 * scale
        });
        // 1 -> 2 -> 3 -> 1: a fourth quick click starts a fresh drag.
        self.click_count = if repeat { self.click_count % 3 + 1 } else { 1 };
        self.last_click = Some((now, x, y));
        self.click_count
    }

    pub(crate) fn begin_selection(&mut self, x: f32, y: f32) {
        self.whole_document_selected = false;
        self.selecting = false;
        self.selection_anchor = None;
        self.selection_focus = None;
        let Some(point) = self.active_renderer().and_then(|r| r.document_point(x, y)) else {
            self.selection = None;
            return;
        };
        self.selection_anchor = Some(point);
        self.selection_focus = Some(point);
        self.selecting = true;
        self.refresh_selection_cache();
    }

    /// Shift+click: extend from the existing anchor to the clicked point.
    pub(crate) fn extend_selection_to(&mut self, x: f32, y: f32) {
        let Some(point) = self
            .active_renderer()
            .and_then(|r| r.document_point_clamped(x, y))
        else {
            return;
        };
        self.whole_document_selected = false;
        self.pending_body_action = None;
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some(point);
        }
        self.selection_focus = Some(point);
        self.selecting = false;
        self.refresh_selection_cache();
    }

    pub(crate) fn update_selection(&mut self, x: f32, y: f32) {
        if !self.selecting {
            return;
        }
        let Some(point) = self
            .active_renderer()
            .and_then(|r| r.document_point_clamped(x, y))
        else {
            return;
        };
        // Any real pointer movement cancels a pending click action (link,
        // <details>, copy button).
        let threshold = 3.0 * sanitized_scale(self.scale);
        if self.selection_anchor.is_some_and(|(ax, ay)| {
            (point.0 - ax).abs() > threshold || (point.1 - ay).abs() > threshold
        }) {
            self.pending_body_action = None;
        }
        self.selection_focus = Some(point);
        self.refresh_selection_cache();
    }

    /// Double-click: select the word (or whitespace / punctuation run).
    pub(crate) fn select_word_at(&mut self, x: f32, y: f32) {
        let result = self.active_renderer().and_then(|renderer| {
            let point = renderer.document_point(x, y)?;
            let (start, end) = renderer.word_at_document(point.0, point.1)?;
            let anchor = renderer.caret_point_at(start)?;
            let focus = renderer.caret_point_at(end)?;
            Some((anchor, focus))
        });
        match result {
            Some((anchor, focus)) => {
                self.whole_document_selected = false;
                self.selecting = false;
                self.pending_body_action = None;
                self.selection_anchor = Some(anchor);
                self.selection_focus = Some(focus);
                self.refresh_selection_cache();
            }
            None => self.begin_selection(x, y),
        }
    }

    /// Triple-click: select the whole visual line.
    pub(crate) fn select_line_at(&mut self, x: f32, y: f32) {
        let result = self.active_renderer().and_then(|renderer| {
            let point = renderer.document_point(x, y)?;
            let (start, end) = renderer.line_range_at_document(point.0, point.1)?;
            let anchor = renderer.caret_point_at(start)?;
            let focus = renderer.caret_point_at(end)?;
            Some((anchor, focus))
        });
        match result {
            Some((anchor, focus)) => {
                self.whole_document_selected = false;
                self.selecting = false;
                self.pending_body_action = None;
                self.selection_anchor = Some(anchor);
                self.selection_focus = Some(focus);
                self.refresh_selection_cache();
            }
            None => self.begin_selection(x, y),
        }
    }

    pub(crate) fn end_selection(&mut self) {
        self.selecting = false;
    }

    pub(crate) fn select_all_document(&mut self) {
        self.whole_document_selected = true;
        self.selecting = false;
        self.selection_anchor = Some((0.0, 0.0));
        self.selection_focus = Some((f32::MAX, f32::MAX));
        self.selection = self.active_renderer().and_then(Renderer::select_all);
    }

    pub(crate) fn copy_selection(&self) -> Option<String> {
        let tab = self.tabs.active()?;
        let text = if self.whole_document_selected {
            if let Some(chunked) = &tab.chunked {
                chunked.source().to_owned()
            } else {
                match tab.kind {
                    TabKind::Code => tab
                        .code
                        .as_ref()
                        .map(|code| code.text().to_owned())
                        .unwrap_or_default(),
                    _ => text_index(&tab.document).text.to_string(),
                }
            }
        } else {
            let selection = self
                .selection_doc()
                .and_then(|(anchor, focus)| {
                    self.active_renderer()?.selection_at_document(anchor, focus)
                })
                .or(self.selection)?;
            self.renderers.get(&tab.id)?.selection_text(&selection)
        };
        (!text.is_empty()).then_some(text)
    }

    /// Copy the selected text, preferring original Markdown source syntax for
    /// Markdown tabs and laying out the whole document when the selection spans
    /// more than the virtualized viewport.
    pub(crate) fn copy_selection_with_fonts(&mut self, fonts: &mut Fonts) -> Option<String> {
        if self.whole_document_selected {
            return self.copy_selection();
        }
        let (anchor, focus) = self.selection_doc()?;
        let width = self.content_size().0;
        let theme = self.theme;
        let id = self.tabs.active_id()?;
        let tab = self.tabs.tab(id)?;
        let renderer = self.renderers.get_mut(&id)?;
        if let Some(chunked) = tab.chunked.as_ref() {
            let view = self.chunk_views.get(&id);
            let composite = view.and_then(|view| view.composite.as_ref());
            if let (Some(view), Some(composite)) = (view, composite) {
                let top_y = anchor.1.min(focus.1);
                let bottom_y = anchor.1.max(focus.1);
                if let Some((first_sec, last_sec)) =
                    chunked_section_span(view, composite, top_y, bottom_y)
                {
                    if first_sec == last_sec {
                        if let (Some(sec_doc), Some(section)) = (
                            view.parsed.get(&first_sec),
                            chunked.sections().get(first_sec),
                        ) {
                            let sec_top = view.section_top(first_sec);
                            if let Some(src) = renderer.extract_selected_markdown_source(
                                fonts,
                                sec_doc,
                                chunked.source(),
                                section.byte_range.start,
                                width,
                                &theme,
                                (anchor.0, anchor.1 - sec_top),
                                (focus.0, focus.1 - sec_top),
                            ) {
                                if !src.is_empty() {
                                    return Some(src);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(text) =
                chunked_selection_text(renderer, fonts, composite, width, &theme, anchor, focus)
            {
                if !text.is_empty() {
                    return Some(text);
                }
            }
            // Fall back to the visible snapshot when the full layout is
            // unavailable or too large.
            let selection = renderer.selection_at_document(anchor, focus)?;
            let text = renderer.selection_text(&selection);
            return (!text.is_empty()).then_some(text);
        }
        if tab.kind == TabKind::Markdown {
            if let Some(path) = tab.path.as_deref() {
                if let Ok(bytes) = std::fs::read(path) {
                    let source = qmdv_core::lines::decode_utf8(bytes);
                    if qmdv_core::tabs::content_hash(&source) == tab.content_hash {
                        if let Some(src) = renderer.extract_selected_markdown_source(
                            fonts,
                            &tab.document,
                            &source,
                            0,
                            width,
                            &theme,
                            anchor,
                            focus,
                        ) {
                            if !src.is_empty() {
                                return Some(src);
                            }
                        }
                    }
                }
            }
        }
        let full = match tab.kind {
            TabKind::Code => tab.code.as_ref().and_then(|source| {
                renderer
                    .selection_text_full_code(fonts, source, width, &theme, tab.wrap, anchor, focus)
            }),
            _ => renderer.selection_text_full(fonts, &tab.document, width, &theme, anchor, focus),
        };
        if let Some(text) = full {
            if !text.is_empty() {
                return Some(text);
            }
        }
        // Too large for a full layout, or no lines: use the visible snapshot.
        let selection = renderer.selection_at_document(anchor, focus)?;
        let text = renderer.selection_text(&selection);
        (!text.is_empty()).then_some(text)
    }

    /// Whether the context-menu "コピー" item can do anything.
    ///
    /// A click without a real drag leaves an anchor == focus selection, and a
    /// drag over whitespace extracts an empty string; both must disable copy.
    pub(crate) fn copy_available(&self) -> bool {
        if self.whole_document_selected {
            // `select_all` only succeeds when there is a non-empty document;
            // building the whole text index just to enable a menu item would
            // stall on large files.
            return self
                .selection
                .is_some_and(|selection| !selection.is_empty());
        }
        let text = self.copy_selection();
        copy_is_available(self.selection, text.as_deref())
    }

    // ------------------------------------------------------------------
    // Sidebar
    // ------------------------------------------------------------------

    /// Handle a click inside the sidebar. Returns a file path to open, or
    /// `None` when a directory was toggled.
    pub(crate) fn sidebar_click(&mut self, y: f32) -> Option<PathBuf> {
        let list_y = y - self.sidebar_content_rect().y + self.tree_scroll;
        let index = self
            .sidebar
            .row_index_at(list_y, self.sidebar_style.row_height)?;
        let row = self.sidebar.rows().get(index)?.clone();
        self.sidebar.select(Some(row.path.clone()));
        if row.is_dir {
            self.sidebar.toggle(&row.path);
            self.clamp_tree_scroll();
            None
        } else {
            Some(row.path)
        }
    }

    // ------------------------------------------------------------------
    // Drawing
    // ------------------------------------------------------------------

    pub(crate) fn redraw(
        &mut self,
        fonts: &mut Fonts,
        fonts_loaded: bool,
        settings: &Settings,
        status: Option<&str>,
        recent: &[RecentEntry],
    ) {
        let size = self.window.inner_size();
        self.physical_w = size.width.max(1);
        self.physical_h = size.height.max(1);
        self.last_scale = self.scale;
        self.mono_cell_w = fonts.mono_cell_width(self.theme.base_font_size);
        let measured_mono = self.measured_mono_cell_w();

        // The settled physical width is known now: clamp the drawer (a DPI
        // change rescales it before `Resized` arrives) and the scroll offsets.
        self.sidebar_width = self.clamped_sidebar_width();
        self.clamp_scroll();
        self.clamp_tree_scroll();
        // Rebuilt below only when the pill is actually painted this frame.
        self.chapter_badge_rect = None;

        // The outline scan is shared by the sidebar highlight and the floating
        // chapter pill, and runs at most once per frame.
        let sidebar_mode = self.sidebar_mode;
        let active = self.tabs.active_id();
        let scroll_y = active
            .and_then(|id| self.tabs.tab(id))
            .map(|tab| tab.scroll_y)
            .unwrap_or(0.0);
        let sidebar_outline = self.sidebar_open && sidebar_mode == SidebarMode::Outline;
        // Floating current-chapter pill (desktop parity with Android). Hidden
        // while the active heading is still visible, and under overlays that
        // cover the body.
        let badge_candidate =
            settings.chapter_badge && !self.show_recent && !self.settings_open && active.is_some();
        let active_outline = if sidebar_outline || badge_candidate {
            Some(self.active_outline())
        } else {
            None
        };
        let outline_rows = if sidebar_outline {
            self.outline_rows(active_outline.as_ref().and_then(|outline| outline.index))
        } else {
            Vec::new()
        };
        let chapter = if badge_candidate
            && active_outline.as_ref().is_some_and(|outline| {
                chapter_above_viewport(outline.top, outline.height, scroll_y)
            }) {
            active_outline
                .as_ref()
                .and_then(|outline| outline.text.clone())
        } else {
            None
        };

        let content_rect = self.content_rect();
        let content_w = content_rect.width;
        let content_h = content_rect.height;
        // Overlay scrollbar for the active tab (None when the content fits or
        // the recent view covers the body). Measured before any document borrow
        // is taken.
        let scrollbar_geometry = if self.show_recent {
            None
        } else {
            let rect = self.content_rect();
            let total = self.total_height_current();
            let current = self.tabs.active().map(|tab| tab.scroll_y).unwrap_or(0.0);
            ScrollbarGeometry::compute_with_width(
                total,
                rect.height,
                current,
                rect,
                self.scrollbar_width(),
            )
        };
        let items = self.tab_items();
        let layout = TabBarLayout::compute_with_inset(
            &items,
            self.ui_width(),
            self.tab_style,
            self.tab_bar_inset(),
        );
        let selection_doc = self.selection_doc();
        // Borrow the already folded query from the search state; no per-frame
        // query lowering or whole-document search.
        let query = self.search.open.then_some(&self.search.query);
        let search_options = self.search.options;
        let chunked_active = active
            .and_then(|id| self.tabs.tab(id))
            .is_some_and(|tab| tab.chunked.is_some());
        let current_match = if chunked_active {
            // Chunked search matches live in source offsets, not the visible
            // chunk's block ids; plain query highlighting still applies.
            None
        } else {
            self.search
                .open
                .then(|| self.search.current_highlight())
                .flatten()
        };
        let sidebar_rect = self.sidebar_rect();
        let splitter_rect = self.splitter_rect();
        let search_rect = self.search_rect();
        let sidebar_selected = self.sidebar.selected().map(Path::to_path_buf);
        let tree_scroll = self.tree_scroll;

        // Recent view: layout and cache the hit-test rectangles for the frame.
        let recent_view = if self.show_recent {
            let view = RecentView::compute(
                content_rect,
                recent,
                self.recent_scroll,
                RecentViewStyle::from_theme(&self.theme),
            );
            self.recent_scroll = view.scroll;
            self.recent_max_scroll = view.max_scroll;
            self.recent_row_rects = view.rows.iter().map(|row| row.rect).collect();
            Some(view)
        } else {
            self.recent_row_rects.clear();
            None
        };

        // Overlay scrollbar visibility for this frame.
        let scrollbar_visible = self.scrollbar_visible();
        let hscroll_bar_h = self.hscrollbar_height();
        let hscroll_hover = self.hscroll_hover;
        let hscroll_drag = self.hscroll_drag;
        let sidebar_available = self.sidebar_available();
        self.scrollbar_drawn = scrollbar_visible && scrollbar_geometry.is_some();
        let toolbar_layout = self.toolbar_layout();
        let tab_bar_top = self.body_top() - self.tab_bar_height();
        let tab_toggle_rect = self.tab_toggle_rect();
        let toolbar_hover = self.toolbar_hover;
        let search_hover = self.search_hover;
        let autoscroll_radius = self.autoscroll_indicator_radius();
        let menu_style = ContextMenuStyle::from_theme(&self.theme);
        let context_menu = self.context_menu.clone();
        // Computed before the canvas borrow: the panel geometry needs `self`.
        let settings_panel = if self.settings_open {
            Some(self.settings_panel(settings))
        } else {
            None
        };
        let tooltip_style = TooltipStyle::from_theme(&self.theme);
        let hover_tooltip =
            if fonts_loaded && !self.modal_open() && self.hover_since.elapsed() >= TOOLTIP_DELAY {
                self.hover.map(|target| {
                    compute_tooltip(
                        target.rect,
                        &self.hover_text(target.key, settings),
                        self.ui_width(),
                        self.ui_height(),
                        tooltip_style,
                    )
                })
            } else {
                None
            };
        let notice = self
            .code_notice
            .as_ref()
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(text, _)| {
                let width = self.ui_width();
                let height = self.ui_height();
                compute_tooltip(
                    Rect::new(width * 0.5 - 1.0, (height - 80.0).max(0.0), 2.0, 2.0),
                    text,
                    width,
                    height,
                    tooltip_style,
                )
            });
        self.tooltip_visible = hover_tooltip.is_some();

        let Some(w) = NonZeroU32::new(self.physical_w) else {
            return;
        };
        let Some(h) = NonZeroU32::new(self.physical_h) else {
            return;
        };
        if self.surface_size != (self.physical_w, self.physical_h) {
            if let Err(e) = self.surface.resize(w, h) {
                eprintln!("qmdv: surface resize failed: {e}");
                return;
            }
            self.surface_size = (self.physical_w, self.physical_h);
        }
        let Ok(mut buffer) = self.surface.buffer_mut() else {
            eprintln!("qmdv: failed to acquire the window buffer");
            return;
        };
        let Some(mut canvas) = CanvasMut::try_new(self.physical_w, self.physical_h, &mut buffer)
        else {
            // The OS buffer can be smaller than the window for a frame during
            // a resize; skip this frame instead of aborting in release.
            return;
        };
        let canvas = &mut canvas;

        let mut need_redraw = false;
        self.visible_animations.clear();
        if !fonts_loaded {
            // First frame: background only (fonts are loaded lazily afterwards).
            canvas.fill(self.theme.background);
        } else {
            // Clone the Arc (cheap) before borrowing the renderer; the job may
            // still be in flight, in which case the code view draws plain text.
            let code_job = active.and_then(|id| self.code_highlights.get(&id).cloned());
            let mut scroll_correction = 0.0f32;
            if let Some(id) = active {
                let is_image = self
                    .tabs
                    .tab(id)
                    .is_some_and(|tab| tab.kind == TabKind::Image);
                if is_image {
                    if let Some(key) = draw_image_tab(
                        fonts,
                        &mut canvas.reborrow(),
                        &self.tabs,
                        &self.theme,
                        &self.images,
                        &mut self.image_views,
                        &mut self.image_requests,
                        id,
                        content_rect,
                    ) {
                        self.visible_animations.push(key);
                    }
                } else if let (Some(tab), Some(renderer)) =
                    (self.tabs.tab(id), self.renderers.get_mut(&id))
                {
                    let highlights = Highlights {
                        selection: None,
                        query,
                        search_options,
                        current: current_match,
                        selection_doc,
                    };
                    if tab.kind == TabKind::Code {
                        if let Some(source) = tab.code.as_deref() {
                            let h_scroll = renderer.code_h_scroll();
                            renderer.render_code(
                                fonts,
                                CodeFrame {
                                    source,
                                    job: code_job.as_deref(),
                                    wrap: tab.wrap,
                                    h_scroll,
                                    scroll_y,
                                    width: content_w,
                                    height: content_h,
                                    canvas: &mut canvas.reborrow(),
                                    theme: &self.theme,
                                },
                                (content_rect.x, content_rect.y),
                                Some(content_rect),
                                &highlights,
                            );
                        }
                    } else if let Some(chunked) = tab.chunked.clone() {
                        let theme = self.theme;
                        let hash = tab.content_hash;
                        let wrap = renderer.wrap_lines();
                        let page_width = self.page_width;
                        let hard_breaks = self.hard_breaks;
                        let view = self.chunk_views.entry(id).or_default();
                        view.set_mono_cell_w(measured_mono);
                        // `ensure` may be reached earlier via scroll/extent
                        // queries, but the recent view skips those: guarantee
                        // the section heights exist before the composite is
                        // built (or the body would silently render empty).
                        view.ensure_with_options(
                            &chunked,
                            hash,
                            content_w,
                            &theme,
                            wrap,
                            page_width,
                            hard_breaks,
                        );
                        // Capture the anchor before parsing / measuring can
                        // change the heights of sections above the viewport.
                        let anchor_section = view.section_at_y(scroll_y);
                        let anchor_offset = scroll_y - view.section_top(anchor_section);
                        let rebuilt = view.ensure_composite_with_options(
                            &chunked,
                            scroll_y,
                            content_h,
                            content_w,
                            &theme,
                            wrap,
                            page_width,
                            hard_breaks,
                        );
                        if rebuilt {
                            // Block ids are dense per slice; never let the
                            // renderer carry measurements from the old range.
                            // The code-highlight cache is keyed by
                            // (block id, pointer, length) too, so a freed
                            // string whose address is reused could otherwise
                            // show another section's code.
                            renderer.clear_layout();
                            renderer.clear_code_block_styles();
                        }
                        // Parsing the visible section may already have changed
                        // its estimated height. Apply that correction before
                        // drawing so the frame does not jump by one frame.
                        let parse_correction =
                            view.anchored_scroll(scroll_y, anchor_section, anchor_offset);
                        let effective_scroll = scroll_y + parse_correction;
                        if let Some(composite) = view.composite.as_ref() {
                            let local_scroll = (effective_scroll - composite.start_y).max(0.0);
                            renderer.render_in_marked_offset(
                                fonts,
                                Frame {
                                    doc: &composite.doc,
                                    scroll_y: local_scroll,
                                    width: content_w,
                                    height: content_h,
                                    canvas: &mut canvas.reborrow(),
                                    theme: &theme,
                                },
                                (content_rect.x, content_rect.y),
                                Some(content_rect),
                                &highlights,
                                composite.start_y,
                            );
                            view.apply_measured(renderer);
                            let measured_correction = view.anchored_scroll(
                                effective_scroll,
                                anchor_section,
                                anchor_offset,
                            );
                            scroll_correction = parse_correction + measured_correction;
                        } else {
                            canvas.fill(theme.background);
                        }
                    } else {
                        renderer.render_in_marked(
                            fonts,
                            Frame {
                                doc: &tab.document,
                                scroll_y,
                                width: content_w,
                                height: content_h,
                                canvas: &mut canvas.reborrow(),
                                theme: &self.theme,
                            },
                            (content_rect.x, content_rect.y),
                            Some(content_rect),
                            &highlights,
                        );
                    }
                    self.visible_animations
                        .extend(renderer.visible_animations());
                }
            } else {
                canvas.fill(self.theme.background);
            }
            // A folder without a README (or any other empty window that is not
            // on the recent view) still needs a visible next step.
            if self.tabs.is_empty() && !self.show_recent {
                let _ = draw_body_hint(fonts, canvas, content_rect, EMPTY_BODY_HINT, &self.theme);
            }
            if scroll_correction.abs() > 0.01 {
                if let Some(tab) = active.and_then(|id| self.tabs.tab_mut(id)) {
                    tab.scroll_y = (tab.scroll_y + scroll_correction).max(0.0);
                }
                // The correction changes the coordinate space of the floating
                // chapter layout; keep any in-flight motion aligned with it so
                // the next tick cannot snap back to the pre-correction Y.
                if let Some(motion) = self.scroll_motion.as_mut() {
                    motion.from = (motion.from + scroll_correction).max(0.0);
                    motion.to = (motion.to + scroll_correction).max(0.0);
                }
                // The heading decision above used the pre-correction scroll;
                // never paint the pill in that stale coordinate space.
                need_redraw = true;
            } else if let Some(text) = chapter.as_deref() {
                self.chapter_badge_rect = draw_chapter_badge(
                    fonts,
                    canvas,
                    content_rect,
                    text,
                    &self.theme,
                    ChapterBadgeStyle::from_theme(&self.theme),
                );
            }

            // Horizontal scrollbars for scrollable Markdown blocks / tables
            // and unwrapped code tabs sit on the body's bottom edge. Only
            // disjoint fields (surface is borrowed by `canvas`) are touched.
            let hscroll_bars = if self.show_recent {
                Vec::new()
            } else {
                active
                    .and_then(|id| {
                        let tab = self.tabs.tab(id)?;
                        let renderer = self.renderers.get(&id)?;
                        Some(horizontal_scrollbars_for(
                            tab.kind,
                            renderer,
                            content_rect,
                            hscroll_bar_h,
                        ))
                    })
                    .unwrap_or_default()
            };
            for (target, geometry) in &hscroll_bars {
                let dragging = hscroll_drag.is_some_and(|drag| drag.target == *target);
                let hovered = dragging || hscroll_hover == Some(*target);
                draw_hscrollbar(canvas, geometry, hovered, dragging, &self.theme);
            }

            draw_tab_bar_at(fonts, canvas, &items, &layout, &self.theme, tab_bar_top);
            // Sidebar button at the left of the tab bar (open and closed alike).
            if let Some(rect) = tab_toggle_rect {
                let hovered = self
                    .hover
                    .is_some_and(|target| target.key == HoverKey::SidebarToggle);
                if hovered {
                    fill_area(
                        canvas,
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                        self.theme.toolbar_hover_bg,
                    );
                }
                let icon_size = (rect.width.min(rect.height) * 0.6).max(1.0);
                draw_icon(
                    canvas,
                    tab_toggle_icon(self.sidebar_open),
                    rect.x + (rect.width - icon_size) * 0.5,
                    rect.y + (rect.height - icon_size) * 0.5,
                    icon_size,
                    if hovered {
                        self.theme.toolbar_active_text
                    } else {
                        self.theme.toolbar_text
                    },
                );
            }
            draw_toolbar(canvas, &toolbar_layout, toolbar_hover, &self.theme);

            // The recent view is opaque and covers the document body; it is
            // painted after the document and tab bar, before the search bar.
            if let Some(view) = recent_view.as_ref() {
                draw_recent_view(fonts, canvas, view, &self.theme, self.recent_hover);
            }

            if sidebar_available && self.sidebar_open {
                fill_area(
                    canvas,
                    splitter_rect.x,
                    splitter_rect.y,
                    splitter_rect.width,
                    splitter_rect.height,
                    self.theme.splitter,
                );
                match sidebar_mode {
                    SidebarMode::Tree if self.tree_root.is_some() => draw_sidebar(
                        fonts,
                        canvas,
                        self.sidebar.rows(),
                        sidebar_selected.as_deref(),
                        tree_scroll,
                        sidebar_rect,
                        sidebar_mode,
                        &self.theme,
                        self.sidebar_style,
                        "フォルダを開いていません",
                    ),
                    SidebarMode::Tree => draw_outline(
                        fonts,
                        canvas,
                        &[],
                        tree_scroll,
                        sidebar_rect,
                        sidebar_mode,
                        &self.theme,
                        self.sidebar_style,
                        "フォルダを開いていません",
                    ),
                    SidebarMode::Outline => draw_outline(
                        fonts,
                        canvas,
                        &outline_rows,
                        tree_scroll,
                        sidebar_rect,
                        sidebar_mode,
                        &self.theme,
                        self.sidebar_style,
                        "アウトラインなし",
                    ),
                }
            }
            if self.search.open {
                // The status string and button layout are only needed while the
                // bar is visible; building them every frame was wasted work.
                let search_status = self.search.status();
                let has_search_matches = self.search.has_matches();
                let search_layout = SearchBarLayout::compute_with_options(
                    search_rect,
                    self.search_style,
                    &search_status,
                    has_search_matches,
                    self.search.options,
                    self.search.error.as_deref(),
                );
                draw_search_bar(
                    fonts,
                    canvas,
                    &search_layout,
                    &self.theme,
                    self.search.query(),
                    self.search.preedit.as_str(),
                    search_hover,
                    has_search_matches,
                );
            }
            if scrollbar_visible {
                if let Some(geometry) = scrollbar_geometry.as_ref() {
                    let hovered = self.scrollbar_hover || self.scrollbar_drag.is_some();
                    draw_scrollbar(
                        canvas,
                        geometry,
                        hovered,
                        self.scrollbar_drag.is_some(),
                        &self.theme,
                    );
                }
            }
        }

        // Browser-style autoscroll indicator, anchored to the middle click.
        // Clipped to the document body so the disc cannot spill into the tab
        // bar or the sidebar.
        if fonts_loaded {
            if let Some(session) = self.autoscroll {
                draw_autoscroll_indicator_in(
                    canvas,
                    session.anchor.0,
                    session.anchor.1,
                    autoscroll_radius,
                    &self.theme,
                    content_rect,
                );
            }
        }

        // The context menu floats above every other surface.
        if fonts_loaded {
            if let Some((menu, _)) = context_menu.as_ref() {
                draw_context_menu(fonts, canvas, menu, menu_style, &self.theme);
            }
        }

        // The settings panel is the topmost overlay.
        if fonts_loaded {
            if let Some(panel) = settings_panel.as_ref() {
                draw_settings_panel(
                    fonts,
                    canvas,
                    panel,
                    settings,
                    self.settings_capture.as_deref(),
                    status,
                    &self.theme,
                );
            }
        }

        // Code-copy toast, then the hover tooltip on top of everything.
        if fonts_loaded {
            if let Some(notice) = notice.as_ref() {
                draw_tooltip(fonts, canvas, notice, &self.theme, tooltip_style);
            }
            if let Some(tooltip) = hover_tooltip.as_ref() {
                draw_tooltip(fonts, canvas, tooltip, &self.theme, tooltip_style);
            }
        }
        // Cache the resolved selection for copy/context-menu availability. The
        // document-space coordinates survive scrolling and are re-resolved
        // against the snapshot laid out by this frame. Field access (instead of
        // `&mut self`) keeps the canvas borrow above intact.
        self.selection = match (self.selection_anchor, self.selection_focus) {
            (Some(anchor), Some(focus)) => self
                .tabs
                .active_id()
                .and_then(|id| self.renderers.get(&id))
                .and_then(|renderer| renderer.selection_at_document(anchor, focus)),
            _ => None,
        };

        // The canvas wrote straight into softbuffer's XRGB buffer: present it
        // without any per-frame RGBA→u32 conversion.
        buffer.present().ok();
        if need_redraw {
            self.request_redraw();
        }

        // Measurements may have changed the document height; re-clamp and
        // schedule one more frame if the scroll position moved.
        let before = self.tabs.active().map(|t| t.scroll_y).unwrap_or(0.0);
        self.clamp_scroll();
        let after = self.tabs.active().map(|t| t.scroll_y).unwrap_or(0.0);
        if (before - after).abs() > 0.01 {
            self.request_redraw();
        }
    }
}
