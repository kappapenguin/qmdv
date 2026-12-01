//! qmdv-android: the Android front-end of qmdv.
//!
//! The crate is split in two layers:
//!
//! * [`html_render`] is completely OS independent. It turns the shared
//!   `qmdv-core` document model into the GitHub-compatible HTML that the
//!   Android WebView displays, and is unit tested on the host.
//! * [`jni_bridge`] (Android only) exposes the renderer to
//!   `dev.qmdv.app.NativeBridge`. It never lets a Rust panic cross the FFI
//!   boundary and always answers with a well-formed result.
//!
//! Mermaid and KaTeX are *not* bundled here: the Kotlin/Gradle app copies the
//! pinned `assets/mermaid` and `assets/katex` files into the APK and loads them
//! from the local `WebViewAssetLoader`, so everything stays offline.

pub mod html_render;

pub use html_render::{
    is_binary_bytes, is_markdown_filename, render_code, render_markdown, render_markdown_json,
    version, RenderResult, TocItem,
};

#[cfg(target_os = "android")]
mod jni_bridge;
