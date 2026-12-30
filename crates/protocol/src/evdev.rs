// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Names Linux's numbers for the keys and pointer buttons that SealedOff's code mentions.
//!
//! A key crosses to a Space as its number, so the Mac and the Space must mean the same key by it.
//! The numbers and names are those of Linux's `input-event-codes.h`. A key that no code mentions is
//! not listed, but its number is sent all the same.
//!
//! Where it fits:
//! - `crates/window-core/src/keys.rs` turns the Mac's keys into these numbers, and
//!   `messages/mod.rs` sends them (`HostMsg::Key`).
//! - The compositor and Files read them in a Space.

pub const KEY_ESC: u32 = 1;
pub const KEY_BACKSPACE: u32 = 14;
pub const KEY_Q: u32 = 16;
pub const KEY_W: u32 = 17;
pub const KEY_R: u32 = 19;
pub const KEY_O: u32 = 24;
pub const KEY_LEFTBRACE: u32 = 26;
pub const KEY_ENTER: u32 = 28;
pub const KEY_LEFTCTRL: u32 = 29;
pub const KEY_A: u32 = 30;
pub const KEY_S: u32 = 31;
pub const KEY_C: u32 = 46;
pub const KEY_V: u32 = 47;
pub const KEY_CAPSLOCK: u32 = 58;
pub const KEY_F10: u32 = 68;
pub const KEY_KPENTER: u32 = 96;
pub const KEY_RIGHTCTRL: u32 = 97;
pub const KEY_RIGHTALT: u32 = 100;
pub const KEY_HOME: u32 = 102;
pub const KEY_UP: u32 = 103;
pub const KEY_PAGEUP: u32 = 104;
pub const KEY_LEFT: u32 = 105;
pub const KEY_RIGHT: u32 = 106;
pub const KEY_END: u32 = 107;
pub const KEY_DOWN: u32 = 108;
pub const KEY_PAGEDOWN: u32 = 109;
pub const KEY_DELETE: u32 = 111;
pub const KEY_COMPOSE: u32 = 127;

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
