// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Copies pictures out of the apps' memory, and cuts, stretches and blends them.
//!
//! An app chooses every size and place given here, so nothing is taken on trust: each is checked
//! against the memory, the picture and the frame it is about. A pixel is 4 bytes in the order blue,
//! green, red, alpha, and the rows of a picture follow each other without gaps.
//!
//! Where it fits:
//! - `App::take_buffer` in `compositor.rs` copies an app's picture with [`Image::read`] and keeps
//!   it in [`Pictures`].
//! - `compositor/drawing.rs` draws the pictures into a window's frame with [`blit`] and
//!   [`stretch`].
//! - `App::compose` cuts the window out of the frame with [`crop`].
//! - `memory.rs` then writes the result into the display memory.

use std::collections::HashMap;
use std::hash::Hash;

/// The picture a surface shows now: a copy, so that the app can go on drawing in its own memory.
pub struct Image {
    pub width: usize,
    pub height: usize,
    /// Whether the alpha bytes mean nothing, so that the picture hides what is under it.
    pub opaque: bool,
    pub pixels: Vec<u8>,
}

/// The picture of each surface, `S`, up to a total number of bytes.
///
/// There is a limit because the copies are in the compositor's memory, which the limit on the
/// memory of a Space's apps does not cover: without it, an app could fill the Space with large
/// pictures.
pub struct Pictures<S> {
    /// The pictures, by their surface.
    of: HashMap<S, Image>,
    /// How many bytes all pictures have together.
    held: usize,
    /// The most bytes they may have.
    most: usize,
}

impl<S: Eq + Hash> Pictures<S> {
    /// Makes an empty collection that holds `most` bytes.
    pub fn new(most: usize) -> Self {
        Self {
            of: HashMap::new(),
            held: 0,
            most,
        }
    }

    /// Returns the picture of `surface`, if it has one.
    pub fn get(&self, surface: &S) -> Option<&Image> {
        self.of.get(surface)
    }

    /// Returns whether a picture of `width` by `height` fits in the place of the one `surface` has.
    /// The caller asks this before it copies the picture.
    pub fn room(&self, surface: &S, (width, height): (i32, i32)) -> bool {
        let size = usize::try_from(width)
            .ok()
            .zip(usize::try_from(height).ok());
        let bytes = size.and_then(|(w, h)| w.checked_mul(h)?.checked_mul(4));
        let before = self.of.get(surface).map_or(0, |i| i.pixels.len());
        bytes.is_some_and(|b| b <= self.most.saturating_sub(self.held - before))
    }

    /// Keeps `image` as the picture of `surface`, in place of the one before. The caller has
    /// checked with [`Self::room`] that it fits.
    pub fn put(&mut self, surface: S, image: Image) {
        self.held += image.pixels.len();
        if let Some(old) = self.of.insert(surface, image) {
            self.held -= old.pixels.len();
        }
    }

    /// Drops the picture of `surface`, if it has one.
    pub fn remove(&mut self, surface: &S) {
        if let Some(old) = self.of.remove(surface) {
            self.held -= old.pixels.len();
        }
    }
}

/// Returns a part of `img`, stretched to `size`. `part` is its x, y, width and height in the pixels
/// of `img`. Each new pixel is a copy of the nearest old one; an empty `img` gives transparent
/// pixels.
pub fn stretch(img: &Image, part: (f64, f64, f64, f64), size: (usize, usize)) -> Image {
    let (width, height) = size;
    let mut pixels = Vec::with_capacity(width * height * 4);
    if img.width == 0 || img.height == 0 {
        pixels.resize(width * height * 4, 0);
    } else {
        // Finds the column or row of the old picture that is under the middle of a new pixel.
        let from = |at: usize, start: f64, span: f64, count: usize, end: usize| {
            ((start + (at as f64 + 0.5) * span / count as f64).max(0.0) as usize).min(end - 1)
        };
        let columns: Vec<usize> = (0..width)
            .map(|x| from(x, part.0, part.2, width, img.width))
            .collect();
        for y in 0..height {
            let row = from(y, part.1, part.3, height, img.height) * img.width;
            for x in &columns {
                let at = (row + x) * 4;
                pixels.extend_from_slice(&img.pixels[at..at + 4]);
            }
        }
    }
    Image {
        width,
        height,
        opaque: img.opaque,
        pixels,
    }
}

/// Draws `img` into the frame, `fw` by `fh` pixels, with its corner at (x, y). What lies outside
/// the frame is left out.
///
/// An opaque picture is copied. Any other is blended with what is there; its colours are already
/// multiplied by their alpha, as Wayland has it.
pub fn blit(frame: &mut [u8], fw: usize, fh: usize, img: &Image, x: i32, y: i32) {
    for row in 0..img.height {
        // An app may place a surface as far outside as a number goes, so this is counted in 64
        // bits.
        let fy = i64::from(y) + row as i64;
        if fy < 0 || fy >= fh as i64 {
            continue;
        }
        let x0 = x.max(0) as usize;
        let skip = x.min(0).unsigned_abs() as usize;
        if skip >= img.width || x0 >= fw {
            continue;
        }
        let n = (img.width - skip).min(fw - x0);
        let src = &img.pixels[(row * img.width + skip) * 4..(row * img.width + skip + n) * 4];
        let dst = &mut frame[(fy as usize * fw + x0) * 4..(fy as usize * fw + x0 + n) * 4];
        if img.opaque {
            dst.copy_from_slice(src);
        } else {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let a = s[3] as u32;
                for c in 0..3 {
                    d[c] = (s[c] as u32 + d[c] as u32 * (255 - a) / 255).min(255) as u8;
                }
                d[3] = 255;
            }
        }
    }
}

/// Cuts a part of `w` by `h` pixels at (x, y) out of `frame`, which is `fw` pixels wide. Panics if
/// the part is not inside the frame.
pub fn crop(frame: &[u8], fw: usize, (x, y): (usize, usize), (w, h): (usize, usize)) -> Vec<u8> {
    let mut part = Vec::with_capacity(w * h * 4);
    for row in y..y + h {
        part.extend_from_slice(&frame[(row * fw + x) * 4..(row * fw + x + w) * 4]);
    }
    part
}

impl Image {
    /// Copies the picture an app drew in shared memory.
    ///
    /// The memory is `len` bytes at `ptr`. The picture starts `offset` bytes into it, and its rows
    /// are `stride` bytes apart. Returns `None` if the picture does not lie completely inside the
    /// memory: all these numbers but `len` come from the app.
    ///
    /// # Safety
    ///
    /// `ptr` must be good for reads of `len` bytes until this returns. The app may write there in
    /// the meantime; the copy then mixes two of its pictures, which does no harm.
    pub unsafe fn read(
        ptr: *const u8,
        len: usize,
        (offset, stride): (i32, i32),
        (width, height): (i32, i32),
        opaque: bool,
    ) -> Option<Self> {
        let offset = usize::try_from(offset).ok()?;
        let stride = usize::try_from(stride).ok()?;
        let width = usize::try_from(width).ok()?;
        let height = usize::try_from(height).ok()?;
        let row = width.checked_mul(4).filter(|row| *row <= stride)?;
        // This is checked before any memory is taken for the copy, since an app may claim any size.
        let end = match height.checked_sub(1) {
            Some(last) => last.checked_mul(stride)?.checked_add(offset + row)?,
            None => 0,
        };
        if end > len {
            return None;
        }
        let mut pixels = vec![0u8; row * height];
        for y in 0..height {
            let to = &mut pixels[y * row..(y + 1) * row];
            // SAFETY: the row ends at or before `end`, which is inside the memory `ptr` is good
            // for, and `to` is as long. The bytes are copied and never borrowed, because the app
            // may change them.
            unsafe {
                std::ptr::copy_nonoverlapping(ptr.add(offset + y * stride), to.as_mut_ptr(), row)
            };
        }
        Some(Self {
            width,
            height,
            opaque,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture is doubled, halved again, and stretched from only a part of it.
    #[test]
    fn a_picture_drawn_for_another_scale_fills_its_place() {
        let img = Image {
            width: 2,
            height: 1,
            opaque: true,
            pixels: vec![1, 1, 1, 1, 2, 2, 2, 2],
        };
        let big = stretch(&img, (0.0, 0.0, 2.0, 1.0), (4, 2));
        assert_eq!((big.width, big.height), (4, 2));
        assert_eq!(
            &big.pixels[..16],
            [1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2]
        );
        let small = stretch(&big, (0.0, 0.0, 4.0, 2.0), (2, 1));
        assert_eq!(
            (small.width, small.height, small.pixels),
            (2, 1, img.pixels.clone())
        );
        // Only the right half is shown, as a viewport can ask for.
        let right = stretch(&img, (1.0, 0.0, 1.0, 1.0), (2, 1));
        assert_eq!(right.pixels, vec![2; 8]);
    }

    /// Makes a picture whose pixels carry their own number, counted from 1.
    fn picture(width: usize, height: usize, opaque: bool) -> Image {
        let pixels = (0..width * height).flat_map(|i| [i as u8 + 1, 0, 0, 0]);
        Image {
            width,
            height,
            opaque,
            pixels: pixels.collect(),
        }
    }

    /// Returns the first byte of each pixel, row by row.
    fn firsts(frame: &[u8]) -> Vec<u8> {
        frame.chunks_exact(4).map(|p| p[0]).collect()
    }

    /// A picture counts against the room until it is replaced or removed, and a size that is
    /// negative or overflows never fits.
    #[test]
    fn pictures_are_kept_only_as_far_as_there_is_room_for_them() {
        // There is room for four pixels.
        let mut kept = Pictures::new(16);
        assert!(kept.room(&1, (2, 1)) && kept.room(&1, (4, 1)) && !kept.room(&1, (5, 1)));
        kept.put(1, picture(3, 1, true));
        assert!(kept.room(&2, (1, 1)) && !kept.room(&2, (2, 1)));
        assert!(kept.room(&1, (2, 2)), "in place of its own");
        kept.put(1, picture(1, 1, true));
        assert!(kept.room(&2, (3, 1)));
        kept.remove(&1);
        kept.remove(&1);
        assert!(kept.room(&2, (4, 1)));
        for size in [(i32::MAX, i32::MAX), (-1, 1), (i32::MIN, i32::MAX)] {
            assert!(!kept.room(&2, size), "{size:?}");
        }
    }

    /// A picture that hangs over an edge is cut there, and one that lies outside is not drawn.
    #[test]
    fn a_picture_is_drawn_only_inside_the_frame() {
        let img = picture(2, 2, true);
        let drawn = |x, y| {
            let mut frame = vec![0u8; 3 * 3 * 4];
            blit(&mut frame, 3, 3, &img, x, y);
            firsts(&frame)
        };
        assert_eq!(drawn(0, 0), [1, 2, 0, 3, 4, 0, 0, 0, 0]);
        assert_eq!(
            drawn(2, 2),
            [0, 0, 0, 0, 0, 0, 0, 0, 1],
            "over the far edges"
        );
        assert_eq!(
            drawn(-1, -1),
            [4, 0, 0, 0, 0, 0, 0, 0, 0],
            "over the near ones"
        );
        for (x, y) in [
            (3, 0),
            (0, 3),
            (-2, 0),
            (0, -2),
            (i32::MAX, 0),
            (i32::MIN, 0),
        ] {
            assert_eq!(drawn(x, y), [0; 9], "{x},{y}: outside");
        }
    }

    #[test]
    fn what_can_be_seen_through_is_laid_over_what_is_there() {
        let img = Image {
            width: 2,
            height: 1,
            opaque: false,
            // The first pixel is a half transparent red, and the second is fully transparent.
            pixels: vec![0, 0, 100, 128, 0, 0, 0, 0],
        };
        let mut frame = vec![200u8; 8];
        blit(&mut frame, 2, 1, &img, 0, 0);
        assert_eq!(frame, [99, 99, 199, 255, 200, 200, 200, 255]);
    }

    #[test]
    fn a_window_is_cut_out_of_its_shadow() {
        let frame = picture(4, 3, true).pixels;
        assert_eq!(firsts(&crop(&frame, 4, (1, 1), (2, 2))), [6, 7, 10, 11]);
        assert_eq!(crop(&frame, 4, (0, 0), (4, 3)), frame);
    }

    /// A picture is read only if all its rows lie inside the memory, whatever numbers the app
    /// gives.
    #[test]
    fn a_buffer_smaller_than_its_app_says_is_no_picture() {
        let memory: Vec<u8> = (0..64).collect();
        let read = |place, size| {
            // SAFETY: the pointer and the length are those of one live slice.
            unsafe { Image::read(memory.as_ptr(), memory.len(), place, size, true) }
        };
        // The picture is two rows of two pixels. It starts at byte 4, and its rows are 16 bytes
        // apart.
        let img = read((4, 16), (2, 2)).unwrap();
        assert_eq!(img.pixels[..8], memory[4..12]);
        assert_eq!(img.pixels[8..], memory[20..28]);
        assert!(read((0, 16), (4, 4)).is_some(), "all of it");
        for (place, size) in [
            ((1, 16), (4, 4)),
            ((0, 16), (4, 5)),
            ((0, 8), (4, 4)),
            ((-4, 16), (1, 1)),
            ((0, -16), (1, 2)),
            ((0, 16), (-1, 1)),
            ((0, i32::MAX), (i32::MAX, i32::MAX)),
            ((i32::MAX, i32::MAX), (1, i32::MAX)),
        ] {
            assert!(read(place, size).is_none(), "{place:?} {size:?}");
        }
    }
}
