//! Native file/folder dialogs, window icon loading, and path helpers.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use qmdv_core::tree::path_key as normalize_path_key;

/// Decode the embedded 256x256 brand icon for the window icon.
///
/// The PNG is decoded once per process; duplicated windows reuse the cached
/// RGBA pixels instead of paying for another PNG decode.
pub(crate) fn window_icon() -> Option<winit::window::Icon> {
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

pub(crate) fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    if normalize_path_key(a) == normalize_path_key(b) {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => normalize_path_key(&a) == normalize_path_key(&b),
        _ => false,
    }
}

/// Open the native file picker for Markdown, source code, images, or any file.
pub(crate) fn pick_open_file() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("ファイルを開く")
        .add_filter(
            "Markdown / Text",
            &["md", "markdown", "mdown", "mkd", "txt"],
        )
        .add_filter(
            "Source code",
            &[
                "rs", "toml", "json", "js", "ts", "py", "go", "c", "h", "cpp", "java", "sh", "ps1",
                "html", "css", "yaml", "yml", "ini", "cfg", "log",
            ],
        )
        .add_filter(
            "画像",
            &[
                "png", "jpg", "jpeg", "jfif", "webp", "gif", "apng", "svg", "bmp", "ico", "cur",
                "tif", "tiff", "avif", "heic", "heif", "tga", "qoi", "pnm", "ppm", "pgm", "pbm",
                "hdr", "exr", "dds",
            ],
        )
        // Extension-less files (`Makefile`, `LICENSE`, `.env`, …) and
        // unknown extensions must be selectable: the viewer classifies
        // them by content, not by a filter.
        .add_filter("すべてのファイル", &["*"])
        .pick_file()
}

/// Open the native folder picker for the sidebar directory root.
pub(crate) fn pick_open_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("フォルダを開く")
        .pick_folder()
}
