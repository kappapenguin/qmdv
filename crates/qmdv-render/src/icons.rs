//! Embedded SVG icons (Lucide 1.85.0, ISC) rasterized on demand.
//!
//! The SVG sources are [`include_str!`]-embedded so the UI never touches the
//! filesystem or the network. Each icon is rasterized once per
//! `(icon, pixel size, color)` into a small thread-local cache and then
//! composited (premultiplied source-over) onto the target [`CanvasMut`].
//!
//! Icons are authored on a 24×24 viewBox with `stroke="currentColor"`; the
//! `currentColor` token is replaced with the requested [`Color`] before
//! parsing.

use std::cell::RefCell;
use std::collections::HashMap;

use tiny_skia::Pixmap;

use crate::canvas::CanvasMut;
use crate::theme::Color;

const FILE_TEXT: &str = include_str!("../../../assets/icons/file-text.svg");
const FOLDER_OPEN: &str = include_str!("../../../assets/icons/folder-open.svg");
const COPY_PLUS: &str = include_str!("../../../assets/icons/copy-plus.svg");
const SETTINGS: &str = include_str!("../../../assets/icons/settings.svg");
const PANEL_LEFT_CLOSE: &str = include_str!("../../../assets/icons/panel-left-close.svg");
const PANEL_LEFT_OPEN: &str = include_str!("../../../assets/icons/panel-left-open.svg");
const CHEVRON_UP: &str = include_str!("../../../assets/icons/chevron-up.svg");
const CHEVRON_DOWN: &str = include_str!("../../../assets/icons/chevron-down.svg");
const X: &str = include_str!("../../../assets/icons/x.svg");
const COPY: &str = include_str!("../../../assets/icons/copy.svg");
const CHECK: &str = include_str!("../../../assets/icons/check.svg");

/// An embedded UI icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    FileText,
    FolderOpen,
    CopyPlus,
    Settings,
    PanelLeftClose,
    PanelLeftOpen,
    ChevronUp,
    ChevronDown,
    Close,
    Copy,
    Check,
}

impl Icon {
    /// Every embedded icon (used by tests and icon pickers).
    pub const ALL: [Icon; 11] = [
        Icon::FileText,
        Icon::FolderOpen,
        Icon::CopyPlus,
        Icon::Settings,
        Icon::PanelLeftClose,
        Icon::PanelLeftOpen,
        Icon::ChevronUp,
        Icon::ChevronDown,
        Icon::Close,
        Icon::Copy,
        Icon::Check,
    ];

    fn svg(self) -> &'static str {
        match self {
            Icon::FileText => FILE_TEXT,
            Icon::FolderOpen => FOLDER_OPEN,
            Icon::CopyPlus => COPY_PLUS,
            Icon::Settings => SETTINGS,
            Icon::PanelLeftClose => PANEL_LEFT_CLOSE,
            Icon::PanelLeftOpen => PANEL_LEFT_OPEN,
            Icon::ChevronUp => CHEVRON_UP,
            Icon::ChevronDown => CHEVRON_DOWN,
            Icon::Close => X,
            Icon::Copy => COPY,
            Icon::Check => CHECK,
        }
    }
}

thread_local! {
    /// Rasterized icons keyed by `(icon, pixel size, packed RGBA color)`.
    static ICON_CACHE: RefCell<HashMap<(Icon, u32, u32), Pixmap>> =
        RefCell::new(HashMap::new());
}

/// Maximum number of cached icon rasters before the cache is flushed.
const MAX_ICON_CACHE: usize = 64;

/// Smallest / largest rasterized icon size in logical pixels.
const MIN_ICON_SIZE: f32 = 8.0;
const MAX_ICON_SIZE: f32 = 256.0;

/// Draw `icon` at `(x, y)` with a square `size` in logical pixels.
///
/// Non-finite or non-positive sizes are a no-op. Sizes are clamped to
/// `8..=256` pixels. The icon is clipped to the target canvas bounds, so
/// drawing at an edge is safe.
pub fn draw_icon(canvas: &mut CanvasMut<'_>, icon: Icon, x: f32, y: f32, size: f32, color: Color) {
    if !size.is_finite() || size <= 0.0 || !x.is_finite() || !y.is_finite() {
        return;
    }
    let size = size.clamp(MIN_ICON_SIZE, MAX_ICON_SIZE);
    let pixels = size.round().clamp(MIN_ICON_SIZE, MAX_ICON_SIZE) as u32;
    if pixels == 0 {
        return;
    }
    let packed = pack_color(color);
    let dx = x.round() as i32;
    let dy = y.round() as i32;
    with_cached_raster(icon, pixels, packed, |raster| {
        let data = raster.data();
        let stride = pixels as usize * 4;
        for oy in 0..pixels as i32 {
            let row = oy as usize * stride;
            for ox in 0..pixels as i32 {
                let index = row + ox as usize * 4;
                let alpha = data[index + 3];
                if alpha == 0 {
                    continue;
                }
                // The cache holds premultiplied RGBA from tiny-skia.
                canvas.blend_premultiplied(
                    dx + ox,
                    dy + oy,
                    [data[index], data[index + 1], data[index + 2], alpha],
                );
            }
        }
    });
}

/// Pack straight RGBA into a `u32` cache key (alpha is ignored: Lucide icons
/// are opaque strokes).
fn pack_color(color: Color) -> u32 {
    (u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)
}

/// Run `f` with the cached raster, rasterizing and caching it on first use.
fn with_cached_raster<R>(
    icon: Icon,
    pixels: u32,
    packed: u32,
    f: impl FnOnce(tiny_skia::PixmapRef<'_>) -> R,
) -> R {
    ICON_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (icon, pixels, packed);
        if !cache.contains_key(&key) {
            if cache.len() >= MAX_ICON_CACHE {
                cache.clear();
            }
            let raster = rasterize(icon, pixels, packed)
                .unwrap_or_else(|| Pixmap::new(1, 1).expect("1x1 pixmap"));
            cache.insert(key, raster);
        }
        let raster = cache.get(&key).expect("inserted above");
        f(raster.as_ref())
    })
}

/// Parse `currentColor`-substituted SVG and rasterize it at `pixels` square.
fn rasterize(icon: Icon, pixels: u32, packed: u32) -> Option<Pixmap> {
    let r = (packed >> 16) & 0xff;
    let g = (packed >> 8) & 0xff;
    let b = packed & 0xff;
    // `#rrggbb` is the same length as `currentColor`? No: build a fresh string.
    let svg = icon
        .svg()
        .replace("currentColor", &format!("#{r:02x}{g:02x}{b:02x}"));
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    // resvg re-exports its own tiny-skia (0.11) build; rasterize there and copy
    // the premultiplied RGBA buffer into the crate's tiny-skia 0.12 pixmap.
    let mut source = resvg::tiny_skia::Pixmap::new(pixels, pixels)?;
    let scale = pixels as f32 / 24.0;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut source.as_mut(),
    );
    let data = source.take();
    let mut raster = Pixmap::new(pixels, pixels)?;
    raster.data_mut().copy_from_slice(&data);
    Some(raster)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;

    fn transparent_pixels(canvas: &Canvas) -> usize {
        canvas
            .pixels()
            .iter()
            .filter(|&&pixel| pixel != Color::rgb(255, 255, 255).to_xrgb())
            .count()
    }

    fn white(width: u32, height: u32) -> Canvas {
        let mut canvas = Canvas::new(width, height);
        canvas.fill(Color::rgb(255, 255, 255));
        canvas
    }

    #[test]
    fn every_icon_rasterizes_at_16_and_32_pixels() {
        for icon in Icon::ALL {
            for size in [16.0, 32.0] {
                let mut canvas = Canvas::new(64, 64);
                draw_icon(
                    &mut canvas.as_mut(),
                    icon,
                    4.0,
                    4.0,
                    size,
                    Color::rgb(0x1f, 0x23, 0x28),
                );
                let painted = transparent_pixels(&canvas);
                assert!(
                    painted > 0,
                    "{icon:?} at {size}px produced no opaque pixels"
                );
            }
        }
    }

    #[test]
    fn color_changes_the_rasterized_pixels() {
        let mut red = white(32, 32);
        draw_icon(
            &mut red.as_mut(),
            Icon::FileText,
            4.0,
            4.0,
            16.0,
            Color::rgb(255, 0, 0),
        );
        let mut blue = white(32, 32);
        draw_icon(
            &mut blue.as_mut(),
            Icon::FileText,
            4.0,
            4.0,
            16.0,
            Color::rgb(0, 0, 255),
        );
        assert_ne!(red.pixels(), blue.pixels());
    }

    #[test]
    fn invalid_sizes_are_a_no_op() {
        for size in [0.0f32, -4.0, f32::NAN, f32::INFINITY] {
            let mut canvas = white(16, 16);
            let before = canvas.pixels().to_vec();
            draw_icon(
                &mut canvas.as_mut(),
                Icon::Check,
                0.0,
                0.0,
                size,
                Color::rgb(0, 0, 0),
            );
            assert_eq!(canvas.pixels(), before, "size {size} painted pixels");
        }
    }

    #[test]
    fn drawing_at_an_edge_clips_without_panicking() {
        let mut canvas = white(32, 32);
        // Partially off every edge, plus fully outside.
        for (x, y) in [(-20.0, -20.0), (30.0, 30.0), (100.0, 100.0), (-1.0, 5.0)] {
            draw_icon(
                &mut canvas.as_mut(),
                Icon::PanelLeftClose,
                x,
                y,
                32.0,
                Color::rgb(0, 0, 0),
            );
        }
        // Still a valid canvas.
        assert_eq!(canvas.width(), 32);
    }
}
