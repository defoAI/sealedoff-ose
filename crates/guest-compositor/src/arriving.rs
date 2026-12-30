// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Puts together text that the host pastes into this Space, from the parts it arrives in.
//!
//! A message holds only a part of a long text, so the text is kept here until its last part is
//! there.
//!
//! Where it fits:
//! - `compositor/clipboard.rs` adds each part, and offers the finished text to the apps.

use sealedoff_protocol::MAX_CLIPBOARD;
use std::collections::HashMap;

/// The texts that are not complete yet, each under the number of its request. `None` marks one that
/// has grown too long: the parts that still come are then dropped, and its end is not taken for the
/// whole.
#[derive(Default)]
pub struct Arriving(HashMap<u32, Option<Vec<u8>>>);

impl Arriving {
    /// Adds the next part of `request`. Returns the whole text after its `last` part, and `None`
    /// before that or when the text is longer than [`MAX_CLIPBOARD`].
    pub fn add(&mut self, request: u32, part: &[u8], last: bool) -> Option<Vec<u8>> {
        let text = self.0.entry(request).or_insert_with(|| Some(Vec::new()));
        match text {
            Some(t) if t.len() + part.len() <= MAX_CLIPBOARD => t.extend_from_slice(part),
            _ => *text = None,
        }
        if !last {
            return None;
        }
        self.0.remove(&request).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two texts arrive at once, and each is returned with its own last part.
    #[test]
    fn a_text_is_there_with_its_last_part() {
        let mut a = Arriving::default();
        assert_eq!(a.add(1, b"one ", false), None);
        assert_eq!(a.add(2, b"another", true).as_deref(), Some(&b"another"[..]));
        assert_eq!(a.add(1, b"text", true).as_deref(), Some(&b"one text"[..]));
        assert!(a.0.is_empty());
    }

    /// A text over the limit is dropped completely, its last part included.
    #[test]
    fn more_than_fits_is_none_of_it() {
        let mut a = Arriving::default();
        let most = vec![b'x'; MAX_CLIPBOARD];
        assert_eq!(a.add(1, &most, true).map(|t| t.len()), Some(MAX_CLIPBOARD));
        a.add(1, &most, false);
        assert_eq!(a.add(1, b"y", false), None);
        assert_eq!(a.add(1, b"the end", true), None, "not its end alone");
        assert!(a.0.is_empty());
    }
}
