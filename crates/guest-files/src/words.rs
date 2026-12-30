// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Every text that Files shows, one function for each.
//!
//! Each function looks its line up by its key. The British English lines are in
//! `words/en.js`, the other languages in `words/lang`; `keys.txt` names the ones that are
//! built into Files.
//!
//! Where it fits:
//! - Called by `app.rs`, `menu.rs`, `view.rs` and `shell.rs`, with the words of
//!   [`crate::language::Language`].
//! - Dates are written by `human.rs`.

use sealedoff_words::Words;

/// The shortcut for Open, as a Mac shows it. The Mac's ⌘ reaches the Space as Ctrl. Shortcuts are
/// signs, so they are the same in every language.
pub const SHORTCUT_OPEN: &str = "⌘O";
/// The shortcut for Copy to….
pub const SHORTCUT_COPY_TO: &str = "⇧⌘S";

/// Returns the window's title.
pub fn title(w: &Words) -> String {
    w.t("filesApp.title", &[])
}

/// Returns the name shown for the home.
pub fn home(w: &Words) -> String {
    w.t("filesApp.home", &[])
}

/// Returns the name shown for the folder where files sent from other Spaces arrive.
pub fn from_other_spaces(w: &Words) -> String {
    w.t("files.incoming", &[])
}

/// Returns the name to show for a standard folder or `From other Spaces`, directly in the home.
/// Returns `None` for any other folder. On disk each of them has one name in every language.
pub fn home_folder(w: &Words, name: &std::ffi::OsStr) -> Option<String> {
    if name == crate::FROM_OTHER_SPACES {
        return Some(from_other_spaces(w));
    }
    crate::STANDARD_FOLDERS
        .iter()
        .find(|f| name == **f)
        .map(|f| w.t(&format!("filesApp.folder.{}", f.to_lowercase()), &[]))
}

pub fn menu_file(w: &Words) -> String {
    w.t("filesApp.menu.file", &[])
}

pub fn open(w: &Words) -> String {
    w.t("filesApp.open", &[])
}

pub fn send_to(w: &Words) -> String {
    w.t("filesApp.sendTo", &[])
}

pub fn copy_to(w: &Words) -> String {
    w.t("filesApp.copyTo", &[])
}

pub fn move_to(w: &Words) -> String {
    w.t("filesApp.moveTo", &[])
}

pub fn column_name(w: &Words) -> String {
    w.t("filesApp.column.name", &[])
}

pub fn column_size(w: &Words) -> String {
    w.t("filesApp.column.size", &[])
}

pub fn column_modified(w: &Words) -> String {
    w.t("filesApp.column.modified", &[])
}

pub fn empty_folder(w: &Words) -> String {
    w.t("filesApp.empty", &[])
}

pub fn cant_read(w: &Words) -> String {
    w.t("filesApp.cantRead", &[])
}

pub fn not_sent(w: &Words) -> String {
    w.t("filesApp.notSent", &[])
}

/// Says that a send was offered to the Mac without `n` things that cannot be sent.
pub fn left_out(w: &Words, n: u64) -> String {
    w.plural("filesApp.leftOut", n, &[])
}

/// Says that nothing was sent, because it was more than `most` files and folders.
pub fn too_many(w: &Words, most: usize) -> String {
    w.t("filesApp.tooMany", &[("most", &w.number(most as u64))])
}

/// Says that nothing of what was selected can be sent.
pub fn nothing_to_send(w: &Words) -> String {
    w.t("filesApp.nothingToSend", &[])
}

/// Says that only `opened` of the `all` selected things were opened.
pub fn opened_some(w: &Words, opened: usize, all: usize) -> String {
    let (opened, all) = (w.number(opened as u64), w.number(all as u64));
    w.t("filesApp.openedSome", &[("opened", &opened), ("all", &all)])
}

/// Returns how many entries a folder has: "1 item", "12 items".
pub fn items(w: &Words, n: usize) -> String {
    w.plural("filesApp.items", n as u64, &[])
}

/// Returns how many entries are selected, with the size of the files among them if there is one: "3
/// selected", "3 selected · 4.1 MB".
pub fn selected(w: &Words, n: usize, size: Option<&str>) -> String {
    match size {
        Some(s) => w.plural("filesApp.selectedSize", n as u64, &[("size", s)]),
        None => w.plural("filesApp.selected", n as u64, &[]),
    }
}

/// Says that the Mac is being asked where to send `what`.
pub fn asking(w: &Words, what: &What) -> String {
    match what {
        What::One(name) => w.t("filesApp.asking.name", &[("name", name)]),
        What::Many(n) => w.plural("filesApp.asking", *n as u64, &[]),
    }
}

/// Says that the agent could not open the file `name`.
pub fn cant_open(w: &Words, name: &str) -> String {
    w.t("filesApp.cantOpen", &[("name", name)])
}

/// What is being sent: one thing by its name, or how many there are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    One(String),
    Many(usize),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;

    /// Counts, sizes and names are put into their lines.
    #[test]
    fn counts() {
        let w = &Language::of("en-GB", None).words;
        assert_eq!(items(w, 0), "0 items");
        assert_eq!(items(w, 1), "1 item");
        assert_eq!(items(w, 12), "12 items");
        assert_eq!(selected(w, 3, Some("4.1 MB")), "3 selected · 4.1 MB");
        assert_eq!(selected(w, 2, None), "2 selected");
        assert_eq!(
            asking(w, &What::Many(3)),
            "Asking the Mac where to send 3 items…"
        );
        assert_eq!(
            asking(w, &What::One("invoice.pdf".into())),
            "Asking the Mac where to send “invoice.pdf”…"
        );
        // A name that runs the other way is set apart, so it cannot turn the sentence around.
        assert_eq!(
            cant_open(w, "דוח.pdf"),
            "Couldn’t open “\u{2068}דוח.pdf\u{2069}”."
        );
    }

    /// Folders that Files knows get their name from the table, and any other folder gets none.
    #[test]
    fn the_homes_folders() {
        let w = &Language::of("en-GB", None).words;
        for f in crate::STANDARD_FOLDERS {
            assert_eq!(home_folder(w, f.as_ref()).as_deref(), Some(f));
        }
        let incoming = home_folder(w, crate::FROM_OTHER_SPACES.as_ref());
        assert_eq!(incoming.as_deref(), Some("From other Spaces"));
        assert_eq!(home_folder(w, "Reports".as_ref()), None);
    }

    /// Every line these functions look up is built into Files. A missing one would show its key.
    #[test]
    fn no_line_is_missing() {
        let w = &Language::of("en-GB", None).words;
        for f in [
            title,
            home,
            from_other_spaces,
            menu_file,
            open,
            send_to,
            copy_to,
            move_to,
            column_name,
            column_size,
            column_modified,
            empty_folder,
            cant_read,
            not_sent,
        ] {
            let said = f(w);
            assert!(!said.starts_with("files"), "{said}");
        }
    }
}
