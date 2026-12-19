#![cfg_attr(windows, windows_subsystem = "windows")]
//! qmdv application binary: a read-only Markdown viewer with multiple
//! windows, tabs, automatic reload, a directory sidebar, document search,
//! text selection/copy, light/dark themes and zoom.

mod bench;
mod cli;
mod dialog;
mod remote_image;
mod search_ui;
mod shortcuts;
mod task_toggle;
mod web_engine;
mod window_state;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::event::{AccessKind, AccessMode, EventKind};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use qmdv_core::links::{LinkTarget, classify_link};
use qmdv_core::recent::{RecentEntry, RecentHistory};
use qmdv_core::settings::{
    AUTOSCROLL_SPEED_MAX, AUTOSCROLL_SPEED_MIN, FONT_SIZE_MAX, FONT_SIZE_MIN, FONT_WEIGHT_MAX,
    FONT_WEIGHT_MIN, KeySpec, SCROLL_LINES_MAX, SCROLL_LINES_MIN, Settings, StartupMode, ThemeMode,
    sanitize_tab_width,
};
use qmdv_core::tabs::{TabId, TabKind, TabSet};
use qmdv_core::tree::{is_image_extension, path_key as normalize_path_key};
use qmdv_highlight::{HighlightJob, Highlighter, MAX_CHECKPOINT_FILE_BYTES, MAX_FULL_FILE_BYTES};
use qmdv_render::context_menu::{ContextMenu, ContextMenuStyle, MenuAction, MenuItem};
use qmdv_render::recent_view::{RecentView, RecentViewStyle};
use qmdv_render::scrollbar::{ScrollbarHit, in_hover_zone_with_margin};
use qmdv_render::searchbar::{SearchBarAction, SearchBarLayout};
use qmdv_render::settings_panel::SettingsAction;
use qmdv_render::sidebar::{SidebarMode, sidebar_tab_hit};
use qmdv_render::tabs::{TabBarLayout, TabHit};
use qmdv_render::toolbar::ToolbarAction;
use qmdv_render::{
    DecodeScheduler, DecodedImage, FontDatabase, Fonts, ImageKey, ImageRequest, ImageSource,
    ImageWebRequest, MAX_WEBVIEW_IMAGE_BYTES, MathRequest, MermaidRequest, REMOTE_MTIME, Renderer,
    SharedImages, WEBVIEW_IMAGE_MAX_EDGE, WEBVIEW_IMAGE_MAX_PIXELS,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{CursorIcon, Theme as WindowTheme, Window, WindowId};

use cli::{
    USAGE, WELCOME_MD, args_want_console, ensure_console, find_readme, parse_args, plan_launch,
    print_help,
};
use dialog::{canonical_path, pick_open_file, pick_open_folder, same_path, window_icon};
use shortcuts::{
    RecentScrollAction, SearchKeyAction, build_shortcut_index, event_key_spec, recent_key_action,
    search_key_action, shortcut_allowed, shortcut_blocked_by_recent, shortcut_canonical_candidates,
    shortcut_conflict_notice, tab_select_index,
};
use task_toggle::{
    OWN_WRITE_ECHO_MS, TaskToggleOutcome, apply_task_toggle_to_tab, toggle_task_checkbox_file,
};
use window_state::{
    AUTOSCROLL_DEAD_ZONE, BodyAction, CODE_NOTICE_MS, HoverKey, INITIAL_HEIGHT, INITIAL_WIDTH,
    ImageDrag, ScrollbarDrag, ShiftWheelOutcome, TOOLTIP_DELAY, WHEEL_DELTA_EPSILON, WindowState,
    active_image_accepts_zoom, autoscroll_release_stops, autoscroll_stops_on_button,
    clear_hscroll_interaction, cursor_for_hover, generation_is_current, recent_hit_entry,
    rect_contains, renderer_for_settings, sidebar_scroll_delta, tab_toggle_click_hits,
    toggled_wrap_setting, wheel_horizontal_amount, wheel_horizontal_delta, wheel_scroll_delta,
    wheel_vertical_amount,
};

#[cfg(test)]
use cli::Cli;
#[cfg(test)]
use qmdv_core::chunks::ChunkedMarkdown;
#[cfg(test)]
use qmdv_core::doc::{Block, BlockKind, Document};
#[cfg(test)]
use qmdv_core::search::{SearchQuery, TextIndex};
#[cfg(test)]
use qmdv_core::settings::PageWidthMode;
#[cfg(test)]
use qmdv_render::icons::Icon;
#[cfg(test)]
use qmdv_render::recent_view::RecentHit;
#[cfg(test)]
use qmdv_render::sidebar::OutlineRow;
#[cfg(test)]
use qmdv_render::{Frame, Highlights, Rect, Selection, Theme};
#[cfg(test)]
use search_ui::SearchUi;
#[cfg(test)]
use shortcuts::{named_key_name, physical_key_name, unshift_symbol};
#[cfg(test)]
use task_toggle::{offset_task_checkboxes, task_checkbox_tooltip};
#[cfg(test)]
use window_state::{
    AUTOSCROLL_MAX_SPEED, BODY_BLOCK_GAP, BODY_MARGIN, BODY_MIN_WIDTH, ChunkView, HScrollDrag,
    HScrollTarget, OutlineCache, SCROLL_MOTION_MAX_DURATION, SCROLL_MOTION_MIN_DURATION,
    SIDEBAR_DEFAULT_WIDTH, SIDEBAR_MIN_WIDTH, SPLITTER_WIDTH, ShiftWheelTarget, TabItemsCache,
    apply_custom_colors, autoscroll_step, autoscroll_velocity, build_theme, chapter_above_viewport,
    chunked_selection_text, copy_is_available, dpi_ratio, eased_scroll, horizontal_scrollbars_for,
    hscrollbar_hit_in, rescale_tab_scrolls, scale_with_override, scroll_motion_duration,
    scroll_motion_duration_for, shift_wheel_target_for, sidebar_limits_for, tab_toggle_icon,
    tab_toggle_inset, tab_toggle_rect_for, toggled_sidebar_state, ui_size, zoom_anchor,
};
#[cfg(test)]
use winit::keyboard::NamedKey;

/// Coalesce a burst of watcher events for the same file.
const RELOAD_DEBOUNCE_MS: u64 = 80;

/// Coalesce rapid settings edits (font/weight/scroll buttons, typing) into one
/// write.
const SETTINGS_SAVE_DEBOUNCE_MS: u64 = 200;
/// Coalesce filesystem events for one external settings edit.
const SETTINGS_RELOAD_DEBOUNCE_MS: u64 = 150;
/// Ignore watcher echoes of our own save for this long.
const SETTINGS_SAVE_ECHO_MS: u64 = 400;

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
    /// Tab stop width the job was prepared for.
    tab_width: usize,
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
    /// A background remote-image fetch + decode finished.
    RemoteImageReady {
        key: ImageKey,
        url: String,
        generation: u64,
        result: Result<((u32, u32), Arc<DecodedImage>), remote_image::RemoteFailure>,
    },
    /// Bounded image bytes for a WebView fallback raster are ready.
    ImageWebDataReady {
        key: ImageKey,
        natural: (u32, u32),
        generation: u64,
        result: Result<Vec<u8>, String>,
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

    // Overlap Stage-1 core-font loading with settings/file I/O, Markdown
    // parsing, event-loop setup, and native window creation so the first
    // redraw already has fonts ready with zero serial wait.
    let startup_fonts = std::thread::spawn(qmdv_render::fast_startup_font_database);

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
    initial_tabs.set_wrap_default(settings.wrap_lines);
    let mut initial_async = Vec::new();
    for path in &launch.files {
        let path = canonical_path(path);
        // Image paths never go through the text loader / UTF-8 decode.
        if is_image_extension(&path) {
            initial_tabs.open_image(&path);
            continue;
        }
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
        startup_fonts,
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

/// Read a local image file bounded to [`MAX_WEBVIEW_IMAGE_BYTES`].
fn read_bounded_web_image(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("画像を読み込めません: {error}"))?;
    if metadata.len() > MAX_WEBVIEW_IMAGE_BYTES as u64 {
        return Err("画像が大きすぎます".to_owned());
    }
    let file =
        std::fs::File::open(path).map_err(|error| format!("画像を読み込めません: {error}"))?;
    let mut data = Vec::new();
    file.take(MAX_WEBVIEW_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|error| format!("画像を読み込めません: {error}"))?;
    if data.len() > MAX_WEBVIEW_IMAGE_BYTES {
        return Err("画像が大きすぎます".to_owned());
    }
    Ok(data)
}

/// Read/fetch the bounded raw bytes for a WebView-fallback image request.
/// Runs on the dedicated background prep worker lane.
fn prepare_web_image_bytes(source: &ImageSource, key: &ImageKey) -> Result<Vec<u8>, String> {
    match source {
        ImageSource::Local(path) => {
            let metadata = std::fs::metadata(path)
                .map_err(|error| format!("画像を読み込めません: {error}"))?;
            let mtime = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
                .unwrap_or(0);
            if mtime != key.mtime {
                return Err("変更されたため破棄".to_owned());
            }
            read_bounded_web_image(path)
        }
        ImageSource::Remote(url) => remote_image::fetch(url).map_err(|failure| failure.reason),
        ImageSource::Data(_) | ImageSource::Invalid => {
            Err("WebView 画像の取得元が不正です".to_owned())
        }
    }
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

/// The earlier of two optional deadlines.
fn min_deadline(current: Option<Instant>, candidate: Option<Instant>) -> Option<Instant> {
    match (current, candidate) {
        (Some(current), Some(candidate)) => Some(current.min(candidate)),
        (current, None) => current,
        (None, candidate) => candidate,
    }
}

/// Action taken by `about_to_wait` for animated-image frame scheduling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnimationTick {
    Idle,
    WaitUntil(Instant),
    RedrawNow,
}

/// Advance the scheduled animated-image deadline.
///
/// `SharedImages::next_animation_deadline(now)` always returns a future
/// instant (`now + delay`), so comparing it directly to `now` never fires.
/// Instead, the deadline computed after a draw is persisted in `scheduled`
/// until `about_to_wait` observes `now >= deadline`, at which point it clears
/// `scheduled` and triggers a redraw (which recomputes the next frame's
/// deadline).
fn advance_animation_deadline(
    scheduled: &mut Option<Instant>,
    now: Instant,
    has_visible: bool,
    compute_next: impl FnOnce(Instant) -> Option<Instant>,
) -> AnimationTick {
    if !has_visible {
        *scheduled = None;
        return AnimationTick::Idle;
    }
    if let Some(deadline) = *scheduled {
        if now >= deadline {
            *scheduled = None;
            return AnimationTick::RedrawNow;
        }
        return AnimationTick::WaitUntil(deadline);
    }
    match compute_next(now) {
        Some(deadline) => {
            *scheduled = Some(deadline);
            AnimationTick::WaitUntil(deadline)
        }
        None => AnimationTick::Idle,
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
    /// Stage-1 core-font loader spawned at the start of `main()` to overlap
    /// with window creation, joined just before the first frame draws.
    startup_fonts: Option<std::thread::JoinHandle<Option<FontDatabase>>>,
    /// Full system-font scan (triggered lazily after the first text frame when
    /// the fast startup core-font path succeeded).
    full_fonts_scan_started: bool,
    /// Deferred initial-window setup (icon + file watcher) ran after first paint.
    initial_window_setup_done: bool,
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
    /// Normalized path keys of our own recent writes (watcher echo suppression).
    own_writes: HashMap<String, Instant>,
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
    /// Trailing values are theme polarity and sanitized tab width.
    pending_highlights: HashSet<(WindowId, TabId, u64, bool, usize)>,
    /// Next scheduled animated-image redraw deadline (set after drawing and
    /// consumed in `about_to_wait` so `WaitUntil` wakes actually trigger redraws).
    animation_deadline: Option<Instant>,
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
    /// WebView image fallback requests with their data URL ready.
    web_image_queue: Vec<web_engine::WebImageRequest>,
    /// Bounded worker lanes that read/fetch WebView image fallback bytes.
    web_image_senders: Vec<mpsc::Sender<ImageWebRequest>>,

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
        startup_fonts: std::thread::JoinHandle<Option<FontDatabase>>,
    ) -> Self {
        // Stage-1 core fonts are already loading on `startup_fonts` in parallel
        // with window creation; they will be installed right before the first
        // redraw. Image/WebView workers are spawned lazily on first request.
        let fonts = Fonts::new();
        let fonts_loaded = false;
        let full_fonts_scan_started = false;
        let image_senders = Vec::new();
        let web_image_senders = Vec::new();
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
            fonts,
            fonts_loaded,
            startup_fonts: Some(startup_fonts),
            full_fonts_scan_started,
            initial_window_setup_done: false,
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
            own_writes: HashMap::new(),
            open_path_keys: HashSet::new(),
            clipboard: None,
            highlight_started: false,
            highlight_ready: false,
            pending_highlights: HashSet::new(),
            animation_deadline: None,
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
            web_image_queue: Vec::new(),
            web_image_senders,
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
            SettingsAction::SetShowHiddenFiles(enabled) => {
                if self.settings.show_hidden_files != enabled {
                    self.settings.show_hidden_files = enabled;
                    // `apply_settings` -> `set_settings` refreshes every open
                    // directory tree immediately.
                    self.commit_settings(false);
                }
            }
            SettingsAction::SetWrapLines(enabled) => {
                if self.settings.wrap_lines != enabled {
                    self.settings.wrap_lines = enabled;
                    self.commit_settings(false);
                }
            }
            SettingsAction::SetTabWidth(width) => {
                let width = sanitize_tab_width(width);
                if self.settings.tab_width != width {
                    self.settings.tab_width = width;
                    self.pending_highlights.clear();
                    self.commit_settings(false);
                }
            }
            SettingsAction::SetPageWidth(mode) => {
                if self.settings.page_width != mode {
                    self.settings.page_width = mode;
                    self.commit_settings(false);
                }
            }
            SettingsAction::SetHardBreaks(enabled) => {
                if self.settings.hard_breaks != enabled {
                    self.settings.hard_breaks = enabled;
                    self.commit_settings(false);
                }
            }
            SettingsAction::SetLoadRemoteImages(enabled) => {
                if self.settings.load_remote_images != enabled {
                    self.settings.load_remote_images = enabled;
                    // `apply_settings` -> `set_settings` syncs every renderer,
                    // invalidates its layout and requests a redraw.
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
                    state.settings_scroll_drag = None;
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
        self.web_image_queue.clear();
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

    /// Toggle the recent-access view from the toolbar button or Ctrl+H,
    /// keeping every open tab intact. Toggling off (or pressing Esc) returns
    /// to the active tab.
    fn toggle_recent_view(&mut self, window_id: WindowId) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        state.context_menu = None;
        state.hover = None;
        state.tooltip_visible = false;
        state.toolbar_hover = None;
        clear_hscroll_interaction(&mut state.hscroll_drag, &mut state.hscroll_hover);
        if state.show_recent {
            state.show_recent = false;
        } else {
            state.stop_autoscroll();
            state.cancel_scroll_motion();
            if state.search.open {
                state.close_search();
            }
            state.clear_selection();
            state.show_recent = true;
            state.recent_hover = None;
        }
        state.update_title();
        state.request_redraw();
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
                let active_code_wrap = self
                    .windows
                    .get(&window_id)
                    .and_then(WindowState::active_code_wrap);
                let next = toggled_wrap_setting(active_code_wrap, self.settings.wrap_lines);
                if self.settings.wrap_lines != next {
                    self.settings.wrap_lines = next;
                    // `apply_settings` syncs the active code tab and the wrap
                    // default for new tabs, then the debounced save persists it.
                    self.commit_settings(false);
                } else if let Some(state) = self.windows.get_mut(&window_id) {
                    // The setting already matched (an out-of-sync tab):
                    // still apply the toggle to the open tabs themselves.
                    state.apply_wrap_lines(next);
                    state.request_redraw();
                }
            }
            "open_recent" => self.toggle_recent_view(window_id),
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
        let tab_width = sanitize_tab_width(state.tab_width);
        let key = (window_id, tab.id, tab.content_hash, dark, tab_width);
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
            let job = highlighter.prepare_with_tab_width(&code, syntax, dark, full, tab_width);
            let _ = proxy.send_event(UserEvent::HighlightReady(HighlightReady {
                window: window_id,
                tab: tab_id,
                path,
                content_hash,
                epoch,
                tab_width,
                job: Arc::new(job),
            }));
        });
    }

    /// Worker lanes that read/fetch bytes for the WebView image fallback.
    ///
    /// A single lane keeps memory bounded (at most one 16 MiB payload is
    /// prepared at a time); the WebView itself rasterizes one queued job at a
    /// time through its bridge promise chain.
    fn spawn_web_image_workers(
        proxy: &EventLoopProxy<UserEvent>,
    ) -> Vec<mpsc::Sender<ImageWebRequest>> {
        let (sender, receiver) = mpsc::channel::<ImageWebRequest>();
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            while let Ok(request) = receiver.recv() {
                let result = prepare_web_image_bytes(&request.source, &request.key);
                let _ = proxy.send_event(UserEvent::ImageWebDataReady {
                    key: request.key,
                    natural: request.natural,
                    generation: request.generation,
                    result,
                });
            }
        });
        vec![sender]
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
                    if let ImageSource::Remote(url) = &request.source {
                        let result = match remote_image::fetch_and_decode_outcome(url) {
                            Ok(remote_image::RemoteDecodeOutcome::Decoded { natural, image }) => {
                                Ok((natural, image))
                            }
                            Ok(remote_image::RemoteDecodeOutcome::NeedsWebView {
                                natural,
                                data,
                            }) => {
                                let _ = proxy.send_event(UserEvent::ImageWebDataReady {
                                    key: request.key,
                                    natural,
                                    generation: request.generation,
                                    result: Ok(data),
                                });
                                continue;
                            }
                            Err(failure) => Err(failure),
                        };
                        let _ = proxy.send_event(UserEvent::RemoteImageReady {
                            key: request.key,
                            url: url.clone(),
                            generation: request.generation,
                            result,
                        });
                        continue;
                    }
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
            .map(WindowState::take_image_requests)
            .unwrap_or_default();
        for request in requests {
            if self.bench && matches!(request.source, ImageSource::Remote(_)) {
                // Benchmarks must never wait on (or trigger) remote fetches.
                continue;
            }
            if self.image_senders.is_empty() {
                self.image_senders = Self::spawn_image_workers(&self.proxy);
            }
            let lane = self.image_scheduler.lane();
            if let Some(sender) = self.image_senders.get(lane) {
                let _ = sender.send(request);
            }
        }
    }

    /// Dispatch image bytes for the WebView fallback to its bounded prep
    /// worker lane(s). Called after layout so newly discovered requests are
    /// picked up on the same event-loop turn.
    fn schedule_web_image_requests(&mut self) {
        if self.bench {
            return;
        }
        let requests = self.images.take_webview_image_requests();
        for request in requests {
            if self.web_image_senders.is_empty() {
                self.web_image_senders = Self::spawn_web_image_workers(&self.proxy);
            }
            if let Some(sender) = self.web_image_senders.first() {
                let _ = sender.send(request);
            } else {
                self.images.finish_webview_image_failure(
                    request.key,
                    "WebView 画像ワーカーが利用できません".to_owned(),
                );
                self.request_redraw_all();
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
                for request in self.web_image_queue.drain(..) {
                    web.request_image(request);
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
                for request in self.web_image_queue.drain(..) {
                    self.images.finish_webview_image_failure(
                        request.key,
                        "WebView が利用できません".to_owned(),
                    );
                }
                self.images.mark_web_unavailable();
                self.request_redraw_all();
            }
        }
    }

    /// Handle bounded image bytes prepared for the WebView fallback.
    fn on_image_web_data_ready(
        &mut self,
        key: ImageKey,
        natural: (u32, u32),
        generation: u64,
        result: Result<Vec<u8>, String>,
    ) {
        // Stale results from before a cache clear are dropped.
        if generation != self.images.generation() {
            return;
        }
        let data = match result {
            Ok(data) => data,
            Err(reason) => {
                self.images.finish_webview_image_failure(key, reason);
                self.request_redraw_all();
                return;
            }
        };
        if self.web_failed || self.bench {
            self.images
                .finish_webview_image_failure(key, "WebView が利用できません".to_owned());
            self.request_redraw_all();
            return;
        }
        let data_url = match qmdv_render::image_data_url(&data) {
            Ok(data_url) => data_url,
            Err(reason) => {
                self.images.finish_webview_image_failure(key, reason);
                self.request_redraw_all();
                return;
            }
        };
        let request = web_engine::WebImageRequest {
            key,
            data_url,
            natural,
            max_edge: WEBVIEW_IMAGE_MAX_EDGE,
            max_pixels: WEBVIEW_IMAGE_MAX_PIXELS,
        };
        if let Some(web) = self.web.as_mut() {
            web.request_image(request);
        } else {
            self.web_wanted = true;
            if !self
                .web_image_queue
                .iter()
                .any(|queued| queued.key == request.key)
            {
                self.web_image_queue.push(request);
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
            web_engine::WebIpc::Image {
                key,
                natural,
                error,
                png,
            } => {
                if let Some(error) = error {
                    eprintln!("qmdv: WebView image render failed: {error}");
                    self.images.finish_webview_image_failure(key, error);
                    self.request_redraw_all();
                    return;
                }
                // Bound the returned base64 payload before decoding (a 2.5 MP
                // RGBA PNG is far smaller than this ceiling).
                const MAX_WEB_IMAGE_PNG_BASE64: usize = 32 * 1024 * 1024;
                if png.len() > MAX_WEB_IMAGE_PNG_BASE64 {
                    self.images
                        .finish_webview_image_failure(key, "画像 PNG が大きすぎます".to_owned());
                    self.request_redraw_all();
                    return;
                }
                match qmdv_render::decode_base64(&png) {
                    Ok(png_bytes) => {
                        let is_remote = key.mtime == REMOTE_MTIME;
                        if self.images.finish_webview_image_success(
                            key.clone(),
                            natural.0,
                            natural.1,
                            &png_bytes,
                        ) {
                            if is_remote && natural.0 > 0 && natural.1 > 0 {
                                self.invalidate_layout_for_remote_image();
                            }
                            self.request_redraw_all();
                        } else {
                            if is_remote && natural.0 > 0 && natural.1 > 0 {
                                self.invalidate_layout_for_remote_image();
                            }
                            // The failure was recorded under `key` (and the
                            // canonical remote target key) by
                            // finish_webview_image_success; never retry it.
                            if let Some(web) = self.web.as_mut() {
                                web.note_image_failed(key);
                            }
                            self.request_redraw_all();
                        }
                    }
                    Err(error) => {
                        eprintln!("qmdv: WebView image PNG rejected: {error}");
                        self.images.finish_webview_image_failure(
                            key,
                            format!("PNG をデコードできません: {error}"),
                        );
                        self.request_redraw_all();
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
        self.pending_highlights.remove(&(
            ready.window,
            ready.tab,
            ready.content_hash,
            dark,
            ready.tab_width,
        ));
        let Some(state) = self.windows.get_mut(&ready.window) else {
            return;
        };
        // The file may have been reloaded or the tab closed while the job ran,
        // and the theme or tab width may have switched away from this job.
        let Some(tab) = state.tabs.tab(ready.tab) else {
            return;
        };
        if tab.kind != TabKind::Code
            || tab.content_hash != ready.content_hash
            || tab.path != ready.path
            || state.dark != dark
            || sanitize_tab_width(state.tab_width) != ready.tab_width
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
            .with_inner_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT));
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
        // Defer watcher initialization & icon PNG decoding on the initial
        // window until right after the first frame draws so startup stays under
        // 50 ms. Subsequent windows set them immediately.
        if self.windows.len() > 1 {
            if let Some(state) = self.windows.get(&id) {
                state.window.set_window_icon(window_icon());
            }
            self.sync_watches();
        }
        Some(id)
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        self.windows.remove(&id);
        self.pending_highlights
            .retain(|(window, _, _, _, _)| *window != id);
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
            self.web_image_queue.clear();
            event_loop.exit();
        }
    }

    fn redraw_window(&mut self, id: WindowId) {
        if let Some(handle) = self.startup_fonts.take() {
            if let Some(db) = handle.join().ok().flatten() {
                self.fonts.install_database(db);
                self.fonts_loaded = true;
            } else if !self.full_fonts_scan_started {
                self.full_fonts_scan_started = true;
                let font_proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let db = qmdv_render::system_font_database();
                    let _ = font_proxy.send_event(UserEvent::FontsReady(Box::new(db)));
                });
            }
        }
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
        self.schedule_web_image_requests();
        self.schedule_mermaid_renders(id);
        self.schedule_math_renders(id);
        self.refresh_animation_deadline(Instant::now());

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
        // Defer the full system font scan until after the first text frame so
        // rare scripts / user-installed fonts still load without delaying startup.
        // Skip for `--bench-startup` runs so it does not disturb measurements.
        if self.fonts_loaded
            && !self.initial_window_setup_done
            && (!self.bench || self.bench_steady)
        {
            self.initial_window_setup_done = true;
            if let Some(state) = self.windows.get(&id) {
                state.window.set_window_icon(window_icon());
            }
            self.sync_watches();
        }
        if self.fonts_loaded && !self.full_fonts_scan_started && (!self.bench || self.bench_steady)
        {
            self.full_fonts_scan_started = true;
            let font_proxy = self.proxy.clone();
            std::thread::spawn(move || {
                let db = qmdv_render::system_font_database();
                let _ = font_proxy.send_event(UserEvent::FontsReady(Box::new(db)));
            });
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

    fn invalidate_layout_for_remote_image(&mut self) {
        // Remote dimensions/failure state changes image heights: drop
        // measured layout (and chunk estimates) before the redraw.
        for state in self.windows.values_mut() {
            for renderer in state.renderers.values_mut() {
                renderer.clear_layout();
            }
            state.chunk_views.clear();
        }
    }

    fn collect_visible_animations(&self) -> Vec<ImageKey> {
        let mut visible = Vec::new();
        for state in self.windows.values() {
            if !state.visible_animations.is_empty() {
                visible.extend(state.visible_animations.iter().cloned());
            }
        }
        visible
    }

    fn refresh_animation_deadline(&mut self, now: Instant) {
        let visible = self.collect_visible_animations();
        if visible.is_empty() {
            self.images.clear_visible_animations();
            self.animation_deadline = None;
        } else {
            self.images.set_visible_animations(visible);
            self.animation_deadline = self.images.next_animation_deadline(now);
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
        state.renderers.insert(
            id,
            renderer_for_settings(
                state.wrap_lines,
                state.page_width,
                state.hard_breaks,
                state.load_remote_images,
                state.tab_width,
            ),
        );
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
                state.image_views.remove(&tab_id);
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
            .retain(|(w, t, _, _, _)| *w != window_id || *t != tab_id);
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
        tabs.set_wrap_default(self.settings.wrap_lines);
        let mut async_paths: Vec<PathBuf> = Vec::new();
        for (path, placeholder) in &tab_specs {
            match path {
                Some(path) if is_image_extension(path) => {
                    tabs.open_image(path);
                }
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
        let file = pick_open_file();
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
        let folder = pick_open_folder();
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

    /// Switch a window's directory tree root to `folder`, open the sidebar,
    /// record it in recent history, and auto-open its `README.md` (case-insensitive)
    /// when present (or always when `open_readme_always` is true, e.g. drag & drop).
    fn open_directory_in_window(
        &mut self,
        window_id: WindowId,
        folder: PathBuf,
        open_readme_always: bool,
    ) {
        let root = canonical_path(&folder);
        let should_open_readme = open_readme_always
            || self
                .windows
                .get(&window_id)
                .is_some_and(|state| state.tabs.is_empty());
        let readme = should_open_readme.then(|| find_readme(&root)).flatten();
        if let Some(state) = self.windows.get_mut(&window_id) {
            state.cancel_scroll_motion();
            state.set_tree_root(root.clone());
            state.sidebar_open = true;
            state.sidebar_mode = SidebarMode::Tree;
            state.request_redraw();
        }
        self.record_recent(&root);
        if let Some(readme) = readme {
            self.open_path_in_window(window_id, readme);
        }
    }

    fn open_path_in_window(&mut self, window_id: WindowId, path: PathBuf) {
        let path = canonical_path(&path);
        if is_image_extension(&path) {
            // Explicit opens are a fresh look at the file: forget a cached
            // missing/broken probe failure so a restored image recovers.
            self.images.invalidate_path(&path);
        }
        // Explicit opens are what the recent history remembers (missing paths
        // are ignored by `RecentHistory::record`).
        self.record_recent(&path);
        // Reuse an already-open tab for the same file instead of piling up
        // duplicates (sidebar clicks use this path too).
        let mut async_reopen = None;
        let mut reloaded_text = false;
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
                            reloaded_text = true;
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
        if reloaded_text {
            // The document may reference images that were missing before.
            self.images.clear_probe_failures();
        }
        if let Some(background) = async_reopen {
            if background {
                self.spawn_document_load(path);
            }
            return;
        }

        // Standalone images never go through the text loader / UTF-8 decode:
        // the image viewer probes and decodes them asynchronously from the
        // shared LRU cache.
        if is_image_extension(&path) {
            let Some(state) = self.windows.get_mut(&window_id) else {
                return;
            };
            let placeholder = state
                .tabs
                .active()
                .filter(|tab| tab.placeholder)
                .map(|tab| tab.id);
            let tab_id = state.tabs.open_image(&path);
            state.renderers.insert(
                tab_id,
                renderer_for_settings(
                    state.wrap_lines,
                    state.page_width,
                    state.hard_breaks,
                    state.load_remote_images,
                    state.tab_width,
                ),
            );
            state.show_recent = false;
            if let Some(old) = placeholder {
                state.tabs.close(old);
                state.renderers.remove(&old);
                state.code_highlights.remove(&old);
                state.chunk_views.remove(&old);
                state.image_views.remove(&old);
            }
            state.sync_media(&self.images);
            state.on_active_changed();
            state.update_title();
            state.request_redraw();
            self.sync_watches();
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
            state.renderers.insert(
                tab_id,
                renderer_for_settings(
                    state.wrap_lines,
                    state.page_width,
                    state.hard_breaks,
                    state.load_remote_images,
                    state.tab_width,
                ),
            );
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
            ToolbarAction::Recent => self.toggle_recent_view(window_id),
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
            state.image_views.retain(|id, _| keep.contains(id));
            if was_active != state.tabs.active_id() {
                state.on_active_changed();
            }
            state.update_title();
            state.request_redraw();
            keep.into_iter().collect()
        };
        // Drop pending highlight jobs for the tabs that were just closed.
        self.pending_highlights
            .retain(|(window, tab, _, _, _)| *window != window_id || keep.contains(tab));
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
        clear_hscroll_interaction(&mut state.hscroll_drag, &mut state.hscroll_hover);
        // The search bar and IME must not stay active over the recent view.
        state.close_search();
        state.stop_autoscroll();
        state.tabs.close_all();
        state.renderers.clear();
        state.code_highlights.clear();
        state.chunk_views.clear();
        state.image_views.clear();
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
                state.renderers.insert(
                    id,
                    renderer_for_settings(
                        state.wrap_lines,
                        state.page_width,
                        state.hard_breaks,
                        state.load_remote_images,
                        state.tab_width,
                    ),
                );
                // `on_active_changed` dismisses the recent overlay; the Welcome
                // tab is the intended content.
                state.on_active_changed();
            }
        }
        state.update_title();
        state.request_redraw();
        self.pending_highlights
            .retain(|(window, _, _, _, _)| *window != window_id);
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
                let scrollbar = panel
                    .scrollbar_geometry()
                    .and_then(|geometry| geometry.hit_test(x, y).map(|hit| (geometry, hit)));
                Some((
                    panel.contains(x, y),
                    panel.hit_test(x, y),
                    panel.max_scroll,
                    scrollbar,
                ))
            } else {
                None
            }
        };
        if let Some((inside, action, max_scroll, scrollbar)) = panel_hit {
            if inside {
                if let Some((geometry, hit)) = scrollbar {
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        let (scroll, grab_offset) = match hit {
                            ScrollbarHit::Thumb => (state.settings_scroll, y - geometry.thumb.y),
                            ScrollbarHit::Track => {
                                let grab = geometry.thumb.height * 0.5;
                                (geometry.scroll_for_thumb_y(y - grab), grab)
                            }
                        };
                        state.settings_scroll = scroll.clamp(0.0, max_scroll);
                        state.settings_scroll_drag = Some(grab_offset);
                        state.request_redraw();
                    }
                } else {
                    self.run_settings_action(window_id, action);
                }
            } else if let Some(state) = self.windows.get_mut(&window_id) {
                // Clicking outside dismisses the overlay (this is also how the
                // toolbar gear closes it, since the card never covers it).
                state.settings_open = false;
                state.settings_capture = None;
                state.settings_scroll_drag = None;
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
                    let has_matches = state.search.has_matches();
                    let layout = SearchBarLayout::compute_with_options(
                        rect,
                        state.search_style,
                        &state.search.status(),
                        has_matches,
                        state.search.options,
                        state.search.error.as_deref(),
                    );
                    match layout.hit(x, y, has_matches) {
                        Some(SearchBarAction::ToggleCaseSensitive) => {
                            state.search.toggle_case_sensitive();
                            state.scroll_to_search_current();
                        }
                        Some(SearchBarAction::ToggleWholeWord) => {
                            state.search.toggle_whole_word();
                            state.scroll_to_search_current();
                        }
                        Some(SearchBarAction::ToggleRegex) => {
                            state.search.toggle_regex();
                            state.scroll_to_search_current();
                        }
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
                    let hit = recent_hit_entry(view.hit(x, y), recent.entries());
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
        self.handle_sidebar_or_body_click(window_id, x, y);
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
        if state.hscrollbar_hit(x, y).is_some() {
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
                // Dangerous script/inline schemes are blocked by `classify_link`;
                // `http(s)`, `mailto:`, `file://`, and custom app schemes (e.g.
                // `vscode://`) are handed off to the OS without blocking UI.
                if let Err(e) = open::that_detached(&url) {
                    eprintln!("qmdv: failed to open {url}: {e}");
                    if let Some(state) = self.windows.get_mut(&window_id) {
                        state.code_notice = Some((
                            format!("リンクを開けません: {e}"),
                            Instant::now() + Duration::from_millis(CODE_NOTICE_MS),
                        ));
                        state.request_redraw();
                    }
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
        if self.handle_settings_key(event_loop, window_id, &event, modifiers) {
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
        if search_open
            && self.handle_search_key(window_id, &event, shift, command_modifier, composing)
        {
            return;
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

        // Function keys for search navigation outside the search bar. The
        // document hidden behind the recent overlay must not be stepped.
        if let PhysicalKey::Code(KeyCode::F3) = event.physical_key {
            if let Some(state) = self.windows.get_mut(&window_id) {
                if !state.show_recent {
                    state.search_step_lazy(!modifiers.shift_key());
                    state.request_redraw();
                }
            }
            return;
        }
        if let PhysicalKey::Code(KeyCode::Escape) = event.physical_key {
            if let Some(state) = self.windows.get_mut(&window_id) {
                if state.search.open {
                    state.close_search();
                } else if state.show_recent {
                    // Leave the recent overlay without closing any tab.
                    state.show_recent = false;
                    state.context_menu = None;
                    state.recent_hover = None;
                    state.update_title();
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
            // instead of the hidden document. Escape leaves the overlay above.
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
                state.scroll_horizontal_key(-h_step)
            }
            PhysicalKey::Code(KeyCode::ArrowRight) if modifiers.shift_key() => {
                state.scroll_horizontal_key(h_step)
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
    fn handle_sidebar_or_body_click(&mut self, window_id: WindowId, x: f32, y: f32) {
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
            } else if let Some((target, geometry, hit)) = state.hscrollbar_hit(x, y) {
                state.cancel_scroll_motion();
                state.clear_selection();
                state.begin_hscroll_click(target, geometry, hit, x);
                state.request_redraw();
            } else if state
                .tabs
                .active()
                .is_some_and(|tab| tab.kind == TabKind::Image)
            {
                // Standalone images have no selectable text, but dragging pans
                // a zoomed image inside its viewport.
                let drag = state
                    .tabs
                    .active_id()
                    .and_then(|id| state.image_view_for(id).map(|view| (id, view)))
                    .filter(|(_, view)| rect_contains(view.viewport, x, y))
                    .map(|(_, view)| ImageDrag {
                        start_cursor: (x, y),
                        start_scroll: (view.scroll_x, view.scroll_y),
                    });
                if let Some(drag) = drag {
                    state.cancel_scroll_motion();
                    state.image_drag = Some(drag);
                    state.request_redraw();
                }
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
                    } else if let Some((byte_offset, checked)) = state.task_checkbox_at(x, y) {
                        Some(BodyAction::TaskCheckbox {
                            byte_offset,
                            checked,
                        })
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

    fn handle_settings_key(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: &winit::event::KeyEvent,
        modifiers: ModifiersState,
    ) -> bool {
        let panel_state = self
            .windows
            .get(&window_id)
            .map(|state| (state.settings_open, state.settings_capture.clone()));
        let Some((true, capture)) = panel_state else {
            return false;
        };
        if let Some(command) = capture {
            if matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.settings_capture = None;
                    state.request_redraw();
                }
                return true;
            }
            if let Some(spec) = event_key_spec(event, modifiers) {
                self.settings_status = self.assign_shortcut(&command, &spec);
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.settings_capture = None;
                    state.request_redraw();
                }
                self.request_redraw_all();
            }
            return true;
        }
        if matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape)) {
            if let Some(state) = self.windows.get_mut(&window_id) {
                state.settings_open = false;
                state.settings_capture = None;
                state.settings_scroll_drag = None;
                state.request_redraw();
            }
            return true;
        }
        if !event.repeat {
            if let Some(command) = self.match_shortcut(event, modifiers) {
                if command == "settings" {
                    self.run_shortcut_command(event_loop, window_id, "settings");
                    return true;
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
        true
    }

    fn handle_search_key(
        &mut self,
        window_id: WindowId,
        event: &winit::event::KeyEvent,
        shift: bool,
        command_modifier: bool,
        composing: bool,
    ) -> bool {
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
                true
            }
            SearchKeyAction::Step { forward } => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.search_step(forward);
                    state.request_redraw();
                }
                true
            }
            SearchKeyAction::Backspace => {
                if let Some(state) = self.windows.get_mut(&window_id) {
                    state.pop_search_char();
                    state.request_redraw();
                }
                true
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
                        return true;
                    }
                }
                false
            }
            SearchKeyAction::Pass => false,
        }
    }

    fn handle_window_resized(&mut self, id: WindowId, size: PhysicalSize<u32>) {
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
            state.hscroll_drag = None;
            state.hscroll_hover = None;
            state.image_drag = None;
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

    fn handle_scale_factor_changed(&mut self, id: WindowId) {
        let mut scale_changed = false;
        if let Some(state) = self.windows.get_mut(&id) {
            // Physical layout: scroll offsets and the drawer width are
            // rescaled so the visible position stays put.
            scale_changed = state.refresh_scale();
            state.clear_selection();
            state.scrollbar_drag = None;
            state.hscroll_drag = None;
            state.hscroll_hover = None;
            state.image_drag = None;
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

    fn handle_window_focus_lost(&mut self, id: WindowId) {
        // Mouse capture / modifier state must not survive focus loss
        // (e.g. Alt+Tab while dragging the splitter or selecting).
        if let Some(state) = self.windows.get_mut(&id) {
            state.splitter_drag = false;
            state.selecting = false;
            state.scrollbar_drag = None;
            state.scrollbar_hover = false;
            state.hscroll_drag = None;
            state.hscroll_hover = None;
            state.image_drag = None;
            state.settings_scroll_drag = None;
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

    fn handle_cursor_moved_overlay(state: &mut WindowState, settings: &Settings) {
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
        // Horizontal scrollbar drag follows the pointer X.
        if state.hscroll_drag.is_some() {
            state.update_hscroll_drag(state.cursor.0);
            state.request_redraw();
        }
        // Settings panel scrollbar drag follows the pointer Y.
        if let Some(grab_offset) = state.settings_scroll_drag {
            let panel = state.settings_panel(settings);
            if let Some(geometry) = panel.scrollbar_geometry() {
                let scroll = geometry
                    .scroll_for_grab(grab_offset, state.cursor.1)
                    .clamp(0.0, panel.max_scroll);
                if (scroll - state.settings_scroll).abs() > 0.001 {
                    state.settings_scroll = scroll;
                    changed = true;
                }
            }
        }
        // Context menu row hover is the only background-free
        // hover state updated while an overlay is open.
        if state.context_menu.is_some() {
            let style = ContextMenuStyle::from_theme(&state.theme);
            let hover = state
                .context_menu
                .as_ref()
                .and_then(|(menu, _)| menu.hover_at(state.cursor.0, state.cursor.1, style));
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
    }

    fn handle_cursor_moved(&mut self, id: WindowId, position: PhysicalPosition<f64>) {
        let App {
            windows,
            recent,
            settings,
            ..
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
        if state.image_drag.is_some() {
            if state.update_image_drag(state.cursor.0, state.cursor.1) {
                state.request_redraw();
            }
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
            || state.hscroll_drag.is_some()
        {
            Self::handle_cursor_moved_overlay(state, settings);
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
            view.hit_row(state.cursor.0, state.cursor.1)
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
                && in_hover_zone_with_margin(state.cursor.0, rect, state.scrollbar_hover_margin())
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
        // Horizontal scrollbar hover (bottom edge of code / table /
        // code-block regions).
        let hscroll_hover = (state.cursor.0.is_finite() && state.cursor.1.is_finite())
            .then(|| state.hscrollbar_hit(state.cursor.0, state.cursor.1))
            .flatten()
            .map(|(target, _, _)| target);
        if hscroll_hover != state.hscroll_hover {
            state.hscroll_hover = hscroll_hover;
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
                    || state.details_at(state.cursor.0, state.cursor.1).is_some()
                    || state
                        .task_checkbox_at(state.cursor.0, state.cursor.1)
                        .is_some())
        };
        // The splitter handle wins over a clickable target.
        let over_splitter = state.sidebar_visible_width() > 0.0
            && rect_contains(state.splitter_rect(), state.cursor.0, state.cursor.1);
        let interactive = key.is_some()
            || recent_hover.is_some()
            || state.scrollbar_hover
            || state.hscroll_hover.is_some()
            || over_menu
            || over_link;
        state.apply_cursor(cursor_for_hover(over_splitter, interactive));
        if changed {
            state.request_redraw();
        }
    }

    fn handle_mouse_pressed(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        button: MouseButton,
    ) {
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
                let stopped = state.autoscroll_active() && autoscroll_stops_on_button(button);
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

    fn handle_left_released(&mut self, id: WindowId) {
        let mut pending = None;
        if let Some(state) = self.windows.get_mut(&id) {
            let was_dragging = state.splitter_drag;
            state.splitter_drag = false;
            let click_without_drag = state.selection.is_none_or(|selection| selection.is_empty());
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
            if state.hscroll_drag.take().is_some() {
                state.request_redraw();
            }
            if state.settings_scroll_drag.take().is_some() {
                state.request_redraw();
            }
            if state.image_drag.take().is_some() {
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
            Some(BodyAction::TaskCheckbox {
                byte_offset,
                checked,
            }) => {
                self.handle_task_checkbox_click(id, byte_offset, checked);
            }
            None => {}
        }
    }

    fn handle_middle_released(&mut self, id: WindowId) {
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

    fn handle_cursor_left(&mut self, id: WindowId) {
        if let Some(state) = self.windows.get_mut(&id) {
            let mut changed = false;
            if state.scrollbar_hover {
                state.scrollbar_hover = false;
                changed = true;
            }
            if state.hscroll_hover.take().is_some() {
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

    fn handle_mouse_wheel(&mut self, id: WindowId, delta: MouseScrollDelta) {
        // Horizontal-only gestures are now routed to horizontal scroll
        // targets; only a completely empty event is ignored.
        let vertical_amount = wheel_vertical_amount(delta);
        let horizontal_amount = wheel_horizontal_amount(delta);
        if vertical_amount.abs() < WHEEL_DELTA_EPSILON
            && horizontal_amount.abs() < WHEEL_DELTA_EPSILON
        {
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
            let h_delta = wheel_horizontal_delta(delta, line, state.scroll_lines);
            let cursor_y = state.cursor.1;
            if tree {
                let row = state.sidebar_style.row_height;
                let amount = sidebar_scroll_delta(dy, row);
                state.tree_scroll_by(amount);
            } else {
                // Horizontal wheel / trackpad deltas route to the
                // Markdown region under the cursor or an unwrapped code
                // tab / standalone image.
                if horizontal_amount.abs() >= WHEEL_DELTA_EPSILON
                    && h_delta.abs() >= WHEEL_DELTA_EPSILON
                {
                    state.scroll_horizontal_at_cursor(cursor_x, cursor_y, h_delta);
                }
                // Shift+vertical wheel scrolls horizontally: the
                // Markdown region under the cursor, an unwrapped code
                // tab or a zoomed standalone image. A targeted surface
                // consumes the gesture even when clamped at an edge.
                let shift_outcome = if state.modifiers.shift_key()
                    && vertical_amount.abs() >= WHEEL_DELTA_EPSILON
                {
                    state.scroll_horizontal_shift_wheel(cursor_x, cursor_y, dy * 2.0)
                } else {
                    ShiftWheelOutcome::ignored()
                };
                if shift_outcome.moved {
                    state.mark_scrolled();
                }
                if vertical_amount.abs() >= WHEEL_DELTA_EPSILON && !shift_outcome.consumed {
                    if matches!(delta, MouseScrollDelta::PixelDelta(_)) {
                        state.scroll_by_trackpad(dy);
                    } else {
                        state.scroll_by(dy);
                    }
                }
            }
            state.request_redraw();
        }
    }

    fn apply_zoom_command(&mut self, window_id: WindowId, command: i32) {
        // Standalone image tabs zoom the image itself (1.0 = fit) instead of
        // the document typography metrics.
        let image_active = self.windows.get(&window_id).is_some_and(|state| {
            active_image_accepts_zoom(state.tabs.active().map(|tab| tab.kind), state.show_recent)
        });
        if image_active {
            let changed = self
                .windows
                .get_mut(&window_id)
                .is_some_and(|state| state.image_zoom_command(command));
            if changed {
                if let Some(state) = self.windows.get(&window_id) {
                    state.request_redraw();
                }
            }
            return;
        }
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

    /// Persist a clicked task-list checkbox and update the active Markdown tab.
    fn handle_task_checkbox_click(
        &mut self,
        window_id: WindowId,
        byte_offset: usize,
        checked: bool,
    ) {
        let Some(path) = self
            .windows
            .get(&window_id)
            .and_then(|state| state.tabs.active_id().and_then(|id| state.tabs.tab(id)))
            .and_then(|tab| {
                (tab.kind == TabKind::Markdown
                    && !tab.loading
                    && tab.error.is_none()
                    && !tab.placeholder)
                    .then(|| tab.path.clone())
                    .flatten()
            })
        else {
            return;
        };
        let outcome = toggle_task_checkbox_file(&path, byte_offset, !checked);
        if matches!(outcome, Ok(TaskToggleOutcome::Updated { .. })) {
            self.own_writes
                .insert(normalize_path_key(&path), Instant::now());
            self.own_writes
                .retain(|_, at| at.elapsed() < Duration::from_millis(OWN_WRITE_ECHO_MS));
        }
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        let Some(tab_id) = state.tabs.active_id() else {
            return;
        };
        match outcome {
            Ok(TaskToggleOutcome::Updated { text }) => {
                apply_task_toggle_to_tab(state, tab_id, &text);
            }
            Ok(TaskToggleOutcome::Reloaded { text }) => {
                apply_task_toggle_to_tab(state, tab_id, &text);
                state.code_notice = Some((
                    "ファイルが外部で変更されたため再読み込みしました".to_owned(),
                    Instant::now() + Duration::from_millis(CODE_NOTICE_MS),
                ));
            }
            Err(message) => {
                state.code_notice = Some((
                    message,
                    Instant::now() + Duration::from_millis(CODE_NOTICE_MS),
                ));
            }
        }
        state.request_redraw();
    }

    fn on_file_changed(&mut self, path: PathBuf) {
        // Ignore watcher echoes from our own atomic checkbox write-back.
        self.own_writes
            .retain(|_, at| at.elapsed() < Duration::from_millis(OWN_WRITE_ECHO_MS));
        let key = normalize_path_key(&path);
        if self.own_writes.contains_key(&key) {
            return;
        }
        // Normalized comparison only: no `canonicalize` syscalls per event, and
        // the file does not have to exist (atomic saves briefly remove it).
        if !self.open_path_keys.contains(&key) {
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
        if !reloaded.is_empty() {
            // Embedded images may have appeared/changed with the document.
            self.images.clear_probe_failures();
        }
        for (window_id, tab_id) in reloaded {
            self.pending_highlights
                .retain(|(w, t, _, _, _)| *w != window_id || *t != tab_id);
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
            if is_image_extension(&pending.path) {
                // Image tabs keep no text: the viewer's cache key includes the
                // file mtime, so forget the rate-limited identity and let the
                // next redraw probe/request a fresh decode.
                self.images.invalidate_path(&pending.path);
                for state in self.windows.values_mut() {
                    if state.tabs.tabs().iter().any(|tab| {
                        tab.path
                            .as_deref()
                            .is_some_and(|p| normalize_path_key(p) == key)
                    }) {
                        state.request_redraw();
                    }
                }
                continue;
            }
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
        self.web_image_queue.clear();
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
            WindowEvent::Resized(size) => self.handle_window_resized(id, size),
            WindowEvent::ScaleFactorChanged { .. } => self.handle_scale_factor_changed(id),
            WindowEvent::Focused(false) => self.handle_window_focus_lost(id),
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
            WindowEvent::CursorMoved { position, .. } => self.handle_cursor_moved(id, position),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => self.handle_mouse_pressed(event_loop, id, button),
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.handle_left_released(id),
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Middle,
                ..
            } => self.handle_middle_released(id),
            WindowEvent::CursorLeft { .. } => self.handle_cursor_left(id),
            WindowEvent::MouseWheel { delta, .. } => self.handle_mouse_wheel(id, delta),
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(event_loop, id, event),
            WindowEvent::Ime(ime) => self.handle_ime(id, ime),
            WindowEvent::DroppedFile(path) => {
                if path.is_dir() {
                    self.open_directory_in_window(id, path, true);
                } else {
                    self.open_path_in_window(id, path);
                }
            }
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
            UserEvent::ImageWebDataReady {
                key,
                natural,
                generation,
                result,
            } => self.on_image_web_data_ready(key, natural, generation, result),
            UserEvent::RemoteImageReady {
                key,
                url,
                generation,
                result,
            } => {
                match result {
                    Ok((natural, image)) => self
                        .images
                        .finish_remote_success(generation, &key, &url, natural, image),
                    Err(failure) => self.images.finish_remote_failure(
                        generation,
                        &key,
                        failure.transient,
                        failure.reason,
                    ),
                }
                // Remote dimensions/failure state changes image heights: drop
                // measured layout (and chunk estimates) before the redraw.
                self.invalidate_layout_for_remote_image();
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
        let visible_animations = self.collect_visible_animations();
        if visible_animations.is_empty() {
            self.images.clear_visible_animations();
            self.animation_deadline = None;
        } else {
            self.images.set_visible_animations(visible_animations);
            match advance_animation_deadline(&mut self.animation_deadline, now, true, |t| {
                self.images.next_animation_deadline(t)
            }) {
                AnimationTick::RedrawNow => {
                    for state in self.windows.values() {
                        if !state.visible_animations.is_empty() {
                            state.request_redraw();
                        }
                    }
                }
                AnimationTick::WaitUntil(deadline) => {
                    next = min_deadline(next, Some(deadline));
                }
                AnimationTick::Idle => {}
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
mod tests;
