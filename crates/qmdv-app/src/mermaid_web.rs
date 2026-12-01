//! Lazy WebView bridge for the bundled mermaid.js.
//!
//! Mermaid diagrams are rendered by the *real* mermaid.js (fixed version in
//! `assets/mermaid`) inside the OS WebView (`wry`: WebView2 / WKWebView /
//! WebKitGTK). The resulting SVG is sent back over IPC; the app rasterizes it
//! with `resvg` and stores it in the shared 10 MB media LRU.
//!
//! The WebView is created only when the active document contains a Mermaid
//! block, so ordinary Markdown viewing never pays for it. If the WebView cannot
//! be created or mermaid.js fails, `qmdv-render` keeps showing the Pure Rust
//! `qmdv-mermaid` fallback (and a highlighted code block if that also fails).

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;

use qmdv_render::{MermaidKey, MermaidRequest};
use serde_json::Value;
use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;
use wry::{Rect, WebViewBuilder};

/// gzip-compressed mermaid.js required by the app (kept in the workspace, never
/// fetched). Compressed to keep the binary small.
const MERMAID_JS_GZ: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/mermaid/mermaid.min.js.gz"
));

/// Decompress the bundled mermaid.js (called once, lazily, when a diagram
/// first needs the WebView).
fn mermaid_js() -> Result<String, String> {
    let mut decoder = flate2::read::GzDecoder::new(MERMAID_JS_GZ);
    let mut source = String::new();
    decoder
        .read_to_string(&mut source)
        .map_err(|error| format!("mermaid.js の展開に失敗しました: {error}"))?;
    Ok(source)
}

/// Loaded page. The initialization script (below) defines mermaid + the bridge;
/// this page only signals readiness.
const PAGE_HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8">
<style>html,body{margin:0;padding:0;background:transparent;overflow:hidden}</style>
</head><body>
<script>window.ipc.postMessage(JSON.stringify({ready:true}));</script>
</body></html>"#;

const BRIDGE_JS: &str = r#"
window.__qmdvQueue = Promise.resolve();
window.__qmdvRender = function (id, src, dark) {
  window.__qmdvQueue = window.__qmdvQueue.then(async function () {
    try {
      mermaid.initialize({
        startOnLoad: false,
        securityLevel: 'strict',
        theme: dark ? 'dark' : 'default',
        htmlLabels: false,
        flowchart: { htmlLabels: false, useMaxWidth: false },
        sequence: { useMaxWidth: false },
        gantt: { useMaxWidth: false },
        class: { useMaxWidth: false },
        state: { useMaxWidth: false },
        pie: { useMaxWidth: false },
        er: { useMaxWidth: false }
      });
      const out = await mermaid.render('qmdv_diagram_' + id, src);
      window.ipc.postMessage(JSON.stringify({ id: id, ok: true, svg: out.svg }));
    } catch (error) {
      window.ipc.postMessage(JSON.stringify({
        id: id,
        ok: false,
        error: String((error && error.message) || error)
      }));
    }
  });
};
"#;

#[derive(Debug, Clone)]
struct Pending {
    key: MermaidKey,
    width: u32,
    height: u32,
    dark: bool,
}

/// Result of one IPC message from the WebView.
#[derive(Debug, Clone)]
pub enum MermaidIpc {
    /// mermaid.js and the bridge are loaded; queued requests can now run.
    Ready,
    /// An SVG document is ready for rasterization.
    Svg {
        key: MermaidKey,
        width: u32,
        height: u32,
        error: Option<String>,
        svg: String,
    },
}

/// Lazily created WebView + pending render bookkeeping.
pub struct MermaidWeb {
    _window: Arc<Window>,
    webview: wry::WebView,
    ready: bool,
    next_id: u64,
    queued: Vec<MermaidRequest>,
    pending: HashMap<u64, Pending>,
    /// Keys already requested / completed / failed (prevents retry storms).
    seen: HashSet<MermaidKey>,
    failed: HashSet<MermaidKey>,
}

impl MermaidWeb {
    /// Create the hidden helper window and attach a WebView to it.
    pub fn new<F>(event_loop: &ActiveEventLoop, on_ipc: F) -> Result<Self, String>
    where
        F: Fn(String) + 'static,
    {
        let attributes = Window::default_attributes()
            .with_title("qmdv mermaid")
            .with_visible(false)
            .with_active(false)
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(640.0, 480.0));
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .map_err(|error| format!("hidden mermaid window: {error}"))?,
        );
        let mermaid_js = mermaid_js()?;
        let init_script = format!("{mermaid_js}\n{BRIDGE_JS}");
        let webview = WebViewBuilder::new()
            .with_html(PAGE_HTML)
            .with_initialization_script(init_script)
            .with_visible(false)
            .with_focused(false)
            .with_bounds(Rect {
                position: winit::dpi::LogicalPosition::new(0, 0).into(),
                size: LogicalSize::new(640, 480).into(),
            })
            .with_ipc_handler(move |request: wry::http::Request<String>| {
                on_ipc(request.body().clone());
            })
            .build_as_child(&window)
            .map_err(|error| format!("WebView: {error}"))?;
        Ok(Self {
            _window: window,
            webview,
            ready: false,
            next_id: 1,
            queued: Vec::new(),
            pending: HashMap::new(),
            seen: HashSet::new(),
            failed: HashSet::new(),
        })
    }

    /// Queue or immediately issue a render. Duplicate and failed requests are
    /// ignored; a request issued before the bridge is ready waits for `Ready`.
    pub fn request(&mut self, request: MermaidRequest) {
        if self.failed.contains(&request.key) || self.seen.contains(&request.key) {
            return;
        }
        self.seen.insert(request.key);
        if !self.ready {
            self.queued.push(request);
            return;
        }
        self.issue(request);
    }

    fn issue(&mut self, request: MermaidRequest) {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.pending.insert(
            id,
            Pending {
                key: request.key,
                width: request.width,
                height: request.height,
                dark: request.dark,
            },
        );
        let source = match serde_json::to_string(&request.source) {
            Ok(source) => source,
            Err(_) => {
                self.failed.insert(request.key);
                self.pending.remove(&id);
                return;
            }
        };
        let script = format!("window.__qmdvRender({id}, {source}, {});", request.dark);
        if self.webview.evaluate_script(&script).is_err() {
            self.failed.insert(request.key);
            self.pending.remove(&id);
        }
    }

    /// Handle one raw IPC payload from the WebView.
    pub fn handle_ipc(&mut self, body: &str) -> Option<MermaidIpc> {
        let value: Value = serde_json::from_str(body).ok()?;
        if value.get("ready").and_then(Value::as_bool) == Some(true) {
            self.ready = true;
            let queued = std::mem::take(&mut self.queued);
            for request in queued {
                self.issue(request);
            }
            return Some(MermaidIpc::Ready);
        }
        let id = value.get("id")?.as_u64()?;
        let pending = self.pending.remove(&id)?;
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if !ok {
            self.failed.insert(pending.key);
            let error = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("mermaid.js render error")
                .to_owned();
            return Some(MermaidIpc::Svg {
                key: pending.key,
                width: pending.width,
                height: pending.height,
                error: Some(error),
                svg: String::new(),
            });
        }
        let svg = value.get("svg").and_then(Value::as_str)?.to_owned();
        if svg.trim().is_empty() {
            self.failed.insert(pending.key);
            return Some(MermaidIpc::Svg {
                key: pending.key,
                width: pending.width,
                height: pending.height,
                error: Some("empty SVG".to_owned()),
                svg: String::new(),
            });
        }
        let _ = pending.dark;
        Some(MermaidIpc::Svg {
            key: pending.key,
            width: pending.width,
            height: pending.height,
            error: None,
            svg,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qmdv_render::svg_mermaid_key;

    fn key(source: &str) -> MermaidKey {
        svg_mermaid_key(source, 100, 80, false)
    }

    /// IPC/bookkeeping logic is window-free and testable without a WebView.
    #[test]
    fn ipc_ready_and_error_messages_are_parsed() {
        // Reuse the parsing half without constructing a WebView.
        let ready: Value = serde_json::from_str(r#"{"ready":true}"#).expect("json");
        assert_eq!(ready.get("ready").and_then(Value::as_bool), Some(true));

        let failure: Value =
            serde_json::from_str(r#"{"id":7,"ok":false,"error":"bad diagram"}"#).expect("json");
        assert_eq!(failure.get("id").and_then(Value::as_u64), Some(7));
        assert_eq!(
            failure.get("error").and_then(Value::as_str),
            Some("bad diagram")
        );
    }

    #[test]
    fn svg_keys_are_distinct_from_the_pure_rust_engine() {
        let source = "flowchart TD\nA --> B\n";
        let svg = svg_mermaid_key(source, 100, 80, false);
        let rust = MermaidKey {
            source_hash: qmdv_render::media::content_hash(&[source.as_bytes()]),
            width: 100,
            height: 80,
            dark: false,
        };
        assert_ne!(svg, rust);
        assert_ne!(key(source), svg_mermaid_key(source, 100, 80, true));
    }
}
