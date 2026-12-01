//! Offscreen drawing into a `tiny_skia::Pixmap`.

use tiny_skia::Pixmap;

use crate::fonts::Fonts;
use crate::layout::Line;
use crate::theme::{Color, Theme};

/// Draw the given visual lines into `pixmap`, which is assumed to already be
/// cleared to `theme.background`.
pub fn draw(fonts: &mut Fonts, lines: &[Line], pixmap: &mut Pixmap, theme: &Theme) {
    let width = pixmap.width();
    for line in lines {
        draw_line(fonts, pixmap, line, theme, width);
    }
}

fn draw_line(fonts: &mut Fonts, pixmap: &mut Pixmap, line: &Line, theme: &Theme, width: u32) {
    let y0 = line.y.floor() as i32;
    let y1 = (line.y + line.height).ceil() as i32;

    // Code-block background band.
    if let Some(bg) = line.background {
        fill_rect(pixmap, 0, y0, width, (y1 - y0).max(0) as u32, bg);
    }

    // Quote bar.
    if let Some(bar) = line.left_bar {
        let bx = bar.x.floor() as i32;
        fill_rect(
            pixmap,
            bx,
            y0,
            bar.thickness.ceil() as u32,
            (y1 - y0).max(0) as u32,
            bar.color,
        );
    }

    // Horizontal rule through the middle of the line.
    if line.rule {
        let mid = (line.y + line.height / 2.0).floor() as i32;
        fill_rect(
            pixmap,
            line.x.floor() as i32,
            mid,
            (width as f32 - line.x) as u32,
            1,
            theme.rule,
        );
    }

    // List marker.
    if let Some(marker) = &line.marker {
        for glyph in &marker.glyphs {
            draw_glyph(fonts, pixmap, glyph, width);
        }
    }

    // Text fragments.
    for fragment in &line.fragments {
        for glyph in &fragment.glyphs {
            draw_glyph(fonts, pixmap, glyph, width);
            if glyph.strike {
                let gy = (glyph.y as f32 - glyph.font_size * 0.25).round() as i32;
                let gw = glyph.w.ceil() as u32;
                fill_rect(pixmap, glyph.x, gy, gw.max(1), 1, glyph.color);
            }
        }
    }
}

/// Rasterize a single glyph from the swash cache and blend it into the pixmap.
fn draw_glyph(fonts: &mut Fonts, pixmap: &mut Pixmap, glyph: &crate::layout::Glyph, width: u32) {
    let Fonts {
        font_system,
        swash_cache,
        ..
    } = fonts;
    let Some(image) = swash_cache.get_image(font_system, glyph.cache_key).as_ref() else {
        return;
    };

    let x0 = glyph.x + image.placement.left;
    let y0 = glyph.y - image.placement.top;

    match image.content {
        cosmic_text::SwashContent::Mask => {
            let mut i = 0;
            for oy in 0..image.placement.height as i32 {
                for ox in 0..image.placement.width as i32 {
                    let alpha = image.data[i];
                    i += 1;
                    if alpha == 0 {
                        continue;
                    }
                    blend_pixel(pixmap, x0 + ox, y0 + oy, width, glyph.color, alpha);
                }
            }
        }
        cosmic_text::SwashContent::Color => {
            let mut i = 0;
            for oy in 0..image.placement.height as i32 {
                for ox in 0..image.placement.width as i32 {
                    let r = image.data[i];
                    let g = image.data[i + 1];
                    let b = image.data[i + 2];
                    let a = image.data[i + 3];
                    i += 4;
                    if a == 0 {
                        continue;
                    }
                    blend_pixel(pixmap, x0 + ox, y0 + oy, width, Color::rgba(r, g, b, a), a);
                }
            }
        }
        cosmic_text::SwashContent::SubpixelMask => {}
    }
}

/// Blend a straight-alpha source color into the (premultiplied) pixmap.
fn blend_pixel(pixmap: &mut Pixmap, x: i32, y: i32, width: u32, color: Color, alpha: u8) {
    if x < 0 || y < 0 || x >= width as i32 || y >= pixmap.height() as i32 {
        return;
    }
    let idx = (y as u32 * width + x as u32) as usize * 4;
    let dst = &mut pixmap.data_mut()[idx..idx + 4];
    let sa = alpha as u32;
    if sa == 0 {
        return;
    }
    let inv = 255 - sa;
    let dst_a = dst[3] as u32;
    let out_a = sa + dst_a * inv / 255;
    let out_r = (color.r as u32 * sa + dst[0] as u32 * inv) / 255;
    let out_g = (color.g as u32 * sa + dst[1] as u32 * inv) / 255;
    let out_b = (color.b as u32 * sa + dst[2] as u32 * inv) / 255;
    dst[0] = out_r as u8;
    dst[1] = out_g as u8;
    dst[2] = out_b as u8;
    dst[3] = out_a as u8;
}

/// Fill a rectangle with a solid (straight-alpha) color.
fn fill_rect(pixmap: &mut Pixmap, x: i32, y: i32, w: u32, h: u32, color: Color) {
    if w == 0 || h == 0 {
        return;
    }
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w as i32).min(pw);
    let y1 = (y + h as i32).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let premul = color.premultiplied();
    for yy in y0..y1 {
        let row = (yy * pw) as usize * 4;
        for xx in x0..x1 {
            let idx = row + xx as usize * 4;
            pixmap.data_mut()[idx..idx + 4].copy_from_slice(&premul);
        }
    }
}
