// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Draws a window's surfaces over each other as one picture, and works out their places and sizes.
//!
//! A window can consist of several surfaces: its own, its layers (Wayland's subsurfaces) and its
//! menus. Places and sizes are in logical units; the density says how many pixels a unit has.
//!
//! Where it fits:
//! - `App::compose` in `compositor.rs` draws the window and each of its menus with [`draw_tree`].
//! - `App::under` uses the same places to find the surface under the pointer.
//! - `pixels.rs` copies, stretches and blends the pixels.

use super::*;
use crate::pixels::{blit, stretch};

/// Returns how many pixels of its buffer the app says make one logical unit, at least 1.
pub(super) fn buffer_scale(states: &SurfaceData) -> i32 {
    states
        .cached_state
        .get::<SurfaceAttributes>()
        .current()
        .buffer_scale
        .max(1)
}

/// Returns how large `image` is shown, in logical units. The app's viewport decides; without one it
/// is the picture's own size at its buffer scale.
pub(super) fn shown(states: &SurfaceData, image: &Image) -> Size<i32, Logical> {
    let viewport = states
        .cached_state
        .get::<ViewportCachedState>()
        .current()
        .size();
    let k = buffer_scale(states);
    viewport.unwrap_or_else(|| (image.width as i32 / k, image.height as i32 / k).into())
}

/// Returns how many pixels `image` has for each logical unit, rounded to a whole number from 1 to 4
/// if the app has set a viewport, and otherwise its buffer scale.
pub(super) fn density(states: &SurfaceData, image: &Image) -> i32 {
    let viewport = *states.cached_state.get::<ViewportCachedState>().current();
    let Some(size) = viewport.size().filter(|s| s.w > 0) else {
        return buffer_scale(states);
    };
    let from = viewport.src.map_or(image.width as f64, |src| {
        src.size.w * buffer_scale(states) as f64
    });
    ((from / size.w as f64).round() as i32).clamp(1, 4)
}

/// Moves `popup` into `window`, and shrinks it if it is larger. A menu longer than its window is
/// asked to be shorter, and toolkits then let it scroll; cut off, its end would be out of reach.
pub(super) fn within(
    window: Rectangle<i32, Logical>,
    popup: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let w = popup.size.w.min(window.size.w).max(1);
    let h = popup.size.h.min(window.size.h).max(1);
    let x = popup.loc.x.min(window.loc.x + window.size.w - w);
    let y = popup.loc.y.min(window.loc.y + window.size.h - h);
    Rectangle::new(
        (x.max(window.loc.x), y.max(window.loc.y)).into(),
        (w, h).into(),
    )
}

/// Returns where `surface`, one of `top`'s tree, starts, when its parent starts at `parent`. For
/// `top` itself, `parent` is already its place.
pub(super) fn layer_start(
    top: &WlSurface,
    surface: &WlSurface,
    states: &SurfaceData,
    parent: &Point<i32, Logical>,
) -> Point<i32, Logical> {
    if surface == top {
        return *parent;
    }
    let mut place = states.cached_state.get::<SubsurfaceCachedState>();
    *parent + place.current().location
}

/// Draws `top` and its subsurfaces into `frame`, the lowest first.
///
/// The frame is `fw` by `fh` pixels, with `k` pixels to a logical unit, and `top` starts at `at`. A
/// surface without a picture is left out, and so is one that would have to be stretched to more
/// than [`MAX_SIDE`].
pub(super) fn draw_tree(
    frame: &mut [u8],
    fw: usize,
    fh: usize,
    images: &Pictures<WlSurface>,
    top: &WlSurface,
    at: Point<i32, Logical>,
    k: i32,
) {
    with_surface_tree_upward(
        top,
        at,
        |s, st, p| TraversalAction::DoChildren(layer_start(top, s, st, p)),
        |s, st, p| {
            let at = layer_start(top, s, st, p);
            let Some(img) = images.get(s) else { return };
            let size = shown(st, img);
            let want = ((size.w * k).max(0) as usize, (size.h * k).max(0) as usize);
            let own = buffer_scale(st) as f64;
            let src = st.cached_state.get::<ViewportCachedState>().current().src;
            if src.is_none() && want == (img.width, img.height) {
                blit(frame, fw, fh, img, at.x * k, at.y * k);
            } else if want.0 <= MAX_SIDE as usize && want.1 <= MAX_SIDE as usize {
                // The picture has another scale than the frame, or only a part of it is shown. A
                // menu's first picture can be drawn before its app knows the scale of the screen.
                let part = src.map_or((0.0, 0.0, img.width as f64, img.height as f64), |r| {
                    let (x, y, w, h) = (r.loc.x, r.loc.y, r.size.w, r.size.h);
                    (x * own, y * own, w * own, h * own)
                });
                blit(frame, fw, fh, &stretch(img, part, want), at.x * k, at.y * k);
            }
        },
        |_, _, _| true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_stays_inside_its_window() {
        let r = |x: i32, y: i32, w: i32, h: i32| {
            Rectangle::<i32, Logical>::new((x, y).into(), (w, h).into())
        };
        let window = r(0, 0, 800, 600);
        assert_eq!(within(window, r(10, 20, 200, 300)), r(10, 20, 200, 300));
        assert_eq!(within(window, r(700, 500, 200, 300)), r(600, 300, 200, 300));
        assert_eq!(within(window, r(-40, -5, 200, 300)), r(0, 0, 200, 300));
        // A menu longer than the window becomes as long as the window and starts at its top.
        assert_eq!(within(window, r(10, 20, 200, 900)), r(10, 0, 200, 600));
        // For a submenu, the window starts to the left of its parent menu and above it.
        assert_eq!(
            within(r(-600, -100, 800, 600), r(190, 0, 200, 50)),
            r(0, 0, 200, 50)
        );
    }
}
