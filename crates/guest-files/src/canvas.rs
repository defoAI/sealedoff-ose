// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Draws shapes into the window's pixels.
//!
//! Callers give every position in logical pixels. The canvas multiplies it by the scale that the
//! compositor asked for, so a window on a 2× Retina screen gets twice the pixels each way, and its
//! lines and text stay sharp. A pixel is a `u32` in the format XRGB8888.
//!
//! How it works:
//! 1. A rectangle is rounded to whole physical pixels and filled.
//! 2. A shape with curves or slants is tested at 4×4 points in each pixel, which gives it smooth
//!    edges ([`Canvas::shape`]).
//! 3. Nothing is drawn outside the clip, which is a rectangle inside the window.
//!
//! Where it fits:
//! - `shell.rs` makes a canvas over a shared buffer, and `view.rs` draws on it.
//! - `text.rs` draws glyphs with [`Canvas::blend_px`].

/// A rectangle in logical pixels: its top left corner, width and height.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Checks whether the point is inside. The right and bottom edges are outside.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Returns the rectangle made smaller by `dx` at the left and right, and by `dy` at the top and
    /// bottom.
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(
            self.x + dx,
            self.y + dy,
            (self.w - 2.0 * dx).max(0.0),
            (self.h - 2.0 * dy).max(0.0),
        )
    }
}

/// The window's pixels, with the scale and the clip that everything is drawn with.
pub struct Canvas<'a> {
    /// The physical pixels, row after row from the top.
    px: &'a mut [u32],
    /// Width and height in physical pixels.
    w: usize,
    h: usize,
    /// Physical pixels for each logical one, at least 1.
    scale: f32,
    /// The physical pixels that may be drawn on: x0, y0, x1, y1. The last two are just outside.
    clip: (i32, i32, i32, i32),
}

/// Mixes two colours: `fg` over `bg`, where `a` says how solid `fg` is (0–255).
pub fn mix(bg: u32, fg: u32, a: u8) -> u32 {
    if a == 255 {
        return fg & 0xff_ffff;
    }
    let a = a as u32;
    let ch = |s: u32| {
        let b = (bg >> s) & 0xff;
        let f = (fg >> s) & 0xff;
        ((f * a + b * (255 - a) + 127) / 255) << s
    };
    ch(16) | ch(8) | ch(0)
}

impl<'a> Canvas<'a> {
    /// Makes a canvas over `px`, which holds `w` × `h` physical pixels, with `scale` physical
    /// pixels for each logical one. Panics when `px` is too short.
    pub fn new(px: &'a mut [u32], w: usize, h: usize, scale: f32) -> Self {
        assert!(px.len() >= w * h);
        Canvas {
            px,
            w,
            h,
            scale: scale.max(1.0),
            clip: (0, 0, w as i32, h as i32),
        }
    }

    /// Returns how many physical pixels there are for each logical one.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Returns the size in logical pixels.
    #[cfg(test)]
    fn logical_size(&self) -> (f32, f32) {
        (self.w as f32 / self.scale, self.h as f32 / self.scale)
    }

    /// Draws only inside `r` from now on; `None` allows the whole canvas again.
    pub fn set_clip(&mut self, r: Option<Rect>) {
        self.clip = match r {
            None => (0, 0, self.w as i32, self.h as i32),
            Some(r) => {
                let (x0, y0, x1, y1) = self.snap(r);
                (
                    x0.max(0),
                    y0.max(0),
                    x1.min(self.w as i32),
                    y1.min(self.h as i32),
                )
            }
        };
    }

    /// Returns a rectangle's edges in physical pixels, rounded.
    fn snap(&self, r: Rect) -> (i32, i32, i32, i32) {
        let k = self.scale;
        (
            (r.x * k).round() as i32,
            (r.y * k).round() as i32,
            (r.right() * k).round() as i32,
            (r.bottom() * k).round() as i32,
        )
    }

    /// Returns the part of a physical rectangle that lies inside the clip.
    fn clipped(&self, (x0, y0, x1, y1): (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
        let c = self.clip;
        (x0.max(c.0), y0.max(c.1), x1.min(c.2), y1.min(c.3))
    }

    /// Draws one physical pixel: `color` over what is there, `alpha` saying how solid it is.
    /// Outside the clip it does nothing.
    pub fn blend_px(&mut self, x: i32, y: i32, color: u32, alpha: u8) {
        let c = self.clip;
        if x < c.0 || y < c.1 || x >= c.2 || y >= c.3 || alpha == 0 {
            return;
        }
        let i = y as usize * self.w + x as usize;
        self.px[i] = mix(self.px[i], color, alpha);
    }

    #[cfg(test)]
    fn get_px(&self, x: usize, y: usize) -> u32 {
        self.px[y * self.w + x]
    }

    /// Fills a rectangle.
    pub fn fill(&mut self, r: Rect, color: u32) {
        self.fill_alpha(r, color, 255);
    }

    /// Fills a rectangle with a colour that lets what is below show through; `alpha` says how solid
    /// it is.
    pub fn fill_alpha(&mut self, r: Rect, color: u32, alpha: u8) {
        let (x0, y0, x1, y1) = self.clipped(self.snap(r));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for y in y0..y1 {
            let row = &mut self.px[y as usize * self.w..(y as usize + 1) * self.w];
            for p in &mut row[x0 as usize..x1 as usize] {
                *p = mix(*p, color, alpha);
            }
        }
    }

    /// Draws a horizontal line one physical pixel high, at logical `y`, from `x` for `w`.
    pub fn hline(&mut self, x: f32, y: f32, w: f32, color: u32) {
        let k = self.scale;
        let py = (y * k).round() as i32;
        let (x0, y0, x1, y1) = self.clipped((
            (x * k).round() as i32,
            py,
            ((x + w) * k).round() as i32,
            py + 1,
        ));
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.px[yy as usize * self.w + xx as usize] = color;
            }
        }
    }

    /// Draws a vertical line one physical pixel wide, at logical `x`, from `y` for `h`.
    pub fn vline(&mut self, x: f32, y: f32, h: f32, color: u32) {
        let k = self.scale;
        let px = (x * k).round() as i32;
        let (x0, y0, x1, y1) = self.clipped((
            px,
            (y * k).round() as i32,
            px + 1,
            ((y + h) * k).round() as i32,
        ));
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.px[yy as usize * self.w + xx as usize] = color;
            }
        }
    }

    /// Draws any shape. `inside(x, y)` says whether a logical point belongs to it; each physical
    /// pixel of `bounds` is tested at 4×4 points, and is as solid as the share of them that do.
    pub fn shape(
        &mut self,
        bounds: Rect,
        color: u32,
        alpha: u8,
        inside: impl Fn(f32, f32) -> bool,
    ) {
        let k = self.scale;
        let (x0, y0, x1, y1) = self.clipped((
            (bounds.x * k).floor() as i32,
            (bounds.y * k).floor() as i32,
            (bounds.right() * k).ceil() as i32,
            (bounds.bottom() * k).ceil() as i32,
        ));
        for py in y0..y1 {
            for px in x0..x1 {
                let mut n = 0u32;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let x = (px as f32 + (sx as f32 + 0.5) / 4.0) / k;
                        let y = (py as f32 + (sy as f32 + 0.5) / 4.0) / k;
                        if inside(x, y) {
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    let a = (n * alpha as u32 / 16) as u8;
                    self.blend_px(px, py, color, a);
                }
            }
        }
    }

    /// Fills a rounded rectangle.
    pub fn fill_round(&mut self, r: Rect, radius: f32, color: u32) {
        let rad = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        if rad < 0.5 {
            return self.fill(r, color);
        }
        // Only the four corners need testing point by point; the cross between them is solid.
        self.fill(Rect::new(r.x + rad, r.y, r.w - 2.0 * rad, r.h), color);
        self.fill(Rect::new(r.x, r.y + rad, rad, r.h - 2.0 * rad), color);
        self.fill(
            Rect::new(r.right() - rad, r.y + rad, rad, r.h - 2.0 * rad),
            color,
        );
        for (cx, cy) in [
            (r.x + rad, r.y + rad),
            (r.right() - rad, r.y + rad),
            (r.x + rad, r.bottom() - rad),
            (r.right() - rad, r.bottom() - rad),
        ] {
            // The corner's square: it begins at the rectangle's edge, or at the corner's centre.
            let qx = if cx < r.x + r.w / 2.0 { r.x } else { cx };
            let qy = if cy < r.y + r.h / 2.0 { r.y } else { cy };
            self.shape(Rect::new(qx, qy, rad, rad), color, 255, |x, y| {
                (x - cx).powi(2) + (y - cy).powi(2) <= rad * rad
            });
        }
    }

    /// Fills a rounded rectangle with a colour that lets what is below show through, such as a
    /// shadow.
    pub fn fill_round_alpha(&mut self, r: Rect, radius: f32, color: u32, alpha: u8) {
        let rad = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        self.shape(r, color, alpha, |x, y| in_round(r, rad, x, y));
    }

    /// Draws the outline of a rounded rectangle, `width` logical pixels thick, inside `r`.
    pub fn stroke_round(&mut self, r: Rect, radius: f32, width: f32, color: u32) {
        let inner = r.inset(width, width);
        let ri = (radius - width).max(0.0);
        self.shape(r, color, 255, |x, y| {
            in_round(r, radius, x, y) && !in_round(inner, ri, x, y)
        });
    }

    /// Draws a line with round ends, `width` logical pixels thick.
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, color: u32) {
        let hw = width / 2.0;
        let bounds = Rect::new(
            a.0.min(b.0) - hw,
            a.1.min(b.1) - hw,
            (a.0 - b.0).abs() + width,
            (a.1 - b.1).abs() + width,
        );
        self.shape(bounds, color, 255, |x, y| seg_dist(a, b, (x, y)) <= hw);
    }

    /// Fills a polygon. Where it crosses itself, the even-odd rule says what is inside. Fewer than
    /// three points draw nothing.
    pub fn polygon(&mut self, pts: &[(f32, f32)], color: u32) {
        if pts.len() < 3 {
            return;
        }
        // The smallest rectangle around all the points.
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        self.shape(Rect::new(x0, y0, x1 - x0, y1 - y0), color, 255, |x, y| {
            in_polygon(pts, x, y)
        });
    }

    /// Fills a circle around `c` with radius `r`.
    pub fn circle(&mut self, c: (f32, f32), r: f32, color: u32) {
        self.shape(
            Rect::new(c.0 - r, c.1 - r, 2.0 * r, 2.0 * r),
            color,
            255,
            |x, y| (x - c.0).powi(2) + (y - c.1).powi(2) <= r * r,
        );
    }
}

/// Checks whether a point is inside a rounded rectangle.
fn in_round(r: Rect, rad: f32, x: f32, y: f32) -> bool {
    if !r.contains(x, y) {
        return false;
    }
    // The nearest point of the rectangle on which the corners' centres lie.
    let cx = x.clamp(r.x + rad, r.right() - rad);
    let cy = y.clamp(r.y + rad, r.bottom() - rad);
    (x - cx).powi(2) + (y - cy).powi(2) <= rad * rad
}

/// Returns the distance from `p` to the line between `a` and `b`.
fn seg_dist(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    // How far along the line the nearest point is: 0 at `a`, 1 at `b`.
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - qx).powi(2) + (p.1 - qy).powi(2)).sqrt()
}

/// Checks whether a point is inside a polygon, by the even-odd rule: a ray from the point crosses
/// the edges an odd number of times.
fn in_polygon(pts: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opacity 0 keeps the lower colour, 255 replaces it, and 128 is about half of each.
    #[test]
    fn mixing() {
        assert_eq!(mix(0x000000, 0xffffff, 255), 0xffffff);
        assert_eq!(mix(0x000000, 0xffffff, 0), 0x000000);
        assert_eq!(mix(0x000000, 0xff0000, 128), 0x800000);
    }

    /// A rectangle covers whole physical pixels, and nothing is drawn outside the clip or the
    /// canvas.
    #[test]
    fn fills_snap_to_the_scale() {
        let mut px = vec![0u32; 20 * 20];
        let mut c = Canvas::new(&mut px, 20, 20, 2.0);
        assert_eq!(c.logical_size(), (10.0, 10.0));
        c.fill(Rect::new(1.0, 1.0, 2.0, 2.0), 0xff0000);
        assert_eq!(c.get_px(2, 2), 0xff0000);
        assert_eq!(c.get_px(5, 5), 0xff0000);
        assert_eq!(c.get_px(6, 6), 0);
        assert_eq!(c.get_px(1, 1), 0);
        // Only what is inside the clip is drawn.
        c.set_clip(Some(Rect::new(0.0, 0.0, 5.0, 5.0)));
        c.fill(Rect::new(-5.0, -5.0, 100.0, 100.0), 0x00ff00);
        c.set_clip(None);
        assert_eq!(c.get_px(9, 9), 0x00ff00);
        assert_eq!(c.get_px(10, 10), 0);
        // What lies outside the canvas is ignored.
        c.fill(Rect::new(50.0, 50.0, 5.0, 5.0), 0x0000ff);
        c.blend_px(-1, 3, 0xffffff, 255);
        c.hline(-3.0, 4.0, 100.0, 0x0000ff);
        assert_eq!(c.get_px(19, 8), 0x0000ff);
    }

    /// Corners are cut, edges are mixed with what is below, and no shape panics.
    #[test]
    fn shapes_are_antialiased_and_bounded() {
        let mut px = vec![0xffffffu32; 40 * 40];
        let mut c = Canvas::new(&mut px, 40, 40, 1.0);
        c.fill_round(Rect::new(5.0, 5.0, 30.0, 30.0), 8.0, 0x000000);
        assert_eq!(c.get_px(20, 20), 0);
        assert_eq!(c.get_px(5, 5), 0xffffff, "the corner is cut");
        assert_eq!(c.get_px(4, 20), 0xffffff);
        c.circle((20.0, 20.0), 3.0, 0xff0000);
        assert_eq!(c.get_px(20, 20), 0xff0000);
        c.line((0.0, 0.0), (39.0, 39.0), 1.5, 0x00ff00);
        c.polygon(&[(0.0, 39.0), (5.0, 30.0), (10.0, 39.0)], 0x0000ff);
        c.stroke_round(Rect::new(1.0, 1.0, 10.0, 10.0), 3.0, 1.0, 0x123456);
        c.fill_round_alpha(Rect::new(0.0, 0.0, 40.0, 40.0), 4.0, 0x000000, 10);
        // Some pixel along the diagonal's edge is only partly covered.
        let partial = (0..40)
            .flat_map(|y| (0..40).map(move |x| (x, y)))
            .any(|(x, y)| {
                let p = px[y * 40 + x];
                p != 0xffffff && p != 0 && (p & 0xff00) != 0 && (p & 0xff00) != 0xff00
            });
        assert!(partial);
    }
}
