// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what the messages about windows carry: rectangles, the state of a key, a pinch, and the
//! text field that has the cursor. It also holds the limits of a window and of composed text.
//!
//! Where it fits:
//! - The compositor in a Space (`crates/guest-compositor`) and `crates/desktop-macos` exchange
//!   these.
//! - `crates/window-core` checks a window against the real display memory; here only the limits
//!   that hold for every Space are checked.

use super::validate::check;
use serde::{Deserialize, Serialize};

/// The longest title of a window, in bytes. The Mac shows it inside the frame that it draws itself.
pub const MAX_TITLE: usize = 256;
/// The highest number that a guest may give a window. On the Mac the 8 bits above it say which
/// Space the window belongs to.
pub const MAX_WINDOW_ID: u32 = 0x00ff_ffff;
/// The most changed rectangles in one `WindowDamage`.
pub const MAX_RECTS: usize = 64;
/// The longest side of a window, in pixels, as on a 6K display.
pub const MAX_SIDE: u32 = 6144;
/// The largest place in the display memory at which a window may begin, in bytes.
pub const MAX_DISPLAY_BYTES: u64 = 1 << 30;

/// A rectangle in a window, in pixels from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Whether a key went down or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyState {
    Released,
    Pressed,
}

/// Where a pinch on the trackpad is: it begins, moves, and ends or is called off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PinchPhase {
    Begin,
    Update,
    End,
    Cancel,
}

/// What the app in a window does with composed text now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextField {
    /// The app takes composed text, but its cursor is not in a text field.
    #[default]
    None,
    /// The app does not say whether it has text fields. Finished text is typed into it as keys.
    Keys,
    /// The cursor is in a text field.
    Text {
        kind: FieldKind,
        /// Where the cursor is, in the window's pixels, if the app says so.
        cursor: Option<Rect>,
    },
}

/// The kinds of text field that the Mac treats differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldKind {
    Plain,
    /// A field for a password. Nothing is composed in it, as on the Mac.
    Secret,
    /// A terminal. A letter that is held down repeats; in other fields the Mac offers its accents.
    Terminal,
}

/// The longest text in one `Preedit` or `Commit`, in bytes. A message of Wayland holds 4096.
pub const MAX_COMPOSED: usize = 2048;
/// The most characters that a `Commit` may replace.
pub const MAX_REPLACED: u32 = 32;

/// Returns whether `s` can come from an input method: not too long, and without control characters.
/// The end of a line is sent as a key.
pub fn composed_ok(s: &str) -> bool {
    s.len() <= MAX_COMPOSED && !s.chars().any(char::is_control)
}

/// The longest name of a keyboard layout or variant, in bytes.
pub const MAX_KEYMAP_NAME: usize = 32;

/// Returns whether `s` can be the name of a layout or variant for xkb: lower-case letters, digits,
/// `_` and `-`. A layout has to have a name; a variant may be empty (`empty_ok`).
pub(super) fn keymap_name(s: &str, empty_ok: bool) -> bool {
    (empty_ok || !s.is_empty())
        && s.len() <= MAX_KEYMAP_NAME
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
}

/// Returns whether `v` can be the width or the height of a window.
pub(super) fn side(v: u32) -> bool {
    (1..=MAX_SIDE).contains(&v)
}

/// Checks the number of a window.
pub(super) fn window_ok(window: u32) -> Result<(), &'static str> {
    check((1..=MAX_WINDOW_ID).contains(&window), "window id")
}

/// Checks the size of a window, and that its place in the display memory begins at a whole page of
/// 4096 bytes.
pub(super) fn surface_ok(width: u32, height: u32, offset: u64) -> Result<(), &'static str> {
    check(side(width) && side(height), "window size")?;
    let placed = offset.is_multiple_of(4096) && offset <= MAX_DISPLAY_BYTES;
    check(placed, "window offset")
}
