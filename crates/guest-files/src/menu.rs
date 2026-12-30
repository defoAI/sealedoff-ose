// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The menus of Files: what is in them, where they are, and how the pointer and the keys move in
//! them.
//!
//! The right-click menu has **Open** and **Send to…**, whose submenu has **Copy to…** and **Move
//! to…**. The File menu has **Open** (⌘O), **Copy to…** (⇧⌘S) and **Move to…**.
//!
//! How it works:
//! - The pointer highlights an item and opens a submenu. A click chooses, and a click outside
//!   closes the menu.
//! - ↑ and ↓ move, → or Enter opens a submenu, ← closes it, Enter chooses and Escape closes the
//!   menu.
//! - In a right-to-left language a menu opens to the left, and → and ← change places.
//!
//! Where it fits:
//! - `app.rs` opens a menu, passes on clicks and keys, and does what the [`Outcome`] says.
//! - `view.rs` paints it. Everything is drawn inside the window, so a menu is moved until it fits.

use sealedoff_words::Words;

use crate::canvas::Rect;
use crate::text::Fonts;
use crate::words;

/// What choosing an item does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    CopyTo,
    MoveTo,
}

/// One line of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Action {
        label: String,
        shortcut: Option<&'static str>,
        action: Action,
        enabled: bool,
    },
    Submenu {
        label: String,
        items: Vec<Item>,
        enabled: bool,
    },
    Separator,
}

impl Item {
    /// Returns whether the item can be highlighted and chosen. A separator cannot.
    pub fn enabled(&self) -> bool {
        match self {
            Item::Action { enabled, .. } | Item::Submenu { enabled, .. } => *enabled,
            Item::Separator => false,
        }
    }

    /// Returns the item's text; empty for a separator.
    pub fn label(&self) -> &str {
        match self {
            Item::Action { label, .. } | Item::Submenu { label, .. } => label,
            Item::Separator => "",
        }
    }
}

// Measures of a menu, in logical pixels.
pub const ITEM_H: f32 = 22.0;
/// Height of a separator, with the space around its line.
pub const SEPARATOR_H: f32 = 9.0;
/// Space above the first item and below the last.
pub const PAD: f32 = 5.0;
/// Space at the left and the right of an item's text.
pub const SIDE: f32 = 14.0;
/// Text size.
pub const TEXT: f32 = 13.0;
/// The narrowest a menu may be.
const MIN_W: f32 = 150.0;
/// How far a menu stays from the window's edges.
const MARGIN: f32 = 4.0;

/// Which menu it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The right-click menu.
    Context,
    /// The File menu, in the menu bar.
    File,
}

/// One column of items: a menu, or a submenu.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub items: Vec<Item>,
    pub rect: Rect,
    /// The highlighted item, by its number.
    pub hot: Option<usize>,
}

impl Panel {
    /// Lays out a column of items. Its top left corner is at `at`; in a right-to-left language, its
    /// top right one. It is as wide as its widest item, and is moved so that it fits in the window.
    fn new(items: Vec<Item>, at: (f32, f32), window: (f32, f32), fonts: &Fonts) -> Panel {
        // The size: room is kept for a shortcut, or for a submenu's arrow, beside the text.
        let mut w = MIN_W;
        let mut h = 2.0 * PAD;
        for item in &items {
            match item {
                Item::Separator => h += SEPARATOR_H,
                Item::Action {
                    label, shortcut, ..
                } => {
                    let s = shortcut.map_or(0.0, |s| fonts.width(s, TEXT, false) + 28.0);
                    w = w.max(fonts.width(label, TEXT, false) + s + 2.0 * SIDE);
                    h += ITEM_H;
                }
                Item::Submenu { label, .. } => {
                    w = w.max(fonts.width(label, TEXT, false) + 36.0 + 2.0 * SIDE);
                    h += ITEM_H;
                }
            }
        }
        let w = w.ceil();
        // The place: inside the window, even if that is not at `at`.
        let x = if fonts.rtl() { at.0 - w } else { at.0 };
        let x = x.min(window.0 - w - MARGIN).max(MARGIN);
        let y = if at.1 + h > window.1 - MARGIN {
            (window.1 - h - MARGIN).max(MARGIN)
        } else {
            at.1
        };
        Panel {
            items,
            rect: Rect::new(x, y, w, h),
            hot: None,
        }
    }

    /// Returns the rectangle of item `i`, as wide as the menu.
    pub fn item_rect(&self, i: usize) -> Rect {
        let mut y = self.rect.y + PAD;
        for (j, item) in self.items.iter().enumerate() {
            let h = if *item == Item::Separator {
                SEPARATOR_H
            } else {
                ITEM_H
            };
            if j == i {
                return Rect::new(self.rect.x, y, self.rect.w, h);
            }
            y += h;
        }
        Rect::new(self.rect.x, y, self.rect.w, 0.0)
    }

    /// Returns the item at a point, if it can be highlighted: not a separator, and not disabled.
    pub fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.rect.contains(x, y) {
            return None;
        }
        (0..self.items.len())
            .find(|&i| self.item_rect(i).contains(x, y))
            .filter(|&i| self.items[i].enabled())
    }

    /// Returns the item to highlight next, below or above this one. Items that are not enabled are
    /// skipped. At the end of the menu the highlight stays; without one, it starts at the first
    /// item or the last.
    fn step(&self, down: bool) -> Option<usize> {
        let n = self.items.len();
        let ok = |i: usize| self.items[i].enabled();
        match (self.hot, down) {
            (None, true) => (0..n).find(|&i| ok(i)),
            (None, false) => (0..n).rev().find(|&i| ok(i)),
            (Some(h), true) => (h + 1..n).find(|&i| ok(i)).or(Some(h)),
            (Some(h), false) => (0..h).rev().find(|&i| ok(i)).or(Some(h)),
        }
    }
}

/// What a click or a key did to an open menu, and so what `app.rs` has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// There is nothing to do and nothing to paint.
    Nothing,
    /// The menu looks different now: paint it.
    Changed,
    /// An item was chosen: close the menu, then do this.
    Chosen(Action),
    /// Close the menu.
    Close,
}

/// The keys that an open menu understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Escape,
}

/// An open menu, with its submenu if that is open too.
#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    pub kind: Kind,
    pub main: Panel,
    /// The open submenu: the number of the item it belongs to, and its column.
    pub sub: Option<(usize, Panel)>,
    /// The window's size, in which a submenu has to fit.
    window: (f32, f32),
}

/// Returns the items of the right-click menu.
pub fn context_items(w: &Words) -> Vec<Item> {
    vec![
        Item::Action {
            label: words::open(w),
            shortcut: None,
            action: Action::Open,
            enabled: true,
        },
        Item::Separator,
        Item::Submenu {
            label: words::send_to(w),
            items: vec![
                Item::Action {
                    label: words::copy_to(w),
                    shortcut: Some(words::SHORTCUT_COPY_TO),
                    action: Action::CopyTo,
                    enabled: true,
                },
                Item::Action {
                    label: words::move_to(w),
                    shortcut: None,
                    action: Action::MoveTo,
                    enabled: true,
                },
            ],
            enabled: true,
        },
    ]
}

/// Returns the items of the File menu. `enabled` is false when nothing is selected.
pub fn file_items(w: &Words, enabled: bool) -> Vec<Item> {
    vec![
        Item::Action {
            label: words::open(w),
            shortcut: Some(words::SHORTCUT_OPEN),
            action: Action::Open,
            enabled,
        },
        Item::Separator,
        Item::Action {
            label: words::copy_to(w),
            shortcut: Some(words::SHORTCUT_COPY_TO),
            action: Action::CopyTo,
            enabled,
        },
        Item::Action {
            label: words::move_to(w),
            shortcut: None,
            action: Action::MoveTo,
            enabled,
        },
    ]
}

impl Menu {
    /// Makes a menu of `items` at the point `at`, moved so that it fits in the window.
    pub fn new(
        kind: Kind,
        items: Vec<Item>,
        at: (f32, f32),
        window: (f32, f32),
        fonts: &Fonts,
    ) -> Menu {
        Menu {
            kind,
            main: Panel::new(items, at, window, fonts),
            sub: None,
            window,
        }
    }

    /// Checks whether the keys act on the submenu: they do when one of its items is highlighted.
    fn in_sub(&self) -> bool {
        self.sub.as_ref().is_some_and(|(_, p)| p.hot.is_some())
    }

    /// Opens the submenu of item `i`, beside that item. `highlight_first` is for the keyboard,
    /// which moves into the submenu. If the submenu is open already, only the highlight changes.
    fn open_sub(&mut self, i: usize, highlight_first: bool, fonts: &Fonts) {
        if let Some((j, p)) = &mut self.sub {
            if *j == i {
                if highlight_first && p.hot.is_none() {
                    p.hot = p.step(true);
                }
                return;
            }
        }
        let Item::Submenu { items, enabled, .. } = &self.main.items[i] else {
            return;
        };
        if !enabled {
            return;
        }
        let row = self.main.item_rect(i);
        let mut panel = Panel::new(items.clone(), (0.0, row.y - PAD), self.window, fonts);
        // The submenu goes to the right if there is room; in a right-to-left language, to the left
        // if there is room. It overlaps the menu a little.
        let right = self.main.rect.right() - 2.0;
        let left = self.main.rect.x - panel.rect.w + 2.0;
        let fits_right = right + panel.rect.w <= self.window.0 - MARGIN;
        panel.rect.x = if fits_right && !(fonts.rtl() && left >= MARGIN) {
            right
        } else {
            left.max(MARGIN)
        };
        if highlight_first {
            panel.hot = panel.step(true);
        }
        self.sub = Some((i, panel));
    }

    /// Moves the highlight to what is under the pointer, and opens or closes the submenu. Returns
    /// whether the menu changed.
    pub fn hover(&mut self, x: f32, y: f32, fonts: &Fonts) -> bool {
        let before = (self.main.hot, self.sub.as_ref().map(|(i, p)| (*i, p.hot)));
        // Over the submenu.
        if let Some((_, p)) = &mut self.sub {
            if p.rect.contains(x, y) {
                p.hot = p.item_at(x, y);
                return before != (self.main.hot, self.sub.as_ref().map(|(i, p)| (*i, p.hot)));
            }
        }
        if self.main.rect.contains(x, y) {
            // Over the menu. A submenu stays open only while its own item is under the pointer.
            let hot = self.main.item_at(x, y);
            self.main.hot = hot;
            match hot {
                Some(i) if matches!(self.main.items[i], Item::Submenu { .. }) => {
                    self.open_sub(i, false, fonts)
                }
                _ => self.sub = None,
            }
        } else {
            // Outside both. The item of an open submenu stays highlighted, as on a Mac.
            if let Some((i, p)) = &mut self.sub {
                p.hot = None;
                self.main.hot = Some(*i);
            } else {
                self.main.hot = None;
            }
        }
        before != (self.main.hot, self.sub.as_ref().map(|(i, p)| (*i, p.hot)))
    }

    /// Handles a click at a point, with any button.
    pub fn click(&mut self, x: f32, y: f32, fonts: &Fonts) -> Outcome {
        if let Some((_, p)) = &self.sub {
            if p.rect.contains(x, y) {
                return match p.item_at(x, y).map(|i| &p.items[i]) {
                    Some(Item::Action { action, .. }) => Outcome::Chosen(*action),
                    _ => Outcome::Nothing,
                };
            }
        }
        if self.main.rect.contains(x, y) {
            return match self.main.item_at(x, y) {
                Some(i) => match &self.main.items[i] {
                    Item::Action { action, .. } => Outcome::Chosen(*action),
                    Item::Submenu { .. } => {
                        self.main.hot = Some(i);
                        self.open_sub(i, false, fonts);
                        Outcome::Changed
                    }
                    Item::Separator => Outcome::Nothing,
                },
                None => Outcome::Nothing,
            };
        }
        Outcome::Close
    }

    /// Handles a key. In a right-to-left language → and ← have changed places.
    pub fn key(&mut self, key: Key, fonts: &Fonts) -> Outcome {
        let key = match key {
            Key::Left if fonts.rtl() => Key::Right,
            Key::Right if fonts.rtl() => Key::Left,
            k => k,
        };
        match key {
            Key::Escape => Outcome::Close,
            Key::Up | Key::Down => {
                let down = key == Key::Down;
                if self.in_sub() {
                    let (_, p) = self.sub.as_mut().unwrap();
                    p.hot = p.step(down);
                } else {
                    self.main.hot = self.main.step(down);
                    // Another item is highlighted now, so the submenu closes.
                    let keep = self.sub.as_ref().map(|(i, _)| *i) == self.main.hot;
                    if !keep {
                        self.sub = None;
                    }
                }
                Outcome::Changed
            }
            Key::Right => match self.main.hot {
                Some(i) if !self.in_sub() => {
                    self.open_sub(i, true, fonts);
                    Outcome::Changed
                }
                _ => Outcome::Nothing,
            },
            Key::Left => {
                if self.in_sub() {
                    self.sub = None;
                    Outcome::Changed
                } else {
                    Outcome::Nothing
                }
            }
            Key::Enter => {
                if self.in_sub() {
                    let (_, p) = self.sub.as_ref().unwrap();
                    return match p.hot.map(|h| &p.items[h]) {
                        Some(Item::Action {
                            action,
                            enabled: true,
                            ..
                        }) => Outcome::Chosen(*action),
                        _ => Outcome::Nothing,
                    };
                }
                match self.main.hot.map(|h| (h, &self.main.items[h])) {
                    Some((
                        _,
                        Item::Action {
                            action,
                            enabled: true,
                            ..
                        },
                    )) => Outcome::Chosen(*action),
                    Some((h, Item::Submenu { enabled: true, .. })) => {
                        self.open_sub(h, true, fonts);
                        Outcome::Changed
                    }
                    _ => Outcome::Nothing,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: (f32, f32) = (800.0, 600.0);

    fn english() -> Words {
        crate::language::Language::of("en-GB", None).words
    }

    /// In a right-to-left language a menu opens to the left, and ← goes into its submenu.
    #[test]
    fn from_the_right() {
        let f = Fonts::from_folders(Vec::new(), true, crate::text::Han::Simplified);
        let items = context_items(&english());
        let mut m = Menu::new(Kind::Context, items, (500.0, 100.0), WINDOW, &f);
        assert_eq!(m.main.rect.right(), 500.0);
        m.key(Key::Up, &f);
        assert_eq!(m.key(Key::Left, &f), Outcome::Changed);
        let sub = m.sub.as_ref().unwrap();
        assert_eq!(sub.1.hot, Some(0));
        assert_eq!(sub.1.rect.right(), m.main.rect.x + 2.0);
        m.key(Key::Right, &f);
        assert!(m.sub.is_none());
    }

    fn center(r: Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// The pointer opens the submenu, and a click chooses.
    #[test]
    fn right_click_menu_by_pointer() {
        let f = Fonts::none();
        let mut m = Menu::new(
            Kind::Context,
            context_items(&english()),
            (100.0, 100.0),
            WINDOW,
            &f,
        );
        assert_eq!(m.main.rect.x, 100.0);
        assert_eq!(m.main.items[0].label(), "Open");
        assert_eq!(m.main.items[2].label(), "Send to…");
        // Over the separator nothing is highlighted.
        let (x, y) = center(m.main.item_rect(1));
        m.hover(x, y, &f);
        assert_eq!(m.main.hot, None);
        // Over Send to… its submenu opens beside it.
        let (x, y) = center(m.main.item_rect(2));
        assert!(m.hover(x, y, &f));
        let (i, sub) = m.sub.as_ref().unwrap();
        assert_eq!(*i, 2);
        assert!(sub.rect.x >= m.main.rect.right() - 2.0);
        assert_eq!(sub.items[0].label(), "Copy to…");
        assert_eq!(sub.items[1].label(), "Move to…");
        let (x, y) = center(sub.item_rect(1));
        m.hover(x, y, &f);
        assert_eq!(m.click(x, y, &f), Outcome::Chosen(Action::MoveTo));
        let (x, y) = center(m.main.item_rect(0));
        m.hover(x, y, &f);
        assert!(m.sub.is_none(), "another item closes the submenu");
        assert_eq!(m.click(x, y, &f), Outcome::Chosen(Action::Open));
        assert_eq!(m.click(5.0, 5.0, &f), Outcome::Close);
    }

    /// The keys skip the separator, stop at the last item, and go in and out of the submenu.
    #[test]
    fn right_click_menu_by_keyboard() {
        let f = Fonts::none();
        let mut m = Menu::new(
            Kind::Context,
            context_items(&english()),
            (10.0, 10.0),
            WINDOW,
            &f,
        );
        m.key(Key::Down, &f);
        assert_eq!(m.main.hot, Some(0));
        m.key(Key::Down, &f);
        assert_eq!(m.main.hot, Some(2), "the separator is skipped");
        m.key(Key::Down, &f);
        assert_eq!(m.main.hot, Some(2), "no wrap");
        assert_eq!(m.key(Key::Right, &f), Outcome::Changed);
        assert_eq!(m.sub.as_ref().unwrap().1.hot, Some(0));
        assert_eq!(m.key(Key::Enter, &f), Outcome::Chosen(Action::CopyTo));
        m.key(Key::Down, &f);
        assert_eq!(m.key(Key::Enter, &f), Outcome::Chosen(Action::MoveTo));
        assert_eq!(m.key(Key::Left, &f), Outcome::Changed);
        assert!(m.sub.is_none());
        assert_eq!(m.main.hot, Some(2));
        // Enter on Send to… opens the submenu too.
        m.key(Key::Enter, &f);
        assert_eq!(m.sub.as_ref().unwrap().1.hot, Some(0));
        m.key(Key::Left, &f);
        m.key(Key::Up, &f);
        assert_eq!(m.key(Key::Enter, &f), Outcome::Chosen(Action::Open));
        assert_eq!(m.key(Key::Escape, &f), Outcome::Close);
    }

    /// Without a selection no item of the File menu can be chosen.
    #[test]
    fn file_menu_disabled_without_a_selection() {
        let f = Fonts::none();
        let mut m = Menu::new(
            Kind::File,
            file_items(&english(), false),
            (0.0, 26.0),
            WINDOW,
            &f,
        );
        m.key(Key::Down, &f);
        assert_eq!(m.main.hot, None);
        assert_eq!(m.key(Key::Enter, &f), Outcome::Nothing);
        let (x, y) = center(m.main.item_rect(2));
        assert_eq!(m.click(x, y, &f), Outcome::Nothing);
        let mut m = Menu::new(
            Kind::File,
            file_items(&english(), true),
            (0.0, 26.0),
            WINDOW,
            &f,
        );
        assert_eq!(m.main.rect.x, MARGIN, "kept inside the window");
        let (x, y) = center(m.main.item_rect(2));
        assert_eq!(m.click(x, y, &f), Outcome::Chosen(Action::CopyTo));
    }

    #[test]
    fn menus_stay_inside_the_window() {
        let f = Fonts::none();
        let mut m = Menu::new(
            Kind::Context,
            context_items(&english()),
            (790.0, 590.0),
            WINDOW,
            &f,
        );
        let r = m.main.rect;
        assert!(r.right() <= WINDOW.0 && r.bottom() <= WINDOW.1);
        m.key(Key::Down, &f);
        m.key(Key::Down, &f);
        m.key(Key::Right, &f);
        let s = m.sub.as_ref().unwrap().1.rect;
        assert!(s.right() <= r.x + 2.0, "the submenu opens to the left");
        assert!(s.x >= 0.0);
    }
}
