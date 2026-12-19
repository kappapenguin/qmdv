//! qmdv-core: OS-independent document model for the qmdv viewer.
//!
//! This crate must remain window-free and testable without a display.
//! It will host the Markdown (GFM) document model, code-file line model,
//! directory tree, file watching abstraction, search and tab/window state.

pub mod chunks;
pub mod doc;
pub mod html;
pub mod lines;
pub mod links;
pub mod recent;
pub mod search;
pub mod settings;
pub mod tabs;
pub mod tree;
pub mod version;

/// Re-exported crate version string (from Cargo.toml).
pub use version::VERSION;

/// Whether a path has an image extension supported by the standalone viewer.
pub use tree::is_image_extension;

pub use doc::{toggle_task_checkbox, toggle_task_checkbox_bytes};
