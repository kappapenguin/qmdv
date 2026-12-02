//! XRGB (0x00RRGGBB) drawing surfaces.
//!
//! The window path draws straight into softbuffer's `u32` buffer through
//! [`CanvasMut`], so there is no per-frame RGBA→XRGB conversion and no second
//! full-size framebuffer. [`Canvas`] is the owned counterpart used by headless
//! tests.
//!
//! All compositing assumes an opaque destination: the XRGB buffer has no alpha
//! channel, so a source color is blended as
//! `out = src * a + dst * (255 - a)`.

use crate::theme::Color;

/// XRGB canvas borrowing a window buffer (softbuffer's `&mut [u32]`).
#[derive(Debug)]
pub struct CanvasMut<'a> {
    width: u32,
    height: u32,
    pixels: &'a mut [u32],
}

/// Owned XRGB canvas for headless tests.
#[derive(Debug, Clone)]
pub struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

impl Color {
    /// Pack into the canvas' `0x00RRGGBB` layout.
    pub(crate) const fn to_xrgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }
}

fn unpack(pixel: u32) -> [u8; 3] {
    [
        ((pixel >> 16) & 0xff) as u8,
        ((pixel >> 8) & 0xff) as u8,
        (pixel & 0xff) as u8,
    ]
}

impl<'a> CanvasMut<'a> {
    /// Wrap a softbuffer-style pixel slice.
    ///
    /// # Panics
    ///
    /// Panics if `pixels` cannot hold `width * height` entries.
    pub fn new(width: u32, height: u32, pixels: &'a mut [u32]) -> Self {
        assert!(
            pixels.len() >= width as usize * height as usize,
            "canvas buffer too small: {} < {}x{}",
            pixels.len(),
            width,
            height
        );
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Non-panicking [`CanvasMut::new`] for runtime-sized window buffers.
    ///
    /// Returns `None` when the OS hands back a buffer smaller than the window,
    /// which can happen transiently during a resize. In release builds
    /// (`panic = "abort"`) the assertion in [`CanvasMut::new`] would otherwise
    /// terminate the process.
    pub fn try_new(width: u32, height: u32, pixels: &'a mut [u32]) -> Option<Self> {
        let needed = (width as usize).checked_mul(height as usize)?;
        if width == 0 || height == 0 || pixels.len() < needed {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Fill the whole canvas with an opaque version of `color`.
    pub fn fill(&mut self, color: Color) {
        self.pixels.fill(color.to_xrgb());
    }

    /// Straight RGB of a pixel, or `None` when out of bounds.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(unpack(self.pixels[(y * self.width + x) as usize]))
    }

    /// Pixel as opaque RGBA, or `None` when out of bounds.
    pub fn rgba_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        self.pixel(x, y).map(|[r, g, b]| [r, g, b, 255])
    }

    /// Write an opaque pixel. Out-of-bounds coordinates are ignored.
    pub fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let index = y as usize * self.width as usize + x as usize;
        self.pixels[index] = color.to_xrgb();
    }

    /// Blend a straight-alpha color with `coverage` (0..=255) over the pixel.
    pub(crate) fn blend(&mut self, x: i32, y: i32, color: Color, coverage: u8) {
        if coverage == 0 || color.a == 0 {
            return;
        }
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let sa = (u32::from(color.a) * u32::from(coverage) + 127) / 255;
        if sa == 0 {
            return;
        }
        let index = y as usize * self.width as usize + x as usize;
        let dst = self.pixels[index];
        let inv = 255 - sa;
        let dr = (dst >> 16) & 0xff;
        let dg = (dst >> 8) & 0xff;
        let db = dst & 0xff;
        let r = (u32::from(color.r) * sa + dr * inv + 127) / 255;
        let g = (u32::from(color.g) * sa + dg * inv + 127) / 255;
        let b = (u32::from(color.b) * sa + db * inv + 127) / 255;
        self.pixels[index] = (r << 16) | (g << 8) | b;
    }

    /// Blend a premultiplied RGBA source pixel (`src + dst * (1 - a)`).
    pub(crate) fn blend_premultiplied(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        let [sr, sg, sb, sa] = rgba;
        if sa == 0 {
            return;
        }
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let index = y as usize * self.width as usize + x as usize;
        let dst = self.pixels[index];
        let inv = 255 - u32::from(sa);
        let dr = (dst >> 16) & 0xff;
        let dg = (dst >> 8) & 0xff;
        let db = dst & 0xff;
        let r = (u32::from(sr) * 255 + dr * inv + 127) / 255;
        let g = (u32::from(sg) * 255 + dg * inv + 127) / 255;
        let b = (u32::from(sb) * 255 + db * inv + 127) / 255;
        self.pixels[index] = (r.min(255) << 16) | (g.min(255) << 8) | b.min(255);
    }

    /// Mutable row `y` (clamped rows return an empty slice).
    pub(crate) fn row_mut(&mut self, y: u32) -> &mut [u32] {
        if y >= self.height {
            return &mut [];
        }
        let start = y as usize * self.width as usize;
        &mut self.pixels[start..start + self.width as usize]
    }

    /// Reborrow the same pixels for a shorter lifetime.
    ///
    /// Lets callers pass the canvas to a [`crate::Frame`] without moving the
    /// original handle, so the buffer can be reused for later UI layers.
    pub fn reborrow(&mut self) -> CanvasMut<'_> {
        CanvasMut {
            width: self.width,
            height: self.height,
            pixels: &mut *self.pixels,
        }
    }
}

impl Canvas {
    /// Allocate a canvas filled with transparent black (0).
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Raw XRGB pixels in row-major order.
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub fn fill(&mut self, color: Color) {
        self.pixels.fill(color.to_xrgb());
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(unpack(self.pixels[(y * self.width + x) as usize]))
    }

    pub fn rgba_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        self.pixel(x, y).map(|[r, g, b]| [r, g, b, 255])
    }

    pub fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let index = y as usize * self.width as usize + x as usize;
        self.pixels[index] = color.to_xrgb();
    }

    /// Borrow this canvas as the drawing surface used by the renderer.
    pub fn as_mut(&mut self) -> CanvasMut<'_> {
        CanvasMut {
            width: self.width,
            height: self.height,
            pixels: &mut self.pixels,
        }
    }
}

/// Surface extent, shared by [`CanvasMut`], [`Canvas`] and offscreen
/// `tiny_skia::Pixmap` clipping.
pub(crate) trait CanvasSize {
    fn canvas_width(&self) -> u32;
    fn canvas_height(&self) -> u32;
}

impl CanvasSize for CanvasMut<'_> {
    fn canvas_width(&self) -> u32 {
        self.width
    }
    fn canvas_height(&self) -> u32 {
        self.height
    }
}

impl CanvasSize for Canvas {
    fn canvas_width(&self) -> u32 {
        self.width
    }
    fn canvas_height(&self) -> u32 {
        self.height
    }
}

impl CanvasSize for tiny_skia::Pixmap {
    fn canvas_width(&self) -> u32 {
        self.width()
    }
    fn canvas_height(&self) -> u32 {
        self.height()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{fill_rect, Clip};

    #[test]
    fn fill_sets_every_pixel() {
        let mut canvas = Canvas::new(4, 3);
        canvas.fill(Color::rgb(10, 20, 30));
        for y in 0..3 {
            for x in 0..4 {
                assert_eq!(canvas.pixel(x, y), Some([10, 20, 30]));
                assert_eq!(canvas.rgba_at(x, y), Some([10, 20, 30, 255]));
            }
        }
        assert_eq!(canvas.pixel(4, 0), None);
        assert_eq!(canvas.rgba_at(0, 3), None);
    }

    #[test]
    fn opaque_fill_rect_writes_rows() {
        let mut canvas = Canvas::new(8, 6);
        canvas.fill(Color::rgb(0, 0, 0));
        let clip = Clip::from_rect(crate::draw::Rect::new(0.0, 0.0, 8.0, 6.0), &canvas);
        fill_rect(
            &mut canvas.as_mut(),
            2.0,
            1.0,
            3.0,
            2.0,
            Color::rgb(255, 0, 0),
            &clip,
        );
        assert_eq!(canvas.pixel(1, 1), Some([0, 0, 0]));
        assert_eq!(canvas.pixel(2, 1), Some([255, 0, 0]));
        assert_eq!(canvas.pixel(4, 2), Some([255, 0, 0]));
        assert_eq!(canvas.pixel(5, 2), Some([0, 0, 0]));
    }

    #[test]
    fn half_alpha_blends_to_mid_gray() {
        let mut canvas = Canvas::new(2, 2);
        canvas.fill(Color::rgb(0, 0, 0));
        let mut surface = canvas.as_mut();
        surface.blend(0, 0, Color::rgba(255, 255, 255, 128), 255);
        let [r, g, b] = canvas.pixel(0, 0).unwrap();
        assert!(r > 120 && r < 136, "unexpected blend {r}");
        assert_eq!((r, g, b), (128, 128, 128));
    }

    #[test]
    fn out_of_range_writes_are_ignored() {
        let mut canvas = Canvas::new(4, 4);
        canvas.fill(Color::rgb(1, 2, 3));
        let mut surface = canvas.as_mut();
        surface.set_pixel(-1, 0, Color::rgb(255, 0, 0));
        surface.set_pixel(0, -1, Color::rgb(255, 0, 0));
        surface.set_pixel(4, 0, Color::rgb(255, 0, 0));
        surface.set_pixel(0, 4, Color::rgb(255, 0, 0));
        surface.blend(9, 9, Color::rgb(255, 0, 0), 255);
        assert!(canvas.pixels().iter().all(|&px| px == 0x0001_0203));
    }

    #[test]
    fn canvas_mut_and_canvas_agree() {
        let mut owned = Canvas::new(5, 4);
        owned.fill(Color::rgb(7, 8, 9));
        let clip = Clip::from_rect(crate::draw::Rect::new(0.0, 0.0, 5.0, 4.0), &owned);
        {
            let mut surface = owned.as_mut();
            fill_rect(
                &mut surface,
                1.0,
                1.0,
                2.0,
                2.0,
                Color::rgba(200, 100, 50, 128),
                &clip,
            );
            surface.set_pixel(4, 3, Color::rgb(1, 2, 3));
        }
        assert_eq!(owned.pixel(1, 1), Some([104, 54, 30]));
        assert_eq!(owned.pixel(4, 3), Some([1, 2, 3]));
    }
}
