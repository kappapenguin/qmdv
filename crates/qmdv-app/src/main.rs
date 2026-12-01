//! qmdv application binary: a single-window, read-only Markdown viewer.

mod bench;

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

use qmdv_core::doc::Document;
use qmdv_render::{Fonts, Renderer, Theme};
use tiny_skia::Pixmap;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const USAGE: &str = "usage: qmdv <file.md> [--bench-startup <file.md>]";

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

    let source = match load_file(&path) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("qmdv: failed to read {path}: {e}");
            std::process::exit(1);
        }
    };
    let doc = Document::parse(&source);

    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("qmdv: failed to create event loop: {e}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = App::new(doc, bench, started);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("qmdv: event loop error: {e}");
        std::process::exit(1);
    }
}

fn load_file(path: &str) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    // `from_bytes_owned` + `into_text` avoids the extra full-text copy that a
    // `text().to_owned()` round-trip would introduce.
    Ok(qmdv_core::lines::LineSource::from_bytes_owned(bytes).into_text())
}

struct App {
    window: Option<Arc<Window>>,
    context: Option<softbuffer::Context<Arc<Window>>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    fonts: Fonts,
    renderer: Renderer,
    theme: Theme,
    doc: Document,
    scroll_y: f32,
    scale: f32,
    physical_w: u32,
    physical_h: u32,
    pixmap: Option<Pixmap>,
    surface_size: (u32, u32),
    bench: bool,
    bench_startup_ms: Option<f64>,
    bench_finished: bool,
    started: Instant,
    fonts_loaded: bool,
}

impl App {
    fn new(doc: Document, bench: bool, started: Instant) -> Self {
        Self {
            window: None,
            context: None,
            surface: None,
            fonts: Fonts::new(),
            renderer: Renderer::new(),
            theme: Theme::light(),
            doc,
            scroll_y: 0.0,
            scale: 1.0,
            physical_w: 1,
            physical_h: 1,
            pixmap: None,
            surface_size: (0, 0),
            bench,
            bench_startup_ms: None,
            bench_finished: false,
            started,
            fonts_loaded: false,
        }
    }

    fn logical_size(&self) -> (f32, f32) {
        let scale = self.scale.max(0.1);
        (
            self.physical_w as f32 / scale,
            self.physical_h as f32 / scale,
        )
    }

    fn max_scroll(&mut self) -> f32 {
        let (lw, lh) = self.logical_size();
        (self.renderer.total_height(&self.doc, lw, &self.theme) - lh).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        let max = self.max_scroll();
        self.scroll_y = self.scroll_y.clamp(0.0, max);
    }

    fn set_scroll(&mut self, y: f32) {
        let max = self.max_scroll();
        self.scroll_y = y.clamp(0.0, max);
    }

    fn scroll_by(&mut self, dy: f32) {
        self.set_scroll(self.scroll_y + dy);
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn redraw(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        let scale = window.scale_factor() as f32;
        let size = window.inner_size();
        self.scale = scale;
        self.physical_w = size.width.max(1);
        self.physical_h = size.height.max(1);

        let (lw, lh) = self.logical_size();
        let logical_w = lw.ceil().max(1.0) as u32;
        let logical_h = lh.ceil().max(1.0) as u32;

        // Re-clamp after resize / scale changes or new measurements.
        self.clamp_scroll();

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

        if self.fonts_loaded {
            self.renderer.render(
                &mut self.fonts,
                qmdv_render::Frame {
                    doc: &self.doc,
                    scroll_y: self.scroll_y,
                    width: lw,
                    height: lh,
                    pixmap,
                    theme: &self.theme,
                },
            );
        } else {
            pixmap.fill(tiny_skia::Color::from_rgba8(
                self.theme.background.r,
                self.theme.background.g,
                self.theme.background.b,
                self.theme.background.a,
            ));
        }

        let Some(surface) = &mut self.surface else {
            return;
        };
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
        let before = self.scroll_y;
        self.clamp_scroll();
        if (before - self.scroll_y).abs() > 0.01 {
            self.request_redraw();
        }

        if self.bench {
            let elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.0;
            if !self.fonts_loaded {
                // First frame: background only. Record it, load fonts, then
                // draw text on the next frame.
                self.bench_startup_ms = Some(elapsed_ms);
                self.fonts.load_system_fonts();
                self.fonts_loaded = true;
                self.renderer.reset();
                self.request_redraw();
            } else if !self.bench_finished {
                self.bench_finished = true;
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
        } else if !self.fonts_loaded {
            // Defer the (relatively expensive) system-font scan until after
            // the first frame, then redraw with text.
            self.fonts.load_system_fonts();
            self.fonts_loaded = true;
            self.renderer.reset();
            self.request_redraw();
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // The benchmark window must be mapped: hidden windows do not receive
        // `RedrawRequested` on all platforms (Windows in particular), which
        // would stall the measurement.
        let attrs = Window::default_attributes().with_title("qmdv");
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("qmdv: failed to create window: {e}");
                event_loop.exit();
                return;
            }
        };
        self.scale = window.scale_factor() as f32;
        let size = window.inner_size();
        self.physical_w = size.width.max(1);
        self.physical_h = size.height.max(1);

        let context = match softbuffer::Context::new(window.clone()) {
            Ok(context) => context,
            Err(e) => {
                eprintln!("qmdv: failed to create softbuffer context: {e}");
                event_loop.exit();
                return;
            }
        };
        let surface = match softbuffer::Surface::new(&context, window.clone()) {
            Ok(surface) => surface,
            Err(e) => {
                eprintln!("qmdv: failed to create softbuffer surface: {e}");
                event_loop.exit();
                return;
            }
        };

        self.context = Some(context);
        self.surface = Some(surface);
        self.window = Some(window.clone());
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window.as_ref().map(|w| w.id()) != Some(id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                self.redraw();
                if self.bench_finished {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                self.physical_w = size.width.max(1);
                self.physical_h = size.height.max(1);
                self.clamp_scroll();
                self.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(window) = &self.window {
                    self.scale = window.scale_factor() as f32;
                }
                self.clamp_scroll();
                self.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let line = self.theme.line_height_for(self.theme.base_font_size);
                // winit reports +Y for scrolling up; content must move down.
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y * line,
                    MouseScrollDelta::PixelDelta(pos) => -pos.y as f32 / self.scale.max(0.1),
                };
                self.scroll_by(dy);
                self.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let (_, lh) = self.logical_size();
                let line = self.theme.line_height_for(self.theme.base_font_size);
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::ArrowUp) => self.scroll_by(-line),
                    PhysicalKey::Code(KeyCode::ArrowDown) => self.scroll_by(line),
                    PhysicalKey::Code(KeyCode::PageUp) => self.scroll_by(-lh),
                    PhysicalKey::Code(KeyCode::PageDown) => self.scroll_by(lh),
                    PhysicalKey::Code(KeyCode::Home) => self.set_scroll(0.0),
                    PhysicalKey::Code(KeyCode::End) => self.set_scroll(f32::MAX),
                    _ => return,
                }
                self.request_redraw();
            }
            _ => {}
        }
    }
}
