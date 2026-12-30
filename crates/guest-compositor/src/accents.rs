// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Puts dead keys on their letters, for an app whose text field is open.
//!
//! A dead key types nothing by itself: it waits for the letter after it, as ´ and e give é. Apps
//! that use Wayland's text-input protocol leave this to the compositor; GTK 4 would type the bare
//! letter. The rules are a Mac's: an accent that does not fit the letter is typed before it, and
//! Space types the accent alone.
//!
//! Where it fits:
//! - `App::key` in `compositor/input.rs` asks [`Accents::key`] about each key pressed in a text
//!   field.
//! - `accents.txt` is the table of dead keys and the letters each can go on.

/// The dead keys that were pressed and still wait for their letter, in the order they were pressed.
#[derive(Default)]
pub struct Accents(Vec<Dead>);

/// A dead key, as its line in `accents.txt` describes it.
#[derive(Clone, Copy, PartialEq)]
struct Dead {
    /// The accent as a character of its own.
    alone: char,
    /// Pairs of characters: a letter, and the same letter with the accent on it.
    letters: &'static str,
}

/// What a key press led to.
#[derive(Debug, PartialEq, Eq)]
pub enum Accented {
    /// No accent is waiting, so the key goes to the app.
    Free,
    /// The key was a dead key. It waits for its letter, and the app gets nothing yet.
    Waits,
    /// This text is typed in place of the key.
    Typed(String),
    /// The waiting accents are dropped, and the app does not get the key.
    GivenUp,
    /// The waiting accents are typed by themselves, and then the key goes to the app.
    Before(String),
}

/// Looks up a dead key by xkb's name for it, such as `dead_acute`. Returns `None` for any other
/// key.
fn dead(name: &str) -> Option<Dead> {
    include_str!("accents.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .find_map(|l| {
            let mut parts = l.splitn(3, ' ');
            (parts.next() == Some(name)).then(|| Dead {
                alone: parts.next().and_then(|a| a.chars().next()).unwrap_or(' '),
                letters: parts.next().unwrap_or(""),
            })
        })
}

impl Dead {
    /// Returns `letter` with this accent on it, if there is such a character.
    fn on(&self, letter: char) -> Option<char> {
        let mut all = self.letters.chars();
        while let (Some(bare), Some(with)) = (all.next(), all.next()) {
            if bare == letter {
                return Some(with);
            }
        }
        None
    }
}

impl Accents {
    /// Takes a key press and says what comes of it. `name` is xkb's name for what the key types,
    /// and `types` is the character, if it types one.
    pub fn key(&mut self, name: &str, types: Option<char>) -> Accented {
        if let Some(d) = dead(name) {
            // The same dead key pressed twice types the accent itself.
            if self.0 == [d] {
                self.0.clear();
                return Accented::Typed(d.alone.into());
            }
            self.0.push(d);
            return Accented::Waits;
        }
        if self.0.is_empty() {
            return Accented::Free;
        }
        let alone = self.alone();
        let waiting = std::mem::take(&mut self.0);
        match types {
            Some(' ') => Accented::Typed(alone),
            Some(c) => {
                // Two accents fit some letters in one order only, so the other order is tried too.
                let put = |c: char, d: &Dead| d.on(c);
                let with = waiting
                    .iter()
                    .try_fold(c, put)
                    .or_else(|| waiting.iter().rev().try_fold(c, put));
                Accented::Typed(with.map_or_else(|| format!("{alone}{c}"), String::from))
            }
            None if matches!(name, "BackSpace" | "Escape") => Accented::GivenUp,
            None => Accented::Before(alone),
        }
    }

    /// Forgets the waiting accents.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Returns the waiting accents as characters of their own.
    fn alone(&self) -> String {
        self.0.iter().map(|d| d.alone).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The answer that types `s`.
    fn typed(s: &str) -> Accented {
        Accented::Typed(s.into())
    }

    /// Each case is a dead key, the character typed after it and the text that comes of both.
    #[test]
    fn an_accent_goes_on_the_letter_after_it() {
        for (dead, letter, want) in [
            ("dead_acute", 'e', "é"),
            ("dead_grave", 'A', "À"),
            ("dead_diaeresis", 'ι', "ϊ"),
            ("dead_acute", 'ε', "έ"),
            ("dead_caron", 'ž', "ˇž"),
            ("dead_acute", 'x', "´x"),
            ("dead_circumflex", ' ', "^"),
            ("dead_breve", 'и', "й"),
        ] {
            let mut a = Accents::default();
            assert_eq!(a.key(dead, None), Accented::Waits);
            assert_eq!(a.key("", Some(letter)), typed(want));
            assert_eq!(a.key("a", Some('a')), Accented::Free);
        }
    }

    #[test]
    fn two_accents_go_on_one_letter_in_either_order() {
        for pair in [
            ["dead_circumflex", "dead_acute"],
            ["dead_acute", "dead_circumflex"],
        ] {
            let mut a = Accents::default();
            a.key(pair[0], None);
            a.key(pair[1], None);
            assert_eq!(a.key("a", Some('a')), typed("ấ"));
        }
        let mut a = Accents::default();
        a.key("dead_acute", None);
        assert_eq!(a.key("dead_acute", None), typed("´"));
    }

    /// Backspace drops a waiting accent; Return types it and then goes to the app itself.
    #[test]
    fn other_keys_end_the_wait() {
        let mut a = Accents::default();
        assert_eq!(a.key("a", Some('a')), Accented::Free);
        a.key("dead_acute", None);
        assert_eq!(a.key("BackSpace", None), Accented::GivenUp);
        a.key("dead_acute", None);
        assert_eq!(a.key("Return", None), Accented::Before("´".into()));
        assert_eq!(a.key("Return", None), Accented::Free);
    }
}
