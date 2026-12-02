#![cfg_attr(windows, windows_subsystem = "windows")]
//! qmdv application binary: a read-only Markdown viewer with multiple
//! windows, tabs, automatic reload, a directory sidebar, document search,
//! text selection/copy, light/dark themes and zoom.

mod bench;
mod web_engine;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use notify::event::{AccessKind, AccessMode, EventKind};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use qmdv_core::chunks::ChunkedMarkdown;
use qmdv_core::doc::{Block, BlockKind, Document};
use qmdv_core::links::{classify_link, LinkTarget};
use qmdv_core::recent::{RecentEntry, RecentHistory};
use qmdv_core::search::{text_index, SearchState, TextIndex};
use qmdv_core::settings::{
    parse_hex_color, BaseTheme, KeySpec, Settings, StartupMode, ThemeMode, AUTOSCROLL_SPEED_MAX,
    AUTOSCROLL_SPEED_MIN, FONT_SIZE_MAX, FONT_SIZE_MIN, FONT_WEIGHT_MAX, FONT_WEIGHT_MIN,
    SCROLL_LINES_MAX, SCROLL_LINES_MIN,
};
use qmdv_core::tabs::{TabId, TabKind, TabSet};
use qmdv_core::tree::{path_key as normalize_path_key, path_starts_with, TreeState};
use qmdv_highlight::{HighlightJob, Highlighter, MAX_CHECKPOINT_FILE_BYTES, MAX_FULL_FILE_BYTES};
use qmdv_render::canvas::CanvasMut;
use qmdv_render::context_menu::{
    draw_context_menu, ContextMenu, ContextMenuStyle, MenuAction, MenuItem,
};
use qmdv_render::icons::{draw_icon, Icon};
use qmdv_render::overlay::{draw_autoscroll_indicator_in, AUTOSCROLL_INDICATOR_RADIUS};
use qmdv_render::recent_view::{draw_recent_view, RecentView, RecentViewStyle};
use qmdv_render::scrollbar::{
    draw_scrollbar, in_hover_zone_with_margin, ScrollbarGeometry, ScrollbarHit,
    SCROLLBAR_HOVER_MARGIN, SCROLLBAR_WIDTH,
};
use qmdv_render::searchbar::{draw_search_bar, SearchBarAction, SearchBarLayout, SearchBarStyle};
use qmdv_render::settings_panel::{draw_settings_panel, SettingsAction, SettingsPanel};
use qmdv_render::sidebar::{
    draw_outline, draw_sidebar, outline_row_at, sidebar_content_rect, sidebar_tab_hit, OutlineRow,
    SidebarMode, SidebarStyle, SIDEBAR_TOGGLE_WIDTH,
};
use qmdv_render::tabs::{draw_tab_bar_at, TabBarItem, TabBarLayout, TabBarStyle, TabHit};
use qmdv_render::toolbar::{draw_toolbar, ToolbarAction, ToolbarLayout, ToolbarStyle};
use qmdv_render::tooltip::{compute as compute_tooltip, draw_tooltip, TooltipStyle};
use qmdv_render::{
    draw_body_hint, draw_chapter_badge, estimate_block_height, estimate_document_height, fill_area,
    ChapterBadgeStyle, CodeFrame, DecodeScheduler, DecodedImage, FontDatabase, Fonts, Frame,
    Highlights, ImageKey, ImageRequest, LayoutKey, MathRequest, MediaContext, MermaidRequest, Rect,
    Renderer, Selection, SharedImages, Theme, TAB_WIDTH,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Theme as WindowTheme, Window, WindowId};

const USAGE: &str = "usage: qmdv [<file>|<dir> ...] [--bench-startup <file>] [--bench-steady <file>] [--help] [--version]
       qmdv (no arguments): starts with the settings startup mode (recent | empty)";
/// Built-in Markdown shown when qmdv starts without a file.
const WELCOME_MD: &str = r#"# qmdv へようこそ

qmdv は Markdown とコードの**閲覧に特化した**軽量ビューアです。

## 起動方法

- `qmdv <file>` — ファイルを開く
- `qmdv <dir>` / `qmdv .` — フォルダをツリーに表示（`README.md` があれば開く）
- `qmdv`（引数なし）— 設定の**起動モード**に従います
  - `recent`: 「最近のアクセス」から再開（既定）
  - `empty`: カレントディレクトリのツリーなしで開始

## ツールバー（4 ボタン）

- ファイルを開く — `Ctrl+O`
- フォルダを開く — `Ctrl+Shift+O`
- ウィンドウ複製 — `Ctrl+N`（タブ・ツリーを丸ごと複製）
- 設定 — `Ctrl+,`

ツリーの右端のボタンでドロワーを閉じ、閉じたあとはタブバー左端の
ボタンで開き直せます。ボタンにカーソルを合わせるとツールチップが出ます。

## 主な操作

| 操作 | キー |
| --- | --- |
| タブ切替 | `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| タブを閉じる | `Ctrl+W` / 中クリック |
| 検索 | `Ctrl+F`（`F3` / `Shift+F3` で前後の一致） |
| ツリー / アウトライン切替 | `Ctrl+Shift+B` |
| ドロワー開閉 | `Ctrl+B` |
| テーマ切替 | `Alt+T` |
| ズーム | `Ctrl++` / `Ctrl+-` / `Ctrl+0` |
| コードの折り返し | `Alt+Z` |
| 設定パネル（テーマ / 起動モード / フォント / ショートカット） | `Ctrl+,` |

検索バーには前へ / 次へ / 閉じるボタンがあります。Markdown のコードブロック
右上のアイコンで中身をクリップボードへコピーできます。中ボタン長押しで
自動スクロール、短い中クリックは従来どおりのトグルです。

本文はドラッグで選択でき、`Shift+クリック`で拡張、ダブルクリックで単語、
トリプルクリックで行を選択します。上下端までドラッグすると自動スクロールして
選択を継続します。

左のツリーからファイルを選ぶと、タブで開きます。
"#;
const INITIAL_WIDTH: f64 = 1000.0;
const INITIAL_HEIGHT: f64 = 800.0;
/// Drawer metrics in logical pixels. The window itself works in physical
/// pixels, so these are multiplied by the window scale before use.
const SIDEBAR_DEFAULT_WIDTH: f32 = 220.0;
const SIDEBAR_MIN_WIDTH: f32 = 150.0;
const SIDEBAR_MAX_RATIO: f32 = 0.6;
/// Minimum logical width kept for the document body. Even in a very narrow
/// window the drawer may never squeeze the body below this (or the window
/// width), so `content_rect` can never become negative.
const BODY_MIN_WIDTH: f32 = 160.0;
const SPLITTER_WIDTH: f32 = 4.0;
/// Logical size of the document body margin / block gap before DPI scaling.
const BODY_MARGIN: f32 = 24.0;
const BODY_BLOCK_GAP: f32 = 8.0;
/// Small offset used when scrolling to a heading / search match (logical px).
const SCROLL_MARGIN: f32 = 8.0;
const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 3.0;
const ZOOM_STEP: f32 = 0.1;
/// Coalesce a burst of watcher events for the same file.
const RELOAD_DEBOUNCE_MS: u64 = 80;
/// Keep the overlay scrollbar visible this long after a wheel/key scroll.
const SCROLLBAR_LINGER_MS: u64 = 700;
/// Middle-click autoscroll: pointer travel ignored around the anchor (px).
const AUTOSCROLL_DEAD_ZONE: f32 = 8.0;
/// Autoscroll speed per pixel of distance from the anchor (px/s per px).
const AUTOSCROLL_GAIN: f32 = 6.0;
/// Maximum autoscroll speed (px/s).
const AUTOSCROLL_MAX_SPEED: f32 = 1500.0;
/// Autoscroll timer period (~60 fps, browser style).
const AUTOSCROLL_TICK: Duration = Duration::from_millis(16);
/// Shortest / longest eased scroll motion. Small wheel notches stay snappy;
/// long jumps stretch out so the text does not blur.
const SCROLL_MOTION_MIN_DURATION: Duration = Duration::from_millis(90);
const SCROLL_MOTION_MAX_DURATION: Duration = Duration::from_millis(280);
/// Apparent scroll speed cap (px per ms) used to size the motion duration.
const SCROLL_MOTION_PX_PER_MS: f32 = 7.0;
/// Redraw cadence while a scroll motion is running (~60 fps).
const SCROLL_MOTION_TICK: Duration = Duration::from_millis(16);
/// Coalesce rapid settings edits (font/weight/scroll buttons, typing) into one
/// write.
const SETTINGS_SAVE_DEBOUNCE_MS: u64 = 200;
/// Coalesce filesystem events for one external settings edit.
const SETTINGS_RELOAD_DEBOUNCE_MS: u64 = 150;
/// Ignore watcher echoes of our own save for this long.
const SETTINGS_SAVE_ECHO_MS: u64 = 400;
/// Hover time before a tooltip appears.
const TOOLTIP_DELAY: Duration = Duration::from_millis(350);
/// How long the "copied" toast stays visible.
const CODE_NOTICE_MS: u64 = 1500;
/// Below this vertical wheel/trackpad amount nothing scrolls. Horizontal-only
/// gestures must not cancel a running vertical motion or mark a scroll.
const WHEEL_DELTA_EPSILON: f32 = 1e-4;
/// Window title / body hint while the recent-access view is the whole window.
const RECENT_VIEW_TITLE: &str = "最近のアクセス";
const EMPTY_BODY_HINT: &str = "左のツリーからファイルを選択してください";

/// An in-progress overlay-scrollbar drag.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScrollbarDrag {
    /// Distance from the top of the thumb to the grab point.
    grab_offset: f32,
}

/// A browser-style middle-click autoscroll session.
#[derive(Debug, Clone, Copy)]
struct Autoscroll {
    /// Window physical-pixel position of the middle-button press.
    anchor: (f32, f32),
    /// Time of the last scroll integration step.
    last_tick: Instant,
    /// Time the middle button was pressed (long-press detection).
    started_at: Instant,
    /// The middle button that started this session is still held.
    middle_held: bool,
    /// The pointer moved outside the dead zone since the press.
    moved: bool,
}

/// An in-flight smooth scroll animation.
#[derive(Debug, Clone, Copy)]
struct ScrollMotion {
    /// Scroll offset when the motion started.
    from: f32,
    /// Target offset (already clamped to the scroll range).
    to: f32,
    /// Time the motion started.
    started: Instant,
    /// How long this motion should take (distance dependent).
    duration: Duration,
    /// Last time the position was advanced (16ms frame throttle).
    last_tick: Instant,
}

/// Whether releasing the middle button should end the autoscroll session.
///
/// A long press (or any press that moved the pointer) stops on release; a short
/// click without movement keeps the session alive as a toggle.
fn autoscroll_release_stops(held: Duration, moved: bool) -> bool {
    held >= Duration::from_millis(250) || moved
}

/// Cursor icon for the document area: the resize handle wins over a clickable
/// target, everything else follows the interactive hit.
fn cursor_for_hover(over_splitter: bool, interactive: bool) -> CursorIcon {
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
fn autoscroll_velocity(dy: f32, scale: f32, speed: f32) -> f32 {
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
fn autoscroll_step(scroll_y: f32, max_scroll: f32, velocity: f32, dt: f32) -> (f32, bool) {
    if !scroll_y.is_finite() || !max_scroll.is_finite() || !velocity.is_finite() || !dt.is_finite()
    {
        return (scroll_y, false);
    }
    let next = (scroll_y + velocity * dt).clamp(0.0, max_scroll.max(0.0));
    let moved = (next - scroll_y).abs() > 0.0001;
    (next, moved)
}

/// Physical-pixel scale with a safe fallback for non-finite / zero values.
fn sanitized_scale(scale: f32) -> f32 {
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
fn scroll_motion_duration(distance: f32) -> Duration {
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
fn scroll_motion_duration_for(physical_distance: f32, scale: f32) -> Duration {
    let scale = sanitized_scale(scale);
    scroll_motion_duration(physical_distance / scale)
}

/// Raw vertical component of a wheel / trackpad event (positive = content up).
fn wheel_vertical_amount(delta: MouseScrollDelta) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => y,
        MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
    }
}

/// Left inset reserved for the sidebar toggle in the main tab bar.
///
/// The button lives in the tab bar in both drawer states, so only its
/// availability matters; `sidebar_open` is taken so callers document that the
/// open/closed state must not change the position.
fn tab_toggle_inset(sidebar_available: bool, sidebar_open: bool, scale: f32) -> f32 {
    let _ = sidebar_open;
    if sidebar_available {
        SIDEBAR_TOGGLE_WIDTH * sanitized_scale(scale)
    } else {
        0.0
    }
}

/// Tab-bar toggle rectangle for a given inset (None when the sidebar is
/// unavailable and nothing is reserved).
fn tab_toggle_rect_for(inset: f32, tab_bar_top: f32, tab_bar_height: f32) -> Option<Rect> {
    (inset > 0.0 && inset.is_finite())
        .then(|| Rect::new(0.0, tab_bar_top, inset, tab_bar_height.max(0.0)))
}

/// Icon for the tab-bar sidebar button: close while open, open while closed.
fn tab_toggle_icon(sidebar_open: bool) -> Icon {
    if sidebar_open {
        Icon::PanelLeftClose
    } else {
        Icon::PanelLeftOpen
    }
}

/// Whether a click at `(x, y)` lands on the tab-bar sidebar button.
fn tab_toggle_click_hits(rect: Option<Rect>, x: f32, y: f32) -> bool {
    rect.is_some_and(|rect| rect_contains(rect, x, y))
}

/// State after activating the sidebar toggle.
fn toggled_sidebar_state(sidebar_open: bool) -> bool {
    !sidebar_open
}

/// Whether the launch still needs the built-in Welcome tab.
///
/// With no initial tabs and the recent view enabled the window starts with an
/// empty `TabSet`; the recent list *is* the start view and must not be backed by
/// a hidden Welcome document.
fn welcome_tab_needed(initial_tabs_empty: bool, show_recent: bool) -> bool {
    initial_tabs_empty && !show_recent
}

/// What "すべてのタブを閉じる" leaves in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAllTarget {
    /// Recent-access start view (empty tabs, overlay shown).
    Recent,
    /// The built-in Welcome document.
    Welcome,
}

/// Close-all destination chosen from the configured startup mode.
fn close_all_target(startup_mode: StartupMode) -> CloseAllTarget {
    match startup_mode {
        StartupMode::Recent => CloseAllTarget::Recent,
        StartupMode::Empty => CloseAllTarget::Welcome,
    }
}

/// Keyboard scrolling while the recent-access list is the visible surface.
#[derive(Debug, Clone, Copy, PartialEq)]
enum RecentScrollAction {
    /// Relative scroll step in physical pixels.
    By(f32),
    Home,
    End,
}

/// Map a key to a recent-list scroll action (the document body is not visible).
fn recent_key_action(key: PhysicalKey, line: f32, page: f32) -> Option<RecentScrollAction> {
    match key {
        PhysicalKey::Code(KeyCode::ArrowUp) => Some(RecentScrollAction::By(-line)),
        PhysicalKey::Code(KeyCode::ArrowDown) => Some(RecentScrollAction::By(line)),
        PhysicalKey::Code(KeyCode::PageUp) => Some(RecentScrollAction::By(-page)),
        PhysicalKey::Code(KeyCode::PageDown) => Some(RecentScrollAction::By(page)),
        PhysicalKey::Code(KeyCode::Home) => Some(RecentScrollAction::Home),
        PhysicalKey::Code(KeyCode::End) => Some(RecentScrollAction::End),
        _ => None,
    }
}

/// Commands that must not touch the document hidden below the recent view.
fn shortcut_blocked_by_recent(command: &str) -> bool {
    matches!(
        command,
        "search"
            | "copy"
            | "select_all"
            | "next_tab"
            | "prev_tab"
            | "toggle_sidebar"
            | "toggle_outline"
    )
}

/// Whether the active heading has actually scrolled above the viewport.
///
/// The floating chapter pill used to appear after a fixed 24px scroll, which
/// still showed the heading right below it. Using the heading's document top
/// and height keeps the pill hidden until that heading is gone.
fn chapter_above_viewport(top: Option<f32>, height: f32, scroll_y: f32) -> bool {
    match top {
        Some(top) if top.is_finite() && height.is_finite() && scroll_y.is_finite() => {
            top + height.max(0.0) <= scroll_y + 0.5
        }
        _ => false,
    }
}

/// Whether a background result belongs to the current cache generation.
fn generation_is_current(current: u64, job: u64) -> bool {
    current == job
}

/// Scroll offset `elapsed` into an ease-out cubic motion from `from` to `to`.
///
/// The curve is `1 - (1 - t)^3` with `t` clamped to `0..=1`, which starts
/// quickly and settles softly. Endpoints are exact, so a finished motion snaps
/// to `to` without a residual fraction.
fn eased_scroll(from: f32, to: f32, elapsed: Duration, duration: Duration) -> f32 {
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
fn rescale_tab_scrolls(tabs: &mut TabSet, ratio: f32) {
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

/// Whether a configurable shortcut may fire for this key press.
///
/// Auto-repeat is ignored (holding a key must not reopen the file dialog or
/// close several tabs); plain modifier-less bindings are suspended while the
/// search bar is open (typing is text, not a command) or an IME composition is
/// in progress. Shortcuts with Ctrl/Alt/Cmd stay available everywhere.
fn shortcut_allowed(
    repeat: bool,
    has_command_modifier: bool,
    search_open: bool,
    composing: bool,
) -> bool {
    if repeat || composing {
        return false;
    }
    has_command_modifier || !search_open
}

/// What the search bar does with a key press while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchKeyAction {
    /// Close the bar (Esc).
    Close,
    /// Move to the next / previous match (Enter / F3).
    Step { forward: bool },
    /// Delete the last query character.
    Backspace,
    /// Append the event text to the query.
    InsertText,
    /// Not a search key: let the shortcut table and scrolling handle it.
    Pass,
}

/// Route a key press to the open search bar.
///
/// Digit and shifted-symbol keys are plain text: they must edit the query and
/// never reach the `Ctrl+1..9` tab selection or a single-key shortcut.
fn search_key_action(
    code: Option<KeyCode>,
    shift: bool,
    command_modifier: bool,
    composing: bool,
    has_text: bool,
) -> SearchKeyAction {
    match code {
        Some(KeyCode::Escape) => SearchKeyAction::Close,
        Some(KeyCode::Enter) | Some(KeyCode::F3) => SearchKeyAction::Step { forward: !shift },
        Some(KeyCode::Backspace) if !command_modifier && !composing => SearchKeyAction::Backspace,
        _ if !command_modifier && !composing && has_text => SearchKeyAction::InsertText,
        _ => SearchKeyAction::Pass,
    }
}

/// 0-based tab index for a `Ctrl+1..9` press.
///
/// Requires Ctrl (Cmd is accepted as the macOS command modifier) and rejects
/// Alt/Shift, so typing digits — with or without Shift — never switches tabs.
fn tab_select_index(physical: PhysicalKey, modifiers: ModifiersState) -> Option<usize> {
    let PhysicalKey::Code(code) = physical else {
        return None;
    };
    let index = match code {
        KeyCode::Digit1 => 0,
        KeyCode::Digit2 => 1,
        KeyCode::Digit3 => 2,
        KeyCode::Digit4 => 3,
        KeyCode::Digit5 => 4,
        KeyCode::Digit6 => 5,
        KeyCode::Digit7 => 6,
        KeyCode::Digit8 => 7,
        KeyCode::Digit9 => 8,
        _ => return None,
    };
    let command = modifiers.control_key() || modifiers.super_key();
    if !command || modifiers.alt_key() || modifiers.shift_key() {
        return None;
    }
    Some(index)
}

/// Whether pressing `button` ends an active autoscroll session.
fn autoscroll_stops_on_button(button: MouseButton) -> bool {
    matches!(
        button,
        MouseButton::Left | MouseButton::Right | MouseButton::Middle
    )
}

/// A prepared highlight job coming back from a worker thread.
#[derive(Debug)]
struct HighlightReady {
    window: WindowId,
    tab: TabId,
    path: Option<PathBuf>,
    content_hash: u64,
    /// Cache generation captured when the job was started; a "clear cache"
    /// bump invalidates results that would otherwise repopulate the cache.
    epoch: u64,
    job: Arc<HighlightJob>,
}

/// Events delivered from background threads to the UI thread.
#[derive(Debug)]
enum UserEvent {
    FileChanged(PathBuf),
    /// The syntax/theme dumps finished loading; plain text can be recoloured.
    HighlighterReady,
    /// The background system-font scan finished.
    FontsReady(Box<FontDatabase>),
    /// The steady-state delay elapsed in a `--bench-steady` run.
    BenchSteady,
    /// A code file's highlight job (full or checkpointed) is ready.
    HighlightReady(HighlightReady),
    /// A background read of a large file finished.
    ///
    /// `generation` guards against a stale job (the file was closed/reopened
    /// while the reader ran): only the newest request for a path is applied.
    DocumentReady {
        path: PathBuf,
        generation: u64,
        result: Result<String, String>,
    },
    /// A background re-read for an on-disk change finished.
    ReloadReady {
        path: PathBuf,
        generation: u64,
        attempts_left: u8,
        result: Result<String, String>,
    },
    /// A background image decode finished.
    ImageReady {
        key: ImageKey,
        /// Cache generation the decode was requested under.
        generation: u64,
        result: Result<Arc<DecodedImage>, String>,
    },
    /// Raw IPC payload from the lazily created shared WebView (Mermaid/KaTeX).
    WebIpc {
        body: String,
    },
    /// `settings.json` was created/modified outside the app.
    SettingsChanged,
    /// The background WebView2 cache deletion finished (or gave up retrying).
    WebCacheCleared,
}

/// Syntactically parsed command line (no filesystem access).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Cli {
    /// Positional arguments: files and/or directories, in command-line order.
    paths: Vec<PathBuf>,
    /// `--bench-startup` / `--bench-steady` was given.
    bench: bool,
    /// `--bench-steady`: also report RAM after the steady-state delay.
    steady: bool,
    /// The file following `--bench-startup`, when present.
    bench_path: Option<PathBuf>,
    help: bool,
    version: bool,
}

/// Parse command-line arguments. Unknown options are rejected.
fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--help" | "-h" => {
                cli.help = true;
                i += 1;
            }
            "--version" | "-V" => {
                cli.version = true;
                i += 1;
            }
            "--bench-startup" | "--bench-steady" => {
                cli.bench = true;
                cli.steady |= arg == "--bench-steady";
                // The file may follow the flag (`--bench-startup a.md`) or be
                // given positionally (`a.md --bench-startup`).
                match args.get(i + 1) {
                    Some(next) if !next.starts_with('-') => {
                        cli.bench_path = Some(PathBuf::from(next));
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option {other}"));
            }
            other => {
                cli.paths.push(PathBuf::from(other));
                i += 1;
            }
        }
    }
    Ok(cli)
}

/// What a normal launch opens: the initial tabs, the sidebar root and the
/// "最近のアクセス" view.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Launch {
    files: Vec<PathBuf>,
    root: Option<PathBuf>,
    show_recent: bool,
}

/// Resolve a possibly relative command-line path against `cwd`.
fn resolve_path(cwd: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

/// First `README.md` (case-insensitive) directly inside `dir`.
///
/// A directory named `readme.md` is not a document: only regular files are
/// considered, so opening a folder never tries to load a directory as Markdown.
fn find_readme(dir: &Path) -> Option<PathBuf> {
    let mut matches: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case("readme.md")
        })
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    matches.sort();
    matches.into_iter().next()
}

/// Decide which files to open and which directory the sidebar should show.
///
/// A directory argument becomes the tree root; when it is the only argument
/// and contains a `README.md`, that file is opened instead of the welcome tab.
/// With no arguments the settings startup mode decides between the recent
/// history view and an empty window.
fn plan_launch(cli: &Cli, cwd: &Path, startup_mode: StartupMode) -> Launch {
    if cli.bench {
        // The benchmark always measures one file (the flag argument wins).
        if let Some(raw) = cli
            .bench_path
            .clone()
            .or_else(|| cli.paths.first().cloned())
        {
            let path = resolve_path(cwd, raw);
            let root = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| cwd.to_path_buf());
            return Launch {
                files: vec![path],
                root: Some(root),
                show_recent: false,
            };
        }
        return Launch {
            files: Vec::new(),
            root: Some(cwd.to_path_buf()),
            show_recent: false,
        };
    }

    if cli.paths.is_empty() {
        return Launch {
            files: Vec::new(),
            root: None,
            show_recent: startup_mode == StartupMode::Recent,
        };
    }

    let mut files = Vec::new();
    let mut dir: Option<PathBuf> = None;
    for raw in &cli.paths {
        let path = resolve_path(cwd, raw.clone());
        if path.is_dir() {
            // Several directories: the first one wins as the tree root.
            if dir.is_none() {
                dir = Some(path);
            }
        } else {
            files.push(path);
        }
    }
    let root = if let Some(dir) = &dir {
        dir.clone()
    } else if let Some(parent) = files.first().and_then(|path| path.parent()) {
        parent.to_path_buf()
    } else {
        cwd.to_path_buf()
    };
    if files.is_empty() {
        if let Some(readme) = dir.as_deref().and_then(find_readme) {
            files.push(readme);
        }
    }
    Launch {
        files,
        root: Some(root),
        show_recent: false,
    }
}

/// Whether the launch needs a console for CLI output.
///
/// Any dash-prefixed argument counts, so the "unknown option" error branch can
/// attach to the launching terminal and actually show its message (GUI
/// subsystem builds have no console otherwise).
fn args_want_console(args: &[String]) -> bool {
    args.iter().any(|arg| arg.starts_with('-'))
}

/// Reattach to the launching terminal so `--bench-startup` / `--help` /
/// `--version` can print even though the binary is a GUI-subsystem app.
///
/// Platform exception (see AGENTS.md): this is the only Windows console API
/// use in the app layer; it stays confined to this function.
#[cfg(windows)]
fn ensure_console() {
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetConsoleWindow, ATTACH_PARENT_PROCESS,
    };
    // SAFETY: both calls are process-global console queries/attachments with
    // no pointers or lifetime requirements.
    unsafe {
        if GetConsoleWindow().is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn ensure_console() {}

fn print_help() {
    println!("qmdv {} - Quick Markdown Viewer", env!("CARGO_PKG_VERSION"));
    println!();
    println!("{USAGE}");
    println!();
    println!("  <file> ...          open files as tabs");
    println!("  <dir>, .            use a directory as the sidebar tree");
    println!("                      (opens its README.md when present)");
    println!("  (no arguments)      use the startup mode from settings:");
    println!("                      recent (最近のアクセス) or empty (ツリーなし)");
    println!("  --bench-startup <f> measure startup for <f> and exit");
    println!("  --bench-steady <f>  also report steady-state RAM after 2.5 s");
    println!("  --help              show this help and exit");
    println!("  --version           show the version and exit");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // On Windows the binary no longer owns a console, so CLI output would be
    // lost. Attach to the launching terminal before std's stdio is first used.
    // Normal GUI launches never touch the console.
    if args_want_console(&args) {
        ensure_console();
    }
    let started = Instant::now();

    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(message) => {
            // The pre-check above already attached the console for dash
            // arguments, but make it explicit in case the argument list was
            // unusual (e.g. `-` alone).
            ensure_console();
            eprintln!("qmdv: {message}");
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    if cli.help {
        print_help();
        return;
    }
    if cli.version {
        println!("qmdv {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    let cwd = std::env::current_dir().unwrap_or_default();
    // Settings must be loaded before planning the launch: the no-argument
    // startup mode (recent / empty) lives there.
    let (settings, settings_warning) = qmdv_core::settings::load_default();
    if let Some(warning) = &settings_warning {
        eprintln!("qmdv: {warning}");
    }
    let settings_path = qmdv_core::settings::config_path();

    let launch = plan_launch(&cli, &cwd, settings.startup_mode);
    if cli.bench && launch.files.is_empty() {
        eprintln!("qmdv: --bench-startup requires a file");
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let tree_root = launch.root.as_deref().map(canonical_path);

    // Load every initial file into a tab. A read failure becomes an error tab
    // so the user still gets a window instead of a silent exit. Large files are
    // opened as loading placeholders and read on workers once the proxy exists.
    let mut initial_tabs = TabSet::new();
    let mut initial_async = Vec::new();
    for path in &launch.files {
        let path = canonical_path(path);
        if is_large_file(&path) {
            initial_tabs.open_loading(path.clone());
            initial_async.push(path);
            continue;
        }
        match read_text(&path) {
            Ok(text) => {
                initial_tabs.open_owned_text(Some(path), text);
            }
            Err(e) => {
                initial_tabs.open_error(Some(path), e.to_string());
            }
        }
    }
    if welcome_tab_needed(initial_tabs.is_empty(), launch.show_recent) {
        // No file and no recent view: a path-less Markdown tab with built-in
        // help content. A recent-view launch stays on an empty `TabSet` so no
        // hidden Welcome tab survives the first open.
        let id = initial_tabs.open_text(None, WELCOME_MD);
        initial_tabs.set_title(id, "Welcome");
    }

    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("qmdv: failed to create event loop: {e}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();

    let mut app = App::new(
        initial_tabs,
        tree_root,
        launch.show_recent,
        cli.bench,
        cli.steady,
        started,
        proxy,
        settings,
        settings_warning,
        settings_path,
    );
    // Start the background readers only after the event loop proxy exists; the
    // initial window is created by `resumed` and shows the placeholders first.
    for path in initial_async {
        app.spawn_document_load(path);
    }
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("qmdv: event loop error: {e}");
        std::process::exit(1);
    }
}

/// Files larger than this are read on a worker thread so the first frame and
/// window creation never block on I/O/decoding (P2-1).
const ASYNC_LOAD_BYTES: u64 = 256 * 1024;

/// Maximum number of background document reads at once.
///
/// Opening many huge files from the command line (or a duplicated window)
/// used to spawn one thread and one full file buffer per tab. Queuing beyond
/// this keeps the I/O and parse bursts bounded; the queued reads start as the
/// running ones finish.
const MAX_CONCURRENT_DOCUMENT_LOADS: usize = 3;

/// Delay before the `--bench-steady` memory snapshot (lets fonts, document
/// loads and paint settle).
const BENCH_STEADY_MS: u64 = 2500;

/// Whether opening `path` should go through the background loader.
///
/// A metadata failure (missing file, permission error) returns `false`: the
/// synchronous path already turns that into an error tab without reading.
fn is_large_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.len() > ASYNC_LOAD_BYTES)
        .unwrap_or(false)
}

/// Whether `generation` is still the newest background load requested for
/// `path`. Results from older jobs are dropped instead of overwriting newer
/// content (e.g. the tab was closed and the file reopened).
fn is_current_load(pending: &HashMap<String, u64>, path: &Path, generation: u64) -> bool {
    pending
        .get(&normalize_path_key(path))
        .is_some_and(|&current| current == generation)
}

fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(qmdv_core::lines::decode_utf8(bytes))
}

/// Decode the embedded 256x256 brand icon for the window icon.
///
/// The PNG is decoded once per process; duplicated windows reuse the cached
/// RGBA pixels instead of paying for another PNG decode.
fn window_icon() -> Option<winit::window::Icon> {
    static ICON: OnceLock<Option<(Vec<u8>, u32, u32)>> = OnceLock::new();
    let (rgba, width, height) = ICON
        .get_or_init(|| {
            static ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/icon-256.png");
            image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
                .ok()
                .map(|image| {
                    let rgba = image.to_rgba8();
                    let (width, height) = rgba.dimensions();
                    (rgba.into_raw(), width, height)
                })
        })
        .as_ref()?;
    winit::window::Icon::from_rgba(rgba.clone(), *width, *height).ok()
}

fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn same_path(a: &Path, b: &Path) -> bool {
    if normalize_path_key(a) == normalize_path_key(b) {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => normalize_path_key(&a) == normalize_path_key(&b),
        _ => false,
    }
}

/// Whether `(x, y)` lies inside `rect` (left/top inclusive, right/bottom
/// exclusive). Non-finite values never hit.
fn rect_contains(rect: Rect, x: f32, y: f32) -> bool {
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
fn sidebar_scroll_delta(dy: f32, row_height: f32) -> f32 {
    if dy == 0.0 {
        0.0
    } else {
        dy.signum() * row_height * 3.0
    }
}

/// Effective light/dark choice for a theme mode.
fn resolve_theme_dark(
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
fn build_theme(settings: &Settings, os_dark: bool, zoom: f32, scale: f32) -> Theme {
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
fn apply_physical_metrics(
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
fn scale_with_override(window_scale: f32, forced: Option<f32>) -> f32 {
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
fn forced_scale_override() -> Option<f32> {
    static FORCED: OnceLock<Option<f32>> = OnceLock::new();
    *FORCED.get_or_init(|| {
        std::env::var("QMDV_FORCE_SCALE")
            .ok()
            .and_then(|value| value.trim().parse::<f32>().ok())
    })
}

fn effective_scale(window_scale: f32) -> f32 {
    scale_with_override(window_scale, forced_scale_override())
}

/// Ratio applied to physical scroll offsets / drawer width on a DPI change.
fn dpi_ratio(new_scale: f32, old_scale: f32) -> f32 {
    if new_scale.is_finite() && old_scale.is_finite() && old_scale > 0.0 {
        new_scale / old_scale
    } else {
        1.0
    }
}

/// Window size in device (physical) pixels. The viewer lays out, draws and hit
/// tests in this single coordinate space.
fn ui_size(physical_w: u32, physical_h: u32) -> (f32, f32) {
    (physical_w as f32, physical_h as f32)
}

/// Physical drawer width limits for a physical window width and scale.
///
/// The drawer can never consume the whole window: even in an extremely narrow
/// window it leaves [`BODY_MIN_WIDTH`] (or whatever width exists) for the body,
/// so `content_rect` never gets a negative width.
fn sidebar_limits_for(width: f32, scale: f32) -> (f32, f32) {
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
fn wheel_scroll_delta(delta: MouseScrollDelta, line_height: f32, scroll_lines: f32) -> f32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => -y * line_height * scroll_lines,
        MouseScrollDelta::PixelDelta(pos) => -pos.y as f32,
    }
}

/// Overlay the custom-theme color map onto a base palette. Unknown keys and
/// unparsable values are ignored.
fn apply_custom_colors(theme: &mut Theme, custom: &qmdv_core::settings::CustomTheme) {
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

/// Canonical key spec -> command id. Duplicate bindings keep the first
/// command (the panel unbinds the loser when a key is reassigned).
fn build_shortcut_index(settings: &Settings) -> HashMap<String, String> {
    let mut index = HashMap::new();
    for info in qmdv_core::settings::COMMANDS.iter() {
        let Some(value) = settings.shortcuts.get(info.id) else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        if let Ok(spec) = KeySpec::parse(value) {
            index
                .entry(spec.canonical())
                .or_insert_with(|| info.id.to_owned());
        }
    }
    index
}

/// Canonical lookup keys for a key spec, including the Ctrl↔Cmd (Super) alias.
///
/// The first entry is the spec itself; when exactly one of Ctrl/Super is set,
/// the swapped spelling is appended so macOS `Cmd` events find the `Ctrl`
/// defaults and vice versa.
fn shortcut_canonical_candidates(spec: &KeySpec) -> Vec<String> {
    let mut keys = vec![spec.canonical()];
    if spec.ctrl != spec.super_key {
        let alias = KeySpec {
            ctrl: spec.super_key,
            shift: spec.shift,
            alt: spec.alt,
            super_key: spec.ctrl,
            key: spec.key.clone(),
        };
        keys.push(alias.canonical());
    }
    keys
}

/// Whether two settings snapshots require a full layout/glyph reset.
fn settings_appearance_differs(a: &Settings, b: &Settings) -> bool {
    a.theme != b.theme
        || a.custom_theme != b.custom_theme
        || a.font_size != b.font_size
        || a.font_weight != b.font_weight
}

/// Human-readable warning for a settings file that failed to parse at startup.
fn settings_load_notice(warning: &str) -> String {
    format!("設定の読み込みに失敗したため既定値を適用しました: {warning}")
}

/// Human-readable warning for duplicated shortcut bindings.
///
/// Returns `None` when there is no conflict, so the panel can show nothing.
fn shortcut_conflict_notice(conflicts: &[(String, Vec<String>)]) -> Option<String> {
    if conflicts.is_empty() {
        return None;
    }
    let parts: Vec<String> = conflicts
        .iter()
        .map(|(key, ids)| {
            let names: Vec<&str> = ids
                .iter()
                .map(|id| {
                    let label = qmdv_core::settings::command_label(id);
                    if label.is_empty() {
                        id.as_str()
                    } else {
                        label
                    }
                })
                .collect();
            format!("{key}（{}）", names.join("・"))
        })
        .collect();
    Some(format!(
        "ショートカットが重複しています: {}",
        parts.join(" / ")
    ))
}

/// Combine the startup load warning and any current shortcut conflicts into
/// the settings-panel status line.
fn settings_notices(
    load_warning: Option<&str>,
    conflicts: &[(String, Vec<String>)],
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(warning) = load_warning {
        parts.push(warning.to_owned());
    }
    if let Some(conflict) = shortcut_conflict_notice(conflicts) {
        parts.push(conflict);
    }
    (!parts.is_empty()).then(|| parts.join(" / "))
}

/// Whether the right-click "コピー" item should be enabled for a normal
/// text selection.
///
/// A selection whose anchor and focus coincide, or whose extracted text is
/// empty (e.g. a drag over whitespace), copies nothing and must be disabled.
fn copy_is_available(selection: Option<Selection>, extracted_text: Option<&str>) -> bool {
    selection.is_some_and(|selection| !selection.is_empty())
        && extracted_text.is_some_and(|text| !text.is_empty())
}

/// The earlier of two optional deadlines.
fn min_deadline(current: Option<Instant>, candidate: Option<Instant>) -> Option<Instant> {
    match (current, candidate) {
        (Some(current), Some(candidate)) => Some(current.min(candidate)),
        (current, None) => current,
        (None, candidate) => candidate,
    }
}

/// Convert a `winit` key event into a normalized [`KeySpec`].
fn event_key_spec(event: &winit::event::KeyEvent, modifiers: ModifiersState) -> Option<KeySpec> {
    let key = event_key_name(event, modifiers.shift_key())?;
    KeySpec::new(
        modifiers.control_key(),
        modifiers.shift_key(),
        modifiers.alt_key(),
        modifiers.super_key(),
        &key,
    )
}

/// Normalized key name for a `winit` event.
///
/// Logical characters win (layout aware); named keys cover function keys and
/// navigation; the physical code is only a fallback for dead/composition keys.
/// While Shift is held, shifted symbols are mapped back to their base key so a
/// binding such as `Ctrl+Shift+,` round-trips through capture and matching.
fn event_key_name(event: &winit::event::KeyEvent, shift: bool) -> Option<String> {
    if let Key::Character(text) = &event.logical_key {
        let mut chars = text.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            if shift {
                if let Some(base) = unshift_symbol(ch) {
                    return Some(base.to_owned());
                }
            }
            return Some(ch.to_lowercase().collect());
        }
    }
    if let Key::Named(named) = event.logical_key {
        if let Some(name) = named_key_name(named) {
            return Some(name.to_owned());
        }
    }
    physical_key_name(event.physical_key)
}

/// Physical base key of a symbol produced with Shift on a US layout.
///
/// `+` and `_` are intentionally absent: they are treated as the unshifted
/// `=` / `-` spellings through [`qmdv_core::settings::KeySpec::canonical`], so
/// capturing `Ctrl++` keeps displaying `Ctrl++`.
fn unshift_symbol(ch: char) -> Option<&'static str> {
    Some(match ch {
        '!' => "1",
        '@' => "2",
        '#' => "3",
        '$' => "4",
        '%' => "5",
        '^' => "6",
        '&' => "7",
        '*' => "8",
        '(' => "9",
        ')' => "0",
        '<' => ",",
        '>' => ".",
        '?' => "/",
        ':' => ";",
        '"' => "'",
        '{' => "[",
        '}' => "]",
        '|' => "\\",
        '~' => "`",
        _ => return None,
    })
}

fn named_key_name(key: NamedKey) -> Option<&'static str> {
    Some(match key {
        NamedKey::Escape => "escape",
        NamedKey::Enter => "enter",
        NamedKey::Tab => "tab",
        NamedKey::Space => "space",
        NamedKey::Backspace => "backspace",
        NamedKey::Delete => "delete",
        NamedKey::Insert => "insert",
        NamedKey::Home => "home",
        NamedKey::End => "end",
        NamedKey::PageUp => "pageup",
        NamedKey::PageDown => "pagedown",
        NamedKey::ArrowUp => "up",
        NamedKey::ArrowDown => "down",
        NamedKey::ArrowLeft => "left",
        NamedKey::ArrowRight => "right",
        NamedKey::Pause => "pause",
        NamedKey::PrintScreen => "printscreen",
        NamedKey::F1 => "f1",
        NamedKey::F2 => "f2",
        NamedKey::F3 => "f3",
        NamedKey::F4 => "f4",
        NamedKey::F5 => "f5",
        NamedKey::F6 => "f6",
        NamedKey::F7 => "f7",
        NamedKey::F8 => "f8",
        NamedKey::F9 => "f9",
        NamedKey::F10 => "f10",
        NamedKey::F11 => "f11",
        NamedKey::F12 => "f12",
        NamedKey::F13 => "f13",
        NamedKey::F14 => "f14",
        NamedKey::F15 => "f15",
        NamedKey::F16 => "f16",
        NamedKey::F17 => "f17",
        NamedKey::F18 => "f18",
        NamedKey::F19 => "f19",
        NamedKey::F20 => "f20",
        NamedKey::F21 => "f21",
        NamedKey::F22 => "f22",
        NamedKey::F23 => "f23",
        NamedKey::F24 => "f24",
        _ => return None,
    })
}

/// Physical fallback for keys whose logical value is dead/unidentified.
fn physical_key_name(key: PhysicalKey) -> Option<String> {
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    let name = match code {
        KeyCode::KeyA => "a",
        KeyCode::KeyB => "b",
        KeyCode::KeyC => "c",
        KeyCode::KeyD => "d",
        KeyCode::KeyE => "e",
        KeyCode::KeyF => "f",
        KeyCode::KeyG => "g",
        KeyCode::KeyH => "h",
        KeyCode::KeyI => "i",
        KeyCode::KeyJ => "j",
        KeyCode::KeyK => "k",
        KeyCode::KeyL => "l",
        KeyCode::KeyM => "m",
        KeyCode::KeyN => "n",
        KeyCode::KeyO => "o",
        KeyCode::KeyP => "p",
        KeyCode::KeyQ => "q",
        KeyCode::KeyR => "r",
        KeyCode::KeyS => "s",
        KeyCode::KeyT => "t",
        KeyCode::KeyU => "u",
        KeyCode::KeyV => "v",
        KeyCode::KeyW => "w",
        KeyCode::KeyX => "x",
        KeyCode::KeyY => "y",
        KeyCode::KeyZ => "z",
        KeyCode::Digit0 => "0",
        KeyCode::Digit1 => "1",
        KeyCode::Digit2 => "2",
        KeyCode::Digit3 => "3",
        KeyCode::Digit4 => "4",
        KeyCode::Digit5 => "5",
        KeyCode::Digit6 => "6",
        KeyCode::Digit7 => "7",
        KeyCode::Digit8 => "8",
        KeyCode::Digit9 => "9",
        KeyCode::Comma => ",",
        KeyCode::Period => ".",
        KeyCode::Semicolon => ";",
        KeyCode::Quote => "'",
        KeyCode::Slash => "/",
        KeyCode::Backslash => "\\",
        KeyCode::BracketLeft => "[",
        KeyCode::BracketRight => "]",
        KeyCode::Minus => "-",
        KeyCode::Equal => "=",
        KeyCode::Backquote => "`",
        // Numpad fallback: `Ctrl++` / `Ctrl+=` and digits work from the keypad
        // when the logical key is dead or unidentified.
        KeyCode::NumpadAdd => "+",
        KeyCode::NumpadSubtract => "-",
        KeyCode::NumpadMultiply => "*",
        KeyCode::NumpadDivide => "/",
        KeyCode::NumpadDecimal => ".",
        KeyCode::Numpad0 => "0",
        KeyCode::Numpad1 => "1",
        KeyCode::Numpad2 => "2",
        KeyCode::Numpad3 => "3",
        KeyCode::Numpad4 => "4",
        KeyCode::Numpad5 => "5",
        KeyCode::Numpad6 => "6",
        KeyCode::Numpad7 => "7",
        KeyCode::Numpad8 => "8",
        KeyCode::Numpad9 => "9",
        _ => return None,
    };
    Some(name.to_owned())
}

/// Scroll offset that keeps the document fraction at the viewport center
/// after the total height and viewport height changed (zoom).
fn zoom_anchor(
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

/// Incremental search UI state for one window.
#[derive(Debug, Default)]
struct SearchUi {
    open: bool,
    state: SearchState,
    /// The document index is built only while it is needed (bar open or F3)
    /// and dropped when the bar closes or the active document changes, so a
    /// large document is not retained by a closed search bar.
    index: Option<TextIndex>,
    /// Uncommitted IME composition text shown in the bar for this frame.
    preedit: String,
}

impl SearchUi {
    /// Replace the searchable text, keeping the current query.
    fn refresh_index(&mut self, index: Option<TextIndex>) {
        match index {
            Some(index) => {
                // The folded copy and its offset map are built once here, not
                // on every keystroke or rendered frame.
                self.state.reindex(&index);
                self.index = Some(index);
            }
            None => {
                self.index = None;
                self.state.clear();
            }
        }
    }

    /// Rebuild the searchable text for a Markdown `document` (tests).
    #[cfg(test)]
    fn refresh(&mut self, document: Option<&qmdv_core::doc::Document>) {
        self.refresh_index(document.map(text_index));
    }

    /// Rebuild the index lazily if it was released. Returns whether indices
    /// are available afterwards.
    fn ensure_index(&mut self, document: Option<&qmdv_core::doc::Document>) -> bool {
        if self.index.is_some() {
            return true;
        }
        let Some(document) = document else {
            self.state.invalidate();
            return false;
        };
        let index = text_index(document);
        self.state.reindex(&index);
        self.index = Some(index);
        true
    }

    /// Release the index but keep the query (used on tab switch / reload).
    fn invalidate(&mut self) {
        self.index = None;
        self.state.invalidate();
    }

    /// Mark the bar open. Returns `false` when it was already open, in which
    /// case the current match cursor must not be reset.
    fn begin(&mut self) -> bool {
        if self.open {
            return false;
        }
        self.open = true;
        true
    }

    fn close(&mut self) {
        self.open = false;
        self.index = None;
        self.preedit.clear();
        self.state.invalidate();
    }

    fn push(&mut self, ch: char) {
        if let Some(index) = self.index.as_ref() {
            self.state.push_char(ch, index);
        }
    }

    fn pop(&mut self) {
        if let Some(index) = self.index.as_ref() {
            self.state.backspace(index);
        }
    }

    fn set_preedit(&mut self, text: String) -> bool {
        if self.preedit == text {
            return false;
        }
        self.preedit = text;
        true
    }

    fn query(&self) -> &str {
        self.state.query()
    }

    fn status(&self) -> String {
        self.state.status()
    }

    /// The current match, mapped to the projected line of its top-level block
    /// for stronger rendering.
    fn current_highlight(&self) -> Option<qmdv_render::CurrentMatch<'_>> {
        let index = self.index.as_ref()?;
        let range = self.state.current_range()?;
        let block = index.block_at(range.start)?;
        let span = index.block_spans.get(block)?;
        let block_text = index.text.get(span.clone())?;
        let relative = range.start.checked_sub(span.start)?;
        if relative > block_text.len() {
            return None;
        }
        let line_start = block_text[..relative]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let line_end = block_text[relative..]
            .find('\n')
            .map(|i| relative + i)
            .unwrap_or(block_text.len());
        let line = block_text.get(line_start..line_end)?;
        let start = relative - line_start;
        let end = (start + (range.end - range.start)).min(line.len());
        let line_index = block_text[..line_start]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        Some(qmdv_render::CurrentMatch {
            block,
            line_index: Some(line_index),
            line,
            range: start..end,
        })
    }
}

/// How many parsed sections the chunk view keeps between composite rebuilds.
const CHUNK_CACHE_SECTIONS: usize = 8;

/// The visible slice of a chunked Markdown document as one temporary AST.
///
/// Block ids are renumbered densely for the slice; the renderer's height cache
/// is cleared whenever the range changes so ids never alias an older slice.
#[derive(Debug)]
struct ChunkComposite {
    /// First section index included.
    first: usize,
    /// One past the last section index included.
    end: usize,
    /// Whole-document Y where this slice starts.
    start_y: f32,
    doc: Document,
    /// `(section index, number of top-level blocks contributed)` in order.
    section_blocks: Vec<(usize, usize)>,
}

/// Per-tab lazy AST + measured heights for chunked Markdown.
#[derive(Debug, Default)]
struct ChunkView {
    /// Content hash and layout metrics these caches were built for.
    key: Option<(u64, LayoutKey)>,
    /// Best-known height of every section (whole-document scroll space).
    heights: Vec<f32>,
    /// Parsed sections, bounded by [`CHUNK_CACHE_SECTIONS`] (LRU).
    parsed: HashMap<usize, Document>,
    order: VecDeque<usize>,
    composite: Option<ChunkComposite>,
    /// Cached cumulative section tops (invalidated whenever heights change).
    tops_cache: Option<Arc<[f32]>>,
}

impl ChunkView {
    fn initial_heights(chunked: &ChunkedMarkdown, theme: &Theme) -> Vec<f32> {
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
    fn ensure(&mut self, chunked: &ChunkedMarkdown, content_hash: u64, width: f32, theme: &Theme) {
        let key = (content_hash, LayoutKey::new(width, theme));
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
        if self.key.as_ref() != Some(&key) {
            self.key = Some(key);
            self.heights = Self::initial_heights(chunked, theme);
            self.tops_cache = None;
            // Split the borrows: parsed sections only need a shared borrow
            // while their measured heights are written back, so the whole
            // cache does not have to be cloned on every resize.
            for (&index, doc) in &self.parsed {
                if let Some(height) = self.heights.get_mut(index) {
                    *height = estimate_document_height(doc, width, theme, None)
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

    fn total(&mut self, chunked: &ChunkedMarkdown, hash: u64, width: f32, theme: &Theme) -> f32 {
        self.ensure(chunked, hash, width, theme);
        self.heights.iter().sum()
    }

    /// Whole-document Y where section `index` starts.
    fn section_top(&self, index: usize) -> f32 {
        self.heights.iter().take(index).sum()
    }

    /// One-pass cumulative start offset of every section.
    ///
    /// Callers that need many section tops (the outline asks for every
    /// heading) use this instead of `section_top`, which would rescan the
    /// heights array once per heading (O(headings × sections)).
    fn cumulative_tops(&self) -> Vec<f32> {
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
    fn cumulative_tops_cached(&mut self) -> Arc<[f32]> {
        if self.tops_cache.is_none() {
            self.tops_cache = Some(Arc::from(self.cumulative_tops()));
        }
        self.tops_cache
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::from(Vec::new()))
    }

    /// Section containing whole-document Y `y`.
    fn section_at_y(&self, y: f32) -> usize {
        let mut top = 0.0;
        for (index, height) in self.heights.iter().enumerate() {
            if top + height > y {
                return index;
            }
            top += height;
        }
        self.heights.len().saturating_sub(1)
    }

    fn touch(&mut self, index: usize) {
        if let Some(position) = self.order.iter().position(|item| *item == index) {
            self.order.remove(position);
        }
        self.order.push_back(index);
    }

    fn parse_section(
        &mut self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        protect: (usize, usize),
    ) {
        if self.parsed.contains_key(&index) {
            self.touch(index);
            return;
        }
        let Some(section) = chunked.sections().get(index) else {
            return;
        };
        let doc = Document::parse(section.slice(chunked.source()));
        if let Some(height) = self.heights.get_mut(index) {
            *height = estimate_document_height(&doc, width, theme, None)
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
    fn trim_cache(&mut self, protect: (usize, usize)) {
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
    fn ensure_composite(
        &mut self,
        chunked: &ChunkedMarkdown,
        scroll_y: f32,
        viewport_h: f32,
        width: f32,
        theme: &Theme,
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
            self.parse_section(chunked, index, width, theme, (desired_first, desired_end));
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
    fn anchored_scroll(&self, scroll_y: f32, anchor_section: usize, anchor_offset: f32) -> f32 {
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
    fn apply_measured(&mut self, renderer: &Renderer) {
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
    fn prepare_heading(
        &mut self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
    ) -> Option<f32> {
        let section = chunked.headings().get(index)?.section;
        self.parse_section(
            chunked,
            section,
            width,
            theme,
            (section.saturating_sub(1), section + 1),
        );
        if section > 0 {
            self.parse_section(
                chunked,
                section - 1,
                width,
                theme,
                (section - 1, section + 1),
            );
        }
        self.heading_top(chunked, index, width, theme)
    }

    /// Whole-document top of heading `index`.
    ///
    /// Parsed sections use the estimated heights of the top-level blocks before
    /// the heading's block (the same estimates the renderer lays out with), so
    /// outline jumps land on the heading instead of a screen or two away. An
    /// unparsed section falls back to interpolating inside its line span.
    fn heading_top(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
    ) -> Option<f32> {
        let tops = self.cumulative_tops();
        self.heading_top_in(chunked, index, width, theme, &tops)
    }

    /// [`ChunkView::heading_top`] with precomputed cumulative section tops.
    fn heading_top_in(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        tops: &[f32],
    ) -> Option<f32> {
        self.heading_span_in(chunked, index, width, theme, tops)
            .map(|(top, _)| top)
    }

    /// Whole-document `(top, height)` of heading `index`.
    ///
    /// The chapter pill needs the heading's height as well as its top to know
    /// when the (possibly empty) heading block has scrolled above the viewport.
    fn heading_span_in(
        &self,
        chunked: &ChunkedMarkdown,
        index: usize,
        width: f32,
        theme: &Theme,
        tops: &[f32],
    ) -> Option<(f32, f32)> {
        let heading = chunked.headings().get(index)?;
        let section = chunked.sections().get(heading.section)?;
        // `estimate_block_height` expects the text width *inside* the page
        // margins (the same width `estimate_document_height` uses).
        let content_width = (width - theme.margin * 2.0).max(1.0);
        let start = tops.get(heading.section).copied().unwrap_or(0.0);
        if let Some(doc) = self.parsed.get(&heading.section) {
            // Parsed section block line numbers are 1-based *inside the slice*.
            let line_offset = section.start_line.saturating_sub(1);
            let mut y = start;
            for block in &doc.blocks {
                let first = block.start_line + line_offset;
                let last = block.end_line + line_offset;
                if first <= heading.line && heading.line <= last {
                    let height = estimate_block_height(block, content_width, theme, None);
                    return Some((y, height));
                }
                y += estimate_block_height(block, content_width, theme, None);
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
fn renumber_block(block: &mut Block, next: &mut usize) {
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
enum OutlineTarget {
    /// Top-level block index of a fully parsed document.
    Block(usize),
    /// Heading index of a chunked document.
    Chunk(usize),
}

/// The outline heading at the current reading position, if any.
#[derive(Debug, Default)]
struct ActiveOutline {
    /// Index into `Document::outline()` or `ChunkedMarkdown::headings()`.
    index: Option<usize>,
    /// Heading text for the floating chapter pill.
    text: Option<String>,
    /// Whole-document top of the active heading.
    top: Option<f32>,
    /// Approximate height of the active heading in document pixels.
    height: f32,
}

/// Cached outline rows for the active tab.
///
/// Heading strings are shared (`Arc<str>`), so a frame clones cheap handles and
/// only flips the `active` flag instead of allocating one `String` per heading.
#[derive(Debug, Clone)]
struct OutlineCache {
    tab: TabId,
    content_hash: u64,
    chunked: bool,
    rows: Arc<[OutlineRow]>,
}

impl OutlineCache {
    fn matches(&self, tab: TabId, content_hash: u64, chunked: bool) -> bool {
        self.tab == tab && self.content_hash == content_hash && self.chunked == chunked
    }
}

/// Cached tab-bar metadata.
///
/// Titles are `Arc<str>` copies of `Tab::title`, refreshed only when a tab is
/// added/removed, renamed, or changes its updated/error flag. Per-frame work is
/// then a cheap handle clone plus the active flag.
#[derive(Debug, Default)]
struct TabItemsCache {
    rows: Vec<(TabId, Arc<str>, bool, bool)>,
}

impl TabItemsCache {
    fn refresh(&mut self, tabs: &TabSet) {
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
enum HoverKey {
    Toolbar(ToolbarAction),
    SidebarToggle,
    SidebarTab(SidebarMode),
    TabClose(usize),
    Search(SearchBarAction),
    CodeCopy,
}

/// A hover target and the anchor rectangle its tooltip points at.
#[derive(Debug, Clone, Copy)]
struct HoverTarget {
    key: HoverKey,
    rect: Rect,
}

/// A body action performed on a click *release* without a drag.
///
/// Deferring link navigation / `<details>` toggles / copy buttons until the
/// release means a drag that starts on top of them can still select text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BodyAction {
    Link(String),
    Details(usize),
    CodeCopy(usize),
}

struct WindowState {
    window: Arc<Window>,
    /// Kept alive for the lifetime of the surface.
    _context: softbuffer::Context<Arc<Window>>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    tabs: TabSet,
    /// Layout caches keyed by stable tab id (removed when a tab closes).
    renderers: HashMap<TabId, Renderer>,
    /// Lazily parsed section cache for chunked Markdown tabs.
    chunk_views: HashMap<TabId, ChunkView>,
    /// Shared outline rows (heading text allocations are reused per document).
    outline_cache: Option<OutlineCache>,
    /// Shared tab-bar titles (interior mutability keeps `tab_items(&self)`).
    tab_items_cache: RefCell<TabItemsCache>,
    /// Prepared syntax highlighting for code tabs (background jobs).
    code_highlights: HashMap<TabId, Arc<HighlightJob>>,
    theme: Theme,
    dark: bool,
    /// Theme mode from the user settings (System follows the OS theme).
    theme_mode: ThemeMode,
    custom_theme: qmdv_core::settings::CustomTheme,
    /// OS dark-mode preference reported by the window.
    os_dark: bool,
    font_size: f32,
    font_weight: u16,
    /// Wheel notches scroll this many text lines.
    scroll_lines: f32,
    /// Middle-click autoscroll speed multiplier.
    autoscroll_speed: f32,
    /// Animate wheel / keyboard scrolling with an ease-out motion.
    smooth_scroll: bool,
    zoom: f32,
    toolbar_style: ToolbarStyle,
    tab_style: TabBarStyle,
    sidebar_style: SidebarStyle,
    search_style: SearchBarStyle,
    scale: f32,
    /// Scale used by the last frame (DPI-change detection).
    last_scale: f32,
    physical_w: u32,
    physical_h: u32,
    surface_size: (u32, u32),
    cursor: (f32, f32),
    modifiers: ModifiersState,
    /// Toolbar button under the pointer (hover highlight).
    toolbar_hover: Option<ToolbarAction>,
    /// Search-bar button under the pointer.
    search_hover: Option<SearchBarAction>,
    /// Hoverable target under the pointer (tooltip anchor).
    hover: Option<HoverTarget>,
    /// When the current hover target was entered.
    hover_since: Instant,
    /// The hover tooltip is currently painted (avoids redraw loops).
    tooltip_visible: bool,

    // Directory sidebar.
    sidebar: TreeState,
    /// Configured tree root; `None` means the sidebar is unavailable.
    tree_root: Option<PathBuf>,
    sidebar_mode: SidebarMode,
    /// The drawer is shown. Ctrl+B / the toolbar button flips it.
    sidebar_open: bool,
    sidebar_width: f32,
    tree_scroll: f32,
    splitter_drag: bool,
    /// Cursor icon currently applied to the window.
    cursor_icon: CursorIcon,

    // Recent view.
    /// Draw the "最近のアクセス" view over the document body.
    show_recent: bool,
    recent_scroll: f32,
    recent_max_scroll: f32,
    recent_row_rects: Vec<Rect>,
    recent_hover: Option<usize>,

    // Floating chapter pill. The drawn rect consumes presses / hover so the
    // document links underneath the pill cannot be activated.
    chapter_badge_rect: Option<Rect>,

    // Code-block copy feedback.
    code_notice: Option<(String, Instant)>,

    // Overlay scrollbar.
    scrollbar_hover: bool,
    scrollbar_drag: Option<ScrollbarDrag>,
    scrollbar_visible_until: Instant,
    /// Whether the last frame painted a visible scrollbar (for expiry redraws).
    scrollbar_drawn: bool,

    // Middle-click autoscroll.
    autoscroll: Option<Autoscroll>,

    // Smooth wheel / keyboard scrolling.
    scroll_motion: Option<ScrollMotion>,

    // Right-click context menu.
    /// The menu and the tab its actions apply to.
    context_menu: Option<(ContextMenu, TabId)>,

    // Settings panel overlay.
    settings_open: bool,
    settings_scroll: f32,
    /// Command id waiting for the next key press.
    settings_capture: Option<String>,

    // Search.
    search: SearchUi,

    // Selection.
    selection: Option<Selection>,
    /// Scroll-stable selection anchor/focus in document coordinates.
    selection_anchor: Option<(f32, f32)>,
    selection_focus: Option<(f32, f32)>,
    last_click: Option<(Instant, f32, f32)>,
    click_count: u32,
    whole_document_selected: bool,
    selecting: bool,
    /// Action to run on release if the press did not turn into a drag.
    pending_body_action: Option<BodyAction>,
    /// Last edge auto-scroll tick for a drag selection (16 ms throttle).
    selection_autoscroll_last: Option<Instant>,

    // IME state for the search bar.
    ime_enabled: bool,
}

impl WindowState {
    fn new(
        window: Arc<Window>,
        tabs: TabSet,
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
        let mut renderers = HashMap::new();
        for tab in tabs.tabs() {
            renderers.insert(tab.id, Renderer::new());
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
            let mut sidebar = TreeState::new(root);
            if let Some(path) = tabs.active().and_then(|tab| tab.path.clone()) {
                sidebar.focus_path(&path);
            }
            sidebar
        } else {
            TreeState::default()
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
            theme,
            dark,
            theme_mode: settings.theme,
            custom_theme: settings.custom_theme.clone(),
            os_dark: dark,
            font_size: settings.font_size,
            font_weight: settings.font_weight,
            scroll_lines: settings.scroll_lines,
            autoscroll_speed: settings.autoscroll_speed,
            smooth_scroll: settings.smooth_scroll,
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
            scrollbar_hover: false,
            scrollbar_drag: None,
            scrollbar_visible_until: Instant::now(),
            scrollbar_drawn: false,
            autoscroll: None,
            scroll_motion: None,
            context_menu: None,
            settings_open: false,
            settings_scroll: 0.0,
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
    fn ui_width(&self) -> f32 {
        ui_size(self.physical_w, self.physical_h).0
    }

    /// Window height in device (physical) pixels.
    fn ui_height(&self) -> f32 {
        ui_size(self.physical_w, self.physical_h).1
    }

    /// Physical drawer width limits (minimum 150 logical px, at most 60%).
    fn sidebar_limits(&self) -> (f32, f32) {
        sidebar_limits_for(self.ui_width(), self.scale)
    }

    fn clamped_sidebar_width(&self) -> f32 {
        let (min, max) = self.sidebar_limits();
        self.sidebar_width.clamp(min, max)
    }

    fn set_sidebar_width(&mut self, width: f32) {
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
    fn splitter_width(&self) -> f32 {
        SPLITTER_WIDTH * self.scale
    }

    /// Overlay scrollbar width in physical pixels.
    fn scrollbar_width(&self) -> f32 {
        SCROLLBAR_WIDTH * self.scale
    }

    /// Hover band width that reveals the overlay scrollbar (physical px).
    fn scrollbar_hover_margin(&self) -> f32 {
        SCROLLBAR_HOVER_MARGIN * self.scale
    }

    fn toolbar_height(&self) -> f32 {
        self.toolbar_style.height
    }

    fn tab_bar_height(&self) -> f32 {
        self.tab_style.height
    }

    /// Y of the first row below the toolbar and the tab bar.
    fn body_top(&self) -> f32 {
        self.toolbar_height() + self.tab_bar_height()
    }

    fn toolbar_layout(&self) -> ToolbarLayout {
        ToolbarLayout::compute(self.ui_width(), self.toolbar_style)
    }

    /// Y of the top of the tab bar strip.
    fn tab_bar_top(&self) -> f32 {
        self.body_top() - self.tab_bar_height()
    }

    /// Width reserved at the left of the tab bar for the sidebar toggle.
    ///
    /// Unified in both drawer states: the button always sits at the left end of
    /// the main tab bar (the sidebar strip no longer owns a toggle).
    fn tab_bar_inset(&self) -> f32 {
        tab_toggle_inset(self.sidebar_available(), self.sidebar_open, self.scale)
    }

    /// The tab-bar sidebar toggle square (open and closed states alike).
    fn tab_toggle_rect(&self) -> Option<Rect> {
        tab_toggle_rect_for(
            self.tab_bar_inset(),
            self.tab_bar_top(),
            self.tab_bar_height(),
        )
    }

    /// Tab-bar layout including the sidebar-open inset.
    fn tab_layout(&self) -> TabBarLayout {
        let items = self.tab_items();
        TabBarLayout::compute_with_inset(
            &items,
            self.ui_width(),
            self.tab_style,
            self.tab_bar_inset(),
        )
    }

    /// Whether a modal overlay is open (tooltips and hover edits are disabled).
    fn modal_open(&self) -> bool {
        self.settings_open || self.context_menu.is_some()
    }

    /// Apply a cursor icon, touching the window only when it changes.
    fn apply_cursor(&mut self, icon: CursorIcon) {
        if self.cursor_icon != icon {
            self.cursor_icon = icon;
            self.window.set_cursor(icon);
        }
    }

    /// Hoverable target under a window-space point.
    fn hover_target_at(&self, x: f32, y: f32) -> Option<HoverTarget> {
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
                let has_matches = !self.search.state.matches().is_empty();
                let layout = SearchBarLayout::compute(
                    rect,
                    self.search_style,
                    &self.search.status(),
                    has_matches,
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
                }
            }
        }
        None
    }

    /// Active binding for a command id, or a fallback when unbound.
    fn shortcut_text(&self, settings: &Settings, id: &str, fallback: &str) -> String {
        settings
            .shortcuts
            .get(id)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| fallback.to_owned())
    }

    /// Tooltip / hint text for a hover key, using the user's active bindings.
    fn hover_text(&self, key: HoverKey, settings: &Settings) -> String {
        match key {
            HoverKey::Toolbar(action) => {
                let id = match action {
                    ToolbarAction::OpenFile => "open_file",
                    ToolbarAction::OpenFolder => "open_folder",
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
        }
    }

    /// Whether the drawer has anything to show: a directory tree or the
    /// active Markdown document's outline. Opening a single file (or starting
    /// with the welcome tab) must still allow the outline to be opened even
    /// when no folder root is configured.
    fn sidebar_available(&self) -> bool {
        self.tree_root.is_some()
            || self
                .tabs
                .active()
                .is_some_and(|tab| tab.kind == TabKind::Markdown)
    }

    /// Open/close the drawer. Inert when there is neither a tree nor an
    /// outline to show.
    fn toggle_sidebar(&mut self) {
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
    fn sidebar_visible_width(&self) -> f32 {
        if self.sidebar_available() && self.sidebar_open {
            self.clamped_sidebar_width()
        } else {
            0.0
        }
    }

    fn search_bar_height(&self) -> f32 {
        if self.search.open {
            self.search_style.height
        } else {
            0.0
        }
    }

    fn content_rect(&self) -> Rect {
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

    fn sidebar_rect(&self) -> Rect {
        let height = self.ui_height();
        let y = self.body_top();
        let width = self.sidebar_visible_width();
        Rect::new(0.0, y, width, (height - y).max(0.0))
    }

    /// The sidebar area below the "ファイル / 目次" switcher.
    fn sidebar_content_rect(&self) -> Rect {
        sidebar_content_rect(self.sidebar_rect(), self.sidebar_style)
    }

    fn splitter_rect(&self) -> Rect {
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

    fn search_rect(&self) -> Rect {
        let (width, height) = (self.ui_width(), self.ui_height());
        let h = self.search_bar_height();
        let x = self.content_rect().x;
        Rect::new(x, height - h, (width - x).max(1.0), h)
    }

    /// Size of the document body (window minus tab bar, sidebar and search bar).
    fn content_size(&self) -> (f32, f32) {
        let rect = self.content_rect();
        (rect.width, rect.height)
    }

    fn request_redraw(&self) {
        self.window.request_redraw();
    }

    fn update_title(&self) {
        let title = match self.tabs.active() {
            Some(tab) => format!("{} \u{2014} qmdv", tab.display_title()),
            // The recent list itself is the window content at startup.
            None if self.show_recent => format!("{RECENT_VIEW_TITLE} \u{2014} qmdv"),
            None => "qmdv".to_owned(),
        };
        self.window.set_title(&title);
    }

    fn tab_items(&self) -> Vec<TabBarItem> {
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

    fn max_scroll(&mut self) -> f32 {
        let width = self.content_size().0;
        let Some(id) = self.tabs.active_id() else {
            return 0.0;
        };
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
    fn chunk_total_height(&mut self, id: TabId) -> Option<f32> {
        let width = self.content_size().0;
        let (chunked, hash) = {
            let tab = self.tabs.tab(id)?;
            (tab.chunked.clone()?, tab.content_hash)
        };
        let theme = self.theme;
        let view = self.chunk_views.entry(id).or_default();
        Some(view.total(&chunked, hash, width, &theme))
    }

    fn clamp_scroll(&mut self) {
        let max = self.max_scroll();
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = tab.scroll_y.clamp(0.0, max);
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
    fn cancel_scroll_motion(&mut self) {
        self.scroll_motion = None;
    }

    fn scroll_by(&mut self, dy: f32) {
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
    fn scroll_by_instant(&mut self, dy: f32) {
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
    fn scroll_by_trackpad(&mut self, dy: f32) {
        self.scroll_motion = None;
        self.scroll_by_instant(dy);
    }

    /// PageUp / PageDown are discrete jumps. Easing a whole page feels
    /// disorienting, so they stay instant (Arrow keys keep the easing).
    fn scroll_page(&mut self, dy: f32) {
        self.scroll_motion = None;
        self.scroll_by_instant(dy);
    }

    /// Jump the body to an absolute scroll offset (scrollbar clicks/drags).
    fn set_body_scroll(&mut self, scroll: f32) {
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
    fn advance_scroll_motion(&mut self, now: Instant) -> Option<Instant> {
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
    fn extend_focus_for_scroll(&mut self, scroll_y: f32) {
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
    fn selection_autoscroll_tick(&mut self) -> Option<Instant> {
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
    fn mark_scrolled(&mut self) {
        self.scrollbar_visible_until = Instant::now() + Duration::from_millis(SCROLLBAR_LINGER_MS);
    }

    /// Whether a middle-click autoscroll session is running.
    fn autoscroll_active(&self) -> bool {
        self.autoscroll.is_some()
    }

    /// Begin autoscrolling from `(x, y)` in window physical pixels.
    fn start_autoscroll(&mut self, x: f32, y: f32) {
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
    fn stop_autoscroll(&mut self) -> bool {
        self.autoscroll.take().is_some()
    }

    /// Advance the autoscroll integration. Returns the next timer deadline
    /// while a session is active (used to drive `ControlFlow::WaitUntil`).
    ///
    /// A redraw is requested only when the scroll offset actually moved: at an
    /// edge the velocity can stay non-zero while the view is pinned, and an
    /// unconditional redraw would spin the CPU at 60 fps for nothing.
    fn autoscroll_tick(&mut self, now: Instant) -> Option<Instant> {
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
    fn active_scroll_y(&self) -> f32 {
        self.tabs.active().map(|tab| tab.scroll_y).unwrap_or(0.0)
    }

    /// Move the active tab to an absolute scroll offset without touching the
    /// overlay-scrollbar linger timer.
    fn set_active_scroll(&mut self, scroll: f32) {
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
    fn scrollbar_geometry(&mut self) -> Option<ScrollbarGeometry> {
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

    fn scrollbar_visible(&self) -> bool {
        self.scrollbar_drag.is_some()
            || self.scrollbar_hover
            || Instant::now() < self.scrollbar_visible_until
    }

    /// Expire the linger timer: returns the next deadline or redraws to hide
    /// a scrollbar whose timer just ran out.
    fn scrollbar_tick(&mut self) -> Option<Instant> {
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

    fn max_tree_scroll(&self) -> f32 {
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
    fn toggle_sidebar_mode(&mut self) {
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
    fn active_outline(&mut self) -> ActiveOutline {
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
            let view = self.chunk_views.entry(id).or_default();
            view.ensure(&chunked, hash, width, &theme);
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
                    .heading_top_in(&chunked, index, width, &theme, tops.as_ref())
                    .unwrap_or(0.0);
                if top <= target {
                    active = Some(index);
                    break;
                }
            }
            let text = active.map(|index| chunked.headings()[index].text.clone());
            let (top, height) = active
                .and_then(|index| {
                    view.heading_span_in(&chunked, index, width, &theme, tops.as_ref())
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
    fn outline_rows(&mut self, active: Option<usize>) -> Vec<OutlineRow> {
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
    fn outline_target_at(&self, y: f32) -> Option<OutlineTarget> {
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
    fn scroll_to_outline(&mut self, target: OutlineTarget) {
        match target {
            OutlineTarget::Block(index) => self.scroll_to_block(index),
            OutlineTarget::Chunk(index) => self.scroll_to_chunk_heading(index),
        }
    }

    /// Scroll to a heading of the active chunked tab.
    fn scroll_to_chunk_heading(&mut self, index: usize) {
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
        let view = self.chunk_views.entry(id).or_default();
        view.ensure(&chunked, hash, width, &theme);
        let Some(top) = view.prepare_heading(&chunked, index, width, &theme) else {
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
    fn scroll_to_block(&mut self, index: usize) {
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
    fn scroll_to_fragment(&mut self, fragment: &str) {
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
    fn link_at(&self, x: f32, y: f32) -> Option<String> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)?.link_at(x, y)
    }

    /// `<details>` block id under a window-space point.
    fn details_at(&self, x: f32, y: f32) -> Option<usize> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)?.details_at(x, y)
    }

    /// Source text of the Markdown code block whose stable id is `block`.
    ///
    /// Chunked documents look the id up in the currently rendered slice; full
    /// documents use the parsed AST directly.
    fn code_block_text(&self, block: usize) -> Option<String> {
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
    fn code_copy_at(&self, x: f32, y: f32) -> Option<usize> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)?.code_copy_at(x, y)
    }

    /// Toggle a disclosure block (per-tab state lives in the parsed document).
    fn toggle_details(&mut self, block_id: usize) -> bool {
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
    fn sync_media(&mut self, images: &SharedImages) {
        for tab in self.tabs.tabs() {
            let Some(renderer) = self.renderers.get_mut(&tab.id) else {
                continue;
            };
            let media = tab
                .path
                .as_deref()
                .and_then(Path::parent)
                .map(|dir| MediaContext::new(dir.to_path_buf(), images.clone()));
            renderer.set_media(media);
        }
    }

    fn clamp_tree_scroll(&mut self) {
        let max = self.max_tree_scroll();
        self.tree_scroll = self.tree_scroll.clamp(0.0, max);
    }

    fn tree_scroll_by(&mut self, dy: f32) {
        let max = self.max_tree_scroll();
        self.tree_scroll = (self.tree_scroll + dy).clamp(0.0, max);
    }

    fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_anchor = None;
        self.selection_focus = None;
        self.whole_document_selected = false;
        self.selecting = false;
        self.pending_body_action = None;
    }

    fn sync_tree_selection(&mut self) {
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
    fn set_tree_root(&mut self, root: PathBuf) {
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
    fn on_active_changed(&mut self) {
        // Autoscroll belongs to the previous tab's content; activating any tab
        // (including the Welcome tab) dismisses the recent-access overlay.
        self.autoscroll = None;
        self.scroll_motion = None;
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
    fn release_inactive_snapshots(&mut self) {
        let active = self.tabs.active_id();
        for (id, renderer) in self.renderers.iter_mut() {
            if Some(*id) != active {
                renderer.release_inactive();
            }
        }
        self.code_highlights.retain(|tab, _| Some(*tab) == active);
    }

    fn total_height_current(&mut self) -> f32 {
        let width = self.content_size().0;
        let Some(id) = self.tabs.active_id() else {
            return 0.0;
        };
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

    fn apply_theme(&mut self) {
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
    fn refresh_scale(&mut self) -> bool {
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
    fn set_scale(&mut self, new_scale: f32) {
        if !new_scale.is_finite() || new_scale <= 0.0 {
            return;
        }
        let ratio = dpi_ratio(new_scale, self.scale);
        self.scale = new_scale;
        // Every tab (not only the active one) keeps its relative position.
        rescale_tab_scrolls(&mut self.tabs, ratio);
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
    fn autoscroll_indicator_radius(&self) -> f32 {
        AUTOSCROLL_INDICATOR_RADIUS * self.scale
    }

    /// Adopt new settings values (the app owns the canonical copy).
    ///
    /// `appearance` is false for changes that do not affect layout or colors
    /// (e.g. the wheel scroll amount) so the expensive cache reset is skipped.
    fn set_settings(&mut self, settings: &Settings, appearance: bool) {
        self.scroll_lines = settings.scroll_lines;
        self.autoscroll_speed = settings.autoscroll_speed;
        self.smooth_scroll = settings.smooth_scroll;
        if !self.smooth_scroll {
            // Turning the animation off must not leave a motion running.
            self.scroll_motion = None;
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

    fn apply_os_theme(&mut self, dark: bool) {
        self.os_dark = dark;
        if self.theme_mode == ThemeMode::System && self.dark != dark {
            self.apply_theme();
        }
    }

    /// Open/close the settings overlay.
    fn toggle_settings_panel(&mut self) {
        // The overlay is modal: an active autoscroll / eased scroll would keep
        // moving the body behind it.
        self.stop_autoscroll();
        self.cancel_scroll_motion();
        self.settings_open = !self.settings_open;
        self.settings_capture = None;
        self.context_menu = None;
        self.hover = None;
        self.tooltip_visible = false;
        if self.settings_open {
            self.settings_scroll = 0.0;
            self.clear_selection();
        }
    }

    fn settings_panel(&self, settings: &Settings) -> SettingsPanel {
        let (width, height) = (self.ui_width(), self.ui_height());
        SettingsPanel::compute(width, height, &self.theme, settings, self.settings_scroll)
    }

    /// Apply a new zoom, keeping the document fraction at the viewport center.
    /// Returns `true` when the zoom actually changed (the caller can then drop
    /// the glyph cache, whose sizes are all for the old scale).
    fn set_zoom(&mut self, zoom: f32) -> bool {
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

    fn zoom_in(&mut self) -> bool {
        self.set_zoom(self.zoom + ZOOM_STEP)
    }

    fn zoom_out(&mut self) -> bool {
        self.set_zoom(self.zoom - ZOOM_STEP)
    }

    fn reset_zoom(&mut self) -> bool {
        self.set_zoom(1.0)
    }

    // ------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------

    /// Build a searchable text index for the active tab.
    ///
    /// Markdown tabs use the document projection; code tabs search their raw
    /// line text so the code viewer is searchable too.
    fn search_index(&self) -> Option<TextIndex> {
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

    fn refresh_search(&mut self) {
        let index = self.search_index();
        self.search.refresh_index(index);
    }

    /// Build the active tab's search index if it was released (F3 after tab
    /// switch / after the bar was closed).
    fn ensure_search_index(&mut self) {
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

    /// Toggle soft wrapping for the active code tab (Alt+Z).
    fn toggle_code_wrap(&mut self) -> bool {
        let Some(id) = self.tabs.active_id() else {
            return false;
        };
        let Some(tab) = self.tabs.tab_mut(id) else {
            return false;
        };
        if tab.kind != TabKind::Code {
            return false;
        }
        tab.wrap = !tab.wrap;
        let wrap = tab.wrap;
        if let Some(renderer) = self.renderers.get_mut(&id) {
            renderer.set_code_wrap(wrap);
        }
        self.cancel_scroll_motion();
        self.clear_selection();
        self.clamp_scroll();
        true
    }

    /// Scroll the active code tab horizontally (Shift+wheel / Shift+arrows).
    fn scroll_code_horizontal(&mut self, dx: f32) {
        let Some(id) = self.tabs.active_id() else {
            return;
        };
        let movable = self
            .tabs
            .tab(id)
            .is_some_and(|tab| tab.kind == TabKind::Code && !tab.wrap);
        if !movable {
            return;
        }
        self.clear_selection();
        if let Some(renderer) = self.renderers.get_mut(&id) {
            renderer.scroll_code_horizontal(dx);
        }
    }

    /// Place the IME candidate window at the search bar caret.
    fn update_ime_cursor_area(&self) {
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

    fn scroll_to_match(&mut self, range: Range<usize>) {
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
            let view = self.chunk_views.entry(tab_id).or_default();
            view.ensure(&chunked, hash, width, &theme);
            let Some(section) = chunked.sections().get(section_index) else {
                return;
            };
            // Use the parsed block height when the target section has not been
            // displayed yet (the coarse line estimate is inaccurate enough to
            // land a screen or two away in long sections).
            view.parse_section(
                &chunked,
                section_index,
                width,
                &theme,
                (section_index.saturating_sub(1), section_index + 1),
            );
            if section_index > 0 {
                view.parse_section(
                    &chunked,
                    section_index - 1,
                    width,
                    &theme,
                    (section_index - 1, section_index + 1),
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

    fn scroll_to_search_current(&mut self) {
        if let Some(range) = self.search.state.current_range() {
            self.scroll_to_match(range);
        }
    }

    fn open_search(&mut self) {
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

    fn close_search(&mut self) {
        self.search.close();
        self.cancel_scroll_motion();
        self.window.set_ime_allowed(false);
    }

    fn search_step(&mut self, forward: bool) {
        let range = if forward {
            self.search.state.next_match()
        } else {
            self.search.state.prev_match()
        };
        if let Some(range) = range {
            self.scroll_to_match(range);
        }
    }

    /// F3 outside the search bar: rebuild the index lazily if the query is
    /// non-empty, then move to the next/previous match.
    fn search_step_lazy(&mut self, forward: bool) {
        if self.search.query().is_empty() {
            return;
        }
        self.ensure_search_index();
        self.search_step(forward);
    }

    fn push_search_char(&mut self, ch: char) {
        self.ensure_search_index();
        self.search.push(ch);
        self.scroll_to_search_current();
        self.update_ime_cursor_area();
    }

    fn pop_search_char(&mut self) {
        self.ensure_search_index();
        self.search.pop();
        self.scroll_to_search_current();
        self.update_ime_cursor_area();
    }

    /// Append the committed IME text (the preedit is cleared by the caller).
    fn commit_search_text(&mut self, text: &str) {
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

    fn active_renderer(&self) -> Option<&Renderer> {
        let id = self.tabs.active_id()?;
        self.renderers.get(&id)
    }

    /// Scroll-stable selection in document coordinates.
    fn selection_doc(&self) -> Option<((f32, f32), (f32, f32))> {
        Some((self.selection_anchor?, self.selection_focus?))
    }

    /// Resolve the document-space selection against the current layout.
    fn refresh_selection_cache(&mut self) {
        let Some((anchor, focus)) = self.selection_doc() else {
            self.selection = None;
            return;
        };
        self.selection = self
            .active_renderer()
            .and_then(|renderer| renderer.selection_at_document(anchor, focus));
    }

    /// 1-based click count (single / double / triple) for the body.
    fn register_click(&mut self, x: f32, y: f32) -> u32 {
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

    fn begin_selection(&mut self, x: f32, y: f32) {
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
    fn extend_selection_to(&mut self, x: f32, y: f32) {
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

    fn update_selection(&mut self, x: f32, y: f32) {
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
    fn select_word_at(&mut self, x: f32, y: f32) {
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
    fn select_line_at(&mut self, x: f32, y: f32) {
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

    fn end_selection(&mut self) {
        self.selecting = false;
    }

    fn select_all_document(&mut self) {
        self.whole_document_selected = true;
        self.selecting = false;
        self.selection_anchor = Some((0.0, 0.0));
        self.selection_focus = Some((f32::MAX, f32::MAX));
        self.selection = self.active_renderer().and_then(Renderer::select_all);
    }

    fn copy_selection(&self) -> Option<String> {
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

    /// Copy the selected text, laying out the whole document when the
    /// selection spans more than the virtualized viewport.
    fn copy_selection_with_fonts(&mut self, fonts: &mut Fonts) -> Option<String> {
        if self.whole_document_selected {
            return self.copy_selection();
        }
        let (anchor, focus) = self.selection_doc()?;
        let width = self.content_size().0;
        let theme = self.theme;
        let id = self.tabs.active_id()?;
        let tab = self.tabs.tab(id)?;
        let renderer = self.renderers.get_mut(&id)?;
        if tab.chunked.is_some() {
            // Chunked documents only have the visible sections in memory;
            // resolve against the current snapshot (whole-document copy uses
            // the source directly via `copy_selection`).
            let selection = renderer.selection_at_document(anchor, focus)?;
            let text = renderer.selection_text(&selection);
            return (!text.is_empty()).then_some(text);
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
    fn copy_available(&self) -> bool {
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
    fn sidebar_click(&mut self, y: f32) -> Option<PathBuf> {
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

    fn redraw(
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
        let query = self.search.open.then(|| self.search.state.query_ref());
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
        if !fonts_loaded {
            // First frame: background only (fonts are loaded lazily afterwards).
            canvas.fill(self.theme.background);
        } else {
            // Clone the Arc (cheap) before borrowing the renderer; the job may
            // still be in flight, in which case the code view draws plain text.
            let code_job = active.and_then(|id| self.code_highlights.get(&id).cloned());
            let mut scroll_correction = 0.0f32;
            if let Some(id) = active {
                if let (Some(tab), Some(renderer)) =
                    (self.tabs.tab(id), self.renderers.get_mut(&id))
                {
                    let highlights = Highlights {
                        selection: None,
                        query,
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
                        let view = self.chunk_views.entry(id).or_default();
                        // `ensure` may be reached earlier via scroll/extent
                        // queries, but the recent view skips those: guarantee
                        // the section heights exist before the composite is
                        // built (or the body would silently render empty).
                        view.ensure(&chunked, hash, content_w, &theme);
                        // Capture the anchor before parsing / measuring can
                        // change the heights of sections above the viewport.
                        let anchor_section = view.section_at_y(scroll_y);
                        let anchor_offset = scroll_y - view.section_top(anchor_section);
                        let rebuilt =
                            view.ensure_composite(&chunked, scroll_y, content_h, content_w, &theme);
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
                // The toggle lives in the main tab bar now; the sidebar strip
                // keeps its full-width "ファイル / 目次" split.
                let show_toggle = false;
                match sidebar_mode {
                    SidebarMode::Tree if self.tree_root.is_some() => draw_sidebar(
                        fonts,
                        canvas,
                        self.sidebar.rows(),
                        sidebar_selected.as_deref(),
                        tree_scroll,
                        sidebar_rect,
                        sidebar_mode,
                        show_toggle,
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
                        show_toggle,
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
                        show_toggle,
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
                let has_search_matches = !self.search.state.matches().is_empty();
                let search_layout = SearchBarLayout::compute(
                    search_rect,
                    self.search_style,
                    &search_status,
                    has_search_matches,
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

/// A single `notify` watcher shared by every open file.
struct FileWatcher {
    watcher: RecommendedWatcher,
    dirs: HashSet<PathBuf>,
}

struct PendingReload {
    path: PathBuf,
    due: Instant,
    attempts_left: u8,
}

struct App {
    windows: HashMap<WindowId, WindowState>,
    /// A single font system / glyph cache shared by all windows and tabs.
    fonts: Fonts,
    fonts_loaded: bool,
    initial_tabs: Option<TabSet>,
    /// Sidebar root chosen from the command line for the first window.
    initial_root: Option<PathBuf>,
    /// Whether the first window opens on the recent view.
    initial_show_recent: bool,
    /// Recently opened files and folders.
    recent: RecentHistory,
    /// Where [`RecentHistory`] is persisted (`recent.json`).
    recent_path: Option<PathBuf>,
    bench: bool,
    /// `--bench-steady`: wait and report memory after the steady-state delay.
    bench_steady: bool,
    bench_steady_scheduled: bool,
    bench_steady_done: bool,
    bench_window: Option<WindowId>,
    bench_startup_ms: Option<f64>,
    bench_finished: bool,
    started: Instant,
    proxy: EventLoopProxy<UserEvent>,
    /// Monotonic generation for background document loads (P2-1).
    doc_generation: Arc<AtomicU64>,
    /// Newest generation requested per normalized path; older results are
    /// discarded in `on_document_ready`.
    pending_loads: HashMap<String, u64>,
    /// Background document reads currently in flight (bounded by
    /// [`MAX_CONCURRENT_DOCUMENT_LOADS`]).
    active_document_loads: usize,
    /// Reads waiting for a free worker slot, started by `pump_document_loads`.
    queued_document_loads: VecDeque<(PathBuf, u64)>,
    watcher: Option<FileWatcher>,
    pending_reloads: Vec<PendingReload>,
    /// Normalized keys of large files currently being re-read on a worker,
    /// mapped to the generation of that read. A newer change invalidates the
    /// in-flight read so its result cannot overwrite fresher content.
    reload_reads: HashMap<String, u64>,
    /// Monotonic generation for background reload reads.
    next_reload_generation: u64,
    /// Normalized keys of every open tab path, refreshed with the watches so
    /// unrelated filesystem events return before touching any tab.
    open_path_keys: HashSet<String>,
    /// Reused clipboard handle. On X11/Wayland the clipboard owner must stay
    /// alive for the content to remain available after the copy call, so the
    /// handle is kept for the life of the process instead of being dropped.
    clipboard: Option<arboard::Clipboard>,
    /// Background highlighter warm-up has been started.
    highlight_started: bool,
    /// The syntax/theme dumps are loaded and highlight jobs can be prepared.
    highlight_ready: bool,
    /// Highlight jobs currently computing, so redraws do not spawn duplicates.
    /// The trailing flag is the theme polarity the job was prepared for.
    pending_highlights: HashSet<(WindowId, TabId, u64, bool)>,
    /// Bumped by "clear cache"; results from earlier generations are dropped
    /// instead of being re-inserted into the cleared caches.
    cache_epoch: u64,
    /// Process-wide decoded-image cache (10 MB LRU) shared by all windows.
    images: SharedImages,
    /// One queue per image-decode worker (bounded concurrency).
    image_senders: Vec<mpsc::Sender<ImageRequest>>,
    /// Round-robin assignment of decode jobs to the worker lanes.
    image_scheduler: DecodeScheduler,
    /// Lazily created shared WebView running the bundled mermaid.js and KaTeX.
    web: Option<web_engine::WebEngine>,
    /// A Mermaid diagram or formula was seen; create the WebView on the next
    /// event-loop tick.
    web_wanted: bool,
    /// WebView creation failed; the Pure Rust renderers stay in use.
    web_failed: bool,
    /// The WebView2 profile is being deleted in the background; do not create a
    /// new engine (which would recreate the directory) until it finishes.
    web_cache_clearing: bool,
    /// Requests waiting for the lazily created WebView.
    web_mermaid_queue: Vec<MermaidRequest>,
    web_math_queue: Vec<MathRequest>,

    // Settings (one global model shared by every window).
    settings: Settings,
    settings_path: Option<PathBuf>,
    /// Canonical key spec -> command id, rebuilt when shortcuts change.
    shortcut_index: HashMap<String, String>,
    /// A settings write is scheduled for this time (debounced).
    settings_save_at: Option<Instant>,
    /// When the last save finished (to ignore our own watcher echo).
    settings_saved_at: Option<Instant>,
    /// A settings reload is scheduled for this time (debounced).
    settings_reload_at: Option<Instant>,
    /// Status line shown in the settings panel (save errors / warnings).
    settings_status: Option<String>,
    /// Startup load failure, shown again whenever the panel is opened.
    settings_load_warning: Option<String>,
    /// Watches the directory containing `settings.json`.
    settings_watcher: Option<RecommendedWatcher>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        initial_tabs: TabSet,
        initial_root: Option<PathBuf>,
        initial_show_recent: bool,
        bench: bool,
        bench_steady: bool,
        started: Instant,
        proxy: EventLoopProxy<UserEvent>,
        settings: Settings,
        settings_load_error: Option<String>,
        settings_path: Option<PathBuf>,
    ) -> Self {
        let image_senders = Self::spawn_image_workers(&proxy);
        // Scan system fonts on a worker thread so window creation and the first
        // (background-only) frame overlap with the expensive font discovery.
        {
            let font_proxy = proxy.clone();
            std::thread::spawn(move || {
                let db = qmdv_render::system_font_database();
                let _ = font_proxy.send_event(UserEvent::FontsReady(Box::new(db)));
            });
        }
        let shortcut_index = build_shortcut_index(&settings);
        let settings_load_warning = settings_load_error.map(|error| settings_load_notice(&error));
        let settings_status = settings_notices(
            settings_load_warning.as_deref(),
            &settings.shortcut_conflicts(),
        );
        // Seed the recent history with the launch targets before the first
        // frame: reopening a file from the history should list it first. The
        // benchmark must not touch user history (or pay its I/O cost).
        let mut recent = if bench {
            qmdv_core::recent::RecentHistory::default()
        } else {
            qmdv_core::recent::load_default()
        };
        let mut recent_changed = false;
        if !bench {
            if let Some(root) = initial_root.as_deref() {
                recent_changed |= recent.record(root);
            }
            for tab in initial_tabs.tabs() {
                if let Some(path) = tab.path.as_deref() {
                    recent_changed |= recent.record(path);
                }
            }
        }
        let recent_path = if bench {
            None
        } else {
            qmdv_core::recent::recent_path()
        };
        if recent_changed {
            if let Some(path) = recent_path.as_deref() {
                let _ = recent.save(path);
            }
        }
        let mut app = Self {
            windows: HashMap::new(),
            fonts: Fonts::new(),
            fonts_loaded: false,
            initial_tabs: Some(initial_tabs),
            initial_root,
            initial_show_recent,
            recent,
            recent_path,
            bench,
            bench_steady,
            bench_steady_scheduled: false,
            bench_steady_done: false,
            bench_window: None,
            bench_startup_ms: None,
            bench_finished: false,
            started,
            proxy,
            doc_generation: Arc::new(AtomicU64::new(0)),
            pending_loads: HashMap::new(),
            active_document_loads: 0,
            queued_document_loads: VecDeque::new(),
            watcher: None,
            pending_reloads: Vec::new(),
            reload_reads: HashMap::new(),
            next_reload_generation: 1,
            open_path_keys: HashSet::new(),
            clipboard: None,
            highlight_started: false,
            highlight_ready: false,
            pending_highlights: HashSet::new(),
            cache_epoch: 0,
            images: SharedImages::default(),
            image_senders,
            image_scheduler: DecodeScheduler::default(),
            web: None,
            web_wanted: false,
            web_failed: false,
            web_cache_clearing: false,
            web_mermaid_queue: Vec::new(),
            web_math_queue: Vec::new(),
            settings,
            settings_path,
            shortcut_index,
            settings_save_at: None,
            settings_saved_at: None,
            settings_reload_at: None,
            settings_status,
            settings_load_warning,
            settings_watcher: None,
        };
        if !bench {
            app.start_settings_watcher();
        }
        app
    }

    /// Record an explicit open in the recent history and persist it.
    fn record_recent(&mut self, path: &Path) {
        if self.recent.record(path) {
            if let Some(recent_path) = self.recent_path.as_deref() {
                let _ = self.recent.save(recent_path);
            }
        }
    }

    /// Open a row from the "最近のアクセス" view.
    fn open_recent_entry(&mut self, window_id: WindowId, entry: RecentEntry) {
        if entry.is_dir {
            let root = canonical_path(&entry.path);
            let readme = find_readme(&root);
            // One record is enough; opening the README records it separately
            // through `open_path_in_window`.
            self.record_recent(&entry.path);
            if let Some(state) = self.windows.get_mut(&window_id) {
                // `set_tree_root` also hides the recent view.
                state.set_tree_root(root);
                state.request_redraw();
            }
            if let Some(readme) = readme {
                self.open_path_in_window(window_id, readme);
            } else if let Some(state) = self.windows.get_mut(&window_id) {
                // No README: keep the (possibly empty) tabs and show the
                // "select a file" hint instead of the recent overlay.
                state.cancel_scroll_motion();
                state.request_redraw();
            }
        } else {
            self.record_recent(&entry.path);
            if let Some(state) = self.windows.get_mut(&window_id) {
                state.show_recent = false;
                state.cancel_scroll_motion();
                state.request_redraw();
            }
            self.open_path_in_window(window_id, entry.path);
        }
    }

    /// Current startup/duplicate warnings for the settings panel footer.
    fn settings_notice(&self) -> Option<String> {
        settings_notices(
            self.settings_load_warning.as_deref(),
            &self.settings.shortcut_conflicts(),
        )
    }

    /// Watch the directory holding `settings.json` so external edits are
    /// picked up. Failures are non-fatal: the app just keeps its current
    /// values.
    fn start_settings_watcher(&mut self) {
        if self.settings_watcher.is_some() {
            return;
        }
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        // Do not create the config directory just to watch it: it appears with
        // the first save (and the watcher starts then).
        if !dir.is_dir() {
            return;
        }
        match build_settings_watcher(self.proxy.clone(), &dir) {
            Ok(watcher) => self.settings_watcher = Some(watcher),
            Err(error) => eprintln!("qmdv: settings watcher unavailable: {error}"),
        }
    }

    /// Push the current settings into every window and reset layout caches
    /// when the appearance changed.
    fn apply_settings(&mut self, appearance: bool) {
        let settings = self.settings.clone();
        for state in self.windows.values_mut() {
            state.set_settings(&settings, appearance);
        }
        self.shortcut_index = build_shortcut_index(&self.settings);
        if appearance {
            self.fonts.clear_glyph_cache();
        }
        self.request_redraw_all();
    }

    /// Apply + schedule the debounced write after a user edit.
    fn commit_settings(&mut self, appearance: bool) {
        self.apply_settings(appearance);
        self.settings_save_at =
            Some(Instant::now() + Duration::from_millis(SETTINGS_SAVE_DEBOUNCE_MS));
    }

    /// Write the settings now (debounce deadline / app exit).
    fn flush_settings(&mut self) {
        self.settings_save_at = None;
        let Some(path) = self.settings_path.clone() else {
            self.settings_status = Some("設定ファイルの保存先を特定できません".to_owned());
            return;
        };
        match self.settings.clone().sanitized().save(&path) {
            Ok(()) => {
                self.settings_saved_at = Some(Instant::now());
                // The first save creates the config directory; start watching
                // it now so later external edits are picked up.
                self.start_settings_watcher();
            }
            Err(error) => {
                self.settings_status = Some(format!("設定を保存できません: {error}"));
            }
        }
        self.request_redraw_all();
    }

    /// Reload `settings.json` after an external edit. Parse errors keep the
    /// current values (unlike startup, which falls back to the defaults).
    fn reload_settings(&mut self) {
        self.settings_reload_at = None;
        if self.settings_save_at.is_some() {
            // A local edit is about to be written; it wins.
            return;
        }
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        match Settings::try_load(&path) {
            Ok(settings) => {
                if settings == self.settings {
                    return;
                }
                let appearance = settings_appearance_differs(&self.settings, &settings);
                self.settings = settings;
                self.apply_settings(appearance);
                // Keep startup warnings visible; a fixed conflict disappears.
                self.settings_status = self.settings_notice();
            }
            Err(error) => {
                self.settings_status = Some(format!("設定を再読み込みできません: {error}"));
                self.request_redraw_all();
            }
        }
    }

    /// Watcher event for `settings.json`: debounce, then reload on the next
    /// event-loop tick.
    fn on_settings_changed(&mut self) {
        if self
            .settings_saved_at
            .is_some_and(|at| at.elapsed() < Duration::from_millis(SETTINGS_SAVE_ECHO_MS))
        {
            // Our own save; the in-memory settings already match the file.
            return;
        }
        self.settings_reload_at =
            Some(Instant::now() + Duration::from_millis(SETTINGS_RELOAD_DEBOUNCE_MS));
    }

    /// Bind `spec` to `command`. The new binding wins: any other command that
    /// used the same key is unbound and reported in the returned warning.
    fn assign_shortcut(&mut self, command: &str, spec: &KeySpec) -> Option<String> {
        let canonical = spec.canonical();
        let mut released = Vec::new();
        for (id, current) in self.settings.shortcuts.iter_mut() {
            if id == command || current.trim().is_empty() {
                continue;
            }
            if KeySpec::parse(current)
                .map(|parsed| parsed.canonical())
                .ok()
                .as_deref()
                == Some(canonical.as_str())
            {
                released.push(qmdv_core::settings::command_label(id).to_owned());
                *current = String::new();
            }
        }
        self.settings
            .shortcuts
            .insert(command.to_owned(), spec.to_string());
        self.shortcut_index = build_shortcut_index(&self.settings);
        self.settings_save_at =
            Some(Instant::now() + Duration::from_millis(SETTINGS_SAVE_DEBOUNCE_MS));
        self.request_redraw_all();
        if released.is_empty() {
            None
        } else {
            Some(format!(
                "{} と重複していたため、その割当を解除しました",
                released.join("、")
            ))
        }
    }

    /// Command id triggered by a key event, if any.
    ///
    /// The lookup accepts the macOS `Cmd` (Super) / `Ctrl` aliasing in both
    /// directions, so the `Ctrl+O` default also fires on `Cmd+O` and a
    /// `Cmd+…` binding works with `Ctrl` on other platforms.
    fn match_shortcut(
        &self,
        event: &winit::event::KeyEvent,
        modifiers: ModifiersState,
    ) -> Option<String> {
        let spec = event_key_spec(event, modifiers)?;
        shortcut_canonical_candidates(&spec)
            .into_iter()
            .find_map(|key| self.shortcut_index.get(&key).cloned())
    }

    /// Scroll the settings panel by `delta` logical pixels.
    fn scroll_settings_panel(&mut self, window_id: WindowId, delta: f32) {
        let next = {
            let Some(state) = self.windows.get(&window_id) else {
                return;
            };
            if !state.settings_open {
                return;
            }
            let panel = state.settings_panel(&self.settings);
            panel.scrolled_by(delta)
        };
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.settings_scroll = next;
            state.request_redraw();
        }
    }

    /// Execute a settings-panel click.
    fn run_settings_action(&mut self, window_id: WindowId, action: SettingsAction) {
        match action {
            SettingsAction::None => {}
            SettingsAction::SetTheme(mode) => {
                if self.settings.theme != mode {
                    self.settings.theme = mode;
                    self.commit_settings(true);
                }
            }
            SettingsAction::SetStartupMode(mode) => {
                if self.settings.startup_mode != mode {
                    self.settings.startup_mode = mode;
                    self.commit_settings(false);
                }
            }
            SettingsAction::SetChapterBadge(enabled) => {
                if self.settings.chapter_badge != enabled {
                    self.settings.chapter_badge = enabled;
                    self.commit_settings(false);
                }
            }
            SettingsAction::SetSmoothScroll(enabled) => {
                if self.settings.smooth_scroll != enabled {
                    self.settings.smooth_scroll = enabled;
                    // `apply_settings` -> `set_settings` stops any in-flight
                    // motion when the animation is turned off.
                    self.commit_settings(false);
                }
            }
            SettingsAction::ScrollDelta(delta) => {
                let value =
                    (self.settings.scroll_lines + delta).clamp(SCROLL_LINES_MIN, SCROLL_LINES_MAX);
                if (value - self.settings.scroll_lines).abs() > f32::EPSILON {
                    self.settings.scroll_lines = value;
                    self.commit_settings(false);
                }
            }
            SettingsAction::FontSizeDelta(delta) => {
                let value = (self.settings.font_size + delta).clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
                if (value - self.settings.font_size).abs() > f32::EPSILON {
                    self.settings.font_size = value;
                    self.commit_settings(true);
                }
            }
            SettingsAction::WeightDelta(delta) => {
                let raw = (i32::from(self.settings.font_weight) + delta)
                    .clamp(i32::from(FONT_WEIGHT_MIN), i32::from(FONT_WEIGHT_MAX));
                let rounded = ((raw as f32 / 100.0).round() as i32 * 100)
                    .clamp(i32::from(FONT_WEIGHT_MIN), i32::from(FONT_WEIGHT_MAX))
                    as u16;
                if rounded != self.settings.font_weight {
                    self.settings.font_weight = rounded;
                    self.commit_settings(true);
                }
            }
            SettingsAction::AutoscrollDelta(delta) => {
                let value = (self.settings.autoscroll_speed + delta)
                    .clamp(AUTOSCROLL_SPEED_MIN, AUTOSCROLL_SPEED_MAX);
                if (value - self.settings.autoscroll_speed).abs() > f32::EPSILON {
                    self.settings.autoscroll_speed = value;
                    self.commit_settings(false);
                }
            }
            SettingsAction::BeginCapture(command) => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.settings_capture = Some(command);
                    state.request_redraw();
                }
            }
            SettingsAction::OpenConfig => self.open_settings_file(),
            SettingsAction::ClearCache => self.clear_caches(window_id),
            SettingsAction::Close => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.settings_open = false;
                    state.settings_capture = None;
                    state.request_redraw();
                }
            }
        }
    }

    /// Drop every rebuildable cache and show a short confirmation notice.
    fn clear_caches(&mut self, window_id: WindowId) {
        // Invalidate in-flight background results *before* clearing: a decode
        // or highlight that finishes later must not repopulate the caches.
        self.cache_epoch = self.cache_epoch.wrapping_add(1);
        self.images.clear();
        self.fonts.clear_glyph_cache();
        // Drop queued/in-flight engine jobs and highlight tasks so nothing
        // re-populates a cache we just cleared.
        self.pending_highlights.clear();
        self.web_mermaid_queue.clear();
        self.web_math_queue.clear();
        for state in self.windows.values_mut() {
            for renderer in state.renderers.values_mut() {
                renderer.clear_layout();
                renderer.clear_code_block_styles();
            }
            state.cancel_scroll_motion();
            state.chunk_views.clear();
            state.code_highlights.clear();
            state.search.invalidate();
            state.clear_selection();
        }
        // Drop the WebView before deleting its profile directory so the helper
        // processes can release the files.
        self.web = None;
        self.web_wanted = false;
        self.web_failed = false;
        // WebView2 helpers can hold the profile lock for a few hundred ms after
        // Drop. Delete once here; if it fails, retry in the background and gate
        // `ensure_web` so a redraw cannot recreate the directory mid-delete.
        if self.web_cache_clearing {
            // A deletion is already running; a best-effort attempt is enough
            // (the existing thread will post WebCacheCleared).
            let _ = web_engine::clear_data_directory();
        } else if web_engine::clear_data_directory() {
            self.web_cache_clearing = false;
        } else {
            self.web_cache_clearing = true;
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    std::thread::sleep(Duration::from_millis(100));
                    if web_engine::clear_data_directory() {
                        break;
                    }
                }
                let _ = proxy.send_event(UserEvent::WebCacheCleared);
            });
        }
        // The recent-access history is user-visible state, not a rebuildable
        // cache, but the clear action is explicitly expected to reset it too.
        self.recent.clear();
        if let Some(path) = self.recent_path.as_deref() {
            let _ = self.recent.save(path);
        }
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.code_notice = Some((
                "キャッシュと履歴を削除しました".to_owned(),
                Instant::now() + Duration::from_millis(CODE_NOTICE_MS),
            ));
        }
        self.request_redraw_all();
    }

    /// Open `settings.json` with the OS handler, writing it first if needed.
    fn open_settings_file(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            self.settings_status = Some("設定ファイルの保存先を特定できません".to_owned());
            self.request_redraw_all();
            return;
        };
        // Opening the file is the point where the user expects external edits
        // to be picked up: make sure the watcher is running even if the config
        // directory was created by something other than a save.
        self.start_settings_watcher();
        if !path.exists() {
            if let Err(error) = self.settings.clone().sanitized().save(&path) {
                self.settings_status = Some(format!("設定を保存できません: {error}"));
                self.request_redraw_all();
                return;
            }
            self.settings_saved_at = Some(Instant::now());
            // The save created the config directory; watch it now.
            self.start_settings_watcher();
        }
        match open::that_detached(&path) {
            Ok(()) => {
                self.settings_status = self.settings_notice();
            }
            Err(error) => {
                self.settings_status = Some(format!("設定ファイルを開けません: {error}"));
            }
        }
        self.request_redraw_all();
    }

    /// Open/close the settings overlay and refresh the startup warnings when it
    /// is opened (the panel is where those warnings are surfaced).
    fn toggle_settings_panel(&mut self, window_id: WindowId) {
        let opened = {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            state.toggle_settings_panel();
            state.request_redraw();
            state.settings_open
        };
        if opened {
            self.settings_status = self.settings_notice();
        }
    }

    /// Toggle light/dark explicitly (leaves `System` mode).
    fn toggle_theme_mode(&mut self, window_id: WindowId) {
        let dark = self
            .windows
            .get(&window_id)
            .map(|state| state.dark)
            .unwrap_or(false);
        let mode = if dark {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        if self.settings.theme != mode {
            self.settings.theme = mode;
            self.commit_settings(true);
        }
    }

    /// Execute a command bound through the settings shortcuts.
    fn run_shortcut_command(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        command: &str,
    ) -> bool {
        // The document under the recent overlay is hidden. Search / selection /
        // clipboard / tab / outline commands must not act on it.
        if self
            .windows
            .get(&window_id)
            .is_some_and(|state| state.show_recent && shortcut_blocked_by_recent(command))
        {
            return true;
        }
        match command {
            "open_file" => self.open_dialog(window_id),
            "open_folder" => self.open_folder_dialog(window_id),
            "new_tab" => self.new_tab(window_id),
            "close_tab" => self.close_active_tab(event_loop, window_id),
            "new_window" => self.new_window_for(event_loop, window_id),
            "next_tab" => self.switch_tab(window_id, true),
            "prev_tab" => self.switch_tab(window_id, false),
            "search" => self.open_search(window_id),
            "find_next" | "find_prev" => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.search_step_lazy(command == "find_next");
                    state.request_redraw();
                }
            }
            "copy" => self.copy_to_clipboard(window_id),
            "select_all" => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.select_all_document();
                    state.request_redraw();
                }
            }
            "toggle_theme" => self.toggle_theme_mode(window_id),
            "zoom_in" => self.apply_zoom_command(window_id, 1),
            "zoom_out" => self.apply_zoom_command(window_id, -1),
            "zoom_reset" => self.apply_zoom_command(window_id, 0),
            "toggle_sidebar" => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.toggle_sidebar();
                    state.request_redraw();
                }
            }
            "toggle_outline" => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.toggle_sidebar_mode();
                    state.clamp_tree_scroll();
                    state.request_redraw();
                }
            }
            "toggle_wrap" => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    if state.toggle_code_wrap() {
                        state.request_redraw();
                    }
                }
            }
            "settings" => self.toggle_settings_panel(window_id),
            _ => return false,
        }
        true
    }

    /// Load the (large) syntax/theme dumps on a worker thread after the first
    /// text frame. The viewer keeps drawing plain text until it finishes.
    fn start_highlighter(&mut self) {
        if self.highlight_started {
            return;
        }
        self.highlight_started = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = Highlighter::global();
            let _ = proxy.send_event(UserEvent::HighlighterReady);
        });
    }

    /// Start a background highlight job for the active code tab when needed.
    fn maybe_schedule_active_highlight(&mut self, window_id: WindowId) {
        if !self.highlight_ready {
            return;
        }
        let Some(state) = self.windows.get(&window_id) else {
            return;
        };
        let Some(tab) = state.tabs.active() else {
            return;
        };
        if tab.kind != TabKind::Code {
            return;
        }
        let Some(code) = tab.code.clone() else {
            return;
        };
        // Very large files are shown plain: a full parse would cost more CPU
        // than the colors are worth and checkpoint walking is still O(file).
        if code.text().len() > MAX_CHECKPOINT_FILE_BYTES {
            return;
        }
        if state.code_highlights.contains_key(&tab.id) {
            return;
        }
        let dark = state.dark;
        let key = (window_id, tab.id, tab.content_hash, dark);
        if self.pending_highlights.contains(&key) {
            return;
        }
        let path = tab.path.clone();
        let content_hash = tab.content_hash;
        let tab_id = tab.id;
        let epoch = self.cache_epoch;
        let proxy = self.proxy.clone();
        self.pending_highlights.insert(key);
        std::thread::spawn(move || {
            let highlighter = Highlighter::global();
            let syntax = path
                .as_deref()
                .map(|path| highlighter.syntax_for_path(path))
                .unwrap_or_else(|| highlighter.plain_text());
            let full = code.text().len() <= MAX_FULL_FILE_BYTES;
            let job = highlighter.prepare_with_tab_width(&code, syntax, dark, full, TAB_WIDTH);
            let _ = proxy.send_event(UserEvent::HighlightReady(HighlightReady {
                window: window_id,
                tab: tab_id,
                path,
                content_hash,
                epoch,
                job: Arc::new(job),
            }));
        });
    }

    /// Spawn the bounded image-decode workers (at most
    /// [`qmdv_render::MAX_DECODE_CONCURRENCY`] decodes run at a time).
    ///
    /// Each worker owns its queue; the UI thread round-robins requests to them.
    /// The threads exit when the senders are dropped with the `App`.
    fn spawn_image_workers(proxy: &EventLoopProxy<UserEvent>) -> Vec<mpsc::Sender<ImageRequest>> {
        let lanes = qmdv_render::MAX_DECODE_CONCURRENCY.max(1);
        let mut senders = Vec::with_capacity(lanes);
        for _ in 0..lanes {
            let (sender, receiver) = mpsc::channel::<ImageRequest>();
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                while let Ok(request) = receiver.recv() {
                    let result = qmdv_render::decode_image(&request);
                    let _ = proxy.send_event(UserEvent::ImageReady {
                        key: request.key,
                        generation: request.generation,
                        result,
                    });
                }
            });
            senders.push(sender);
        }
        senders
    }

    /// Queue worker decodes for images discovered by the last render pass.
    ///
    /// Jobs are distributed across the fixed worker lanes instead of spawning
    /// one unbounded thread per image, so a document with hundreds of images
    /// can never start hundreds of simultaneous decodes.
    fn schedule_image_decodes(&mut self, window_id: WindowId) {
        let requests = self
            .windows
            .get_mut(&window_id)
            .and_then(|state| {
                let active = state.tabs.active_id()?;
                state
                    .renderers
                    .get_mut(&active)
                    .map(Renderer::take_image_requests)
            })
            .unwrap_or_default();
        for request in requests {
            let lane = self.image_scheduler.lane();
            if let Some(sender) = self.image_senders.get(lane) {
                let _ = sender.send(request);
            }
        }
    }

    /// Hand Mermaid render jobs to the shared WebView, creating it lazily on
    /// the next event-loop tick. The Pure Rust raster is already visible.
    fn schedule_mermaid_renders(&mut self, window_id: WindowId) {
        if self.web_failed || self.bench {
            return;
        }
        let requests = self
            .windows
            .get_mut(&window_id)
            .and_then(|state| {
                let active = state.tabs.active_id()?;
                state
                    .renderers
                    .get_mut(&active)
                    .map(Renderer::take_mermaid_requests)
            })
            .unwrap_or_default();
        if requests.is_empty() {
            return;
        }
        if let Some(web) = self.web.as_mut() {
            for request in requests {
                web.request_mermaid(request);
            }
            return;
        }
        self.web_wanted = true;
        for request in requests {
            if !self
                .web_mermaid_queue
                .iter()
                .any(|queued| queued.key == request.key)
            {
                self.web_mermaid_queue.push(request);
            }
        }
    }

    /// Hand KaTeX render jobs to the shared WebView. Every formula keeps its
    /// Pure Rust raster until the PNG arrives; duplicates are dropped here and
    /// again by the WebView's request book (no retry storms / LRU loops).
    fn schedule_math_renders(&mut self, window_id: WindowId) {
        if self.web_failed || self.bench {
            return;
        }
        let requests = self
            .windows
            .get_mut(&window_id)
            .and_then(|state| {
                let active = state.tabs.active_id()?;
                state
                    .renderers
                    .get_mut(&active)
                    .map(Renderer::take_math_requests)
            })
            .unwrap_or_default();
        if requests.is_empty() {
            return;
        }
        if let Some(web) = self.web.as_mut() {
            for request in requests {
                web.request_math(request);
            }
            return;
        }
        self.web_wanted = true;
        for request in requests {
            if !self
                .web_math_queue
                .iter()
                .any(|queued| queued.key == request.key)
            {
                self.web_math_queue.push(request);
            }
        }
    }

    /// Create the shared Mermaid/KaTeX WebView and drain the queued requests.
    fn ensure_web(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.is_empty() || self.bench || self.web_cache_clearing {
            return;
        }
        if !self.web_wanted || self.web.is_some() || self.web_failed {
            return;
        }
        self.web_wanted = false;
        let proxy = self.proxy.clone();
        let result = web_engine::WebEngine::new(event_loop, move |body| {
            let _ = proxy.send_event(UserEvent::WebIpc { body });
        });
        match result {
            Ok(mut web) => {
                for request in self.web_mermaid_queue.drain(..) {
                    web.request_mermaid(request);
                }
                for request in self.web_math_queue.drain(..) {
                    web.request_math(request);
                }
                self.web = Some(web);
            }
            Err(error) => {
                eprintln!(
                    "qmdv: shared WebView unavailable ({error}); using the Pure Rust renderers"
                );
                self.web_failed = true;
                self.web_mermaid_queue.clear();
                self.web_math_queue.clear();
                self.images.mark_web_unavailable();
            }
        }
    }

    fn on_web_ipc(&mut self, body: &str) {
        let Some(web) = self.web.as_mut() else {
            return;
        };
        let Some(message) = web.handle_ipc(body) else {
            return;
        };
        match message {
            web_engine::WebIpc::Ready => {}
            web_engine::WebIpc::Mermaid {
                key,
                width,
                height,
                error,
                svg,
            } => {
                if let Some(error) = error {
                    eprintln!("qmdv: mermaid.js render failed: {error}");
                    self.images.mark_mermaid_web_failed(key);
                    return;
                }
                match qmdv_render::render_svg(&svg, width, height) {
                    Ok(image) => {
                        if self.images.insert_mermaid(key, image) {
                            self.request_redraw_all();
                        } else {
                            // Raster larger than the whole LRU: never retry.
                            self.images.mark_mermaid_web_failed(key);
                            if let Some(web) = self.web.as_mut() {
                                web.note_mermaid_failed(key);
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("qmdv: mermaid SVG rasterization failed: {error}");
                        self.images.mark_mermaid_web_failed(key);
                        if let Some(web) = self.web.as_mut() {
                            web.note_mermaid_failed(key);
                        }
                    }
                }
            }
            web_engine::WebIpc::Math { key, error, png } => {
                if let Some(error) = error {
                    eprintln!("qmdv: KaTeX render failed: {error}");
                    self.images.mark_math_web_failed(key);
                    return;
                }
                match qmdv_render::decode_katex_png(&png) {
                    Ok(image) => {
                        if self.images.insert_math(key, image) {
                            self.request_redraw_all();
                        } else {
                            self.images.mark_math_web_failed(key);
                            if let Some(web) = self.web.as_mut() {
                                web.note_math_failed(key);
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("qmdv: KaTeX PNG rejected: {error}");
                        self.images.mark_math_web_failed(key);
                        if let Some(web) = self.web.as_mut() {
                            web.note_math_failed(key);
                        }
                    }
                }
            }
        }
    }

    fn on_highlight_ready(&mut self, ready: HighlightReady) {
        // A "clear cache" (or a newer job) invalidates this result. Do not
        // remove the pending marker: it may belong to a fresh job with the same
        // key that was scheduled after the clear.
        if !generation_is_current(self.cache_epoch, ready.epoch) {
            return;
        }
        let dark = ready.job.dark();
        self.pending_highlights
            .remove(&(ready.window, ready.tab, ready.content_hash, dark));
        let Some(state) = self.windows.get_mut(&ready.window) else {
            return;
        };
        // The file may have been reloaded or the tab closed while the job ran,
        // and the theme may have switched away from this job's palette.
        let Some(tab) = state.tabs.tab(ready.tab) else {
            return;
        };
        if tab.kind != TabKind::Code
            || tab.content_hash != ready.content_hash
            || tab.path != ready.path
            || state.dark != dark
        {
            return;
        }
        // Inactive tabs keep no highlight assets: drop the finished job and let
        // activation schedule a fresh one (see `release_inactive_snapshots`).
        if state.tabs.active_id() != Some(ready.tab) {
            return;
        }
        state.code_highlights.insert(ready.tab, ready.job);
        state.request_redraw();
    }

    fn create_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        tabs: TabSet,
        bench_window: bool,
        tree_root: Option<PathBuf>,
        show_recent: bool,
    ) -> Option<WindowId> {
        let title = tabs
            .active()
            .map(|t| t.display_title())
            .unwrap_or_else(|| "qmdv".to_owned());
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
            .with_window_icon(window_icon());
        let window = match event_loop.create_window(attrs) {
            Ok(window) => Arc::new(window),
            Err(e) => {
                eprintln!("qmdv: failed to create window: {e}");
                return None;
            }
        };
        let dark = matches!(window.theme(), Some(WindowTheme::Dark));
        let state =
            match WindowState::new(window, tabs, dark, tree_root, show_recent, &self.settings) {
                Ok(state) => state,
                Err(e) => {
                    eprintln!("qmdv: {e}");
                    return None;
                }
            };
        let id = state.window.id();
        state.update_title();
        if bench_window {
            self.bench_window = Some(id);
        }
        self.windows.insert(id, state);
        {
            let images = &self.images;
            if let Some(state) = self.windows.get_mut(&id) {
                state.sync_media(images);
            }
        }
        if let Some(state) = self.windows.get(&id) {
            state.request_redraw();
        }
        self.sync_watches();
        Some(id)
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        self.windows.remove(&id);
        self.pending_highlights
            .retain(|(window, _, _, _)| *window != id);
        if self.bench_window == Some(id) {
            self.bench_window = None;
        }
        self.sync_watches();
        if self.windows.is_empty() {
            // Last visible window: release the shared WebView explicitly so the
            // child HWND is destroyed before the app exits (no shutdown crash).
            self.web = None;
            self.web_wanted = false;
            self.web_mermaid_queue.clear();
            self.web_math_queue.clear();
            event_loop.exit();
        }
    }

    fn redraw_window(&mut self, id: WindowId) {
        self.maybe_schedule_active_highlight(id);
        // A frame may be requested between two DPI events (or after the
        // `QMDV_FORCE_SCALE` override was resolved): resync the physical scale
        // before laying anything out.
        let scale_changed = self
            .windows
            .get_mut(&id)
            .map(WindowState::refresh_scale)
            .unwrap_or(false);
        if scale_changed {
            self.fonts.clear_glyph_cache();
        }
        let fonts_loaded = self.fonts_loaded;
        if fonts_loaded {
            // Bound the glyph raster cache (see Fonts::tick_frame).
            self.fonts.tick_frame();
        }
        {
            let App {
                windows,
                fonts,
                settings,
                settings_status,
                recent,
                ..
            } = self;
            if let Some(state) = windows.get_mut(&id) {
                state.redraw(
                    fonts,
                    fonts_loaded,
                    settings,
                    settings_status.as_deref(),
                    recent.entries(),
                );
            }
        }
        self.schedule_image_decodes(id);
        self.schedule_mermaid_renders(id);
        self.schedule_math_renders(id);

        if !self.fonts_loaded {
            let elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.0;
            if self.bench && self.bench_window == Some(id) {
                self.bench_startup_ms = Some(elapsed_ms);
            }
            // The system-font scan runs on a worker thread; this first frame is
            // background-only and `UserEvent::FontsReady` triggers the text
            // frame once the database arrives.
        } else if self.bench && self.bench_window == Some(id) && !self.bench_finished {
            // With a background document load, the text frame only counts once
            // the active tab actually shows the file (P2-1). A loading
            // placeholder is still the first/text-free frame.
            let active_loading = self
                .windows
                .get(&id)
                .and_then(|state| state.tabs.active())
                .is_some_and(|tab| tab.loading);
            if active_loading {
                return;
            }
            self.bench_finished = true;
            let elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.0;
            let startup = self.bench_startup_ms.unwrap_or(elapsed_ms);
            let usage = bench::process_memory_usage();
            if usage.is_empty() {
                println!(
                    "startup_frame: {startup:.2} ms | text_frame: {elapsed_ms:.2} ms | RAM: N/A"
                );
            } else {
                println!(
                    "startup_frame: {startup:.2} ms | text_frame: {elapsed_ms:.2} ms | RAM: {:.2} MB | Private: {:.2} MB",
                    usage.working_set as f64 / 1_048_576.0,
                    usage.private_bytes as f64 / 1_048_576.0
                );
            }
            if self.bench_steady && !self.bench_steady_scheduled {
                self.bench_steady_scheduled = true;
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(BENCH_STEADY_MS));
                    let _ = proxy.send_event(UserEvent::BenchSteady);
                });
            }
        }
        // Keep syntect's dumps (and code highlighting) off the startup and
        // `--bench-startup` path; load them once on a worker thread instead.
        // `--bench-steady` measures the post-warm-up state, so it must load
        // the highlighter like a normal session.
        if self.fonts_loaded
            && (!self.bench || self.bench_steady)
            && !self.highlight_started
            && self.any_tab_wants_highlighting()
        {
            self.start_highlighter();
        }
    }

    fn bench_should_exit(&self) -> bool {
        if self.bench_steady {
            self.bench_steady_done
        } else {
            self.bench_finished
        }
    }

    /// Whether any open tab (in any window) can use the syntax highlighter.
    fn any_tab_wants_highlighting(&self) -> bool {
        self.windows
            .values()
            .any(|state| state.tabs.tabs().iter().any(|tab| tab.wants_highlighting()))
    }

    fn request_redraw_all(&self) {
        for state in self.windows.values() {
            state.request_redraw();
        }
    }

    fn activate_tab(&mut self, window_id: WindowId, tab_id: TabId) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        state.context_menu = None;
        if state.tabs.activate(tab_id) {
            state.on_active_changed();
            state.update_title();
            state.request_redraw();
        }
    }

    fn select_tab(&mut self, window_id: WindowId, index: usize) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        state.context_menu = None;
        if state.tabs.select_index(index) {
            state.on_active_changed();
            state.update_title();
            state.request_redraw();
        }
    }

    fn switch_tab(&mut self, window_id: WindowId, forward: bool) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        state.context_menu = None;
        let changed = if forward {
            state.tabs.select_next().is_some()
        } else {
            state.tabs.select_prev().is_some()
        };
        if changed {
            state.on_active_changed();
            state.update_title();
            state.request_redraw();
        }
    }

    fn new_tab(&mut self, window_id: WindowId) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        state.context_menu = None;
        let id = state.tabs.open_placeholder();
        state.renderers.insert(id, Renderer::new());
        state.on_active_changed();
        state.update_title();
        state.request_redraw();
    }

    fn close_tab(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, tab_id: TabId) {
        let empty = match self.windows.get_mut(&window_id) {
            Some(state) => {
                let was_active = state.tabs.active_id() == Some(tab_id);
                state.context_menu = None;
                let result = state.tabs.close(tab_id);
                state.renderers.remove(&tab_id);
                state.chunk_views.remove(&tab_id);
                state.code_highlights.remove(&tab_id);
                if result.closed && !result.empty {
                    // Closing a background tab must not reset the active tab's
                    // selection/search state.
                    if was_active {
                        state.on_active_changed();
                        state.update_title();
                    }
                    state.request_redraw();
                }
                result.empty
            }
            None => false,
        };
        self.pending_highlights
            .retain(|(w, t, _, _)| *w != window_id || *t != tab_id);
        if empty {
            self.close_window(event_loop, window_id);
        } else {
            self.sync_watches();
        }
    }

    fn close_active_tab(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
        let tab_id = self
            .windows
            .get(&window_id)
            .and_then(|state| state.tabs.active_id());
        if let Some(tab_id) = tab_id {
            self.close_tab(event_loop, window_id, tab_id);
        }
    }

    /// Duplicate a window: every tab, the active tab, the tree root, the
    /// sidebar state and the recent view are carried over.
    fn new_window_for(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
        let Some(state) = self.windows.get(&window_id) else {
            return;
        };
        let tab_specs: Vec<(Option<PathBuf>, bool)> = state
            .tabs
            .tabs()
            .iter()
            .map(|tab| (tab.path.clone(), tab.placeholder))
            .collect();
        let active_index = state
            .tabs
            .active_id()
            .and_then(|id| state.tabs.position(id));
        let tree_root = state.tree_root.clone();
        let sidebar_open = state.sidebar_open;
        let sidebar_mode = state.sidebar_mode;
        let show_recent = state.show_recent;

        let mut tabs = TabSet::new();
        let mut async_paths: Vec<PathBuf> = Vec::new();
        for (path, placeholder) in &tab_specs {
            match path {
                Some(path) if is_large_file(path) => {
                    // Duplicating must not block on re-reading a huge file; show
                    // the placeholder and let the shared load worker fill it.
                    tabs.open_loading(path.clone());
                    async_paths.push(path.clone());
                }
                Some(path) => {
                    tabs.open_path(path);
                }
                None if *placeholder => {
                    tabs.open_placeholder();
                }
                None => {
                    // The built-in Welcome document is the only path-less,
                    // non-placeholder tab; carry its content over too.
                    let id = tabs.open_text(None, WELCOME_MD);
                    tabs.set_title(id, "Welcome");
                }
            }
        }
        // An empty source window stays empty on purpose: the recent view (or
        // the "select a file" hint) is the duplicate's content. Synthesizing a
        // Welcome tab here would reintroduce the hidden page the user closed.
        if let Some(index) = active_index {
            tabs.select_index(index);
        }
        let Some(new_id) = self.create_window(event_loop, tabs, false, tree_root, show_recent)
        else {
            return;
        };
        if let Some(new_state) = self.windows.get_mut(&new_id) {
            new_state.sidebar_mode = sidebar_mode;
            new_state.sidebar_open = sidebar_open && new_state.sidebar_available();
            new_state.show_recent = show_recent;
            new_state.update_title();
            new_state.request_redraw();
        }
        for path in async_paths {
            self.spawn_document_load(path);
        }
        self.sync_watches();
    }

    fn open_dialog(&mut self, window_id: WindowId) {
        // A modal native dialog must not fight with a running autoscroll (or a
        // resumed eased motion after it closes).
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.cancel_scroll_motion();
            if state.stop_autoscroll() {
                state.request_redraw();
            }
        }
        let file = rfd::FileDialog::new()
            .set_title("ファイルを開く")
            .add_filter(
                "Markdown / Text",
                &["md", "markdown", "mdown", "mkd", "txt"],
            )
            .add_filter(
                "Source code",
                &[
                    "rs", "toml", "json", "js", "ts", "py", "go", "c", "h", "cpp", "java", "sh",
                    "ps1", "html", "css", "yaml", "yml", "ini", "cfg", "log",
                ],
            )
            // Extension-less files (`Makefile`, `LICENSE`, `.env`, …) and
            // unknown extensions must be selectable: the viewer classifies
            // them by content, not by a filter.
            .add_filter("すべてのファイル", &["*"])
            .pick_file();
        // The synchronous dialog swallows the key-release events for modifiers
        // held while it opened; reset them so Ctrl/Cmd cannot stick down.
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.modifiers = ModifiersState::default();
        }
        if let Some(path) = file {
            self.open_path_in_window(window_id, path);
        }
    }

    /// Pick a folder and use it as the sidebar root (Ctrl+Shift+O).
    ///
    /// Open tabs and their file watchers are kept; only the tree changes.
    fn open_folder_dialog(&mut self, window_id: WindowId) {
        // A modal native dialog must not fight with a running autoscroll (or a
        // resumed eased motion after it closes).
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.cancel_scroll_motion();
            if state.stop_autoscroll() {
                state.request_redraw();
            }
        }
        let folder = rfd::FileDialog::new()
            .set_title("フォルダを開く")
            .pick_folder();
        // The synchronous dialog swallows the key-release events for modifiers
        // held while it opened; reset them so Ctrl/Cmd cannot stick down.
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.modifiers = ModifiersState::default();
        }
        let Some(folder) = folder else {
            return;
        };
        let root = canonical_path(&folder);
        let readme = self
            .windows
            .get(&window_id)
            .is_some_and(|state| state.tabs.is_empty())
            .then(|| find_readme(&root))
            .flatten();
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.cancel_scroll_motion();
            state.set_tree_root(root.clone());
            state.request_redraw();
        }
        self.record_recent(&root);
        // An empty window would otherwise show a blank body: open the folder's
        // README when one exists (the "select a file" hint stays otherwise).
        if let Some(readme) = readme {
            self.open_path_in_window(window_id, readme);
        }
    }

    /// Read `path` on a worker thread and deliver [`UserEvent::DocumentReady`].
    ///
    /// The request gets a fresh generation so an older in-flight read for the
    /// same path (closed/reopened tab) cannot overwrite the newer content.
    /// At most [`MAX_CONCURRENT_DOCUMENT_LOADS`] reads run at once; the rest
    /// wait in `queued_document_loads` and start as running reads finish.
    fn spawn_document_load(&mut self, path: PathBuf) {
        let generation = self.doc_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.pending_loads
            .insert(normalize_path_key(&path), generation);
        if self.active_document_loads >= MAX_CONCURRENT_DOCUMENT_LOADS {
            self.queued_document_loads.push_back((path, generation));
        } else {
            self.start_document_load(path, generation);
        }
    }

    /// Spawn one document-read worker (the caller respects the cap).
    fn start_document_load(&mut self, path: PathBuf, generation: u64) {
        self.active_document_loads += 1;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = read_text(&path).map_err(|e| e.to_string());
            let _ = proxy.send_event(UserEvent::DocumentReady {
                path,
                generation,
                result,
            });
        });
    }

    /// Start queued reads while worker slots are free.
    ///
    /// A queued request whose generation was superseded (the same path was
    /// reopened) is dropped without touching the disk.
    fn pump_document_loads(&mut self) {
        while self.active_document_loads < MAX_CONCURRENT_DOCUMENT_LOADS {
            let Some((path, generation)) = self.queued_document_loads.pop_front() else {
                break;
            };
            if self.pending_loads.get(&normalize_path_key(&path)) != Some(&generation) {
                continue;
            }
            self.start_document_load(path, generation);
        }
    }

    /// Install a background-loaded file into every matching loading tab.
    ///
    /// Tabs are matched by path (a duplicated window may hold the same file),
    /// and only tabs still in the loading state are touched. Stale generations
    /// are dropped before any tab is modified.
    fn on_document_ready(
        &mut self,
        path: PathBuf,
        generation: u64,
        result: Result<String, String>,
    ) {
        // The worker released its slot; a queued read may start immediately.
        self.active_document_loads = self.active_document_loads.saturating_sub(1);
        if !is_current_load(&self.pending_loads, &path, generation) {
            self.pump_document_loads();
            return;
        }
        self.pending_loads.remove(&normalize_path_key(&path));

        // The same file can be open in several (duplicated) windows. Give the
        // Own the string for the *last* matching tab and clone only for the
        // earlier ones, so the common single-tab case never copies the whole
        // document. Counting down (instead of remembering a HashMap iterator
        // position) keeps this independent of iteration order.
        let mut result = result;
        let mut remaining: usize = self
            .windows
            .values()
            .flat_map(|state| {
                state.tabs.tabs().iter().filter(|tab| {
                    tab.loading
                        && tab
                            .path
                            .as_deref()
                            .is_some_and(|open| same_path(open, &path))
                })
            })
            .count();
        let mut finished = false;
        for state in self.windows.values_mut() {
            let ids: Vec<TabId> = state
                .tabs
                .tabs()
                .iter()
                .filter(|tab| {
                    tab.loading
                        && tab
                            .path
                            .as_deref()
                            .is_some_and(|open| same_path(open, &path))
                })
                .map(|tab| tab.id)
                .collect();
            if ids.is_empty() {
                continue;
            }
            let active_id = state.tabs.active_id();
            for id in ids {
                let owned = remaining == 1;
                remaining = remaining.saturating_sub(1);
                let installed = match &mut result {
                    Ok(text) => {
                        if owned {
                            state.tabs.finish_loading(id, std::mem::take(text))
                        } else {
                            state.tabs.finish_loading(id, text.clone())
                        }
                    }
                    Err(message) => state.tabs.fail_loading(id, message.clone()),
                };
                if !installed {
                    continue;
                }
                finished = true;
                if let Some(renderer) = state.renderers.get_mut(&id) {
                    renderer.reset();
                }
                state.code_highlights.remove(&id);
                state.chunk_views.remove(&id);
                if active_id == Some(id) {
                    state.on_active_changed();
                }
            }
            state.update_title();
            state.request_redraw();
        }
        self.pump_document_loads();
        if finished {
            self.sync_watches();
            self.request_redraw_all();
        }
    }

    fn open_path_in_window(&mut self, window_id: WindowId, path: PathBuf) {
        let path = canonical_path(&path);
        // Explicit opens are what the recent history remembers (missing paths
        // are ignored by `RecentHistory::record`).
        self.record_recent(&path);
        // Reuse an already-open tab for the same file instead of piling up
        // duplicates (sidebar clicks use this path too).
        let mut async_reopen = None;
        if let Some(state) = self.windows.get_mut(&window_id) {
            let existing = state
                .tabs
                .tabs()
                .iter()
                .find(|tab| {
                    tab.path
                        .as_deref()
                        .is_some_and(|open| same_path(open, &path))
                })
                .map(|tab| tab.id);
            if let Some(id) = existing {
                // An error tab may recover now that the file exists again.
                let errored = state.tabs.tab(id).is_some_and(|tab| tab.error.is_some());
                let mut background = false;
                if errored {
                    if is_large_file(&path) {
                        // Re-reading a huge file must not block the UI either.
                        background = state.tabs.begin_loading(id);
                        if background {
                            if let Some(renderer) = state.renderers.get_mut(&id) {
                                renderer.reset();
                            }
                            state.code_highlights.remove(&id);
                            state.chunk_views.remove(&id);
                        }
                    } else if let Ok(text) = read_text(&path) {
                        if state.tabs.reload(id, &text) {
                            if let Some(renderer) = state.renderers.get_mut(&id) {
                                renderer.reset();
                            }
                            state.code_highlights.remove(&id);
                            state.chunk_views.remove(&id);
                        }
                    }
                }
                if state.tabs.activate(id) {
                    state.on_active_changed();
                    state.update_title();
                }
                // An explicit open always dismisses the recent-access overlay,
                // even when the tab was already active behind it.
                state.show_recent = false;
                state.request_redraw();
                async_reopen = Some(background);
            }
        }
        if let Some(background) = async_reopen {
            if background {
                self.spawn_document_load(path);
            }
            return;
        }

        // Large files get a placeholder tab first; the worker delivers the
        // contents through `UserEvent::DocumentReady` (P2-1).
        let async_load = is_large_file(&path);
        let loaded = if async_load {
            None
        } else {
            Some(match read_text(&path) {
                Ok(text) => Ok(text),
                Err(e) => Err(e.to_string()),
            })
        };
        {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            // Reuse an empty Ctrl+T tab instead of piling up blank tabs.
            let placeholder = state
                .tabs
                .active()
                .filter(|tab| tab.placeholder)
                .map(|tab| tab.id);
            let tab_id = match loaded {
                Some(Ok(text)) => state.tabs.open_owned_text(Some(path.clone()), text),
                Some(Err(message)) => state.tabs.open_error(Some(path.clone()), message),
                None => state.tabs.open_loading(path.clone()),
            };
            state.renderers.insert(tab_id, Renderer::new());
            state.show_recent = false;
            if let Some(old) = placeholder {
                state.tabs.close(old);
                state.renderers.remove(&old);
                state.code_highlights.remove(&old);
            }
            state.sync_media(&self.images);
            state.on_active_changed();
            state.update_title();
            state.request_redraw();
        }
        if async_load {
            self.spawn_document_load(path);
        }
        self.sync_watches();
    }

    fn open_tree_file(&mut self, window_id: WindowId, path: PathBuf) {
        self.open_path_in_window(window_id, path);
    }

    fn open_search(&mut self, window_id: WindowId) {
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.context_menu = None;
            state.open_search();
            state.request_redraw();
        }
    }

    /// Run a toolbar button command.
    fn run_toolbar_action(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        action: ToolbarAction,
    ) {
        match action {
            ToolbarAction::OpenFile => self.open_dialog(window_id),
            ToolbarAction::OpenFolder => self.open_folder_dialog(window_id),
            ToolbarAction::DuplicateWindow => self.new_window_for(event_loop, window_id),
            ToolbarAction::Settings => self.toggle_settings_panel(window_id),
        }
    }

    /// Open the right-click menu for the tab bar (over a tab) or the body.
    fn open_context_menu(&mut self, window_id: WindowId, x: f32, y: f32) {
        // The settings overlay is modal: no context menu behind it.
        if self
            .windows
            .get(&window_id)
            .is_some_and(|state| state.settings_open)
        {
            return;
        }
        // The floating chapter pill consumes presses, including right-clicks.
        if self
            .windows
            .get(&window_id)
            .and_then(|state| state.chapter_badge_rect)
            .is_some_and(|rect| rect_contains(rect, x, y))
        {
            return;
        }
        let target = {
            let Some(state) = self.windows.get(&window_id) else {
                return;
            };
            if y < state.toolbar_height() {
                // The toolbar has no context menu of its own.
                return;
            }
            if y < state.body_top() {
                let width = state.ui_width();
                let items = state.tab_items();
                let layout = TabBarLayout::compute_with_inset(
                    &items,
                    width,
                    state.tab_style,
                    state.tab_bar_inset(),
                );
                match layout.hit_test(x, y - state.toolbar_height()) {
                    TabHit::Tab(index) | TabHit::Close(index) => {
                        state.tabs.ids().get(index).copied()
                    }
                    TabHit::Background => None,
                }
            } else {
                if state.show_recent {
                    // The recent-access overlay is not the document: no body
                    // context menu behind it.
                    None
                } else {
                    let rect = state.content_rect();
                    let inside = x >= rect.x
                        && x <= rect.x + rect.width
                        && y >= rect.y
                        && y <= rect.y + rect.height;
                    inside.then(|| state.tabs.active_id()).flatten()
                }
            }
        };
        let Some(target) = target else {
            return;
        };
        // A right-press in the document body (not on the tab bar / drawer) is a
        // direct manipulation like a left press: stop any eased scroll first.
        let in_body = self
            .windows
            .get(&window_id)
            .is_some_and(|state| !state.show_recent && rect_contains(state.content_rect(), x, y));
        if in_body {
            if let Some(state) = self.windows.get_mut(&window_id) {
                state.cancel_scroll_motion();
            }
        }
        // Right-clicking a background tab activates it first (the menu acts on
        // that tab). Re-activating the current tab would drop the selection.
        let already_active = self
            .windows
            .get(&window_id)
            .and_then(|state| state.tabs.active_id())
            == Some(target);
        if !already_active {
            self.activate_tab(window_id, target);
        }
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        let has_selection = state.copy_available();
        let items = vec![
            MenuItem::new("コピー", MenuAction::Copy, has_selection),
            MenuItem::new(
                "このタブ以外を閉じる",
                MenuAction::CloseOthers,
                state.tabs.len() > 1,
            ),
            MenuItem::new(
                "すべてのタブを閉じる",
                MenuAction::CloseAll,
                !state.tabs.is_empty(),
            ),
        ];
        let style = ContextMenuStyle::from_theme(&state.theme);
        let (width, height) = (state.ui_width(), state.ui_height());
        state.hover = None;
        state.tooltip_visible = false;
        state.search_hover = None;
        state.context_menu =
            ContextMenu::compute(items, x, y, width, height, style).map(|menu| (menu, target));
        state.request_redraw();
    }

    fn run_menu_action(
        &mut self,
        _event_loop: &ActiveEventLoop,
        window_id: WindowId,
        tab_id: TabId,
        action: MenuAction,
    ) {
        match action {
            MenuAction::Copy => self.copy_to_clipboard(window_id),
            MenuAction::CloseOthers => self.close_other_tabs(window_id, tab_id),
            MenuAction::CloseAll => self.close_all_tabs(window_id),
        }
    }

    /// Close every tab except `tab_id` (which becomes active).
    fn close_other_tabs(&mut self, window_id: WindowId, tab_id: TabId) {
        let keep: Vec<TabId> = {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            if state.tabs.tab(tab_id).is_none() {
                return;
            }
            state.context_menu = None;
            let was_active = state.tabs.active_id();
            state.tabs.close_others(tab_id);
            let keep: HashSet<TabId> = state.tabs.ids().into_iter().collect();
            state.renderers.retain(|id, _| keep.contains(id));
            state.code_highlights.retain(|id, _| keep.contains(id));
            state.chunk_views.retain(|id, _| keep.contains(id));
            if was_active != state.tabs.active_id() {
                state.on_active_changed();
            }
            state.update_title();
            state.request_redraw();
            keep.into_iter().collect()
        };
        // Drop pending highlight jobs for the tabs that were just closed.
        self.pending_highlights
            .retain(|(window, tab, _, _)| *window != window_id || keep.contains(tab));
        self.sync_watches();
    }

    /// Close every tab. The window stays open on the start view selected by
    /// the user's explicit startup mode.
    fn close_all_tabs(&mut self, window_id: WindowId) {
        let target = close_all_target(self.settings.startup_mode);
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        state.context_menu = None;
        state.cancel_scroll_motion();
        // The search bar and IME must not stay active over the recent view.
        state.close_search();
        state.stop_autoscroll();
        state.tabs.close_all();
        state.renderers.clear();
        state.code_highlights.clear();
        state.chunk_views.clear();
        state.clear_selection();
        state.search.invalidate();
        match target {
            CloseAllTarget::Recent => {
                // Return to the recent list (empty TabSet, no Welcome page).
                state.show_recent = true;
                state.recent_scroll = 0.0;
                state.recent_max_scroll = 0.0;
                state.recent_row_rects.clear();
                state.recent_hover = None;
            }
            CloseAllTarget::Welcome => {
                let id = state.tabs.open_text(None, WELCOME_MD);
                state.tabs.set_title(id, "Welcome");
                state.renderers.insert(id, Renderer::new());
                // `on_active_changed` dismisses the recent overlay; the Welcome
                // tab is the intended content.
                state.on_active_changed();
            }
        }
        state.update_title();
        state.request_redraw();
        self.pending_highlights
            .retain(|(window, _, _, _)| *window != window_id);
        self.sync_watches();
    }

    /// Write `text` to the system clipboard. Returns whether it succeeded.
    ///
    /// The handle is created lazily and kept alive: dropping it right after
    /// `set_text` loses the selection on X11/Wayland.
    fn set_clipboard_text(&mut self, text: String) -> bool {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(e) => {
                    eprintln!("qmdv: clipboard unavailable: {e}");
                    return false;
                }
            }
        }
        let Some(clipboard) = self.clipboard.as_mut() else {
            return false;
        };
        match clipboard.set_text(text) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("qmdv: clipboard write failed: {e}");
                // The handle may have become invalid (e.g. the display went
                // away); drop it so the next copy retries initialization.
                self.clipboard = None;
                false
            }
        }
    }

    fn copy_to_clipboard(&mut self, window_id: WindowId) {
        // Full-document layout on copy needs the shared font system; split the
        // borrows so the window state and fonts can be used together.
        let text = {
            let App { windows, fonts, .. } = self;
            windows
                .get_mut(&window_id)
                .and_then(|state| state.copy_selection_with_fonts(fonts))
        };
        let Some(text) = text else {
            return;
        };
        self.set_clipboard_text(text);
    }

    fn handle_ime(&mut self, window_id: WindowId, ime: Ime) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        match ime {
            Ime::Enabled => state.ime_enabled = true,
            Ime::Disabled => {
                state.ime_enabled = false;
                if state.search.set_preedit(String::new()) {
                    state.request_redraw();
                }
            }
            Ime::Preedit(text, _cursor) => {
                if !state.search.open {
                    return;
                }
                state.search.set_preedit(text);
                state.update_ime_cursor_area();
                state.request_redraw();
            }
            Ime::Commit(text) => {
                // A commit also ends the composition, even when it is empty.
                state.search.set_preedit(String::new());
                if !state.search.open || text.is_empty() {
                    return;
                }
                state.commit_search_text(&text);
                state.request_redraw();
            }
        }
    }

    fn handle_click(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, x: f32, y: f32) {
        // Priority: settings panel -> context menu -> toolbar -> sidebar tabs ->
        // scrollbar -> tab bar -> sidebar/splitter -> body.
        //
        // 0. Settings panel modal: every click is consumed while it is open.
        let panel_hit = {
            let Some(state) = self.windows.get(&window_id) else {
                return;
            };
            if state.settings_open {
                let panel = state.settings_panel(&self.settings);
                Some((panel.contains(x, y), panel.hit_test(x, y)))
            } else {
                None
            }
        };
        if let Some((inside, action)) = panel_hit {
            if inside {
                self.run_settings_action(window_id, action);
            } else if let Some(state) = self.windows.get_mut(&window_id) {
                // Clicking outside dismisses the overlay (this is also how the
                // toolbar gear closes it, since the card never covers it).
                state.settings_open = false;
                state.settings_capture = None;
                state.request_redraw();
            }
            return;
        }

        // 1. Context menu: any click closes it; an enabled row runs its action.
        if self
            .windows
            .get(&window_id)
            .is_some_and(|state| state.context_menu.is_some())
        {
            let action = {
                let Some(state) = self.windows.get_mut(&window_id) else {
                    return;
                };
                let style = ContextMenuStyle::from_theme(&state.theme);
                let Some((menu, tab_id)) = state.context_menu.take() else {
                    return;
                };
                let hit = menu
                    .hit(x, y, style)
                    .and_then(|index| menu.items.get(index))
                    .filter(|item| item.enabled)
                    .map(|item| (item.action, tab_id));
                state.request_redraw();
                hit
            };
            if let Some((action, tab_id)) = action {
                self.run_menu_action(event_loop, window_id, tab_id, action);
            }
            return;
        }

        // 2. Search bar buttons (bottom strip; no overlap with the toolbar).
        {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            if state.search.open {
                let rect = state.search_rect();
                if rect_contains(rect, x, y) {
                    let has_matches = !state.search.state.matches().is_empty();
                    let layout = SearchBarLayout::compute(
                        rect,
                        state.search_style,
                        &state.search.status(),
                        has_matches,
                    );
                    match layout.hit(x, y, has_matches) {
                        Some(SearchBarAction::Prev) => state.search_step(false),
                        Some(SearchBarAction::Next) => state.search_step(true),
                        Some(SearchBarAction::Close) => state.close_search(),
                        None => {}
                    }
                    state.request_redraw();
                    return;
                }
            }
        }

        // 3. Toolbar.
        let toolbar_hit = {
            let Some(state) = self.windows.get(&window_id) else {
                return;
            };
            if y < state.toolbar_height() {
                Some(state.toolbar_layout().hit(x, y))
            } else {
                None
            }
        };
        if let Some(hit) = toolbar_hit {
            if let Some(action) = hit {
                self.run_toolbar_action(event_loop, window_id, action);
            }
            return;
        }

        // 4. Drawer switcher ("ファイル / 目次").
        {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            if state.sidebar_visible_width() > 0.0 {
                let rect = state.sidebar_rect();
                if let Some(mode) = sidebar_tab_hit(x, y, rect, state.sidebar_style) {
                    if state.sidebar_mode != mode {
                        state.sidebar_mode = mode;
                        state.tree_scroll = 0.0;
                        state.clamp_tree_scroll();
                        state.request_redraw();
                    }
                    return;
                }
            }
        }

        // 4. Recent view: any click inside the body is consumed; a row opens.
        // This runs before the scrollbar/tab/body handling so the covered
        // document can never steal a recent-list click.
        let recent_click = {
            let App {
                windows, recent, ..
            } = self;
            let Some(state) = windows.get_mut(&window_id) else {
                return;
            };
            if state.show_recent {
                let rect = state.content_rect();
                if rect_contains(rect, x, y) {
                    let view = RecentView::compute(
                        rect,
                        recent.entries(),
                        state.recent_scroll,
                        RecentViewStyle::from_theme(&state.theme),
                    );
                    let hit = view
                        .hit(x, y)
                        .and_then(|index| recent.entries().get(index).cloned());
                    state.request_redraw();
                    Some(hit)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(hit) = recent_click {
            if let Some(entry) = hit {
                self.open_recent_entry(window_id, entry);
            }
            return;
        }

        // 4.5 Floating chapter pill: it covers document text / links, so it
        // consumes presses instead of letting them reach the body.
        let over_chapter = self
            .windows
            .get(&window_id)
            .and_then(|state| state.chapter_badge_rect)
            .is_some_and(|rect| rect_contains(rect, x, y));
        if over_chapter {
            return;
        }

        // 5. Overlay scrollbar: thumb grab or track jump (then keep dragging).
        {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            let rect = state.content_rect();
            let on_edge = x >= rect.x + rect.width - state.scrollbar_width()
                && x <= rect.x + rect.width
                && y >= rect.y
                && y <= rect.y + rect.height;
            if state.scrollbar_visible() && on_edge {
                if let Some(geometry) = state.scrollbar_geometry() {
                    match geometry.hit_test(x, y) {
                        Some(ScrollbarHit::Thumb) => {
                            // Direct manipulation wins over an eased motion.
                            state.cancel_scroll_motion();
                            state.scrollbar_drag = Some(ScrollbarDrag {
                                grab_offset: y - geometry.thumb.y,
                            });
                            state.mark_scrolled();
                            state.request_redraw();
                            return;
                        }
                        Some(ScrollbarHit::Track) => {
                            let grab = geometry.thumb.height * 0.5;
                            let scroll = geometry.scroll_for_thumb_y(y - grab);
                            state.set_body_scroll(scroll);
                            state.scrollbar_drag = Some(ScrollbarDrag { grab_offset: grab });
                            state.request_redraw();
                            return;
                        }
                        None => {}
                    }
                }
            }
        }

        // 6. Tab bar (below the toolbar).
        let toggle_clicked = self
            .windows
            .get(&window_id)
            .is_some_and(|state| tab_toggle_click_hits(state.tab_toggle_rect(), x, y));
        if toggle_clicked {
            if let Some(state) = self.windows.get_mut(&window_id) {
                state.toggle_sidebar();
                state.request_redraw();
            }
            return;
        }
        let (hit, tab_id, tab_bar_bottom) = {
            let Some(state) = self.windows.get(&window_id) else {
                return;
            };
            let top = state.tab_bar_top();
            let layout = state.tab_layout();
            let hit = if y >= top && y < state.body_top() {
                Some(layout.hit_test(x, y - top))
            } else {
                None
            };
            let index = match hit {
                Some(TabHit::Tab(index) | TabHit::Close(index)) => Some(index),
                _ => None,
            };
            let tab_id = index.and_then(|index| state.tabs.ids().get(index).copied());
            (hit, tab_id, state.body_top())
        };
        if let Some(hit) = hit {
            match (hit, tab_id) {
                (TabHit::Tab(_), Some(tab_id)) => self.activate_tab(window_id, tab_id),
                (TabHit::Close(_), Some(tab_id)) => self.close_tab(event_loop, window_id, tab_id),
                _ => {}
            }
            return;
        }
        if y < tab_bar_bottom {
            return;
        }

        // 7. Sidebar / splitter / body.
        let mut open_path = None;
        {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            let has_sidebar = state.sidebar_visible_width() > 0.0;
            let sidebar_width = state.sidebar_visible_width();
            let splitter_width = if has_sidebar {
                state.splitter_width()
            } else {
                0.0
            };
            if has_sidebar && x < sidebar_width {
                match state.sidebar_mode {
                    SidebarMode::Tree => {
                        open_path = state.sidebar_click(y);
                        state.request_redraw();
                    }
                    SidebarMode::Outline => {
                        if let Some(target) = state.outline_target_at(y) {
                            state.scroll_to_outline(target);
                            state.request_redraw();
                        }
                    }
                }
            } else if has_sidebar && x < sidebar_width + splitter_width {
                state.splitter_drag = true;
            } else if state.search.open && y >= state.ui_height() - state.search_bar_height() {
                // The search bar consumes clicks inside its strip.
            } else if state.modifiers.shift_key() && state.selection_anchor.is_some() {
                // Shift+click extends the existing selection from its anchor.
                state.cancel_scroll_motion();
                state.pending_body_action = None;
                state.extend_selection_to(x, y);
                state.request_redraw();
            } else {
                // A body press starts a new selection: an animation tick must
                // not move the focus and turn the click into a drag.
                state.cancel_scroll_motion();
                let clicks = state.register_click(x, y);
                if clicks == 2 {
                    // Double-click: select the word (or whitespace run).
                    state.pending_body_action = None;
                    state.select_word_at(x, y);
                    state.request_redraw();
                } else if clicks >= 3 {
                    // Triple-click: select the whole visual line.
                    state.pending_body_action = None;
                    state.select_line_at(x, y);
                    state.request_redraw();
                } else {
                    // Defer link navigation / <details> / copy until the
                    // release, so a drag starting on them selects text instead.
                    state.pending_body_action = if let Some(block) = state.code_copy_at(x, y) {
                        Some(BodyAction::CodeCopy(block))
                    } else if let Some(block_id) = state.details_at(x, y) {
                        Some(BodyAction::Details(block_id))
                    } else {
                        state.link_at(x, y).map(BodyAction::Link)
                    };
                    state.begin_selection(x, y);
                    state.request_redraw();
                }
            }
        }
        if let Some(path) = open_path {
            self.open_tree_file(window_id, path);
        }
    }

    /// Middle-button press: close the tab under the pointer, or start
    /// autoscroll when the press lands on the document body. Everything else
    /// (toolbar, drawer, search bar, menu, scrollbar) is inert.
    fn handle_middle_click(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        x: f32,
        y: f32,
    ) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        // Modal overlays swallow the press.
        if state.settings_open || state.context_menu.is_some() {
            return;
        }
        // Toolbar strip.
        if y < state.toolbar_height() {
            return;
        }
        // Drawer switcher ("ファイル / 目次").
        if state.sidebar_visible_width() > 0.0
            && sidebar_tab_hit(x, y, state.sidebar_rect(), state.sidebar_style).is_some()
        {
            return;
        }
        // Overlay scrollbar (only interactive while visible).
        let rect = state.content_rect();
        let on_scrollbar_edge = x >= rect.x + rect.width - state.scrollbar_width()
            && x <= rect.x + rect.width
            && y >= rect.y
            && y <= rect.y + rect.height;
        if state.scrollbar_visible() && on_scrollbar_edge && state.scrollbar_geometry().is_some() {
            return;
        }
        // Tab bar: middle click closes the tab under the pointer.
        let tab_id = if y >= state.toolbar_height() && y < state.body_top() {
            let layout = state.tab_layout();
            let index = match layout.hit_test(x, y - state.tab_bar_top()) {
                TabHit::Tab(index) | TabHit::Close(index) => Some(index),
                _ => None,
            };
            index.and_then(|index| state.tabs.ids().get(index).copied())
        } else {
            None
        };
        if let Some(tab_id) = tab_id {
            self.close_tab(event_loop, window_id, tab_id);
            return;
        }
        if y < state.body_top() {
            return;
        }
        // Sidebar / splitter / search bar are not scroll surfaces.
        if state.sidebar_visible_width() > 0.0
            && x < state.sidebar_visible_width() + state.splitter_width()
        {
            return;
        }
        if state.search.open && y >= state.ui_height() - state.search_bar_height() {
            return;
        }
        // The recent-access overlay covers the body; no autoscroll on top of it.
        if state.show_recent || state.tabs.is_empty() {
            return;
        }
        // The floating chapter pill is an overlay, not a scroll surface.
        if state
            .chapter_badge_rect
            .is_some_and(|rect| rect_contains(rect, x, y))
        {
            return;
        }
        // Document body: start autoscrolling from the press point.
        if state.autoscroll_active() {
            // Defensive: a second press always ends the previous session.
            state.stop_autoscroll();
        }
        state.start_autoscroll(x, y);
        state.request_redraw();
    }

    /// Act on a clicked Markdown link: anchor, relative file or external URL.
    fn follow_link(&mut self, window_id: WindowId, url: String) {
        let base = self
            .windows
            .get(&window_id)
            .and_then(|state| state.tabs.active())
            .and_then(|tab| tab.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        match classify_link(&url, &base) {
            LinkTarget::Anchor(fragment) => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.scroll_to_fragment(&fragment);
                    state.request_redraw();
                }
            }
            LinkTarget::File(path) => self.open_path_in_window(window_id, path),
            LinkTarget::External(url) => {
                // Only http(s)/mailto reach this arm (see `classify_link`).
                // Detach so a slow URL handler never blocks the UI thread.
                if let Err(e) = open::that_detached(&url) {
                    eprintln!("qmdv: failed to open {url}: {e}");
                }
            }
            LinkTarget::None => {}
        }
    }

    fn handle_key(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: winit::event::KeyEvent,
    ) {
        if event.state != ElementState::Pressed {
            return;
        }
        let modifiers = self
            .windows
            .get(&window_id)
            .map(|state| state.modifiers)
            .unwrap_or_default();

        // Esc ends an active autoscroll before any other Escape handling.
        if matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) {
            if let Some(state) = self.windows.get_mut(&window_id) {
                if state.stop_autoscroll() {
                    state.request_redraw();
                    return;
                }
            }
        }

        // Settings panel routing: the overlay is modal for the keyboard.
        let panel_state = self
            .windows
            .get(&window_id)
            .map(|state| (state.settings_open, state.settings_capture.clone()));
        if let Some((true, capture)) = panel_state {
            if let Some(command) = capture {
                if matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) {
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        state.settings_capture = None;
                        state.request_redraw();
                    }
                    return;
                }
                if let Some(spec) = event_key_spec(&event, modifiers) {
                    self.settings_status = self.assign_shortcut(&command, &spec);
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        state.settings_capture = None;
                        state.request_redraw();
                    }
                    self.request_redraw_all();
                }
                return;
            }
            if matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.settings_open = false;
                    state.request_redraw();
                }
                return;
            }
            if !event.repeat {
                if let Some(command) = self.match_shortcut(&event, modifiers) {
                    if command == "settings" {
                        self.run_shortcut_command(event_loop, window_id, "settings");
                        return;
                    }
                }
            }
            // Wheel-less scrolling for keyboard users.
            let step = self
                .windows
                .get(&window_id)
                .map(|state| state.theme.line_height_for(state.theme.base_font_size))
                .unwrap_or(24.0);
            let delta = match event.physical_key {
                PhysicalKey::Code(KeyCode::ArrowDown) => Some(step),
                PhysicalKey::Code(KeyCode::ArrowUp) => Some(-step),
                PhysicalKey::Code(KeyCode::PageDown) => Some(step * 10.0),
                PhysicalKey::Code(KeyCode::PageUp) => Some(-step * 10.0),
                _ => None,
            };
            if let Some(delta) = delta {
                self.scroll_settings_panel(window_id, delta);
            }
            return;
        }

        // The context menu closes on Esc (consumed) and on any other key while
        // the key itself still performs its normal action.
        if let Some(state) = self.windows.get_mut(&window_id) {
            if state.context_menu.is_some() {
                if matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) {
                    state.context_menu = None;
                    state.request_redraw();
                    return;
                }
                state.context_menu = None;
                state.request_redraw();
            }
        }

        // Keyboard priority: search-bar input → IME guard → configurable
        // shortcuts → `Ctrl+1..9` → scrolling.
        let (search_open, composing) = self
            .windows
            .get(&window_id)
            .map(|state| {
                (
                    state.search.open,
                    state.ime_enabled && !state.search.preedit.is_empty(),
                )
            })
            .unwrap_or((false, false));
        let shift = modifiers.shift_key();
        let command_modifier =
            modifiers.control_key() || modifiers.super_key() || modifiers.alt_key();

        // 1. Search bar input comes first: while it is open, typed characters
        //    (digits `1`..`9` and shifted symbols included) edit the query and
        //    must never reach tab selection or a modifier-less shortcut.
        if search_open {
            let code = match event.physical_key {
                PhysicalKey::Code(code) => Some(code),
                _ => None,
            };
            match search_key_action(
                code,
                shift,
                command_modifier,
                composing,
                event.text.is_some(),
            ) {
                SearchKeyAction::Close => {
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        state.close_search();
                        state.request_redraw();
                    }
                    return;
                }
                SearchKeyAction::Step { forward } => {
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        state.search_step(forward);
                        state.request_redraw();
                    }
                    return;
                }
                SearchKeyAction::Backspace => {
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        state.pop_search_char();
                        state.request_redraw();
                    }
                    return;
                }
                SearchKeyAction::InsertText => {
                    // Control characters are filtered; if nothing remains this
                    // falls through to the normal shortcut/scroll handling.
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        let mut changed = false;
                        if let Some(text) = event.text.as_ref() {
                            for ch in text.chars().filter(|ch| !ch.is_control()) {
                                state.push_search_char(ch);
                                changed = true;
                            }
                        }
                        if changed {
                            state.request_redraw();
                            return;
                        }
                    }
                }
                SearchKeyAction::Pass => {}
            }
        }

        // 2. Configurable shortcuts. Auto-repeat never runs a command, and
        //    plain single-key bindings are suspended while typing in the
        //    search bar or composing with the IME (that text is not a command).
        if shortcut_allowed(event.repeat, command_modifier, search_open, composing) {
            if let Some(command) = self.match_shortcut(&event, modifiers) {
                if self.run_shortcut_command(event_loop, window_id, &command) {
                    return;
                }
            }
        }

        // 3. Ctrl+1..9 select a tab by position (not rebindable). The command
        //    modifier is required and Alt/Shift are rejected, so plain digits
        //    (or `!@#$%^&*(`) never switch tabs. IME composition wins over the
        //    key so the committed text is not interrupted.
        if !event.repeat
            && !composing
            && self.handle_command(window_id, event.physical_key, modifiers)
        {
            return;
        }
        if command_modifier {
            return;
        }

        // Function keys for search navigation outside the search bar.
        if let PhysicalKey::Code(KeyCode::F3) = event.physical_key {
            if let Some(state) = self.windows.get_mut(&window_id) {
                state.search_step_lazy(!modifiers.shift_key());
                state.request_redraw();
            }
            return;
        }
        if let PhysicalKey::Code(KeyCode::Escape) = event.physical_key {
            if let Some(state) = self.windows.get_mut(&window_id) {
                if state.search.open {
                    state.close_search();
                } else {
                    state.clear_selection();
                }
                state.request_redraw();
            }
            return;
        }

        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        let (_, content_h) = state.content_size();
        let line = state.theme.line_height_for(state.theme.base_font_size);
        let h_step = state.theme.base_font_size * 3.0;
        if state.show_recent {
            // The recent list is the visible surface: navigation keys scroll it
            // instead of the hidden document. Escape keeps the view (handled
            // above), so there is no empty-body trap.
            if let Some(action) = recent_key_action(event.physical_key, line, content_h) {
                let max = state.recent_max_scroll.max(0.0);
                state.recent_scroll = match action {
                    RecentScrollAction::By(dy) => (state.recent_scroll + dy).clamp(0.0, max),
                    RecentScrollAction::Home => 0.0,
                    RecentScrollAction::End => max,
                };
                state.request_redraw();
            }
            return;
        }
        match event.physical_key {
            PhysicalKey::Code(KeyCode::ArrowLeft) if modifiers.shift_key() => {
                state.scroll_code_horizontal(-h_step)
            }
            PhysicalKey::Code(KeyCode::ArrowRight) if modifiers.shift_key() => {
                state.scroll_code_horizontal(h_step)
            }
            PhysicalKey::Code(KeyCode::ArrowUp) => state.scroll_by(-line),
            PhysicalKey::Code(KeyCode::ArrowDown) => state.scroll_by(line),
            PhysicalKey::Code(KeyCode::PageUp) => state.scroll_page(-content_h),
            PhysicalKey::Code(KeyCode::PageDown) => state.scroll_page(content_h),
            PhysicalKey::Code(KeyCode::Home) => state.set_body_scroll(0.0),
            PhysicalKey::Code(KeyCode::End) => {
                let max = state.max_scroll();
                state.set_body_scroll(max);
            }
            _ => return,
        }
        state.request_redraw();
    }

    /// Apply zoom in (`1`) / out (`-1`) / reset (`0`) and drop glyph rasters
    /// sized for the old scale.
    fn apply_zoom_command(&mut self, window_id: WindowId, command: i32) {
        let changed = match self.windows.get_mut(&window_id) {
            Some(state) => match command {
                1 => state.zoom_in(),
                -1 => state.zoom_out(),
                _ => state.reset_zoom(),
            },
            None => false,
        };
        if changed {
            self.fonts.clear_glyph_cache();
            if let Some(state) = self.windows.get(&window_id) {
                state.request_redraw();
            }
        }
    }

    /// Handle the remaining hard-coded commands (`Ctrl+1..9` tab selection).
    /// Everything else is driven by the configurable shortcut table.
    fn handle_command(
        &mut self,
        window_id: WindowId,
        physical: PhysicalKey,
        modifiers: ModifiersState,
    ) -> bool {
        let Some(index) = tab_select_index(physical, modifiers) else {
            return false;
        };
        self.select_tab(window_id, index);
        true
    }

    fn sync_watches(&mut self) {
        let mut dirs = HashSet::new();
        let mut keys = HashSet::new();
        for state in self.windows.values() {
            for tab in state.tabs.tabs() {
                // Error tabs are watched too: when their missing file is
                // created later the event must be able to recover them.
                let Some(path) = tab.path.as_deref() else {
                    continue;
                };
                keys.insert(normalize_path_key(path));
                if let Some(parent) = path.parent() {
                    dirs.insert(parent.to_path_buf());
                }
            }
        }
        self.open_path_keys = keys;

        if self.watcher.is_none() {
            if dirs.is_empty() {
                return;
            }
            match build_watcher(self.proxy.clone()) {
                Ok(watcher) => {
                    self.watcher = Some(FileWatcher {
                        watcher,
                        dirs: HashSet::new(),
                    });
                }
                Err(e) => {
                    eprintln!("qmdv: file watcher unavailable: {e}");
                    return;
                }
            }
        }
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let add: Vec<PathBuf> = dirs.difference(&watcher.dirs).cloned().collect();
        let remove: Vec<PathBuf> = watcher.dirs.difference(&dirs).cloned().collect();
        // Only remember directories that were watched successfully: retrying
        // a failing path every sync would spam the log and never recover.
        let mut watched = watcher.dirs.clone();
        for dir in add {
            match watcher.watcher.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    watched.insert(dir);
                }
                Err(e) => eprintln!("qmdv: failed to watch {}: {e}", dir.display()),
            }
        }
        for dir in remove {
            watcher.watcher.unwatch(&dir).ok();
            watched.remove(&dir);
        }
        watcher.dirs = watched;
    }

    fn on_file_changed(&mut self, path: PathBuf) {
        // Normalized comparison only: no `canonicalize` syscalls per event, and
        // the file does not have to exist (atomic saves briefly remove it).
        if !self.open_path_keys.contains(&normalize_path_key(&path)) {
            return;
        }
        // Editors emit a burst of modify/rename events for one save; debounce
        // them into a single read. The read itself happens in
        // `process_pending_reloads`.
        self.schedule_reload(path, RELOAD_DEBOUNCE_MS, 2);
        self.sync_watches();
    }

    fn schedule_reload(&mut self, path: PathBuf, delay_ms: u64, attempts_left: u8) {
        let key = normalize_path_key(&path);
        // Closed tabs / files that are no longer open must not be read.
        if !self.open_path_keys.contains(&key) {
            return;
        }
        // Duplicate events for the same path keep the earliest deadline.
        if self
            .pending_reloads
            .iter()
            .any(|pending| normalize_path_key(&pending.path) == key)
        {
            return;
        }
        self.pending_reloads.push(PendingReload {
            path,
            due: Instant::now() + Duration::from_millis(delay_ms),
            attempts_left,
        });
    }

    fn schedule_retry(&mut self, path: PathBuf, attempts_left: u8) {
        self.schedule_reload(path, 250, attempts_left);
    }

    fn apply_reload(&mut self, path: &Path, text: &str) {
        let key = normalize_path_key(path);
        let mut reloaded: Vec<(WindowId, TabId)> = Vec::new();
        for (window_id, state) in self.windows.iter_mut() {
            let active = state.tabs.active_id();
            let ids: Vec<TabId> = state
                .tabs
                .tabs()
                .iter()
                .filter(|tab| {
                    tab.path
                        .as_deref()
                        .is_some_and(|p| normalize_path_key(p) == key)
                })
                .map(|tab| tab.id)
                .collect();
            let mut changed = false;
            let mut active_changed = false;
            for id in ids {
                if state.tabs.reload(id, text) {
                    if let Some(renderer) = state.renderers.get_mut(&id) {
                        renderer.reset();
                    }
                    // The old highlight job describes the old text.
                    state.code_highlights.remove(&id);
                    state.chunk_views.remove(&id);
                    changed = true;
                    active_changed |= Some(id) == active;
                    reloaded.push((*window_id, id));
                }
            }
            if changed {
                // A save can create/remove sibling files; re-scan the parent.
                if let Some(parent) = path.parent() {
                    state.sidebar.refresh_dir(parent);
                }
                // Selection and the search index refer to the old text of the
                // tab. Only the *active* tab's view is reset: a background tab
                // reload must not disturb what the user is reading.
                if active_changed {
                    state.scroll_motion = None;
                    state.clear_selection();
                    state.search.invalidate();
                    if state.search.open {
                        state.refresh_search();
                    }
                    state.clamp_scroll();
                }
                state.request_redraw();
            }
        }
        // Start fresh highlight jobs outside the window borrow.
        for (window_id, tab_id) in reloaded {
            self.pending_highlights
                .retain(|(w, t, _, _)| *w != window_id || *t != tab_id);
            self.maybe_schedule_active_highlight(window_id);
        }
    }

    fn process_pending_reloads(&mut self) {
        let now = Instant::now();
        let (ready, remaining): (Vec<_>, Vec<_>) = self
            .pending_reloads
            .drain(..)
            .partition(|pending| pending.due <= now);
        self.pending_reloads = remaining;
        for pending in ready {
            let key = normalize_path_key(&pending.path);
            // The tab may have been closed while the reload was pending.
            if !self.open_path_keys.contains(&key) {
                continue;
            }
            // A newer change supersedes any read still in flight for this path,
            // even if the file shrank below the large-file threshold meanwhile.
            self.reload_reads.remove(&key);
            if is_large_file(&pending.path) {
                let generation = self.next_reload_generation;
                self.next_reload_generation = self.next_reload_generation.wrapping_add(1).max(1);
                self.reload_reads.insert(key, generation);
                let proxy = self.proxy.clone();
                let path = pending.path.clone();
                let attempts_left = pending.attempts_left;
                std::thread::spawn(move || {
                    let result = read_text(&path).map_err(|error| error.to_string());
                    let _ = proxy.send_event(UserEvent::ReloadReady {
                        path,
                        generation,
                        attempts_left,
                        result,
                    });
                });
                continue;
            }
            match read_text(&pending.path) {
                Ok(text) => {
                    self.apply_reload(&pending.path, &text);
                    self.sync_watches();
                }
                Err(_) if pending.attempts_left > 0 => {
                    self.schedule_retry(pending.path, pending.attempts_left - 1);
                }
                Err(_) => {}
            }
        }
    }
}

/// Whether a file name is the settings file (case-insensitive: NTFS paths may
/// change case and other platforms can too).
fn is_settings_file_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| name.eq_ignore_ascii_case("settings.json"))
}

/// Watch the directory containing `settings.json` (non-recursively).
fn build_settings_watcher(
    proxy: EventLoopProxy<UserEvent>,
    dir: &Path,
) -> notify::Result<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let Ok(event) = result else {
            return;
        };
        let interesting = matches!(
            event.kind,
            EventKind::Modify(_)
                | EventKind::Create(_)
                | EventKind::Remove(_)
                | EventKind::Access(AccessKind::Close(AccessMode::Write))
        );
        if !interesting {
            return;
        }
        for path in event.paths {
            // Windows reports the on-disk spelling, which may differ in case
            // from the name we saved (and NTFS is case-insensitive).
            if path.file_name().is_some_and(is_settings_file_name) {
                let _ = proxy.send_event(UserEvent::SettingsChanged);
            }
        }
    })?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

fn build_watcher(proxy: EventLoopProxy<UserEvent>) -> notify::Result<RecommendedWatcher> {
    notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let Ok(event) = result else {
            return;
        };
        let interesting = matches!(
            event.kind,
            EventKind::Modify(_)
                | EventKind::Create(_)
                | EventKind::Remove(_)
                | EventKind::Access(AccessKind::Close(AccessMode::Write))
        );
        if !interesting {
            return;
        }
        for path in event.paths {
            let _ = proxy.send_event(UserEvent::FileChanged(path));
        }
    })
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }
        let Some(tabs) = self.initial_tabs.take() else {
            event_loop.exit();
            return;
        };
        let root = self.initial_root.take();
        let show_recent = self.initial_show_recent;
        if self
            .create_window(event_loop, tabs, self.bench, root, show_recent)
            .is_none()
            && self.windows.is_empty()
        {
            event_loop.exit();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Flush a debounced settings write before the process exits.
        if self.settings_save_at.is_some() {
            self.flush_settings();
        }
        // Drop the WebView while the event loop is still alive.
        self.web = None;
        self.web_mermaid_queue.clear();
        self.web_math_queue.clear();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if !self.windows.contains_key(&id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.close_window(event_loop, id),
            WindowEvent::RedrawRequested => {
                self.redraw_window(id);
                if self.bench_should_exit() {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.physical_w = size.width.max(1);
                    state.physical_h = size.height.max(1);
                    // The anchor is in physical pixels and the viewport changed.
                    state.stop_autoscroll();
                    state.cancel_scroll_motion();
                    // Clamp the drawer against the *new* physical width (a DPI
                    // event may have rescaled it before this resize arrived).
                    state.sidebar_width = state.clamped_sidebar_width();
                    // Body width/height changed: caret offsets are stale.
                    state.clear_selection();
                    state.scrollbar_drag = None;
                    state.context_menu = None;
                    state.toolbar_hover = None;
                    state.hover = None;
                    state.tooltip_visible = false;
                    state.search_hover = None;
                    state.recent_hover = None;
                    state.clamp_scroll();
                    state.clamp_tree_scroll();
                    state.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                let mut scale_changed = false;
                if let Some(state) = self.windows.get_mut(&id) {
                    // Physical layout: scroll offsets and the drawer width are
                    // rescaled so the visible position stays put.
                    scale_changed = state.refresh_scale();
                    state.clear_selection();
                    state.scrollbar_drag = None;
                    state.context_menu = None;
                    state.toolbar_hover = None;
                    state.hover = None;
                    state.tooltip_visible = false;
                    state.search_hover = None;
                    state.recent_hover = None;
                    // The anchor is in physical pixels and is stale now.
                    state.autoscroll = None;
                    state.clamp_scroll();
                    state.clamp_tree_scroll();
                    state.request_redraw();
                }
                if scale_changed {
                    self.fonts.clear_glyph_cache();
                }
            }
            WindowEvent::Focused(false) => {
                // Mouse capture / modifier state must not survive focus loss
                // (e.g. Alt+Tab while dragging the splitter or selecting).
                if let Some(state) = self.windows.get_mut(&id) {
                    state.splitter_drag = false;
                    state.selecting = false;
                    state.scrollbar_drag = None;
                    state.scrollbar_hover = false;
                    state.context_menu = None;
                    state.autoscroll = None;
                    state.cancel_scroll_motion();
                    state.modifiers = ModifiersState::default();
                    state.hover = None;
                    state.tooltip_visible = false;
                    state.search_hover = None;
                    state.recent_hover = None;
                    state.apply_cursor(CursorIcon::Default);
                    state.request_redraw();
                }
            }
            WindowEvent::ThemeChanged(theme) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.apply_os_theme(matches!(theme, WindowTheme::Dark));
                    state.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.modifiers = modifiers.state();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let App {
                    windows, recent, ..
                } = self;
                let Some(state) = windows.get_mut(&id) else {
                    return;
                };
                // winit reports the pointer in physical pixels, which is the
                // same space used for layout and hit testing.
                state.cursor = (position.x as f32, position.y as f32);
                if state.autoscroll_active() {
                    // The autoscroll timer drives scrolling; hover and
                    // selection tracking are suspended until it ends. Record
                    // whether the pointer left the dead zone (long-press rule).
                    let anchor = state.autoscroll.map(|session| session.anchor);
                    if let Some(anchor) = anchor {
                        let dx = state.cursor.0 - anchor.0;
                        let dy = state.cursor.1 - anchor.1;
                        let dead = AUTOSCROLL_DEAD_ZONE * state.scale;
                        if dx * dx + dy * dy > dead * dead {
                            if let Some(session) = state.autoscroll.as_mut() {
                                session.moved = true;
                            }
                        }
                    }
                    return;
                }
                if state.splitter_drag {
                    state.set_sidebar_width(state.cursor.0);
                    state.apply_cursor(CursorIcon::EwResize);
                    state.request_redraw();
                    return;
                }
                if state.selecting {
                    state.update_selection(state.cursor.0, state.cursor.1);
                    state.request_redraw();
                    return;
                }
                // Modal overlays: while the settings panel, a context menu
                // or a scrollbar drag is active, only the overlay itself
                // tracks the pointer. The body/toolbar behind it must not
                // change hover state or the cursor icon.
                if state.settings_open
                    || state.context_menu.is_some()
                    || state.scrollbar_drag.is_some()
                {
                    let mut changed = false;
                    if state.toolbar_hover.take().is_some() {
                        changed = true;
                    }
                    if state.scrollbar_hover {
                        state.scrollbar_hover = false;
                        changed = true;
                    }
                    if state.hover.take().is_some() {
                        changed = true;
                    }
                    if state.search_hover.take().is_some() {
                        changed = true;
                    }
                    if state.recent_hover.take().is_some() {
                        changed = true;
                    }
                    state.tooltip_visible = false;
                    state.apply_cursor(CursorIcon::Default);
                    // Scrollbar drag keeps the grabbed point under the pointer.
                    if let Some(drag) = state.scrollbar_drag {
                        if let Some(geometry) = state.scrollbar_geometry() {
                            let scroll = geometry.scroll_for_grab(drag.grab_offset, state.cursor.1);
                            state.set_body_scroll(scroll);
                            state.request_redraw();
                        }
                    }
                    // Context menu row hover is the only background-free
                    // hover state updated while an overlay is open.
                    if state.context_menu.is_some() {
                        let style = ContextMenuStyle::from_theme(&state.theme);
                        let hover = state.context_menu.as_ref().and_then(|(menu, _)| {
                            menu.hover_at(state.cursor.0, state.cursor.1, style)
                        });
                        if let Some((menu, _)) = state.context_menu.as_mut() {
                            if menu.hover != hover {
                                menu.hover = hover;
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        state.request_redraw();
                    }
                    return;
                }

                let mut changed = false;
                // The floating pill covers document content: it consumes hover
                // entirely instead of highlighting a link / copy button below.
                let over_chapter = state
                    .chapter_badge_rect
                    .is_some_and(|rect| rect_contains(rect, state.cursor.0, state.cursor.1));
                // Hover target (toolbar / toggles / tabs / search / code copy).
                let target = if over_chapter {
                    None
                } else {
                    state.hover_target_at(state.cursor.0, state.cursor.1)
                };
                let key = target.map(|target| target.key);
                if state.hover.map(|target| target.key) != key {
                    state.hover_since = Instant::now();
                    state.tooltip_visible = false;
                    changed = true;
                }
                state.hover = target;
                let toolbar_hover = match key {
                    Some(HoverKey::Toolbar(action)) => Some(action),
                    _ => None,
                };
                if toolbar_hover != state.toolbar_hover {
                    state.toolbar_hover = toolbar_hover;
                    changed = true;
                }
                let search_hover = match key {
                    Some(HoverKey::Search(action)) => Some(action),
                    _ => None,
                };
                if search_hover != state.search_hover {
                    state.search_hover = search_hover;
                    changed = true;
                }
                // Recent row hover.
                let recent_hover = if state.show_recent {
                    let view = RecentView::compute(
                        state.content_rect(),
                        recent.entries(),
                        state.recent_scroll,
                        RecentViewStyle::from_theme(&state.theme),
                    );
                    view.hit(state.cursor.0, state.cursor.1)
                } else {
                    None
                };
                if recent_hover != state.recent_hover {
                    state.recent_hover = recent_hover;
                    changed = true;
                }
                // Overlay scrollbar hover (right edge of the body pane).
                let over_scrollbar = {
                    let rect = state.content_rect();
                    let inside = state.cursor.0 >= rect.x
                        && state.cursor.0 <= rect.x + rect.width
                        && state.cursor.1 >= rect.y
                        && state.cursor.1 <= rect.y + rect.height;
                    if inside
                        && in_hover_zone_with_margin(
                            state.cursor.0,
                            rect,
                            state.scrollbar_hover_margin(),
                        )
                    {
                        state.scrollbar_geometry().is_some()
                    } else {
                        false
                    }
                };
                if over_scrollbar != state.scrollbar_hover {
                    state.scrollbar_hover = over_scrollbar;
                    changed = true;
                }

                let over_menu = state
                    .context_menu
                    .as_ref()
                    .is_some_and(|(menu, _)| menu.contains(state.cursor.0, state.cursor.1));
                let over_link = {
                    let rect = state.content_rect();
                    let inside = state.cursor.0 >= rect.x
                        && state.cursor.0 <= rect.x + rect.width
                        && state.cursor.1 >= rect.y
                        && state.cursor.1 <= rect.y + rect.height;
                    !state.show_recent
                        && !over_chapter
                        && inside
                        && (state.link_at(state.cursor.0, state.cursor.1).is_some()
                            || state.details_at(state.cursor.0, state.cursor.1).is_some())
                };
                // The splitter handle wins over a clickable target.
                let over_splitter = state.sidebar_visible_width() > 0.0
                    && rect_contains(state.splitter_rect(), state.cursor.0, state.cursor.1);
                let interactive = key.is_some()
                    || recent_hover.is_some()
                    || state.scrollbar_hover
                    || over_menu
                    || over_link;
                state.apply_cursor(cursor_for_hover(over_splitter, interactive));
                if changed {
                    state.request_redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => {
                // Any press dismisses the tooltip/hover state.
                if let Some(state) = self.windows.get_mut(&id) {
                    state.tooltip_visible = false;
                    if state.hover.take().is_some() {
                        state.request_redraw();
                    }
                }
                // Any primary/secondary/middle press ends an active
                // autoscroll session, and that press is consumed (a left
                // click must not begin a selection or follow a link).
                let stopped = self
                    .windows
                    .get_mut(&id)
                    .map(|state| {
                        let stopped =
                            state.autoscroll_active() && autoscroll_stops_on_button(button);
                        if stopped {
                            state.stop_autoscroll();
                            state.request_redraw();
                        }
                        stopped
                    })
                    .unwrap_or(false);
                if stopped {
                    return;
                }
                match button {
                    MouseButton::Left => {
                        let cursor = self.windows.get(&id).map(|state| state.cursor);
                        if let Some((x, y)) = cursor {
                            self.handle_click(event_loop, id, x, y);
                        }
                    }
                    MouseButton::Right => {
                        let cursor = self.windows.get(&id).map(|state| state.cursor);
                        if let Some((x, y)) = cursor {
                            self.open_context_menu(id, x, y);
                        }
                    }
                    MouseButton::Middle => {
                        let cursor = self.windows.get(&id).map(|state| state.cursor);
                        if let Some((x, y)) = cursor {
                            self.handle_middle_click(event_loop, id, x, y);
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                let mut pending = None;
                if let Some(state) = self.windows.get_mut(&id) {
                    let was_dragging = state.splitter_drag;
                    state.splitter_drag = false;
                    let click_without_drag = state
                        .selection
                        .map_or(true, |selection| selection.is_empty());
                    if state.selecting && click_without_drag {
                        pending = state.pending_body_action.take();
                    } else {
                        state.pending_body_action = None;
                    }
                    state.end_selection();
                    if was_dragging {
                        // The next move recomputes the icon over the splitter.
                        state.apply_cursor(CursorIcon::Default);
                    }
                    if state.scrollbar_drag.take().is_some() {
                        // Keep the bar visible briefly after the drag ends.
                        state.mark_scrolled();
                        state.request_redraw();
                    }
                }
                // A press that never turned into a drag runs its body action.
                match pending {
                    Some(BodyAction::Link(url)) => self.follow_link(id, url),
                    Some(BodyAction::Details(block)) => {
                        if let Some(state) = self.windows.get_mut(&id) {
                            if state.toggle_details(block) {
                                state.request_redraw();
                            }
                        }
                    }
                    Some(BodyAction::CodeCopy(block)) => {
                        let text = self
                            .windows
                            .get(&id)
                            .and_then(|state| state.code_block_text(block));
                        if let Some(text) = text {
                            if self.set_clipboard_text(text) {
                                if let Some(state) = self.windows.get_mut(&id) {
                                    state.code_notice = Some((
                                        "コピーしました".to_owned(),
                                        Instant::now() + Duration::from_millis(CODE_NOTICE_MS),
                                    ));
                                    state.request_redraw();
                                }
                            }
                        }
                    }
                    None => {}
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Middle,
                ..
            } => {
                let Some(state) = self.windows.get_mut(&id) else {
                    return;
                };
                let Some(mut session) = state.autoscroll else {
                    return;
                };
                if !session.middle_held {
                    return;
                }
                let held = session.started_at.elapsed();
                if autoscroll_release_stops(held, session.moved) {
                    state.stop_autoscroll();
                    state.request_redraw();
                } else {
                    // Short click without movement keeps the toggle session.
                    session.middle_held = false;
                    state.autoscroll = Some(session);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if let Some(state) = self.windows.get_mut(&id) {
                    let mut changed = false;
                    if state.scrollbar_hover {
                        state.scrollbar_hover = false;
                        changed = true;
                    }
                    if state.toolbar_hover.take().is_some() {
                        changed = true;
                    }
                    if state.search_hover.take().is_some() {
                        changed = true;
                    }
                    if state.recent_hover.take().is_some() {
                        changed = true;
                    }
                    if state.hover.take().is_some() {
                        changed = true;
                    }
                    state.tooltip_visible = false;
                    if let Some((menu, _)) = state.context_menu.as_mut() {
                        if menu.hover.is_some() {
                            menu.hover = None;
                            changed = true;
                        }
                    }
                    state.apply_cursor(CursorIcon::Default);
                    if changed {
                        state.request_redraw();
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // Horizontal-only trackpad gestures must be inert: they used to
                // clear the eased motion, mark a scroll and force a redraw even
                // though nothing moved.
                if wheel_vertical_amount(delta).abs() < WHEEL_DELTA_EPSILON {
                    return;
                }
                // Wheeling ends autoscroll (browser style); the wheel then
                // scrolls normally.
                if let Some(state) = self.windows.get_mut(&id) {
                    if state.stop_autoscroll() {
                        state.request_redraw();
                    }
                }
                // The settings overlay captures the wheel while it is open.
                let panel_scroll = {
                    let Some(state) = self.windows.get(&id) else {
                        return;
                    };
                    if !state.settings_open {
                        None
                    } else {
                        let line = state.theme.line_height_for(state.theme.base_font_size);
                        let dy = wheel_scroll_delta(delta, line, 1.0);
                        Some(state.settings_panel(&self.settings).scrolled_by(dy))
                    }
                };
                if let Some(scroll) = panel_scroll {
                    if let Some(state) = self.windows.get_mut(&id) {
                        state.settings_scroll = scroll;
                        state.request_redraw();
                    }
                    return;
                }
                // The recent view scrolls instead of the (covered) document.
                let recent_scroll = {
                    let App {
                        windows, recent, ..
                    } = self;
                    let Some(state) = windows.get_mut(&id) else {
                        return;
                    };
                    if !state.show_recent {
                        None
                    } else {
                        let over_sidebar = state.sidebar_visible_width() > 0.0
                            && state.cursor.0 < state.sidebar_visible_width()
                            && state.cursor.1 >= state.body_top();
                        if over_sidebar {
                            None
                        } else {
                            let line = state.theme.line_height_for(state.theme.base_font_size);
                            let dy = wheel_scroll_delta(delta, line, state.scroll_lines);
                            let view = RecentView::compute(
                                state.content_rect(),
                                recent.entries(),
                                state.recent_scroll,
                                RecentViewStyle::from_theme(&state.theme),
                            );
                            Some(view.scrolled_by(dy))
                        }
                    }
                };
                if let Some(scroll) = recent_scroll {
                    if let Some(state) = self.windows.get_mut(&id) {
                        state.context_menu = None;
                        state.recent_scroll = scroll;
                        state.request_redraw();
                    }
                    return;
                }
                if let Some(state) = self.windows.get_mut(&id) {
                    // A wheel scroll dismisses the context menu.
                    state.context_menu = None;
                    let cursor_x = state.cursor.0;
                    let tree = state.sidebar_visible_width() > 0.0
                        && cursor_x < state.sidebar_visible_width()
                        && state.cursor.1 >= state.body_top();
                    let line = state.theme.line_height_for(state.theme.base_font_size);
                    // Both wheel variants are converted to physical pixels:
                    // line deltas use the physical line height, pixel deltas are
                    // already physical and must not be divided by the scale.
                    let dy = wheel_scroll_delta(delta, line, state.scroll_lines);
                    let code_horizontal = state.modifiers.shift_key()
                        && state
                            .tabs
                            .active()
                            .is_some_and(|tab| tab.kind == TabKind::Code && !tab.wrap);
                    if tree {
                        let row = state.sidebar_style.row_height;
                        let amount = sidebar_scroll_delta(dy, row);
                        state.tree_scroll_by(amount);
                    } else if code_horizontal {
                        // Shift+wheel scrolls long unwrapped code lines.
                        state.scroll_code_horizontal(dy * 2.0);
                    } else if matches!(delta, MouseScrollDelta::PixelDelta(_)) {
                        state.scroll_by_trackpad(dy);
                    } else {
                        state.scroll_by(dy);
                    }
                    state.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key(event_loop, id, event);
            }
            WindowEvent::Ime(ime) => self.handle_ime(id, ime),
            WindowEvent::DroppedFile(path) => self.open_path_in_window(id, path),
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::FileChanged(path) => self.on_file_changed(path),
            UserEvent::HighlighterReady => {
                self.highlight_ready = true;
                // Recolour Markdown code blocks and let the next frame start
                // code-tab highlight jobs.
                self.request_redraw_all();
            }
            UserEvent::FontsReady(db) => {
                self.fonts.install_database(*db);
                self.fonts_loaded = true;
                // Font ids changed; every renderer must re-shape. Chunked
                // section heights and composites were measured with the old
                // font metrics, so drop them too (they are rebuilt lazily).
                for state in self.windows.values_mut() {
                    for renderer in state.renderers.values_mut() {
                        renderer.reset();
                    }
                    state.chunk_views.clear();
                    // Font metrics changed under any eased motion.
                    state.cancel_scroll_motion();
                }
                self.request_redraw_all();
            }
            UserEvent::HighlightReady(ready) => self.on_highlight_ready(ready),
            UserEvent::DocumentReady {
                path,
                generation,
                result,
            } => self.on_document_ready(path, generation, result),
            UserEvent::ReloadReady {
                path,
                generation,
                attempts_left,
                result,
            } => {
                let key = normalize_path_key(&path);
                // Ignore a result that a newer change already superseded.
                if self.reload_reads.get(&key) == Some(&generation) {
                    self.reload_reads.remove(&key);
                    match result {
                        Ok(text) => {
                            self.apply_reload(&path, &text);
                            self.sync_watches();
                        }
                        Err(_) if attempts_left > 0 => {
                            self.schedule_retry(path, attempts_left - 1);
                        }
                        Err(_) => {}
                    }
                }
            }
            UserEvent::BenchSteady => {
                let usage = bench::process_memory_usage();
                if usage.is_empty() {
                    println!("steady: RAM: N/A");
                } else {
                    println!(
                        "steady: RAM: {:.2} MB | Private: {:.2} MB",
                        usage.working_set as f64 / 1_048_576.0,
                        usage.private_bytes as f64 / 1_048_576.0
                    );
                }
                // Steady-state benchmarks now load the lazy highlighter (see
                // the redraw path); report whether it was warm at snapshot time.
                println!(
                    "steady: highlighter: {}",
                    if self.highlight_ready {
                        "ready"
                    } else {
                        "not ready"
                    }
                );
                self.bench_steady_done = true;
                // Re-enter the redraw path so `bench_should_exit` is observed.
                self.request_redraw_all();
            }
            UserEvent::ImageReady {
                key,
                generation,
                result,
            } => {
                self.images.finish_with_generation(generation, key, result);
                self.request_redraw_all();
            }
            UserEvent::WebIpc { body } => self.on_web_ipc(&body),
            UserEvent::SettingsChanged => self.on_settings_changed(),
            UserEvent::WebCacheCleared => {
                self.web_cache_clearing = false;
                self.request_redraw_all();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.ensure_web(event_loop);
        self.process_pending_reloads();
        let now = Instant::now();
        if let Some(due) = self.settings_save_at {
            if due <= now {
                self.flush_settings();
            }
        }
        if let Some(due) = self.settings_reload_at {
            if due <= now {
                self.reload_settings();
            }
        }
        let mut next = self.pending_reloads.iter().map(|pending| pending.due).min();
        next = min_deadline(next, self.settings_save_at);
        next = min_deadline(next, self.settings_reload_at);
        // Hide overlay scrollbars when their linger timer expires.
        for state in self.windows.values_mut() {
            if let Some(deadline) = state.autoscroll_tick(now) {
                next = Some(next.map_or(deadline, |current| current.min(deadline)));
            }
            if let Some(deadline) = state.advance_scroll_motion(now) {
                next = Some(next.map_or(deadline, |current| current.min(deadline)));
            }
            if let Some(deadline) = state.scrollbar_tick() {
                next = Some(next.map_or(deadline, |current| current.min(deadline)));
            }
            if let Some(deadline) = state.selection_autoscroll_tick() {
                next = Some(next.map_or(deadline, |current| current.min(deadline)));
            }
            // Expire the code-copy toast.
            if let Some((_, until)) = state.code_notice {
                if now >= until {
                    state.code_notice = None;
                    state.request_redraw();
                } else {
                    next = min_deadline(next, Some(until));
                }
            }
            // Show a pending tooltip once the hover delay has elapsed.
            if state.hover.is_some() && !state.modal_open() {
                let deadline = state.hover_since + TOOLTIP_DELAY;
                if now < deadline {
                    next = min_deadline(next, Some(deadline));
                } else if !state.tooltip_visible {
                    state.tooltip_visible = true;
                    state.request_redraw();
                }
            } else {
                state.tooltip_visible = false;
            }
        }
        if let Some(next) = next {
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Owns a temporary directory and removes it on drop.
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir()
                .join(format!("qmdv-app-{tag}-{}-{unique}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn parse_args_accepts_files_directories_and_flags() {
        let cli = parse_args(&args(&[])).unwrap();
        assert!(cli.paths.is_empty());
        assert!(!cli.bench && !cli.help && !cli.version);

        let cli = parse_args(&args(&["a.md", "b.rs"])).unwrap();
        assert_eq!(
            cli.paths,
            vec![PathBuf::from("a.md"), PathBuf::from("b.rs")]
        );

        let cli = parse_args(&args(&["--bench-startup", "sample.md"])).unwrap();
        assert!(cli.bench);
        assert!(!cli.steady);
        assert_eq!(cli.bench_path, Some(PathBuf::from("sample.md")));
        assert!(cli.paths.is_empty());

        let cli = parse_args(&args(&["--bench-steady", "sample.md"])).unwrap();
        assert!(cli.bench);
        assert!(cli.steady);
        assert_eq!(cli.bench_path, Some(PathBuf::from("sample.md")));

        // A positional file before the flag is still the benchmark target.
        let cli = parse_args(&args(&["sample.md", "--bench-startup"])).unwrap();
        assert!(cli.bench);
        assert_eq!(cli.bench_path, None);
        assert_eq!(cli.paths, vec![PathBuf::from("sample.md")]);

        assert!(parse_args(&args(&["--help"])).unwrap().help);
        assert!(parse_args(&args(&["--version"])).unwrap().version);
        assert!(parse_args(&args(&["--unknown"])).is_err());
    }

    #[test]
    fn plan_launch_uses_a_directory_argument_as_the_tree_root() {
        let temp = TempDir::new("launch-dir");
        let docs = temp.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("readme.MD"), "# docs\n").unwrap();

        let cli = Cli {
            paths: vec![docs.clone()],
            ..Cli::default()
        };
        let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
        assert_eq!(launch.root, Some(docs.clone()));
        assert_eq!(launch.files, vec![docs.join("readme.MD")]);
        assert!(!launch.show_recent);

        let plain = TempDir::new("launch-empty-dir");
        let cli = Cli {
            paths: vec![plain.path().to_path_buf()],
            ..Cli::default()
        };
        let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
        assert_eq!(launch.root, Some(plain.path().to_path_buf()));
        assert!(launch.files.is_empty(), "no README: welcome tab instead");
        assert!(!launch.show_recent);
    }

    #[test]
    fn plan_launch_opens_multiple_files_with_the_first_parent_as_root() {
        let temp = TempDir::new("launch-files");
        let docs = temp.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let first = temp.path().join("a.md");
        let second = docs.join("b.md");
        std::fs::write(&first, "# a\n").unwrap();
        std::fs::write(&second, "# b\n").unwrap();

        let cli = Cli {
            paths: vec![first.clone(), second.clone()],
            ..Cli::default()
        };
        let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
        assert_eq!(launch.files, vec![first, second]);
        assert_eq!(launch.root, Some(temp.path().to_path_buf()));
        assert!(!launch.show_recent);
    }

    #[test]
    fn plan_launch_without_arguments_uses_the_startup_mode() {
        let temp = TempDir::new("launch-cwd");
        let recent = plan_launch(&Cli::default(), temp.path(), StartupMode::Recent);
        assert!(recent.files.is_empty());
        assert_eq!(recent.root, None);
        assert!(recent.show_recent);

        let empty = plan_launch(&Cli::default(), temp.path(), StartupMode::Empty);
        assert!(empty.files.is_empty());
        assert_eq!(empty.root, None);
        assert!(!empty.show_recent);
    }

    #[test]
    fn recent_launch_plan_skips_the_welcome_tab() {
        let temp = TempDir::new("launch-recent-welcome");
        let launch = plan_launch(&Cli::default(), temp.path(), StartupMode::Recent);
        assert!(launch.files.is_empty());
        assert!(launch.show_recent);
        assert!(!welcome_tab_needed(
            launch.files.is_empty(),
            launch.show_recent
        ));
    }

    #[test]
    fn plan_launch_benchmark_targets_one_file() {
        let temp = TempDir::new("launch-bench");
        let cli = Cli {
            bench: true,
            bench_path: Some(PathBuf::from("sample.md")),
            ..Cli::default()
        };
        let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
        assert_eq!(launch.files, vec![temp.path().join("sample.md")]);
        assert_eq!(launch.root, Some(temp.path().to_path_buf()));
        assert!(!launch.show_recent);
    }

    #[test]
    fn args_want_console_only_for_cli_modes() {
        assert!(args_want_console(&args(&["--bench-startup", "a.md"])));
        assert!(args_want_console(&args(&["--help"])));
        assert!(args_want_console(&args(&["-h"])));
        assert!(args_want_console(&args(&["--version"])));
        // Unknown options must attach the console so the error is visible.
        assert!(args_want_console(&args(&["--unknown"])));
        assert!(args_want_console(&args(&["a.md", "-x"])));
        assert!(!args_want_console(&args(&[])));
        assert!(!args_want_console(&args(&["a.md"])));
        assert!(!args_want_console(&args(&["."])));
    }

    #[test]
    fn document_load_generations_discard_stale_jobs() {
        let path = PathBuf::from("docs/huge.md");
        let mut pending = HashMap::new();
        pending.insert(normalize_path_key(&path), 7);
        assert!(is_current_load(&pending, &path, 7));
        // An older job for the same path (tab closed/reopened) is stale.
        assert!(!is_current_load(&pending, &path, 6));
        // Another path's generation never matches.
        assert!(!is_current_load(&pending, Path::new("other.md"), 7));
        // Once the request was consumed nothing matches.
        pending.remove(&normalize_path_key(&path));
        assert!(!is_current_load(&pending, &path, 7));
    }

    #[test]
    fn only_files_above_the_async_threshold_use_the_background_loader() {
        let temp = TempDir::new("async-threshold");
        let small = temp.path().join("small.md");
        let large = temp.path().join("large.md");
        std::fs::write(&small, "# small\n").unwrap();
        std::fs::write(&large, vec![b'a'; ASYNC_LOAD_BYTES as usize + 1]).unwrap();

        assert!(!is_large_file(&small));
        assert!(is_large_file(&large));
        // A missing path is not large: the sync path turns it into an error tab.
        assert!(!is_large_file(&temp.path().join("missing.md")));
    }

    #[test]
    fn sidebar_wheel_scrolls_in_wheel_direction() {
        let row = 22.0;
        assert_eq!(sidebar_scroll_delta(0.0, row), 0.0);
        // `dy` is positive for wheel-down (document scroll convention).
        assert_eq!(sidebar_scroll_delta(1.0, row), row * 3.0);
        assert_eq!(sidebar_scroll_delta(-1.0, row), -row * 3.0);
        assert!(sidebar_scroll_delta(0.25, row) > 0.0);
        assert!(sidebar_scroll_delta(-0.25, row) < 0.0);
    }

    fn search_ui_with(doc: &qmdv_core::doc::Document, query: &str) -> SearchUi {
        let mut ui = SearchUi::default();
        assert!(ui.begin());
        ui.refresh(Some(doc));
        for ch in query.chars() {
            ui.push(ch);
        }
        ui
    }

    #[test]
    fn search_index_is_released_and_rebuilt_after_a_tab_switch() {
        use qmdv_core::doc::Document;
        let first = Document::parse("alpha alpha\n");
        let second = Document::parse("beta alpha\n");
        let mut ui = search_ui_with(&first, "alpha");
        assert_eq!(ui.state.matches().len(), 2);
        assert_eq!(ui.state.current_index(), Some(0));

        // Closing the bar keeps the query but releases the (large) index.
        ui.close();
        assert!(ui.index.is_none());
        assert_eq!(ui.query(), "alpha");
        assert!(ui.state.matches().is_empty());

        // F3 after the switch rebuilds against the new document.
        assert!(ui.ensure_index(Some(&second)));
        assert_eq!(ui.query(), "alpha");
        assert_eq!(ui.state.matches().len(), 1);
        assert!(ui.index.is_some());
    }

    #[test]
    fn reopening_the_search_bar_does_not_reset_the_current_match() {
        use qmdv_core::doc::Document;
        let doc = Document::parse("a b a b a\n");
        let mut ui = search_ui_with(&doc, "a");
        ui.state.next_match();
        let current = ui.state.current_index();
        assert!(current.is_some());

        // Ctrl+F while already open: focus only, cursor is preserved.
        assert!(!ui.begin());
        assert_eq!(ui.state.current_index(), current);
    }

    #[test]
    fn ime_preedit_does_not_change_the_query_until_it_is_committed() {
        use qmdv_core::doc::Document;
        let doc = Document::parse("plain\n");
        let mut ui = search_ui_with(&doc, "");
        assert!(ui.set_preedit("にほん".to_owned()));
        assert_eq!(ui.query(), "");
        assert_eq!(ui.preedit, "にほん");
        // The commit path appends characters through `push` and clears preedit.
        for ch in "日本".chars() {
            ui.push(ch);
        }
        assert!(ui.set_preedit(String::new()));
        assert_eq!(ui.query(), "日本");
        ui.close();
        assert!(ui.preedit.is_empty());
    }

    #[test]
    fn current_match_maps_to_its_projected_line() {
        use qmdv_core::doc::Document;
        let doc = Document::parse("one target two target\n");
        let mut ui = search_ui_with(&doc, "target");
        ui.state.next_match();
        let current = ui.current_highlight().expect("current match");
        assert_eq!(current.block, 0);
        assert_eq!(&current.line[current.range.clone()], "target");
        assert_eq!(current.range.start, "one target two ".len());
    }

    #[test]
    fn zoom_anchor_keeps_the_center_fraction() {
        // 100px into a 1000px document, 200px viewport: center at 20%.
        assert!((zoom_anchor(100.0, 200.0, 1000.0, 200.0, 2000.0) - 300.0).abs() < 0.01);
        // The viewport may grow because the search bar scales with the zoom.
        assert!((zoom_anchor(100.0, 200.0, 1000.0, 250.0, 2000.0) - 275.0).abs() < 0.01);
        assert_eq!(zoom_anchor(0.0, 200.0, 0.0, 200.0, 0.0), 0.0);
    }

    // --- P2-2: chunked Markdown rendering ------------------------------

    fn synthetic_markdown(target: usize) -> String {
        let mut source = String::with_capacity(target + 512);
        let mut index = 0usize;
        while source.len() < target {
            source.push_str(&format!(
                "# Section {index}\n\nparagraph alpha {index} {} more words here.\n\n\
                 - item one\n- item two\n\n\
                 | column a | column b |\n| --- | --- |\n| {index} | value |\n\n\
                 ```rust\nfn f{index}() {{}}\n```\n\n",
                "lorem ipsum dolor sit amet consectetur ".repeat(4)
            ));
            index += 1;
        }
        source
    }

    fn test_fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    #[test]
    fn chunk_view_parses_only_the_visible_sections() {
        let source = synthetic_markdown(600 * 1024);
        let chunked = ChunkedMarkdown::build(Arc::from(source));
        assert!(chunked.sections().len() > 8);
        let theme = Theme::light();
        let mut view = ChunkView::default();
        let total = view.total(&chunked, 1, 800.0, &theme);
        assert!(total > 800.0);

        assert!(view.ensure_composite(&chunked, 0.0, 800.0, 800.0, &theme));
        let composite = view.composite.as_ref().expect("composite");
        assert_eq!(composite.first, 0);
        assert!(
            composite.end < chunked.sections().len(),
            "only the first screens should be parsed"
        );
        assert!(!composite.doc.blocks.is_empty());
        assert!(composite
            .doc
            .blocks
            .iter()
            .all(|block| block.id < composite.doc.block_count));
        assert!(view.parsed.len() < chunked.sections().len());

        // A small scroll keeps the same composite (no unnecessary reparse).
        assert!(!view.ensure_composite(&chunked, 10.0, 800.0, 800.0, &theme));

        // A jump near the end builds a later slice and shifts the origin.
        let total = view.total(&chunked, 1, 800.0, &theme);
        assert!(view.ensure_composite(&chunked, (total - 800.0).max(0.0), 800.0, 800.0, &theme));
        let composite = view.composite.as_ref().expect("composite");
        assert!(composite.first > 0);
        assert!(composite.start_y > 0.0);
    }

    #[test]
    fn cumulative_section_tops_are_cached_until_heights_change() {
        let source = synthetic_markdown(600 * 1024);
        let chunked = ChunkedMarkdown::build(Arc::from(source));
        let theme = Theme::light();
        let mut view = ChunkView::default();
        view.total(&chunked, 1, 800.0, &theme);

        let first = view.cumulative_tops_cached();
        let second = view.cumulative_tops_cached();
        assert!(
            Arc::ptr_eq(&first, &second),
            "unchanged heights reuse the cache"
        );

        // Parsing a section updates its measured height and invalidates the
        // cached offsets.
        view.parse_section(&chunked, 0, 800.0, &theme, (0, 1));
        let third = view.cumulative_tops_cached();
        assert!(!Arc::ptr_eq(&first, &third));
        assert_eq!(third.len(), view.heights.len());
    }

    #[test]
    fn cumulative_section_tops_match_the_per_section_sum() {
        let source = synthetic_markdown(600 * 1024);
        let chunked = ChunkedMarkdown::build(Arc::from(source));
        let theme = Theme::light();
        let mut view = ChunkView::default();
        view.total(&chunked, 1, 800.0, &theme);
        assert!(view.heights.len() > 2);

        let tops = view.cumulative_tops();
        assert_eq!(tops.len(), view.heights.len());
        let mut expected = 0.0;
        for (index, top) in tops.iter().enumerate() {
            assert!((top - expected).abs() < 0.01, "section {index} top");
            assert!(
                (view.section_top(index) - expected).abs() < 0.01,
                "section_top({index}) must agree with the one-pass offsets"
            );
            expected += view.heights[index];
        }
        assert!((view.section_top(view.heights.len()) - expected).abs() < 0.01);

        // The precomputed array must produce the same heading position as the
        // convenience wrapper (which re-derives it).
        let index = chunked.headings().len() / 2;
        let with_offsets = view.heading_top_in(&chunked, index, 800.0, &theme, &tops);
        let with_wrapper = view.heading_top(&chunked, index, 800.0, &theme);
        match (with_offsets, with_wrapper) {
            (Some(a), Some(b)) => assert!((a - b).abs() < 0.01),
            (None, None) => {}
            other => panic!("heading top mismatch: {other:?}"),
        }
    }

    #[test]
    fn chunked_first_screen_lays_out_visible_blocks() {
        let Some(mut fonts) = test_fonts() else {
            return;
        };
        let source = synthetic_markdown(600 * 1024);
        let chunked = ChunkedMarkdown::build(Arc::from(source));
        let theme = Theme::light();
        let mut view = ChunkView::default();
        view.total(&chunked, 1, 800.0, &theme);
        assert!(view.ensure_composite(&chunked, 0.0, 800.0, 800.0, &theme));
        let composite = view.composite.as_ref().expect("composite");
        let lines =
            qmdv_render::layout_lines(&mut fonts, &composite.doc, 0.0..800.0, 800.0, &theme);
        assert!(!lines.is_empty(), "the first screen must draw text");
        let text: String = lines
            .iter()
            .flat_map(|line| line.fragments.iter())
            .map(|fragment| fragment.text.as_str())
            .collect();
        assert!(
            text.contains("Section 0"),
            "missing first heading: {text:?}"
        );
        assert!(text.contains("paragraph alpha 0"));
    }

    #[test]
    fn chunked_scrolling_across_sections_renders_later_headings() {
        let Some(mut fonts) = test_fonts() else {
            return;
        };
        let source = synthetic_markdown(600 * 1024);
        let chunked = ChunkedMarkdown::build(Arc::from(source));
        let theme = Theme::light();
        let mut view = ChunkView::default();
        view.total(&chunked, 1, 800.0, &theme);

        // Pick a heading well past the first screen.
        let target = chunked
            .headings()
            .iter()
            .position(|heading| heading.section >= 10)
            .expect("tenth section heading");
        let heading = chunked.headings()[target].clone();
        let top = view
            .prepare_heading(&chunked, target, 800.0, &theme)
            .expect("heading top");
        assert!(top > 800.0);

        // The app scrolls with a small top margin; the composite may then start
        // at the heading's own section.
        let scroll = (top - 24.0).max(0.0);
        assert!(view.ensure_composite(&chunked, scroll, 800.0, 800.0, &theme));
        let composite = view.composite.as_ref().expect("composite");
        assert!(composite.first > 0);
        assert!(composite.first <= heading.section && heading.section < composite.end);
        let local = scroll - composite.start_y;
        let lines = qmdv_render::layout_lines(
            &mut fonts,
            &composite.doc,
            local..(local + 800.0),
            800.0,
            &theme,
        );
        let text: String = lines
            .iter()
            .flat_map(|line| line.fragments.iter())
            .map(|fragment| fragment.text.as_str())
            .collect();
        assert!(
            text.contains(&heading.text),
            "heading {:?} was not laid out after scrolling: {text:?}",
            heading.text
        );
    }

    #[test]
    fn chunked_search_index_shares_the_source_allocation() {
        let chunked = ChunkedMarkdown::build(Arc::from("alpha alpha\n"));
        let index = TextIndex::from_shared(chunked.shared_source());
        assert_eq!(index.text.as_ptr(), chunked.source().as_ptr());
        assert_eq!(index.text.len(), chunked.len());
    }

    #[cfg(windows)]
    #[test]
    fn normalize_path_key_unifies_verbatim_prefixes_and_case() {
        let canonical = normalize_path_key(Path::new(r"\\?\C:\a\B.md"));
        let event = normalize_path_key(Path::new(r"c:\A\b.md"));
        assert_eq!(canonical, event);

        assert_eq!(
            normalize_path_key(Path::new(r"\\?\UNC\server\Share\File.md")),
            normalize_path_key(Path::new(r"\\server\share\file.md"))
        );
        assert_eq!(
            normalize_path_key(Path::new("C:/a/B.md")),
            normalize_path_key(Path::new(r"c:\A\b.md"))
        );
    }

    #[test]
    fn shortcut_index_uses_canonical_specs_and_skips_unbound_commands() {
        let mut settings = Settings::default();
        // Default zoom-in is Ctrl++ but the app accepts the "=" spelling too.
        let spec = KeySpec::parse("Ctrl+=").expect("spec");
        assert_eq!(
            build_shortcut_index(&settings).get(&spec.canonical()),
            Some(&"zoom_in".to_owned())
        );
        settings.shortcuts.insert("copy".to_owned(), String::new());
        settings
            .shortcuts
            .insert("new_tab".to_owned(), "NotARealKey".to_owned());
        let index = build_shortcut_index(&settings);
        assert!(!index.values().any(|id| id == "copy"));
        assert!(!index.values().any(|id| id == "new_tab"));
        assert_eq!(index.len(), Settings::default().shortcuts.len() - 2);
    }

    #[test]
    fn appearance_changes_are_limited_to_visual_settings() {
        let base = Settings::default();
        let mut scroll = base.clone();
        scroll.scroll_lines = 8.0;
        assert!(!settings_appearance_differs(&base, &scroll));

        let mut size = base.clone();
        size.font_size = 20.0;
        assert!(settings_appearance_differs(&base, &size));

        let mut weight = base.clone();
        weight.font_weight = 600;
        assert!(settings_appearance_differs(&base, &weight));

        let mut theme = base.clone();
        theme.theme = ThemeMode::Dark;
        assert!(settings_appearance_differs(&base, &theme));

        let mut keys = base.clone();
        keys.shortcuts
            .insert("search".to_owned(), "Ctrl+G".to_owned());
        assert!(!settings_appearance_differs(&base, &keys));
    }

    #[test]
    fn custom_colors_override_known_theme_keys_only() {
        let mut custom = qmdv_core::settings::CustomTheme::default();
        custom
            .colors
            .insert("background".to_owned(), "#101820".to_owned());
        custom
            .colors
            .insert("toolbar_icon".to_owned(), "#abcdef".to_owned());
        custom
            .colors
            .insert("not_a_theme_key".to_owned(), "#ff0000".to_owned());
        custom.colors.insert("text".to_owned(), "nope".to_owned());
        let mut theme = Theme::dark();
        let original_text = theme.text;
        apply_custom_colors(&mut theme, &custom);
        assert_eq!(theme.background, qmdv_render::Color::rgb(0x10, 0x18, 0x20));
        assert_eq!(
            theme.toolbar_text,
            qmdv_render::Color::rgb(0xab, 0xcd, 0xef)
        );
        assert_eq!(theme.text, original_text);
    }

    #[test]
    fn build_theme_applies_font_size_weight_zoom_and_dpi() {
        let settings = Settings {
            theme: ThemeMode::Light,
            font_size: 20.0,
            font_weight: 600,
            ..Settings::default()
        };
        // Physical font size = font_size × zoom × window scale.
        let theme = build_theme(&settings, true, 1.5, 2.0);
        assert!(!theme.dark);
        assert_eq!(theme.font_weight, 600);
        assert!((theme.base_font_size - 60.0).abs() < 0.01);
        // Margins only follow the DPI; zoom must not move them.
        assert!((theme.margin - BODY_MARGIN * 2.0).abs() < 0.01);
        assert!((theme.block_gap - BODY_BLOCK_GAP * 2.0).abs() < 0.01);
        let zoomed = build_theme(&settings, true, 3.0, 2.0);
        assert!((zoomed.margin - theme.margin).abs() < 0.01);

        let custom = Settings {
            theme: ThemeMode::Custom,
            ..Settings::default()
        };
        assert!(
            build_theme(&custom, false, 1.0, 1.0).dark,
            "custom base is dark"
        );
    }

    #[test]
    fn scale_override_accepts_only_supported_values() {
        assert_eq!(scale_with_override(1.25, None), 1.25);
        assert_eq!(scale_with_override(1.25, Some(2.0)), 2.0);
        // Out-of-range / invalid overrides fall back to the real DPI.
        assert_eq!(scale_with_override(1.25, Some(0.5)), 1.25);
        assert_eq!(scale_with_override(1.25, Some(8.0)), 1.25);
        assert_eq!(scale_with_override(1.25, Some(f32::NAN)), 1.25);
        assert_eq!(scale_with_override(f32::NAN, None), 1.0);
    }

    #[test]
    fn ui_size_is_physical_pixels() {
        assert_eq!(ui_size(1500, 900), (1500.0, 900.0));
        assert_eq!(ui_size(1, 1), (1.0, 1.0));
    }

    #[test]
    fn wheel_deltas_are_converted_to_physical_pixels() {
        // A wheel notch is `scroll_lines` physical lines.
        let line = 24.0;
        let notch = wheel_scroll_delta(MouseScrollDelta::LineDelta(0.0, 1.0), line, 3.0);
        assert_eq!(notch, -72.0);
        // Pixel deltas are already physical: no scale division.
        let pixels = wheel_scroll_delta(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 120.0)),
            line,
            3.0,
        );
        assert_eq!(pixels, -120.0);
        // The settings panel uses the same helper with one line per notch.
        let panel = wheel_scroll_delta(MouseScrollDelta::LineDelta(0.0, 1.0), line, 1.0);
        assert_eq!(panel, -24.0);
    }

    #[test]
    fn horizontal_only_wheel_events_have_no_vertical_amount() {
        assert_eq!(
            wheel_vertical_amount(MouseScrollDelta::LineDelta(2.0, 0.0)),
            0.0
        );
        assert_eq!(
            wheel_vertical_amount(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                40.0, 0.0
            ))),
            0.0
        );
        assert!(wheel_vertical_amount(MouseScrollDelta::LineDelta(0.0, 1.0)).abs() > 0.5);
        // Guard: no redraw / mark_scrolled is triggered below this threshold.
        assert!(
            wheel_vertical_amount(MouseScrollDelta::LineDelta(9.0, 0.0)).abs()
                < WHEEL_DELTA_EPSILON
        );
    }

    #[test]
    fn outline_cache_reuses_heading_handles_until_the_document_changes() {
        let rows: Arc<[OutlineRow]> = vec![
            OutlineRow {
                text: Arc::from("A"),
                depth: 0,
                active: false,
            },
            OutlineRow {
                text: Arc::from("B"),
                depth: 1,
                active: false,
            },
        ]
        .into();
        let cache = OutlineCache {
            tab: 7,
            content_hash: 99,
            chunked: false,
            rows,
        };
        assert!(cache.matches(7, 99, false));
        assert!(!cache.matches(8, 99, false));
        assert!(!cache.matches(7, 100, false));
        assert!(!cache.matches(7, 99, true));
        // Cloning cached rows only bumps the Arc handles (no string copy).
        let cloned = cache.rows.to_vec();
        assert!(Arc::ptr_eq(&cache.rows[0].text, &cloned[0].text));
        assert_eq!(cloned[0].text.as_ref(), "A");
    }

    #[test]
    fn tab_items_cache_reuses_title_handles_until_metadata_changes() {
        let mut tabs = TabSet::new();
        let id = tabs.open_text(None, "# title\n");
        let mut cache = TabItemsCache::default();

        cache.refresh(&tabs);
        let first = Arc::clone(&cache.rows[0].1);
        cache.refresh(&tabs);
        assert!(
            Arc::ptr_eq(&first, &cache.rows[0].1),
            "an unchanged tab must keep its cached title"
        );

        tabs.set_title(id, "renamed");
        cache.refresh(&tabs);
        assert!(!Arc::ptr_eq(&first, &cache.rows[0].1));
        assert_eq!(cache.rows[0].1.as_ref(), "renamed");
    }

    #[test]
    fn tab_toggle_is_unified_for_open_and_closed_sidebars() {
        let closed_inset = tab_toggle_inset(true, false, 2.0);
        let open_inset = tab_toggle_inset(true, true, 2.0);
        assert!(closed_inset > 0.0);
        assert_eq!(closed_inset, open_inset);
        assert_eq!(tab_toggle_inset(false, false, 2.0), 0.0);
        assert_eq!(tab_toggle_inset(false, true, 2.0), 0.0);

        let closed_rect = tab_toggle_rect_for(closed_inset, 50.0, 34.0).expect("closed toggle");
        let open_rect = tab_toggle_rect_for(open_inset, 50.0, 34.0).expect("open toggle");
        assert_eq!(closed_rect, open_rect);
        assert_eq!(closed_rect.x, 0.0);
        assert_eq!(closed_rect.y, 50.0);

        // Open shows the close icon, closed shows the open icon.
        assert_eq!(tab_toggle_icon(true), Icon::PanelLeftClose);
        assert_eq!(tab_toggle_icon(false), Icon::PanelLeftOpen);

        // Clicking the square toggles; outside it does nothing.
        let center_x = closed_rect.x + closed_rect.width * 0.5;
        let center_y = closed_rect.y + closed_rect.height * 0.5;
        assert!(tab_toggle_click_hits(Some(closed_rect), center_x, center_y));
        assert!(!tab_toggle_click_hits(
            Some(closed_rect),
            closed_rect.x + closed_rect.width + 1.0,
            center_y
        ));
        assert!(!tab_toggle_click_hits(None, center_x, center_y));
        assert!(toggled_sidebar_state(false));
        assert!(!toggled_sidebar_state(true));
    }

    #[test]
    fn recent_start_does_not_need_a_welcome_tab() {
        assert!(welcome_tab_needed(true, false));
        assert!(!welcome_tab_needed(true, true));
        assert!(!welcome_tab_needed(false, false));
        assert!(!welcome_tab_needed(false, true));
    }

    #[test]
    fn close_all_returns_to_the_configured_start_view() {
        assert_eq!(
            close_all_target(StartupMode::Recent),
            CloseAllTarget::Recent
        );
        assert_eq!(
            close_all_target(StartupMode::Empty),
            CloseAllTarget::Welcome
        );
    }

    #[test]
    fn recent_view_keys_scroll_the_recent_list() {
        assert_eq!(
            recent_key_action(PhysicalKey::Code(KeyCode::ArrowDown), 20.0, 400.0),
            Some(RecentScrollAction::By(20.0))
        );
        assert_eq!(
            recent_key_action(PhysicalKey::Code(KeyCode::ArrowUp), 20.0, 400.0),
            Some(RecentScrollAction::By(-20.0))
        );
        assert_eq!(
            recent_key_action(PhysicalKey::Code(KeyCode::PageDown), 20.0, 400.0),
            Some(RecentScrollAction::By(400.0))
        );
        assert_eq!(
            recent_key_action(PhysicalKey::Code(KeyCode::Home), 20.0, 400.0),
            Some(RecentScrollAction::Home)
        );
        assert_eq!(
            recent_key_action(PhysicalKey::Code(KeyCode::End), 20.0, 400.0),
            Some(RecentScrollAction::End)
        );
        // A letter key is not a recent-list scroll action.
        assert_eq!(
            recent_key_action(PhysicalKey::Code(KeyCode::KeyJ), 20.0, 400.0),
            None
        );
    }

    #[test]
    fn recent_view_blocks_document_commands_only() {
        for command in [
            "search",
            "copy",
            "select_all",
            "next_tab",
            "prev_tab",
            "toggle_sidebar",
            "toggle_outline",
        ] {
            assert!(shortcut_blocked_by_recent(command), "{command}");
        }
        for command in ["open_file", "open_folder", "new_window", "settings"] {
            assert!(!shortcut_blocked_by_recent(command), "{command}");
        }
    }

    #[test]
    fn chapter_badge_waits_until_the_heading_is_above_the_viewport() {
        // Heading occupies 0..30; while any part is visible no pill.
        assert!(!chapter_above_viewport(Some(0.0), 30.0, 0.0));
        assert!(!chapter_above_viewport(Some(0.0), 30.0, 29.0));
        assert!(chapter_above_viewport(Some(0.0), 30.0, 30.0));
        assert!(chapter_above_viewport(Some(100.0), 20.0, 500.0));
        // Unknown / non-finite headings never show a pill.
        assert!(!chapter_above_viewport(None, 30.0, 500.0));
        assert!(!chapter_above_viewport(Some(f32::NAN), 30.0, 500.0));
    }

    #[test]
    fn scroll_motion_duration_is_scale_independent() {
        // The same logical distance takes the same time at 100% and 200% DPI.
        let at_1x = scroll_motion_duration_for(1000.0, 1.0);
        let at_2x = scroll_motion_duration_for(2000.0, 2.0);
        assert_eq!(at_1x, at_2x);
        // A tiny logical distance stays at the minimum, a huge one at the cap.
        assert_eq!(
            scroll_motion_duration_for(1.0, 2.0),
            SCROLL_MOTION_MIN_DURATION
        );
        assert_eq!(
            scroll_motion_duration_for(1_000_000.0, 1.0),
            SCROLL_MOTION_MAX_DURATION
        );
    }

    #[test]
    fn stale_background_results_are_rejected_by_generation() {
        assert!(generation_is_current(7, 7));
        assert!(!generation_is_current(7, 6));
    }

    #[test]
    fn dpi_change_preserves_physical_scroll_and_drawer_size() {
        assert!((dpi_ratio(2.0, 1.0) - 2.0).abs() < 1e-6);
        assert!((dpi_ratio(1.5, 1.25) - 1.2).abs() < 1e-6);
        assert_eq!(dpi_ratio(2.0, 0.0), 1.0);
        assert_eq!(dpi_ratio(f32::NAN, 1.0), 1.0);
        // A scroll position measured in physical pixels follows the ratio.
        let scroll = 400.0;
        let rescaled = scroll * dpi_ratio(1.5, 1.0);
        assert!((rescaled - 600.0).abs() < 0.01);
        // Drawer limits are physical and clamp the rescaled width.
        let (min, max) = sidebar_limits_for(1200.0, 1.5);
        assert!((min - SIDEBAR_MIN_WIDTH * 1.5).abs() < 0.01);
        assert!((max - 720.0).abs() < 0.01);
        assert_eq!(220.0_f32.clamp(min, max), min);
        assert_eq!(
            (SIDEBAR_DEFAULT_WIDTH * 1.5).clamp(min, max),
            SIDEBAR_DEFAULT_WIDTH * 1.5
        );
    }

    #[test]
    fn key_names_cover_named_and_physical_fallbacks() {
        assert_eq!(named_key_name(NamedKey::F3), Some("f3"));
        assert_eq!(named_key_name(NamedKey::PageDown), Some("pagedown"));
        assert_eq!(named_key_name(NamedKey::ArrowLeft), Some("left"));
        assert_eq!(named_key_name(NamedKey::Control), None);
        assert_eq!(
            physical_key_name(PhysicalKey::Code(KeyCode::KeyO)),
            Some("o".to_owned())
        );
        assert_eq!(
            physical_key_name(PhysicalKey::Code(KeyCode::Comma)),
            Some(",".to_owned())
        );
    }

    #[test]
    fn eased_scroll_hits_endpoints_and_is_monotonic() {
        let duration = scroll_motion_duration(100.0);
        assert!((eased_scroll(10.0, 30.0, Duration::ZERO, duration) - 10.0).abs() < 1e-4);
        assert!((eased_scroll(10.0, 30.0, duration, duration) - 30.0).abs() < 1e-4);
        // Elapsed time past the duration stays clipped to the target.
        assert!((eased_scroll(10.0, 30.0, duration * 2, duration) - 30.0).abs() < 1e-4);

        let mut last = f32::NEG_INFINITY;
        for step in 0..=20u32 {
            let elapsed = duration * step / 20;
            let value = eased_scroll(-5.0, 55.0, elapsed, duration);
            assert!((-5.0..=55.0).contains(&value), "step {step}: {value}");
            assert!(value >= last - 1e-4, "not monotonic at step {step}");
            last = value;
        }

        // Ease-out cubic: most of the distance is covered early.
        let mid = eased_scroll(0.0, 100.0, duration / 2, duration);
        assert!(mid > 50.0, "midpoint {mid} should be past half");

        // Degenerate inputs snap to the target.
        assert_eq!(
            eased_scroll(0.0, 100.0, Duration::ZERO, Duration::ZERO),
            100.0
        );
        assert_eq!(eased_scroll(f32::NAN, 5.0, Duration::ZERO, duration), 5.0);
        assert!(eased_scroll(5.0, f32::NAN, Duration::ZERO, duration).is_nan());
    }

    #[test]
    fn scroll_motion_duration_scales_with_distance_and_clamps() {
        assert_eq!(scroll_motion_duration(0.0), SCROLL_MOTION_MIN_DURATION);
        assert_eq!(scroll_motion_duration(50.0), SCROLL_MOTION_MIN_DURATION);
        let mid = scroll_motion_duration(1000.0);
        assert!(mid > SCROLL_MOTION_MIN_DURATION && mid < SCROLL_MOTION_MAX_DURATION);
        assert_eq!(
            scroll_motion_duration(100_000.0),
            SCROLL_MOTION_MAX_DURATION
        );
        assert_eq!(scroll_motion_duration(f32::NAN), SCROLL_MOTION_MIN_DURATION);
    }

    #[test]
    fn autoscroll_velocity_has_a_dead_zone_and_clamps() {
        // Inside ±8 px nothing moves, including the exact edges.
        assert_eq!(autoscroll_velocity(0.0, 1.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(8.0, 1.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(-8.0, 1.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(4.0, 1.0, 1.0), 0.0);
        // Outside the dead zone the speed is proportional (6 px/s per px at 1x).
        assert!((autoscroll_velocity(20.0, 1.0, 1.0) - 120.0).abs() < 1e-4);
        assert!((autoscroll_velocity(-20.0, 1.0, 1.0) + 120.0).abs() < 1e-4);
        assert!(autoscroll_velocity(80.0, 1.0, 1.0) > autoscroll_velocity(20.0, 1.0, 1.0));
        // The magnitude is capped at 1500 px/s in both directions.
        assert_eq!(autoscroll_velocity(300.0, 1.0, 1.0), AUTOSCROLL_MAX_SPEED);
        assert_eq!(autoscroll_velocity(-300.0, 1.0, 1.0), -AUTOSCROLL_MAX_SPEED);
        assert_eq!(autoscroll_velocity(1.0e9, 1.0, 1.0), AUTOSCROLL_MAX_SPEED);
        // Non-finite offsets are treated as no motion.
        assert_eq!(autoscroll_velocity(f32::NAN, 1.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(f32::INFINITY, 1.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(f32::NEG_INFINITY, 1.0, 1.0), 0.0);
    }

    #[test]
    fn autoscroll_speed_multiplies_gain_and_cap() {
        // The default setting (2×) makes the same pointer offset twice as fast.
        assert!((autoscroll_velocity(20.0, 1.0, 2.0) - 240.0).abs() < 1e-4);
        assert_eq!(
            autoscroll_velocity(1.0e9, 1.0, 2.0),
            AUTOSCROLL_MAX_SPEED * 2.0
        );
        // Invalid speed falls back to 1× and extreme values clamp to the range.
        assert_eq!(
            autoscroll_velocity(1.0e9, 1.0, f32::NAN),
            AUTOSCROLL_MAX_SPEED
        );
        assert_eq!(
            autoscroll_velocity(1.0e9, 1.0, 100.0),
            AUTOSCROLL_MAX_SPEED * AUTOSCROLL_SPEED_MAX
        );
    }

    #[test]
    fn autoscroll_metrics_follow_the_dpi_scale() {
        // The dead zone and the speed cap are physical pixels: at 2× they both
        // double while the gain stays in physical px/s per px.
        assert_eq!(autoscroll_velocity(8.0, 2.0, 1.0), 0.0);
        assert_eq!(autoscroll_velocity(16.0, 2.0, 1.0), 0.0);
        assert!(autoscroll_velocity(17.0, 2.0, 1.0) > 0.0);
        assert_eq!(
            autoscroll_velocity(1000.0, 2.0, 1.0),
            AUTOSCROLL_MAX_SPEED * 2.0
        );
        assert_eq!(
            autoscroll_velocity(1.0e9, 2.0, 1.0),
            AUTOSCROLL_MAX_SPEED * 2.0
        );
        // Invalid scales fall back to 1×; zero is treated as the 0.1 floor.
        assert_eq!(
            autoscroll_velocity(300.0, f32::NAN, 1.0),
            AUTOSCROLL_MAX_SPEED
        );
        assert_eq!(
            autoscroll_velocity(300.0, 0.0, 1.0),
            AUTOSCROLL_MAX_SPEED * 0.1
        );
    }

    #[test]
    fn autoscroll_step_reports_movement_only_inside_the_document() {
        // Normal movement: the offset changes and a redraw is warranted.
        let (next, moved) = autoscroll_step(100.0, 500.0, 600.0, 0.016);
        assert!(moved);
        assert!((next - 109.6).abs() < 0.01);

        // Pinned to the bottom: non-zero velocity, no movement, no redraw.
        let (next, moved) = autoscroll_step(500.0, 500.0, 600.0, 0.016);
        assert_eq!(next, 500.0);
        assert!(!moved);

        // Pinned to the top while scrolling up.
        let (next, moved) = autoscroll_step(0.0, 500.0, -600.0, 0.016);
        assert_eq!(next, 0.0);
        assert!(!moved);

        // A tiny sub-pixel movement is treated as no movement.
        let (_, moved) = autoscroll_step(100.0, 500.0, 0.001, 0.001);
        assert!(!moved);

        // Degenerate input never moves.
        assert!(!autoscroll_step(f32::NAN, 500.0, 600.0, 0.016).1);
        assert!(!autoscroll_step(100.0, f32::NAN, 600.0, 0.016).1);
        assert!(!autoscroll_step(100.0, 500.0, f32::NAN, 0.016).1);
    }

    #[test]
    fn middle_release_stops_only_for_a_long_press_or_movement() {
        // Short click without movement: keep the toggle session.
        assert!(!autoscroll_release_stops(Duration::from_millis(0), false));
        assert!(!autoscroll_release_stops(Duration::from_millis(249), false));
        // Long press (>= 250ms) stops.
        assert!(autoscroll_release_stops(Duration::from_millis(250), false));
        // Any movement stops regardless of duration.
        assert!(autoscroll_release_stops(Duration::from_millis(10), true));
    }

    #[test]
    fn cursor_priority_prefers_the_splitter() {
        assert_eq!(
            cursor_for_hover(true, true),
            CursorIcon::EwResize,
            "splitter resize wins over a clickable target"
        );
        assert_eq!(cursor_for_hover(false, true), CursorIcon::Pointer);
        assert_eq!(cursor_for_hover(false, false), CursorIcon::Default);
    }

    #[test]
    fn ctrl_digits_select_tabs_but_shifted_digits_do_not() {
        let ctrl = ModifiersState::CONTROL;
        for (code, index) in [
            (KeyCode::Digit1, 0),
            (KeyCode::Digit5, 4),
            (KeyCode::Digit9, 8),
        ] {
            assert_eq!(tab_select_index(PhysicalKey::Code(code), ctrl), Some(index));
        }
        // Cmd (Super) is the macOS command modifier.
        assert_eq!(
            tab_select_index(PhysicalKey::Code(KeyCode::Digit2), ModifiersState::SUPER),
            Some(1)
        );
        // Plain digits, Shift+digit (e.g. `!`), and Alt+digit never select.
        assert_eq!(
            tab_select_index(PhysicalKey::Code(KeyCode::Digit1), ModifiersState::empty()),
            None
        );
        assert_eq!(
            tab_select_index(
                PhysicalKey::Code(KeyCode::Digit1),
                ModifiersState::CONTROL | ModifiersState::SHIFT
            ),
            None
        );
        assert_eq!(
            tab_select_index(
                PhysicalKey::Code(KeyCode::Digit1),
                ModifiersState::CONTROL | ModifiersState::ALT
            ),
            None
        );
        // Non-digit keys are not tab selections.
        assert_eq!(
            tab_select_index(PhysicalKey::Code(KeyCode::KeyA), ctrl),
            None
        );
    }

    #[test]
    fn search_bar_keeps_digits_and_symbols_as_text() {
        // `1`..`9` are plain text in the search bar: never a tab switch.
        for code in [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
            KeyCode::Digit8,
            KeyCode::Digit9,
        ] {
            assert_eq!(
                search_key_action(Some(code), false, false, false, true),
                SearchKeyAction::InsertText
            );
        }
        // Shifted symbols (`!@#$%^&*(`) are text too.
        for code in [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
            KeyCode::Digit8,
            KeyCode::Digit9,
        ] {
            assert_eq!(
                search_key_action(Some(code), true, false, false, true),
                SearchKeyAction::InsertText
            );
        }

        // Editing/navigation keys stay dedicated.
        assert_eq!(
            search_key_action(Some(KeyCode::Escape), false, false, false, false),
            SearchKeyAction::Close
        );
        assert_eq!(
            search_key_action(Some(KeyCode::Enter), false, false, false, false),
            SearchKeyAction::Step { forward: true }
        );
        assert_eq!(
            search_key_action(Some(KeyCode::Enter), true, false, false, false),
            SearchKeyAction::Step { forward: false }
        );
        assert_eq!(
            search_key_action(Some(KeyCode::Backspace), false, false, false, false),
            SearchKeyAction::Backspace
        );

        // Command shortcuts (Ctrl+F, Ctrl+C, ...) pass through to the table.
        assert_eq!(
            search_key_action(Some(KeyCode::KeyF), false, true, false, true),
            SearchKeyAction::Pass
        );
        // While composing, keys belong to the IME: no text, no shortcut.
        assert_eq!(
            search_key_action(Some(KeyCode::Digit1), false, false, true, true),
            SearchKeyAction::Pass
        );
        // Backspace does not delete query text mid-composition.
        assert_eq!(
            search_key_action(Some(KeyCode::Backspace), false, false, true, false),
            SearchKeyAction::Pass
        );
        // Keys without text are not inserted.
        assert_eq!(
            search_key_action(Some(KeyCode::ArrowDown), false, false, false, false),
            SearchKeyAction::Pass
        );

        // End to end: the routed characters really land in the query while the
        // digit keys stay unusable as tab selection.
        use qmdv_core::doc::Document;
        let doc = Document::parse("plain\n");
        let mut ui = search_ui_with(&doc, "");
        for ch in "123456789!@#$%^&*(".chars() {
            ui.push(ch);
        }
        assert_eq!(ui.query(), "123456789!@#$%^&*(");
        assert_eq!(
            tab_select_index(PhysicalKey::Code(KeyCode::Digit1), ModifiersState::empty()),
            None
        );
    }

    #[test]
    fn plain_shortcuts_are_suspended_while_typing_or_composing() {
        // Ctrl/Cmd shortcuts always work.
        assert!(shortcut_allowed(false, true, false, false));
        assert!(shortcut_allowed(false, true, true, false));
        // Plain single keys only fire outside the search bar.
        assert!(shortcut_allowed(false, false, false, false));
        assert!(!shortcut_allowed(false, false, true, false));
        // IME composition blocks everything, including Ctrl shortcuts.
        assert!(!shortcut_allowed(false, false, false, true));
        assert!(!shortcut_allowed(false, true, false, true));
        // Auto-repeat never fires a command, even with Ctrl.
        assert!(!shortcut_allowed(true, true, false, false));
        assert!(!shortcut_allowed(true, false, false, false));
    }

    #[test]
    fn shifted_symbols_normalize_to_their_physical_key() {
        assert_eq!(unshift_symbol('<'), Some(","));
        assert_eq!(unshift_symbol('>'), Some("."));
        assert_eq!(unshift_symbol('!'), Some("1"));
        assert_eq!(unshift_symbol(')'), Some("0"));
        assert_eq!(unshift_symbol('?'), Some("/"));
        assert_eq!(unshift_symbol(':'), Some(";"));
        assert_eq!(unshift_symbol('"'), Some("'"));
        // `+` / `_` stay literal: their Shift is implied by the symbol itself.
        assert_eq!(unshift_symbol('+'), None);
        assert_eq!(unshift_symbol('_'), None);
        assert_eq!(unshift_symbol('a'), None);

        // A `Ctrl+Shift+,` binding matches the normalized event key.
        let spec = KeySpec::parse("Ctrl+Shift+,").expect("spec");
        assert!(spec.matches(
            ",",
            qmdv_core::settings::KeyModifiers::new(true, true, false, false)
        ));
    }

    #[test]
    fn numpad_keys_fall_back_to_their_symbols() {
        assert_eq!(
            physical_key_name(PhysicalKey::Code(KeyCode::NumpadAdd)),
            Some("+".to_owned())
        );
        assert_eq!(
            physical_key_name(PhysicalKey::Code(KeyCode::NumpadSubtract)),
            Some("-".to_owned())
        );
        assert_eq!(
            physical_key_name(PhysicalKey::Code(KeyCode::Numpad0)),
            Some("0".to_owned())
        );
        assert_eq!(
            physical_key_name(PhysicalKey::Code(KeyCode::Numpad9)),
            Some("9".to_owned())
        );
        // The zoom-in default matches the keypad `+`.
        let zoom_in = KeySpec::parse("Ctrl++").expect("zoom");
        let key = physical_key_name(PhysicalKey::Code(KeyCode::NumpadAdd)).expect("numpad");
        assert!(zoom_in.matches(
            &key,
            qmdv_core::settings::KeyModifiers::new(true, true, false, false)
        ));
    }

    #[test]
    fn cmd_and_ctrl_shortcuts_share_the_defaults() {
        let index = build_shortcut_index(&Settings::default());
        // A macOS Cmd+O event (Super) finds the Ctrl+O default.
        let cmd_o = KeySpec::parse("Super+O").expect("cmd");
        let candidates = shortcut_canonical_candidates(&cmd_o);
        assert!(candidates.contains(&"super+o".to_owned()));
        assert!(candidates.contains(&"ctrl+o".to_owned()));
        let command = candidates.iter().find_map(|key| index.get(key)).cloned();
        assert_eq!(command.as_deref(), Some("open_file"));

        // The reverse direction works for a Super binding.
        let ctrl_o = KeySpec::parse("Ctrl+O").expect("ctrl");
        assert!(shortcut_canonical_candidates(&ctrl_o).contains(&"super+o".to_owned()));

        // Without Ctrl/Super there is nothing to alias.
        let plain = KeySpec::parse("F3").expect("f3");
        assert_eq!(shortcut_canonical_candidates(&plain), vec!["f3"]);
    }

    #[test]
    fn dpi_change_rescales_every_tab_scroll() {
        let mut tabs = TabSet::new();
        let first = tabs.open_text(None, "first\n");
        let second = tabs.open_text(None, "second\n");
        tabs.tab_mut(first).unwrap().scroll_y = 100.0;
        tabs.tab_mut(second).unwrap().scroll_y = 250.0;

        rescale_tab_scrolls(&mut tabs, 2.0);
        assert_eq!(tabs.tab(first).unwrap().scroll_y, 200.0);
        assert_eq!(tabs.tab(second).unwrap().scroll_y, 500.0);

        // Invalid ratios are ignored (no NaNs, no zeroing).
        rescale_tab_scrolls(&mut tabs, f32::NAN);
        rescale_tab_scrolls(&mut tabs, 0.0);
        assert_eq!(tabs.tab(first).unwrap().scroll_y, 200.0);
        assert_eq!(tabs.tab(second).unwrap().scroll_y, 500.0);
    }

    #[test]
    fn narrow_windows_keep_the_sidebar_inside_the_window() {
        // 200px window: the drawer leaves room for the body and never exceeds
        // the window width, so `content_rect` cannot get a negative width.
        let (min, max) = sidebar_limits_for(200.0, 1.0);
        assert!(min <= max);
        assert!(max <= 200.0 - BODY_MIN_WIDTH + 0.01);
        assert!(200.0_f32.clamp(min, max) <= 200.0);
        assert!(200.0 - 200.0_f32.clamp(min, max) - SPLITTER_WIDTH >= 0.0);

        // A 0px / non-finite window collapses to zero instead of going negative.
        assert_eq!(sidebar_limits_for(0.0, 1.0), (0.0, 0.0));
        assert_eq!(sidebar_limits_for(f32::NAN, 1.0), (0.0, 0.0));

        // Normal windows keep the 60% cap and the 150px minimum.
        let (min, max) = sidebar_limits_for(1000.0, 1.0);
        assert!((min - SIDEBAR_MIN_WIDTH).abs() < 0.01);
        assert!((max - 600.0).abs() < 0.01);

        // On 2× DPI the body minimum scales too.
        let (_, max) = sidebar_limits_for(800.0, 2.0);
        assert!(max <= 800.0 - BODY_MIN_WIDTH * 2.0 + 0.01);
    }

    #[test]
    fn every_mouse_button_ends_autoscroll() {
        assert!(autoscroll_stops_on_button(MouseButton::Left));
        assert!(autoscroll_stops_on_button(MouseButton::Right));
        assert!(autoscroll_stops_on_button(MouseButton::Middle));
        // Other buttons (back/forward, extra) do not.
        assert!(!autoscroll_stops_on_button(MouseButton::Back));
        assert!(!autoscroll_stops_on_button(MouseButton::Forward));
        assert!(!autoscroll_stops_on_button(MouseButton::Other(7)));
    }

    #[test]
    fn find_readme_ignores_a_directory_named_readme_md() {
        let temp = TempDir::new("readme-dir");
        let directory = temp.path().join("readme.md");
        std::fs::create_dir_all(&directory).expect("create readme dir");
        assert_eq!(
            find_readme(temp.path()),
            None,
            "a directory must not be opened as Markdown"
        );

        // A real file (any casing) is still found.
        let files = TempDir::new("readme-file");
        let file = files.path().join("README.MD");
        std::fs::write(&file, "# real readme\n").expect("write readme");
        assert_eq!(find_readme(files.path()), Some(file));
    }

    #[test]
    fn settings_notices_cover_load_failures_and_conflicts() {
        assert_eq!(settings_notices(None, &[]), None);
        assert_eq!(
            settings_load_notice("設定 JSON が不正です"),
            "設定の読み込みに失敗したため既定値を適用しました: 設定 JSON が不正です"
        );

        let conflicts = vec![(
            "Ctrl+Q".to_owned(),
            vec!["close_tab".to_owned(), "new_tab".to_owned()],
        )];
        let notice = shortcut_conflict_notice(&conflicts).expect("conflict notice");
        assert!(notice.starts_with("ショートカットが重複しています"));
        assert!(notice.contains("Ctrl+Q"));
        assert!(notice.contains("タブを閉じる"));
        assert!(notice.contains("新規タブ"));
        assert_eq!(shortcut_conflict_notice(&[]), None);

        let combined = settings_notices(Some("load failed"), &conflicts).expect("combined");
        assert!(combined.contains("load failed"));
        assert!(combined.contains("Ctrl+Q"));
        // The combined line is a single footer message.
        assert!(!combined.contains('\n'));
    }

    #[test]
    fn copy_is_disabled_for_empty_or_collapsed_selections() {
        use qmdv_render::TextPos;
        let origin = TextPos {
            line: 0,
            frag: 0,
            byte: 0,
        };
        let collapsed = Selection::new(origin, origin);
        let dragged = Selection {
            focus: TextPos {
                line: 0,
                frag: 0,
                byte: 3,
            },
            ..Selection::new(origin, origin)
        };
        // A plain click selects nothing.
        assert!(!copy_is_available(Some(collapsed), Some("abc")));
        // A drag over whitespace extracts an empty string.
        assert!(!copy_is_available(Some(dragged), Some("")));
        assert!(!copy_is_available(Some(dragged), None));
        assert!(!copy_is_available(None, Some("abc")));
        assert!(copy_is_available(Some(dragged), Some("abc")));
    }

    #[test]
    fn settings_file_name_matching_ignores_case() {
        assert!(is_settings_file_name(std::ffi::OsStr::new("settings.json")));
        assert!(is_settings_file_name(std::ffi::OsStr::new("SETTINGS.JSON")));
        assert!(is_settings_file_name(std::ffi::OsStr::new("Settings.Json")));
        assert!(!is_settings_file_name(std::ffi::OsStr::new(
            "settings.json.tmp"
        )));
        assert!(!is_settings_file_name(std::ffi::OsStr::new("readme.md")));
    }
}
