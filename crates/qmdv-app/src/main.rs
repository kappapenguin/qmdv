//! qmdv application binary: a read-only Markdown viewer with multiple
//! windows, tabs and automatic reload on file changes.

mod bench;

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use notify::event::{AccessKind, AccessMode, EventKind};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use qmdv_core::lines::LineSource;
use qmdv_core::tabs::{TabId, TabSet};
use qmdv_render::tabs::{draw_tab_bar, TabBarItem, TabBarLayout, TabBarStyle, TabHit};
use qmdv_render::{Fonts, Frame, Rect, Renderer, Theme};
use tiny_skia::Pixmap;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowId};

const USAGE: &str = "usage: qmdv <file.md> [--bench-startup <file.md>]";
const INITIAL_WIDTH: f64 = 1000.0;
const INITIAL_HEIGHT: f64 = 800.0;

/// Events delivered from background threads (file watcher) to the UI thread.
#[derive(Debug)]
enum UserEvent {
    FileChanged(PathBuf),
}

fn main() {
    let started = Instant::now();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bench = false;
    let mut positional: Option<String> = None;
    let mut bench_path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--bench-startup" => {
                bench = true;
                // The file may follow the flag (`--bench-startup a.md`) or be
                // given positionally (`a.md --bench-startup`).
                if let Some(next) = args.get(i + 1).filter(|p| !p.starts_with("--")) {
                    bench_path = Some(next.clone());
                    i += 2;
                } else {
                    i += 1;
                }
            }
            other if other.starts_with("--") => {
                eprintln!("qmdv: unknown option {other}");
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
            other => {
                positional = Some(other.to_owned());
                i += 1;
            }
        }
    }
    let path = bench_path.or(positional);

    let Some(path) = path else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };

    // Load the initial file into a tab. A read failure becomes an error tab so
    // the user still gets a window instead of a silent exit.
    let path = canonical_path(Path::new(&path));
    let mut initial_tabs = TabSet::new();
    match read_text(&path) {
        Ok(text) => {
            initial_tabs.open_text(Some(path), &text);
        }
        Err(e) => {
            initial_tabs.open_error(Some(path), e.to_string());
        }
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

    let mut app = App::new(initial_tabs, bench, started, proxy);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("qmdv: event loop error: {e}");
        std::process::exit(1);
    }
}

fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(LineSource::from_bytes_owned(bytes).into_text())
}

fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// One open window: its platform surface and all per-window tab state.
struct WindowState {
    window: Arc<Window>,
    /// Kept alive for the lifetime of the surface.
    _context: softbuffer::Context<Arc<Window>>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    tabs: TabSet,
    /// Layout caches keyed by stable tab id (removed when a tab closes).
    renderers: HashMap<TabId, Renderer>,
    tab_style: TabBarStyle,
    scale: f32,
    physical_w: u32,
    physical_h: u32,
    pixmap: Option<Pixmap>,
    surface_size: (u32, u32),
    cursor: (f32, f32),
    modifiers: ModifiersState,
}

impl WindowState {
    fn new(window: Arc<Window>, tabs: TabSet, theme: &Theme) -> Result<Self, String> {
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| format!("failed to create softbuffer context: {e}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|e| format!("failed to create softbuffer surface: {e}"))?;
        let scale = window.scale_factor() as f32;
        let size = window.inner_size();
        let mut renderers = HashMap::new();
        for tab in tabs.tabs() {
            renderers.insert(tab.id, Renderer::new());
        }
        Ok(Self {
            window,
            _context: context,
            surface,
            tabs,
            renderers,
            tab_style: TabBarStyle::from_theme(theme),
            scale,
            physical_w: size.width.max(1),
            physical_h: size.height.max(1),
            pixmap: None,
            surface_size: (0, 0),
            cursor: (0.0, 0.0),
            modifiers: ModifiersState::default(),
        })
    }

    fn logical_size(&self) -> (f32, f32) {
        let scale = self.scale.max(0.1);
        (
            self.physical_w as f32 / scale,
            self.physical_h as f32 / scale,
        )
    }

    /// Size of the document body (window minus the tab bar).
    fn content_size(&self) -> (f32, f32) {
        let (w, h) = self.logical_size();
        (w, (h - self.tab_style.height).max(1.0))
    }

    fn request_redraw(&self) {
        self.window.request_redraw();
    }

    fn update_title(&self) {
        let title = self
            .tabs
            .active()
            .map(|tab| format!("{} \u{2014} qmdv", tab.display_title()))
            .unwrap_or_else(|| "qmdv".to_owned());
        self.window.set_title(&title);
    }

    fn tab_items(&self) -> Vec<TabBarItem> {
        let active = self.tabs.active_id();
        self.tabs
            .tabs()
            .iter()
            .map(|tab| TabBarItem {
                title: tab.title.clone(),
                active: Some(tab.id) == active,
                updated: tab.updated,
                error: tab.error.is_some(),
            })
            .collect()
    }

    fn max_scroll(&mut self, theme: &Theme) -> f32 {
        let width = self.logical_size().0;
        let Some(id) = self.tabs.active_id() else {
            return 0.0;
        };
        let Some(tab) = self.tabs.tab(id) else {
            return 0.0;
        };
        let height = match self.renderers.get_mut(&id) {
            Some(renderer) => renderer.total_height(&tab.document, width, theme),
            None => 0.0,
        };
        (height - self.content_size().1).max(0.0)
    }

    fn clamp_scroll(&mut self, theme: &Theme) {
        let max = self.max_scroll(theme);
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = tab.scroll_y.clamp(0.0, max);
        }
    }

    fn scroll_by(&mut self, dy: f32, theme: &Theme) {
        let max = self.max_scroll(theme);
        if let Some(tab) = self.tabs.active_mut() {
            tab.scroll_y = (tab.scroll_y + dy).clamp(0.0, max);
        }
    }

    fn redraw(&mut self, fonts: &mut Fonts, theme: &Theme, fonts_loaded: bool) {
        let scale = self.window.scale_factor() as f32;
        let size = self.window.inner_size();
        self.scale = scale;
        self.physical_w = size.width.max(1);
        self.physical_h = size.height.max(1);

        let (lw, lh) = self.logical_size();
        let logical_w = lw.ceil().max(1.0) as u32;
        let logical_h = lh.ceil().max(1.0) as u32;

        // Re-clamp after resize / scale changes or new measurements.
        self.clamp_scroll(theme);

        // Compute everything that needs a whole-`self` borrow before taking
        // the mutable pixmap borrow below.
        let (content_w, content_h) = self.content_size();
        let bar_height = self.tab_style.height;
        let active = self.tabs.active_id();
        let scroll_y = active
            .and_then(|id| self.tabs.tab(id))
            .map(|tab| tab.scroll_y)
            .unwrap_or(0.0);
        let items = self.tab_items();
        let layout = TabBarLayout::compute(&items, lw, self.tab_style);

        let needs_pixmap = self
            .pixmap
            .as_ref()
            .map(|p| (p.width(), p.height()) != (logical_w, logical_h))
            .unwrap_or(true);
        if needs_pixmap {
            self.pixmap = Pixmap::new(logical_w, logical_h);
        }
        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };

        if !fonts_loaded {
            // First frame: background only (fonts are loaded lazily afterwards).
            pixmap.fill(tiny_skia::Color::from_rgba8(
                theme.background.r,
                theme.background.g,
                theme.background.b,
                theme.background.a,
            ));
        } else {
            if let Some(id) = active {
                if let (Some(tab), Some(renderer)) =
                    (self.tabs.tab(id), self.renderers.get_mut(&id))
                {
                    renderer.render_in(
                        fonts,
                        Frame {
                            doc: &tab.document,
                            scroll_y,
                            width: content_w,
                            height: content_h,
                            pixmap,
                            theme,
                        },
                        (0.0, bar_height),
                        Some(Rect::new(0.0, bar_height, content_w, content_h)),
                    );
                }
            } else {
                pixmap.fill(tiny_skia::Color::from_rgba8(
                    theme.background.r,
                    theme.background.g,
                    theme.background.b,
                    theme.background.a,
                ));
            }

            draw_tab_bar(fonts, pixmap, &items, &layout, theme);
        }

        let surface = &mut self.surface;
        let Some(w) = NonZeroU32::new(self.physical_w) else {
            return;
        };
        let Some(h) = NonZeroU32::new(self.physical_h) else {
            return;
        };
        if self.surface_size != (self.physical_w, self.physical_h) {
            if let Err(e) = surface.resize(w, h) {
                eprintln!("qmdv: surface resize failed: {e}");
                return;
            }
            self.surface_size = (self.physical_w, self.physical_h);
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            eprintln!("qmdv: failed to acquire the window buffer");
            return;
        };

        // Nearest-neighbour upscale of the logical pixmap to physical pixels.
        let data = pixmap.data();
        let lw = logical_w as usize;
        let lh = logical_h as usize;
        if scale == 1.0 && self.physical_w as usize == lw && self.physical_h as usize == lh {
            for (i, pixel) in buffer.iter_mut().enumerate() {
                let idx = i * 4;
                *pixel = (u32::from(data[idx]) << 16)
                    | (u32::from(data[idx + 1]) << 8)
                    | u32::from(data[idx + 2]);
            }
        } else {
            for (i, pixel) in buffer.iter_mut().enumerate() {
                let px = i % self.physical_w as usize;
                let py = i / self.physical_w as usize;
                let lx = (((px as f32) / scale) as usize).min(lw - 1);
                let ly = (((py as f32) / scale) as usize).min(lh - 1);
                let idx = (ly * lw + lx) * 4;
                *pixel = (u32::from(data[idx]) << 16)
                    | (u32::from(data[idx + 1]) << 8)
                    | u32::from(data[idx + 2]);
            }
        }
        buffer.present().ok();

        // Measurements may have changed the document height; re-clamp and
        // schedule one more frame if the scroll position moved.
        let before = self.tabs.active().map(|t| t.scroll_y).unwrap_or(0.0);
        self.clamp_scroll(theme);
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
    theme: Theme,
    fonts_loaded: bool,
    initial_tabs: Option<TabSet>,
    bench: bool,
    bench_window: Option<WindowId>,
    bench_startup_ms: Option<f64>,
    bench_finished: bool,
    started: Instant,
    proxy: EventLoopProxy<UserEvent>,
    watcher: Option<FileWatcher>,
    pending_reloads: Vec<PendingReload>,
}

impl App {
    fn new(
        initial_tabs: TabSet,
        bench: bool,
        started: Instant,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Self {
        Self {
            windows: HashMap::new(),
            fonts: Fonts::new(),
            theme: Theme::light(),
            fonts_loaded: false,
            initial_tabs: Some(initial_tabs),
            bench,
            bench_window: None,
            bench_startup_ms: None,
            bench_finished: false,
            started,
            proxy,
            watcher: None,
            pending_reloads: Vec::new(),
        }
    }

    fn create_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        tabs: TabSet,
        bench_window: bool,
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
        let state = match WindowState::new(window, tabs, &self.theme) {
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
        if let Some(state) = self.windows.get(&id) {
            state.request_redraw();
        }
        self.sync_watches();
        Some(id)
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        self.windows.remove(&id);
        if self.bench_window == Some(id) {
            self.bench_window = None;
        }
        self.sync_watches();
        if self.windows.is_empty() {
            event_loop.exit();
        }
    }

    fn redraw_window(&mut self, id: WindowId) {
        let fonts_loaded = self.fonts_loaded;
        {
            let App {
                windows,
                fonts,
                theme,
                ..
            } = self;
            if let Some(state) = windows.get_mut(&id) {
                state.redraw(fonts, theme, fonts_loaded);
            }
        }

        if !self.fonts_loaded {
            let elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.0;
            if self.bench && self.bench_window == Some(id) {
                self.bench_startup_ms = Some(elapsed_ms);
            }
            // Defer the (relatively expensive) system-font scan until after
            // the first frame, then redraw every window with text.
            self.fonts.load_system_fonts();
            self.fonts_loaded = true;
            for state in self.windows.values_mut() {
                for renderer in state.renderers.values_mut() {
                    renderer.reset();
                }
            }
            self.request_redraw_all();
        } else if self.bench && self.bench_window == Some(id) && !self.bench_finished {
            self.bench_finished = true;
            let elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.0;
            let startup = self.bench_startup_ms.unwrap_or(elapsed_ms);
            let rss = bench::process_rss_bytes();
            if rss == 0 {
                println!(
                    "startup_frame: {startup:.2} ms | text_frame: {elapsed_ms:.2} ms | RAM: N/A"
                );
            } else {
                println!(
                    "startup_frame: {startup:.2} ms | text_frame: {elapsed_ms:.2} ms | RAM: {:.2} MB",
                    rss as f64 / 1_048_576.0
                );
            }
        }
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
        if state.tabs.activate(tab_id) {
            state.update_title();
            state.request_redraw();
        }
    }

    fn select_tab(&mut self, window_id: WindowId, index: usize) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        if state.tabs.select_index(index) {
            state.update_title();
            state.request_redraw();
        }
    }

    fn switch_tab(&mut self, window_id: WindowId, forward: bool) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        let changed = if forward {
            state.tabs.select_next().is_some()
        } else {
            state.tabs.select_prev().is_some()
        };
        if changed {
            state.update_title();
            state.request_redraw();
        }
    }

    fn new_tab(&mut self, window_id: WindowId) {
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        let id = state.tabs.open_placeholder();
        state.renderers.insert(id, Renderer::new());
        state.update_title();
        state.request_redraw();
    }

    fn close_tab(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, tab_id: TabId) {
        let empty = match self.windows.get_mut(&window_id) {
            Some(state) => {
                let result = state.tabs.close(tab_id);
                state.renderers.remove(&tab_id);
                if result.closed && !result.empty {
                    state.update_title();
                    state.request_redraw();
                }
                result.empty
            }
            None => false,
        };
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

    fn new_window_for(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
        // Phase 2a stand-in for dragging a tab out: reopen the active file in
        // a fresh window. A true drag-out is tracked in TEMP.md for Phase 5.
        let path = self
            .windows
            .get(&window_id)
            .and_then(|state| state.tabs.active())
            .and_then(|tab| tab.path.clone());
        let mut tabs = TabSet::new();
        match path {
            Some(path) => {
                tabs.open_path(&path);
            }
            None => {
                tabs.open_placeholder();
            }
        }
        self.create_window(event_loop, tabs, false);
    }

    fn open_dialog(&mut self, window_id: WindowId) {
        let file = rfd::FileDialog::new()
            .set_title("Markdown を開く")
            .add_filter("Markdown / Text", &["md", "markdown", "mdown", "txt"])
            .pick_file();
        if let Some(path) = file {
            self.open_path_in_window(window_id, path);
        }
    }

    fn open_path_in_window(&mut self, window_id: WindowId, path: PathBuf) {
        let path = canonical_path(&path);
        let loaded = match read_text(&path) {
            Ok(text) => Ok(text),
            Err(e) => Err(e.to_string()),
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
                Ok(text) => state.tabs.open_text(Some(path), &text),
                Err(message) => state.tabs.open_error(Some(path), message),
            };
            state.renderers.insert(tab_id, Renderer::new());
            if let Some(old) = placeholder {
                state.tabs.close(old);
                state.renderers.remove(&old);
            }
            state.update_title();
            state.request_redraw();
        }
        self.sync_watches();
    }

    fn handle_click(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, x: f32, y: f32) {
        let (hit, tab_id) = {
            let Some(state) = self.windows.get(&window_id) else {
                return;
            };
            let (width, _) = state.logical_size();
            let items = state.tab_items();
            let layout = TabBarLayout::compute(&items, width, state.tab_style);
            let hit = layout.hit_test(x, y);
            let index = match hit {
                TabHit::Tab(index) | TabHit::Close(index) => Some(index),
                TabHit::Background => None,
            };
            let tab_id = index.and_then(|index| state.tabs.ids().get(index).copied());
            (hit, tab_id)
        };
        let Some(tab_id) = tab_id else {
            return;
        };
        match hit {
            TabHit::Tab(_) => self.activate_tab(window_id, tab_id),
            TabHit::Close(_) => self.close_tab(event_loop, window_id, tab_id),
            TabHit::Background => {}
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
        if self.handle_command(event_loop, window_id, event.physical_key, modifiers) {
            return;
        }
        // Plain scrolling keys (Ctrl/Alt combinations are reserved).
        if modifiers.control_key() || modifiers.alt_key() || modifiers.super_key() {
            return;
        }
        let theme = self.theme;
        let Some(state) = self.windows.get_mut(&window_id) else {
            return;
        };
        let (_, content_h) = state.content_size();
        let line = theme.line_height_for(theme.base_font_size);
        match event.physical_key {
            PhysicalKey::Code(KeyCode::ArrowUp) => state.scroll_by(-line, &theme),
            PhysicalKey::Code(KeyCode::ArrowDown) => state.scroll_by(line, &theme),
            PhysicalKey::Code(KeyCode::PageUp) => state.scroll_by(-content_h, &theme),
            PhysicalKey::Code(KeyCode::PageDown) => state.scroll_by(content_h, &theme),
            PhysicalKey::Code(KeyCode::Home) => {
                if let Some(tab) = state.tabs.active_mut() {
                    tab.scroll_y = 0.0;
                }
            }
            PhysicalKey::Code(KeyCode::End) => {
                let max = state.max_scroll(&theme);
                if let Some(tab) = state.tabs.active_mut() {
                    tab.scroll_y = max;
                }
            }
            _ => return,
        }
        state.request_redraw();
    }

    /// Handle Ctrl/Cmd-based commands. Returns `true` when the key was used.
    fn handle_command(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        physical: PhysicalKey,
        modifiers: ModifiersState,
    ) -> bool {
        let command = modifiers.control_key() || modifiers.super_key();
        if !command {
            return false;
        }
        let PhysicalKey::Code(code) = physical else {
            return false;
        };
        match code {
            KeyCode::KeyN if modifiers.shift_key() => {
                self.new_window_for(event_loop, window_id);
            }
            KeyCode::KeyT => self.new_tab(window_id),
            KeyCode::KeyO => self.open_dialog(window_id),
            KeyCode::KeyW => self.close_active_tab(event_loop, window_id),
            KeyCode::Tab => self.switch_tab(window_id, !modifiers.shift_key()),
            KeyCode::Digit1 => self.select_tab(window_id, 0),
            KeyCode::Digit2 => self.select_tab(window_id, 1),
            KeyCode::Digit3 => self.select_tab(window_id, 2),
            KeyCode::Digit4 => self.select_tab(window_id, 3),
            KeyCode::Digit5 => self.select_tab(window_id, 4),
            KeyCode::Digit6 => self.select_tab(window_id, 5),
            KeyCode::Digit7 => self.select_tab(window_id, 6),
            KeyCode::Digit8 => self.select_tab(window_id, 7),
            KeyCode::Digit9 => self.select_tab(window_id, 8),
            _ => return false,
        }
        true
    }

    fn sync_watches(&mut self) {
        let mut dirs = HashSet::new();
        for state in self.windows.values() {
            for tab in state.tabs.tabs() {
                if tab.error.is_some() {
                    continue;
                }
                if let Some(parent) = tab.path.as_deref().and_then(Path::parent) {
                    dirs.insert(parent.to_path_buf());
                }
            }
        }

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
        for dir in add {
            if let Err(e) = watcher.watcher.watch(&dir, RecursiveMode::NonRecursive) {
                eprintln!("qmdv: failed to watch {}: {e}", dir.display());
            }
        }
        for dir in remove {
            watcher.watcher.unwatch(&dir).ok();
        }
        watcher.dirs = dirs;
    }

    fn on_file_changed(&mut self, path: PathBuf) {
        let is_open = self.windows.values().any(|state| {
            state
                .tabs
                .tabs()
                .iter()
                .any(|tab| tab.path.as_deref().is_some_and(|p| same_path(p, &path)))
        });
        if !is_open {
            return;
        }
        match read_text(&path) {
            Ok(text) => self.apply_reload(&path, &text),
            Err(_) => self.schedule_retry(path, 2),
        }
        self.sync_watches();
    }

    fn schedule_retry(&mut self, path: PathBuf, attempts_left: u8) {
        self.pending_reloads.push(PendingReload {
            path,
            due: Instant::now() + Duration::from_millis(250),
            attempts_left,
        });
    }

    fn apply_reload(&mut self, path: &Path, text: &str) {
        for state in self.windows.values_mut() {
            let ids: Vec<TabId> = state
                .tabs
                .tabs()
                .iter()
                .filter(|tab| tab.path.as_deref().is_some_and(|p| same_path(p, path)))
                .map(|tab| tab.id)
                .collect();
            let mut changed = false;
            for id in ids {
                if state.tabs.reload(id, text) {
                    if let Some(renderer) = state.renderers.get_mut(&id) {
                        renderer.reset();
                    }
                    changed = true;
                }
            }
            if changed {
                state.request_redraw();
            }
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
            match read_text(&pending.path) {
                Ok(text) => {
                    self.apply_reload(&pending.path, &text);
                    self.sync_watches();
                }
                Err(_) if pending.attempts_left > 0 => {
                    self.pending_reloads.push(PendingReload {
                        path: pending.path,
                        due: now + Duration::from_millis(250),
                        attempts_left: pending.attempts_left - 1,
                    });
                }
                Err(_) => {}
            }
        }
    }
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
        if self.create_window(event_loop, tabs, self.bench).is_none() && self.windows.is_empty() {
            event_loop.exit();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if !self.windows.contains_key(&id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.close_window(event_loop, id),
            WindowEvent::RedrawRequested => {
                self.redraw_window(id);
                if self.bench_finished {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.physical_w = size.width.max(1);
                    state.physical_h = size.height.max(1);
                    let theme = self.theme;
                    state.clamp_scroll(&theme);
                    state.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.scale = state.window.scale_factor() as f32;
                    let theme = self.theme;
                    state.clamp_scroll(&theme);
                    state.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.modifiers = modifiers.state();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.cursor = (position.x as f32, position.y as f32);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let logical = self.windows.get(&id).map(|state| {
                    let scale = state.scale.max(0.1);
                    (state.cursor.0 / scale, state.cursor.1 / scale)
                });
                if let Some((x, y)) = logical {
                    self.handle_click(event_loop, id, x, y);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let theme = self.theme;
                if let Some(state) = self.windows.get_mut(&id) {
                    let line = theme.line_height_for(theme.base_font_size);
                    // winit reports +Y for scrolling up; content must move down.
                    let dy = match delta {
                        MouseScrollDelta::LineDelta(_, y) => -y * line,
                        MouseScrollDelta::PixelDelta(pos) => -pos.y as f32 / state.scale.max(0.1),
                    };
                    state.scroll_by(dy, &theme);
                    state.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key(event_loop, id, event);
            }
            WindowEvent::DroppedFile(path) => self.open_path_in_window(id, path),
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::FileChanged(path) => self.on_file_changed(path),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.process_pending_reloads();
        if let Some(next) = self.pending_reloads.iter().map(|pending| pending.due).min() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}
