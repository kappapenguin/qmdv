//! Standalone image viewer: fit-to-window geometry, zoom/pan and drawing.
//!
//! The viewer is deliberately UI-only: decoding goes through [`crate::media`]
//! and the shared 10 MB LRU cache, while this module computes the displayed
//! rectangle (aspect-preserving, centred, pannable when zoomed) and paints the
//! checkerboard backing, decoded pixels and a compact info label.

use crate::Rect;
use crate::canvas::CanvasMut;
use crate::draw::{Clip, blit_image_at, fill_rect};
use crate::fonts::Fonts;
use crate::image_cache::DecodedImage;
use crate::theme::{Color, Theme};
use crate::ui::{UiText, draw_text, estimate_text_width};

/// Zoom range for the standalone image viewer (`1.0` = fit to window).
pub const IMAGE_ZOOM_MIN: f32 = 0.25;
pub const IMAGE_ZOOM_MAX: f32 = 8.0;
/// Zoom step for Ctrl++ / Ctrl+- in the image viewer.
pub const IMAGE_ZOOM_STEP: f32 = 0.25;
/// Decode target budget in pixels (RGBA = 4 bytes/pixel, so 2 MP ≈ 8 MB),
/// keeping a single standalone image inside the shared 10 MB LRU budget.
pub const IMAGE_MAX_DECODE_PIXELS: u64 = 2_000_000;
/// Largest decoded side (matches the media decoder's dimension bound).
pub const IMAGE_MAX_DECODE_SIDE: u64 = 20_000;
/// Checkerboard square size in logical pixels (scaled with the theme).
const CHECKER_SIZE: f32 = 8.0;

/// Clamp a zoom factor into the supported range (`NaN` becomes `1.0`).
pub fn clamp_image_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    zoom.clamp(IMAGE_ZOOM_MIN, IMAGE_ZOOM_MAX)
}

/// Zoom after a `zoom_in` (`1`) / `zoom_out` (`-1`) / `reset` (`0`) command.
///
/// Values snap to [`IMAGE_ZOOM_STEP`] increments so repeated key presses are
/// deterministic.
pub fn zoom_for_command(zoom: f32, command: i32) -> f32 {
    let current = clamp_image_zoom(zoom);
    if command == 0 {
        return 1.0;
    }
    let delta = if command > 0 {
        IMAGE_ZOOM_STEP
    } else {
        -IMAGE_ZOOM_STEP
    };
    let next = (current + delta).clamp(IMAGE_ZOOM_MIN, IMAGE_ZOOM_MAX);
    ((next / IMAGE_ZOOM_STEP).round() * IMAGE_ZOOM_STEP).clamp(IMAGE_ZOOM_MIN, IMAGE_ZOOM_MAX)
}

/// Computed layout of one standalone image inside the body viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageView {
    /// Body viewport in device pixels.
    pub viewport: Rect,
    /// Natural (source) pixel dimensions.
    pub natural: (u32, u32),
    /// User zoom factor: `1.0` = fit to the viewport.
    pub zoom: f32,
    /// Scale from natural pixels to device pixels at `zoom = 1.0`.
    pub fit_scale: f32,
    /// Total scale from natural pixels to device pixels.
    pub scale: f32,
    /// Displayed image rectangle in device pixels (may extend past the viewport).
    pub display: Rect,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub max_scroll_x: f32,
    pub max_scroll_y: f32,
}

impl ImageView {
    /// Fit `natural` into `viewport` at `zoom`, applying horizontal/vertical
    /// pan offsets (clamped to the overflow).
    pub fn compute(
        viewport: Rect,
        natural: (u32, u32),
        zoom: f32,
        scroll_x: f32,
        scroll_y: f32,
    ) -> Self {
        let vw = if viewport.width.is_finite() {
            viewport.width.max(0.0)
        } else {
            0.0
        };
        let vh = if viewport.height.is_finite() {
            viewport.height.max(0.0)
        } else {
            0.0
        };
        let viewport = Rect::new(viewport.x, viewport.y, vw, vh);
        let natural = (natural.0.max(1), natural.1.max(1));
        let zoom = clamp_image_zoom(zoom);
        let nw = natural.0 as f32;
        let nh = natural.1 as f32;
        // Fit without upscaling: small images stay crisp at natural size while
        // larger images shrink to fit the viewport.
        let fit_scale = if vw > 0.0 && vh > 0.0 {
            (vw / nw).min(vh / nh).min(1.0)
        } else {
            0.0
        };
        let scale = fit_scale * zoom;
        let display_w = nw * scale;
        let display_h = nh * scale;
        let max_scroll_x = (display_w - vw).max(0.0);
        let max_scroll_y = (display_h - vh).max(0.0);
        let sx = if scroll_x.is_finite() {
            scroll_x.clamp(0.0, max_scroll_x)
        } else {
            0.0
        };
        let sy = if scroll_y.is_finite() {
            scroll_y.clamp(0.0, max_scroll_y)
        } else {
            0.0
        };
        let x = if max_scroll_x > 0.0 {
            viewport.x - sx
        } else {
            viewport.x + (vw - display_w) * 0.5
        };
        let y = if max_scroll_y > 0.0 {
            viewport.y - sy
        } else {
            viewport.y + (vh - display_h) * 0.5
        };
        Self {
            viewport,
            natural,
            zoom,
            fit_scale,
            scale,
            display: Rect::new(x, y, display_w, display_h),
            scroll_x: sx,
            scroll_y: sy,
            max_scroll_x,
            max_scroll_y,
        }
    }

    /// Zoom percentage shown in the info label (`100%` = fit).
    pub fn zoom_percent(&self) -> i32 {
        (self.zoom * 100.0).round() as i32
    }

    /// Decode target in pixels: the displayed size, capped so the decoded
    /// raster stays within the shared 10 MB cache budget. When capped, the
    /// raster is scaled up smoothly at draw time.
    pub fn decode_target(&self) -> (u32, u32) {
        let mut width = self.display.width.max(1.0).ceil() as u64;
        let mut height = self.display.height.max(1.0).ceil() as u64;
        width = width.clamp(1, IMAGE_MAX_DECODE_SIDE);
        height = height.clamp(1, IMAGE_MAX_DECODE_SIDE);
        // Keep the aspect ratio when one side was clamped.
        let display_w = self.display.width.max(1.0) as f64;
        let display_h = self.display.height.max(1.0) as f64;
        if width as f64 / display_w < height as f64 / display_h {
            height = ((width as f64 * display_h / display_w).round() as u64).max(1);
        } else if height as f64 / display_h < width as f64 / display_w {
            width = ((height as f64 * display_w / display_h).round() as u64).max(1);
        }
        let pixels = width.saturating_mul(height);
        if pixels > IMAGE_MAX_DECODE_PIXELS {
            let factor = (IMAGE_MAX_DECODE_PIXELS as f64 / pixels as f64).sqrt();
            width = ((width as f64 * factor).floor() as u64).max(1);
            height = ((height as f64 * factor).floor() as u64).max(1);
            // Guard against floating-point rounding pushing the product a few
            // pixels over the budget.
            while width.saturating_mul(height) > IMAGE_MAX_DECODE_PIXELS {
                if width >= height && width > 1 {
                    width -= 1;
                } else if height > 1 {
                    height -= 1;
                } else {
                    break;
                }
            }
        }
        (width as u32, height as u32)
    }
}

/// Draw the standalone image view inside `view.viewport` (frame 0 for
/// animations; use [`draw_image_view_at`] for animated playback).
///
/// * `image` — decoded pixels, when available.
/// * `error` — decode/probe error; shown as a clear message instead of pixels.
pub fn draw_image_view(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    view: &ImageView,
    image: Option<&DecodedImage>,
    error: Option<&str>,
    theme: &Theme,
) {
    draw_image_view_at(fonts, canvas, view, image, error, theme, 0);
}

/// Draw the standalone image view selecting animation frames at `anim_elapsed_ms`.
pub fn draw_image_view_at(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    view: &ImageView,
    image: Option<&DecodedImage>,
    error: Option<&str>,
    theme: &Theme,
    anim_elapsed_ms: u64,
) {
    let viewport = view.viewport;
    if viewport.width <= 0.0 || viewport.height <= 0.0 {
        return;
    }
    let clip = Clip::from_rect(viewport, canvas);
    fill_rect(
        canvas,
        viewport.x,
        viewport.y,
        viewport.width,
        viewport.height,
        theme.background,
        &clip,
    );

    let font_size = (theme.base_font_size * 0.95).max(11.0);
    if let Some(message) = error {
        draw_centered_lines(
            fonts,
            canvas,
            viewport,
            &format!("画像を表示できません: {message}"),
            font_size,
            theme.tab_error,
        );
        return;
    }

    if let Some(decoded) = image {
        draw_checkerboard(canvas, view, theme);
        blit_image_at(
            canvas,
            decoded,
            anim_elapsed_ms,
            view.display.x,
            view.display.y,
            view.display.width,
            view.display.height,
            &clip,
        );
    } else {
        draw_centered_lines(
            fonts,
            canvas,
            viewport,
            "画像を読み込み中…",
            font_size,
            theme.sidebar_dir,
        );
    }

    // Compact info label at the bottom-right: natural dimensions + zoom %.
    draw_info_label(fonts, canvas, view, theme, font_size);
}

/// Subtle checkerboard behind transparent pixels, clipped to the viewport and
/// the displayed image rectangle.
///
/// The x cell runs are computed once and each canvas scanline is filled with
/// row-wide slices instead of issuing one `fill_rect` call per cell (which
/// would be tens of thousands of calls per 1080p/4K frame).
fn draw_checkerboard(canvas: &mut CanvasMut<'_>, view: &ImageView, theme: &Theme) {
    let area = intersect(view.viewport, view.display);
    if area.width <= 0.0 || area.height <= 0.0 {
        return;
    }
    let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
    let cell = (CHECKER_SIZE * scale).max(2.0);
    let left = area.x.floor().max(0.0) as i32;
    let top = area.y.floor().max(0.0) as i32;
    let right = (area.x + area.width).ceil().min(canvas.width() as f32) as i32;
    let bottom = (area.y + area.height).ceil().min(canvas.height() as f32) as i32;
    if left >= right || top >= bottom {
        return;
    }
    let area_right = area.x + area.width;
    let area_bottom = area.y + area.height;
    let bg = theme.background.to_xrgb();
    let alt = theme.code_bg.to_xrgb();
    // Column runs relative to their cell X parity: `columns[0]` is used for
    // even cell rows and `columns[1]` for odd cell rows.
    let mut columns: [Vec<(usize, usize, u32)>; 2] = [Vec::new(), Vec::new()];
    let mut px = left;
    while px < right {
        let cell_x = ((px as f32 - view.display.x) / cell).floor();
        let next_x = (view.display.x + (cell_x + 1.0) * cell).min(area_right);
        let x_end = (next_x.ceil() as i32).min(right).max(px + 1);
        let odd = (cell_x as i64).rem_euclid(2) == 1;
        columns[0].push((px as usize, x_end as usize, if odd { alt } else { bg }));
        columns[1].push((px as usize, x_end as usize, if odd { bg } else { alt }));
        px = x_end;
    }
    let mut py = top;
    while py < bottom {
        let cell_y = ((py as f32 - view.display.y) / cell).floor();
        let next_y = (view.display.y + (cell_y + 1.0) * cell).min(area_bottom);
        let y_end = (next_y.ceil() as i32).min(bottom).max(py + 1);
        let runs = &columns[(cell_y as i64).rem_euclid(2) as usize];
        for yy in py..y_end {
            let row = canvas.row_mut(yy as u32);
            for &(x0, x1, pixel) in runs {
                row[x0..x1].fill(pixel);
            }
        }
        py = y_end;
    }
}

fn draw_info_label(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    view: &ImageView,
    theme: &Theme,
    font_size: f32,
) {
    let text = format!(
        "{} × {}  {}%",
        view.natural.0,
        view.natural.1,
        view.zoom_percent()
    );
    let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
    let pad_x = 8.0 * scale;
    let pad_y = 4.0 * scale;
    let line_height = (font_size * 1.3).max(1.0);
    let width = (estimate_text_width(&text, font_size) + pad_x * 2.0).min(view.viewport.width);
    let height = (line_height + pad_y * 2.0).min(view.viewport.height);
    let margin = 8.0 * scale;
    let x = (view.viewport.x + view.viewport.width - width - margin)
        .max(view.viewport.x)
        .min(view.viewport.x + view.viewport.width - width);
    let y = (view.viewport.y + view.viewport.height - height - margin)
        .max(view.viewport.y)
        .min(view.viewport.y + view.viewport.height - height);
    let rect = Rect::new(x, y, width, height);
    let clip = Clip::from_rect(view.viewport, canvas);
    fill_rect(
        canvas,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        theme.menu_bg,
        &clip,
    );
    let border = 1.0 * scale;
    fill_rect(
        canvas,
        rect.x,
        rect.y,
        rect.width,
        border,
        theme.menu_border,
        &clip,
    );
    fill_rect(
        canvas,
        rect.x,
        rect.y + rect.height - border,
        rect.width,
        border,
        theme.menu_border,
        &clip,
    );
    fill_rect(
        canvas,
        rect.x,
        rect.y,
        border,
        rect.height,
        theme.menu_border,
        &clip,
    );
    fill_rect(
        canvas,
        rect.x + rect.width - border,
        rect.y,
        border,
        rect.height,
        theme.menu_border,
        &clip,
    );
    draw_text(
        fonts,
        canvas,
        UiText {
            text: &text,
            x: rect.x + pad_x,
            y: rect.y + pad_y,
            font_size,
            color: theme.menu_text,
            clip: Rect::new(
                rect.x + pad_x,
                rect.y + pad_y,
                (rect.width - pad_x * 2.0).max(1.0),
                line_height,
            ),
        },
    );
}

fn draw_centered_lines(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    area: Rect,
    message: &str,
    font_size: f32,
    color: Color,
) {
    let line_height = (font_size * 1.4).max(1.0);
    let max_width = (area.width - 32.0).max(font_size * 4.0);
    let lines = wrap_by_width(message, font_size, max_width);
    let total_height = lines.len() as f32 * line_height;
    let mut y = area.y + (area.height - total_height) * 0.5;
    for line in &lines {
        let width = estimate_text_width(line, font_size).min(area.width);
        let x = area.x + (area.width - width) * 0.5;
        draw_text(
            fonts,
            canvas,
            UiText {
                text: line,
                x,
                y,
                font_size,
                color,
                clip: Rect::new(x, y, width.max(1.0), line_height),
            },
        );
        y += line_height;
    }
}

fn wrap_by_width(text: &str, font_size: f32, max_width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        for ch in paragraph.chars() {
            let candidate_width = estimate_text_width(&current, font_size);
            let char_width = estimate_text_width(&ch.to_string(), font_size);
            if !current.is_empty() && candidate_width + char_width > max_width {
                lines.push(std::mem::take(&mut current));
            }
            current.push(ch);
        }
        lines.push(current);
    }
    lines
}

fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;

    fn decoded(width: u32, height: u32, rgba: [u8; 4]) -> DecodedImage {
        let pixels = rgba
            .iter()
            .copied()
            .cycle()
            .take(width as usize * height as usize * 4)
            .collect();
        DecodedImage::new(width, height, pixels).expect("decoded image")
    }

    #[test]
    fn fit_preserves_aspect_ratio_and_centres() {
        let view = ImageView::compute(Rect::new(0.0, 0.0, 400.0, 300.0), (800, 400), 1.0, 0.0, 0.0);
        assert!((view.fit_scale - 0.5).abs() < 1e-6);
        assert!((view.display.width - 400.0).abs() < 1e-4);
        assert!((view.display.height - 200.0).abs() < 1e-4);
        assert_eq!(view.max_scroll_x, 0.0);
        assert_eq!(view.max_scroll_y, 0.0);
        assert!((view.display.x - 0.0).abs() < 1e-4);
        assert!((view.display.y - 50.0).abs() < 1e-4);
        assert_eq!(view.zoom_percent(), 100);
    }

    #[test]
    fn small_images_are_not_upscaled_past_natural_size() {
        let view = ImageView::compute(Rect::new(0.0, 0.0, 400.0, 300.0), (40, 20), 1.0, 0.0, 0.0);
        assert!((view.fit_scale - 1.0).abs() < 1e-6);
        assert!((view.display.width - 40.0).abs() < 1e-4);
        assert!((view.display.height - 20.0).abs() < 1e-4);
        // Centred in the viewport.
        assert!((view.display.x - 180.0).abs() < 1e-4);
        assert!((view.display.y - 140.0).abs() < 1e-4);
    }

    #[test]
    fn zoomed_images_expose_scroll_and_pan_ranges() {
        let viewport = Rect::new(10.0, 20.0, 400.0, 300.0);
        let zoomed = ImageView::compute(viewport, (800, 400), 2.0, 10_000.0, 10_000.0);
        assert!((zoomed.display.width - 800.0).abs() < 1e-3);
        assert!((zoomed.display.height - 400.0).abs() < 1e-3);
        assert!((zoomed.max_scroll_x - 400.0).abs() < 1e-3);
        assert!((zoomed.max_scroll_y - 100.0).abs() < 1e-3);
        // Pan is clamped and moves the image opposite to the scroll offset.
        assert!((zoomed.scroll_x - 400.0).abs() < 1e-3);
        assert!((zoomed.scroll_y - 100.0).abs() < 1e-3);
        assert!((zoomed.display.x - (10.0 - 400.0)).abs() < 1e-3);
        assert!((zoomed.display.y - (20.0 - 100.0)).abs() < 1e-3);

        let negative = ImageView::compute(viewport, (800, 400), 2.0, -50.0, f32::NAN);
        assert_eq!(negative.scroll_x, 0.0);
        assert_eq!(negative.scroll_y, 0.0);
        assert_eq!(negative.zoom_percent(), 200);
    }

    #[test]
    fn zoom_commands_step_and_clamp() {
        assert!((zoom_for_command(1.0, 1) - 1.25).abs() < 1e-6);
        assert!((zoom_for_command(1.0, -1) - 0.75).abs() < 1e-6);
        assert_eq!(zoom_for_command(2.25, 0), 1.0);
        assert_eq!(zoom_for_command(IMAGE_ZOOM_MAX, 1), IMAGE_ZOOM_MAX);
        assert_eq!(zoom_for_command(IMAGE_ZOOM_MIN, -1), IMAGE_ZOOM_MIN);
        assert_eq!(clamp_image_zoom(f32::NAN), 1.0);
    }

    #[test]
    fn decode_target_stays_within_the_cache_pixel_budget() {
        let view = ImageView::compute(
            Rect::new(0.0, 0.0, 800.0, 600.0),
            (8000, 6000),
            4.0,
            0.0,
            0.0,
        );
        let (width, height) = view.decode_target();
        assert!(u64::from(width) * u64::from(height) <= IMAGE_MAX_DECODE_PIXELS);
        assert!(width > 0 && height > 0);
        // Aspect ratio is preserved.
        let ratio = width as f32 / height as f32;
        assert!((ratio - 8000.0 / 6000.0).abs() < 0.02, "ratio {ratio}");
        // A fit-sized image decodes at its displayed size.
        let small =
            ImageView::compute(Rect::new(0.0, 0.0, 400.0, 300.0), (200, 100), 1.0, 0.0, 0.0);
        assert_eq!(small.decode_target(), (200, 100));
    }

    #[test]
    fn drawing_paints_background_and_transparent_checkerboard() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        let theme = Theme::light();
        let viewport = Rect::new(0.0, 0.0, 200.0, 120.0);
        let view = ImageView::compute(viewport, (120, 80), 1.0, 0.0, 0.0);
        let transparent = decoded(120, 80, [0, 0, 0, 0]);
        let mut canvas = Canvas::new(200, 120);
        canvas.fill(Color::rgb(255, 0, 255));
        draw_image_view(
            &mut fonts,
            &mut canvas.as_mut(),
            &view,
            Some(&transparent),
            None,
            &theme,
        );
        // Background outside the image (but inside the viewport) is the theme
        // background.
        let outside = canvas.pixel(2, 2).expect("pixel");
        assert_eq!(
            outside,
            [theme.background.r, theme.background.g, theme.background.b]
        );
        // Transparent pixels show the two-tone checkerboard;
        // `theme.background` and `theme.code_bg` both appear inside the image.
        let mut saw_background = false;
        let mut saw_surface = false;
        let (x0, y0) = (view.display.x as u32 + 1, view.display.y as u32 + 1);
        for y in y0..y0 + 60 {
            for x in x0..x0 + 60 {
                let px = canvas.pixel(x, y).expect("pixel");
                if px == [theme.background.r, theme.background.g, theme.background.b] {
                    saw_background = true;
                }
                if px == [theme.code_bg.r, theme.code_bg.g, theme.code_bg.b] {
                    saw_surface = true;
                }
            }
        }
        assert!(saw_background, "checkerboard background squares missing");
        assert!(saw_surface, "checkerboard surface squares missing");
    }

    #[test]
    fn checkerboard_scanlines_follow_the_pan_offset() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        let theme = Theme::light();
        let viewport = Rect::new(0.0, 0.0, 200.0, 120.0);
        // Zoomed + panned: display origin is (-13, -7), so the checker cells
        // are no longer aligned to the viewport corner.
        let view = ImageView::compute(viewport, (200, 100), 2.0, 13.0, 7.0);
        let transparent = decoded(200, 100, [0, 0, 0, 0]);
        let mut canvas = Canvas::new(200, 120);
        draw_image_view(
            &mut fonts,
            &mut canvas.as_mut(),
            &view,
            Some(&transparent),
            None,
            &theme,
        );
        let scale = (theme.base_font_size / 16.0).clamp(0.5, 4.0);
        let cell = (CHECKER_SIZE * scale).max(2.0);
        for (x, y) in [(0, 0), (8, 0), (0, 8), (8, 8), (1, 1), (17, 9), (199, 119)] {
            let cell_x = ((x as f32 - view.display.x) / cell).floor() as i64;
            let cell_y = ((y as f32 - view.display.y) / cell).floor() as i64;
            let expected = if (cell_x + cell_y).rem_euclid(2) == 0 {
                theme.background
            } else {
                theme.code_bg
            };
            assert_eq!(
                canvas.pixel(x, y),
                Some([expected.r, expected.g, expected.b]),
                "pixel ({x}, {y})"
            );
        }
    }

    #[test]
    fn opaque_image_pixels_are_blitted_and_errors_show_a_message() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        let theme = Theme::light();
        let viewport = Rect::new(0.0, 0.0, 100.0, 80.0);
        let view = ImageView::compute(viewport, (50, 40), 1.0, 0.0, 0.0);
        let red = decoded(50, 40, [255, 0, 0, 255]);
        let mut canvas = Canvas::new(100, 80);
        draw_image_view(
            &mut fonts,
            &mut canvas.as_mut(),
            &view,
            Some(&red),
            None,
            &theme,
        );
        let cx = (view.display.x + view.display.width * 0.5) as u32;
        let cy = (view.display.y + view.display.height * 0.5) as u32;
        assert_eq!(canvas.pixel(cx, cy), Some([255, 0, 0]));

        // Error state: background plus an error message placeholder (no red).
        if fonts.db().is_empty() {
            return;
        }
        let mut canvas = Canvas::new(100, 80);
        draw_image_view(
            &mut fonts,
            &mut canvas.as_mut(),
            &view,
            None,
            Some("壊れた画像です"),
            &theme,
        );
        let changed = canvas
            .pixels()
            .iter()
            .filter(|&&px| {
                px != Color::rgb(theme.background.r, theme.background.g, theme.background.b)
                    .to_xrgb()
            })
            .count();
        assert!(changed > 0, "error message must paint visible pixels");
    }
}
