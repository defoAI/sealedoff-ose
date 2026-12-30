// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines the messages between SealedOff and an app's window process.
//!
//! Each message is one JSON object on a line of its own, sent over the private socket pair that the
//! process was started with. SealedOff begins with [`Hello`], and a file descriptor follows it: the
//! Space's display memory, for reading only. After that SealedOff sends [`Down`] messages, which
//! say what to draw, and the window process sends [`Up`] messages, which say what the user did.
//!
//! Where it fits:
//! - `apps/process.rs` is SealedOff's end of the socket, and `helper.rs` is the window process's.
//! - The window process is not trusted. This file limits the length of a line; `apps/process.rs`
//!   checks what the message says.

use sealedoff_window_core::TextField;
use serde::{Deserialize, Serialize};
use std::io::Read;

/// The longest line a window process accepts, in bytes. The longest message carries an icon, whose
/// 64×64 pixels take 32 KiB in hex.
pub const MAX_DOWN: usize = 64 * 1024;
/// The longest line SealedOff accepts, in bytes. A window process sends only short messages. The
/// longest carries composed text: 2048 bytes, or twice as many when each has to be escaped.
pub const MAX_UP: usize = 8 * 1024;

/// Text the user typed. It is sent on, but its `Debug` form hides it, so that it appears in no log
/// and in no message of a failed test.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Unsaid(pub String);

impl std::fmt::Debug for Unsaid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("(text)")
    }
}

/// How the frame of a Space's windows looks: [`crate::windowhost::Look`] with a string of its own,
/// for a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    /// The Space's colour on a Mac in light mode, as red, green and blue.
    pub light: [u8; 3],
    /// Its shade in dark mode.
    pub dark: [u8; 3],
    /// The name of an SF Symbol.
    pub symbol: String,
    /// The Space forgets its files when it closes, so its frame is dashed.
    pub forgets: bool,
}

impl From<crate::windowhost::Look<'_>> for Look {
    fn from(l: crate::windowhost::Look<'_>) -> Self {
        Look {
            light: l.light,
            dark: l.dark,
            symbol: l.symbol.to_string(),
            forgets: l.forgets,
        }
    }
}

impl<'a> From<&'a Look> for crate::windowhost::Look<'a> {
    fn from(l: &'a Look) -> Self {
        crate::windowhost::Look {
            light: l.light,
            dark: l.dark,
            symbol: &l.symbol,
            forgets: l.forgets,
        }
    }
}

/// A small button right of the tag on each of a Space's windows, which says what the Space does
/// now, such as playing sound. The Mac draws it, so a Space can neither fake it nor hide it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chip {
    /// Names the chip when a press is reported.
    pub key: String,
    /// The name of an SF Symbol.
    pub symbol: String,
    /// Text beside the symbol, for what must be readable at a glance. Empty for the symbol alone.
    #[serde(default)]
    pub text: String,
    /// What a press does. Shown as a tooltip and read by VoiceOver.
    pub say: String,
}

/// How a window process appears on the Mac: its name, its icon and its menus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    /// The app's name and its Space's.
    pub name: String,
    /// The app's icon, as 64×64 RGBA pixels in hex.
    pub rgba: Option<String>,
    /// An SF Symbol for an app without an icon. When this is empty too, the Space's symbol is used.
    pub glyph: String,
    /// The Space's colour and symbol, for the icon.
    pub look: Look,
    /// The titles of the menu items, in the order of [`crate::apps::Words`].
    pub menu: [String; 8],
}

/// The first message to a window process.
#[derive(Debug, Serialize, Deserialize)]
pub struct Hello {
    /// The display slot of its Space, which is in the number of each of its windows.
    pub slot: u8,
    /// The display memory's size in bytes.
    pub memory: usize,
    pub identity: Identity,
}

/// A message from SealedOff to a window process. Most are calls of the function with the same name
/// in [`crate::windowhost`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Down {
    /// Sets a new name, icon and menus.
    Identity {
        identity: Box<Identity>,
    },
    /// Opens a window.
    Open {
        window: u32,
        width: u32,
        height: u32,
        look: Look,
        tag: String,
        title: String,
        /// Whether the window may take the keyboard, as in [`crate::windowhost::Focus`]: 0 no, 1 if
        /// a window of this process has it now, 2 yes, because the user opened it.
        focus: u8,
    },
    Present {
        window: u32,
        offset: u64,
        width: u32,
        height: u32,
        stride: u32,
    },
    Resize {
        window: u32,
        width: u32,
        height: u32,
    },
    Close {
        window: u32,
    },
    /// Gives every window the Space's new look and name.
    Restyle {
        look: Look,
        tag: String,
    },
    /// Hides every window, or shows them again: the Space is paused behind a lock.
    Hidden {
        hidden: bool,
    },
    /// Replaces the chips on every window of this process.
    Chips {
        chips: Vec<Chip>,
    },
    Focus {
        window: u32,
    },
    /// Says where composed text goes in this window now.
    Field {
        window: u32,
        field: TextField,
    },
    /// Asks macOS to bring this app to the front.
    Activate,
    /// Lets process `pid` come to the front in place of this one. Answered with [`Up::Yielded`].
    Yield {
        pid: i32,
    },
    /// Hides this app, as ⌘H does.
    Hide,
    Minimize {
        window: u32,
    },
    /// For self-tests: does something in a window as if the user had done it.
    #[cfg(feature = "self-test")]
    Simulate {
        what: Simulated,
        window: u32,
    },
}

/// What a self-test has a window process do, as if the user had done it. Keys are macOS key codes,
/// and a click is at a guest pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg(feature = "self-test")]
pub enum Simulated {
    /// Presses and releases a key.
    Key(u16),
    /// Presses a key with ⌘.
    Shortcut(u16),
    /// Presses a key with Shift and ⌘.
    ShiftShortcut(u16),
    Click {
        x: i32,
        y: i32,
        right: bool,
    },
    /// Presses the close button.
    Close,
    /// Presses the window's first chip.
    Chip,
}

/// A message from a window process to SealedOff: the process is ready, or the user did something in
/// one of its windows. Sizes and positions are in guest pixels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "snake_case")]
pub enum Up {
    /// The process has finished launching.
    Ready,
    /// The answer to [`Down::Yield`]: the other process may come to the front.
    Yielded,
    /// A key, as AppKit gave it. `kind` is one of `crate::windowhost::kind`.
    Key {
        window: u32,
        kind: i32,
        code: u16,
    },
    /// The pointer, with the numbers `windowhost.m` gives.
    Pointer {
        window: u32,
        kind: i32,
        x: i32,
        y: i32,
        buttons: u32,
    },
    Resized {
        window: u32,
        width: u32,
        height: u32,
    },
    Closed {
        window: u32,
    },
    /// The user pressed a chip. `key` is [`Chip::key`].
    Chip {
        window: u32,
        key: String,
    },
    /// A window took the keyboard, or lost it.
    KeyWindow {
        window: u32,
        has: bool,
    },
    /// The Mac's keyboard layout, as this process sees it.
    Layout {
        id: String,
        iso: bool,
    },
    /// Text that is being composed, as in the protocol's message of the same name.
    Preedit {
        window: u32,
        text: Unsaid,
        from: u32,
        to: u32,
    },
    /// Text that is final, as in the protocol's message of the same name.
    Commit {
        window: u32,
        text: Unsaid,
        replace: u32,
    },
}

/// Encodes a message as one line.
pub fn line<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = serde_json::to_vec(v).unwrap_or_default();
    out.push(b'\n');
    out
}

/// Reads one line of at most `max` bytes. Returns `None` when the other end has closed the socket.
///
/// It reads one byte at a time, so that nothing after the line is taken: a file descriptor may
/// follow it.
pub fn read_line(from: &mut impl Read, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match from.read(&mut b) {
            Ok(0) => return Ok(None),
            Ok(_) if b[0] == b'\n' => return Ok(Some(out)),
            Ok(_) if out.len() >= max => {
                return Err(std::io::Error::other("a line too long"));
            }
            Ok(_) => out.push(b[0]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Encodes bytes in hex.
pub fn hex(bytes: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(D[(b >> 4) as usize] as char);
        s.push(D[(b & 15) as usize] as char);
    }
    s
}

/// Decodes hex. Returns `None` for text that is not hex.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_text_composed_fits_in_a_line_and_is_never_shown() {
        let said = Up::Commit {
            window: 7,
            text: Unsaid("\"\\".repeat(1024)),
            replace: 1,
        };
        let l = line(&said);
        assert!(l.len() <= MAX_UP, "{}", l.len());
        assert_eq!(serde_json::from_slice::<Up>(&l).unwrap(), said);
        assert!(format!("{said:?}").contains("text: (text)"), "{said:?}");
    }
}
