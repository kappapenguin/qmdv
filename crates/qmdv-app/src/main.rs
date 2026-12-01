//! qmdv application binary: a single-window, read-only Markdown viewer.

mod bench;

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

use qmdv_core::doc::Document;
use qmdv_render::{content_height, Renderer, Theme};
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
    let mut path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bench-startup" => {
                bench = true;
                path = args.get(i + 1).cloned();
                i += 2;
            }
            other => {
                path = Some(other.to_owned());
                i += 1;
            }
        }
    }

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
    Ok(qmdv_core::lines::LineSource::from_bytes(&bytes)
        .text()
        .to_owned())
}

struct App {
    window: Option<Arc<Window>>,
    context: Option<softbuffer::Context<Arc<Window>>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    renderer: Renderer,
    theme: Theme,
    doc: Document,
    scroll_y: f32,
    scale: f32,
    physical_w: u32,
    physical_h: u32,
    bench: bool,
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
            renderer: Renderer::new(),
            theme: Theme::light(),
            doc,
            scroll_y: 0.0,
            scale: 1.0,
            physical_w: 1,
            physical_h: 1,
            bench,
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

    fn max_scroll(&self) -> f32 {
        let (lw, lh) = self.logical_size();
        (content_height(&self.doc, lw, &self.theme) - lh).max(0.0)
    }

    fn set_scroll(&mut self, y: f32) {
        self.scroll_y = y.clamp(0.0, self.max_scroll());
    }

    fn scroll_by(&mut self, dy: f32) {
        self.set_scroll(self.scroll_y + dy);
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

        let Some(mut pixmap) = Pixmap::new(logical_w, logical_h) else {
            return;
        };
        if self.fonts_loaded {
            self.renderer
                .render(&self.doc, self.scroll_y, lw, lh, &mut pixmap, &self.theme);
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
        if let Err(e) = surface.resize(w, h) {
            eprintln!("qmdv: surface resize failed: {e}");
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };

        let data = pixmap.data();
        for (i, pixel) in buffer.iter_mut().enumerate() {
            let px = i % self.physical_w as usize;
            let py = i / self.physical_w as usize;
            let lx = ((px as f32) / scale) as usize % logical_w as usize;
            let ly = ((py as f32) / scale) as usize % logical_h as usize;
            let idx = (ly * logical_w as usize + lx) * 4;
            let r = data[idx];
            let g = data[idx + 1];
            let b = data[idx + 2];
            *pixel = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        }
        buffer.present().ok();

        if self.bench && !self.bench_finished {
            self.bench_finished = true;
            let elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.0;
            let rss = bench::process_rss_bytes();
            if rss == 0 {
                println!("startup: {elapsed_ms:.2} ms | RAM: N/A");
            } else {
                println!(
                    "startup: {elapsed_ms:.2} ms | RAM: {:.2} MB",
                    rss as f64 / 1_048_576.0
                );
            }
        }

        // Defer the (relatively expensive) system-font scan until after the
        // first frame, then redraw with text.
        if !self.fonts_loaded && !self.bench {
            self.renderer.fonts_mut().load_system_fonts();
            self.fonts_loaded = true;
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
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

        let context = softbuffer::Context::new(window.clone()).expect("softbuffer context");
        let surface =
            softbuffer::Surface::new(&context, window.clone()).expect("softbuffer surface");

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
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        y * self.theme.line_height_for(self.theme.base_font_size)
                    }
                    MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
                };
                self.scroll_by(dy);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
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
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }
}
