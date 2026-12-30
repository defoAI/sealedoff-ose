// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes a small picture of a window, for the Space's page in the app.
//!
//! The guest's pixels are only read one by one and averaged. No file of the guest's is decoded, and
//! the largest size of the picture is set here, not by the guest.
//!
//! Where it fits:
//! - `SpaceView::picture` in `crates/desktop-macos/src/view.rs` calls [`shrink`] with the window's
//!   current frame.

/// The largest size of a picture, in pixels: twice its size on the page, for a Retina screen.
pub const MAX_WIDTH: u32 = 640;
pub const MAX_HEIGHT: u32 = 400;

/// The most pixels read in each direction for one pixel of the picture. It keeps the work small for
/// a large window.
const TAPS: u32 = 3;

/// A picture of opaque RGBA pixels, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    /// Returns the picture as the app's page gets it: width and height (four bytes each,
    /// little-endian), then the pixels.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.rgba.len());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.rgba);
        out
    }
}

/// Makes a picture of a window of `width` × `height` pixels, which fits into [`MAX_WIDTH`] ×
/// [`MAX_HEIGHT`] and is never larger than the window.
///
/// `pixel(x, y)` returns one BGRA pixel as a little-endian number. It is only called for pixels
/// inside the window. Returns `None` for a window without pixels.
pub fn shrink(width: u32, height: u32, pixel: impl Fn(u32, u32) -> u32) -> Option<Picture> {
    if width == 0 || height == 0 {
        return None;
    }
    let (w, h) = fit(width, height);
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    // Each pixel of the picture stands for a rectangle of the window: `edge` returns where it
    // begins.
    let edge = |i: u32, from: u32, to: u32| (i as u64 * from as u64 / to as u64) as u32;
    for y in 0..h {
        let (y0, y1) = (edge(y, height, h), edge(y + 1, height, h));
        for x in 0..w {
            let (x0, x1) = (edge(x, width, w), edge(x + 1, width, w));
            let (nx, ny) = ((x1 - x0).clamp(1, TAPS), (y1 - y0).clamp(1, TAPS));
            // Add up some pixels, spread evenly over the rectangle, and take the average.
            let mut sum = [0u32; 3];
            for j in 0..ny {
                let sy = y0 + (y1 - y0) * j / ny;
                for i in 0..nx {
                    let [b, g, r, _] = pixel(x0 + (x1 - x0) * i / nx, sy).to_le_bytes();
                    sum[0] += r as u32;
                    sum[1] += g as u32;
                    sum[2] += b as u32;
                }
            }
            let n = nx * ny;
            rgba.extend(sum.map(|c| ((c + n / 2) / n) as u8));
            rgba.push(255);
        }
    }
    Some(Picture {
        width: w,
        height: h,
        rgba,
    })
}

/// Returns the size of the picture: the window's shape within the largest size, and at least 1 × 1.
fn fit(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (width as u64, height as u64);
    let (mw, mh) = (MAX_WIDTH as u64, MAX_HEIGHT as u64);
    if w <= mw && h <= mh {
        (width, height)
    } else if w * mh >= h * mw {
        (MAX_WIDTH, (h * mw / w).max(1) as u32)
    } else {
        ((w * mh / h).max(1) as u32, MAX_HEIGHT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_the_window_s_shape_and_colours_and_is_opaque() {
        // The left half is red and the right half blue. The guest's alpha is 0, which must not
        // matter.
        let p = shrink(
            1280,
            800,
            |x, _| if x < 640 { 0x00ff_0000 } else { 0x0000_00ff },
        )
        .unwrap();
        assert_eq!((p.width, p.height), (640, 400));
        assert_eq!(p.rgba.len(), 640 * 400 * 4);
        assert_eq!(p.rgba[..4], [255, 0, 0, 255]);
        assert_eq!(p.rgba[639 * 4..640 * 4], [0, 0, 255, 255]);
        let b = p.to_bytes();
        assert_eq!(b[..8], [128, 2, 0, 0, 144, 1, 0, 0]);
        assert_eq!(b.len(), 8 + p.rgba.len());
    }

    #[test]
    fn a_small_window_is_copied_as_it_is() {
        let p = shrink(2, 1, |x, _| 0xff10_2030 + x).unwrap();
        assert_eq!((p.width, p.height), (2, 1));
        assert_eq!(p.rgba, [0x10, 0x20, 0x30, 255, 0x10, 0x20, 0x31, 255]);
    }

    #[test]
    fn no_pixel_outside_the_window_is_ever_read_whatever_its_shape() {
        for (w, h) in [
            (1, 1),
            (1, 16384),
            (16384, 1),
            (641, 401),
            (999, 3),
            (16384, 16384),
        ] {
            let p = shrink(w, h, |x, y| {
                assert!(x < w && y < h, "{x},{y} of {w}x{h}");
                0
            })
            .unwrap();
            assert!(p.width >= 1 && p.width <= MAX_WIDTH);
            assert!(p.height >= 1 && p.height <= MAX_HEIGHT);
        }
        assert_eq!(shrink(0, 10, |_, _| 0), None);
        assert_eq!(shrink(10, 0, |_, _| 0), None);
    }

    /// A chequerboard of single black and white pixels becomes grey.
    #[test]
    fn neighbours_are_averaged() {
        let p = shrink(
            2560,
            1600,
            |x, y| {
                if (x + y) % 2 == 0 {
                    0x00ff_ffff
                } else {
                    0
                }
            },
        )
        .unwrap();
        assert!(p.rgba[0] > 80 && p.rgba[0] < 180, "{}", p.rgba[0]);
    }
}
