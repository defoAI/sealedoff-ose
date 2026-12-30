// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Computes where each part of the window is, and finds the part a point lies in.
//!
//! All measures are logical pixels. The window looks like this:
//!
//! ```text
//! ┌──────────────────────────────────────────────┐
//! │ File                                          │ menu bar
//! │ ‹  ↑   Home › Documents                       │ toolbar
//! ├──────────┬───────────────────────────────────┤
//! │ Home     │ Name            Size     Modified  │ header
//! │ Documents│ ▸ Reports        --      Today 14:05│ rows
//! │ …        │ ▫ invoice.pdf  1.2 MB    8 Nov 2026 │
//! ├──────────┴───────────────────────────────────┤
//! │ 12 items                       Asking the Mac… │ status bar
//! └──────────────────────────────────────────────┘
//! ```
//!
//! In a right-to-left language the whole window is mirrored.
//!
//! Where it fits:
//! - `app.rs` makes a new [`Layout`] when the window's size changes, and looks up in it what was
//!   clicked.
//! - `view.rs` paints each part where the layout says. Menus are placed by `menu.rs`.

use std::ops::Range;

use crate::canvas::Rect;

// Heights of the window's parts, and the sidebar's width in a window that is wide enough.
pub const MENU_BAR_H: f32 = 26.0;
pub const TOOLBAR_H: f32 = 40.0;
pub const HEADER_H: f32 = 26.0;
pub const ROW_H: f32 = 24.0;
pub const STATUS_H: f32 = 24.0;
pub const SIDEBAR_W: f32 = 180.0;
/// Height of one place in the sidebar, with the gap below it.
pub const PLACE_H: f32 = 28.0;
/// Space above the first place in the sidebar.
pub const PLACES_TOP: f32 = 10.0;
/// Text size of nearly everything in the window.
pub const TEXT: f32 = 13.0;
/// Text size of the list's header; the status bar's is one more.
pub const SMALL: f32 = 11.0;
/// Width of the *Size* column.
const SIZE_W: f32 = 84.0;
/// Width of the *Modified* column.
const MODIFIED_W: f32 = 150.0;

/// A column's left edge and width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    pub x: f32,
    pub w: f32,
}

/// Every part of the window at one size. The parts cannot be negative in size, however small the
/// window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub menubar: Rect,
    /// The word "File" in the menu bar, with the space around it that can be clicked.
    pub file_title: Rect,
    /// The bar with Back, Up and the breadcrumb.
    pub toolbar: Rect,
    pub back: Rect,
    pub up: Rect,
    /// Where the breadcrumb may be drawn.
    pub crumbs: Rect,
    pub sidebar: Rect,
    /// The titles of the list's columns.
    pub header: Rect,
    /// The area of the rows, below the header and above the status bar.
    pub list: Rect,
    pub status: Rect,
    /// The columns of the list.
    pub icon: Column,
    pub name: Column,
    /// The size column, or `None` when the window is too narrow for it.
    pub size: Option<Column>,
    /// The date column, or `None` when the window is too narrow for it. It is dropped before the
    /// size.
    pub modified: Option<Column>,
}

impl Layout {
    /// Lays out a window of `w` × `h`. `file_w` is the width of the word "File" in the menu bar;
    /// `rtl` mirrors the window for a right-to-left language.
    pub fn new(w: f32, h: f32, file_w: f32, rtl: bool) -> Layout {
        let l = Self::from_left(w, h, file_w);
        if rtl {
            l.mirrored()
        } else {
            l
        }
    }

    /// Returns the layout as a mirror shows it. Mirrored twice, it is the same again.
    fn mirrored(self) -> Layout {
        let rect = |r: Rect| Rect {
            x: self.w - r.right(),
            ..r
        };
        let column = |c: Column| Column {
            x: self.w - c.x - c.w,
            ..c
        };
        Layout {
            w: self.w,
            h: self.h,
            menubar: rect(self.menubar),
            file_title: rect(self.file_title),
            toolbar: rect(self.toolbar),
            back: rect(self.back),
            up: rect(self.up),
            crumbs: rect(self.crumbs),
            sidebar: rect(self.sidebar),
            header: rect(self.header),
            list: rect(self.list),
            status: rect(self.status),
            icon: column(self.icon),
            name: column(self.name),
            size: self.size.map(column),
            modified: self.modified.map(column),
        }
    }

    /// Lays out a window for a left-to-right language.
    fn from_left(w: f32, h: f32, file_w: f32) -> Layout {
        let (w, h) = (w.max(1.0), h.max(1.0));
        // The menu bar and the toolbar, at the top.
        let menubar = Rect::new(0.0, 0.0, w, MENU_BAR_H);
        let file_title = Rect::new(6.0, 2.0, (file_w + 18.0).max(44.0), MENU_BAR_H - 4.0);
        let toolbar = Rect::new(0.0, MENU_BAR_H, w, TOOLBAR_H);
        let by = toolbar.y + (TOOLBAR_H - 26.0) / 2.0;
        let back = Rect::new(10.0, by, 30.0, 26.0);
        let up = Rect::new(44.0, by, 30.0, 26.0);
        let crumbs = Rect::new(88.0, toolbar.y, (w - 98.0).max(0.0), TOOLBAR_H);
        // The status bar at the bottom, the sidebar between, and the list with its header beside
        // it.
        let top = MENU_BAR_H + TOOLBAR_H;
        let status = Rect::new(0.0, (h - STATUS_H).max(top), w, STATUS_H);
        let side_w = SIDEBAR_W.min((w * 0.3).floor());
        let sidebar = Rect::new(0.0, top, side_w, (status.y - top).max(0.0));
        let lx = side_w;
        let lw = (w - side_w).max(0.0);
        let header = Rect::new(lx, top, lw, HEADER_H);
        let list = Rect::new(lx, top + HEADER_H, lw, (status.y - top - HEADER_H).max(0.0));
        // The columns, from the right edge inwards. The name gets the width that the others leave.
        let right = lx + lw - 12.0;
        let modified = (lw >= 440.0).then_some(Column {
            x: right - MODIFIED_W,
            w: MODIFIED_W,
        });
        let size_right = modified.map_or(right, |m| m.x - 12.0);
        let size = (lw >= 300.0).then_some(Column {
            x: size_right - SIZE_W,
            w: SIZE_W,
        });
        let icon = Column {
            x: lx + 12.0,
            w: 18.0,
        };
        let name_x = icon.x + icon.w + 8.0;
        let name_right = size.map_or(right, |s| s.x - 12.0);
        Layout {
            w,
            h,
            menubar,
            file_title,
            toolbar,
            back,
            up,
            crumbs,
            sidebar,
            header,
            list,
            status,
            icon,
            name: Column {
                x: name_x,
                w: (name_right - name_x).max(0.0),
            },
            size,
            modified,
        }
    }

    /// Returns the rectangle of place `i` in the sidebar.
    pub fn place_rect(&self, i: usize) -> Rect {
        Rect::new(
            self.sidebar.x + 8.0,
            self.sidebar.y + PLACES_TOP + i as f32 * PLACE_H,
            (self.sidebar.w - 16.0).max(0.0),
            PLACE_H - 2.0,
        )
    }

    /// Returns which of the sidebar's `n` places is at a point, if any.
    pub fn place_at(&self, x: f32, y: f32, n: usize) -> Option<usize> {
        if !self.sidebar.contains(x, y) {
            return None;
        }
        (0..n).find(|&i| self.place_rect(i).contains(x, y))
    }

    /// Returns the rectangle of row `i` when the list is scrolled by `scroll`. It may lie outside
    /// the list.
    pub fn row_rect(&self, i: usize, scroll: f32) -> Rect {
        Rect::new(
            self.list.x,
            self.list.y + i as f32 * ROW_H - scroll,
            self.list.w,
            ROW_H,
        )
    }

    /// Returns which of the list's `n` rows is at a point, if any.
    pub fn row_at(&self, x: f32, y: f32, scroll: f32, n: usize) -> Option<usize> {
        if !self.list.contains(x, y) {
            return None;
        }
        let i = ((y - self.list.y + scroll) / ROW_H).floor();
        (i >= 0.0 && (i as usize) < n).then_some(i as usize)
    }

    /// Returns which of `n` rows can be seen, at least in part, when the list is scrolled by
    /// `scroll`. Only these are drawn.
    pub fn visible_rows(&self, scroll: f32, n: usize) -> Range<usize> {
        let first = (scroll / ROW_H).floor().max(0.0) as usize;
        let last = ((scroll + self.list.h) / ROW_H).ceil().max(0.0) as usize;
        first.min(n)..last.min(n)
    }

    /// Returns how far a list of `n` rows can be scrolled.
    pub fn max_scroll(&self, n: usize) -> f32 {
        (n as f32 * ROW_H - self.list.h).max(0.0)
    }

    /// Returns how many rows Page Up and Page Down move: one fewer than fit in the list, so that
    /// one stays in view, and at least one.
    pub fn page_rows(&self) -> usize {
        ((self.list.h / ROW_H).floor() as usize)
            .saturating_sub(1)
            .max(1)
    }

    /// Returns the scroll offset that shows all of row `i`, as near to `scroll` as possible.
    pub fn scroll_to_show(&self, i: usize, scroll: f32) -> f32 {
        let top = i as f32 * ROW_H;
        let bottom = top + ROW_H;
        if top < scroll {
            top
        } else if bottom > scroll + self.list.h {
            bottom - self.list.h
        } else {
            scroll
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A left-to-right window with a short word for File.
    fn layout(w: f32, h: f32) -> Layout {
        Layout::new(w, h, 20.0, false)
    }

    #[test]
    fn mirrored_for_a_language_from_the_right() {
        let (l, r) = (layout(900.0, 600.0), Layout::new(900.0, 600.0, 20.0, true));
        assert_eq!(r.sidebar.right(), 900.0);
        assert_eq!(r.list.x, 0.0);
        assert_eq!(r.back.right(), 900.0 - l.back.x);
        assert!(r.modified.unwrap().x < r.size.unwrap().x && r.size.unwrap().x < r.name.x);
        assert!(r.name.x + r.name.w < r.icon.x);
        assert_eq!(r.mirrored(), l);
        let p = r.place_rect(1);
        assert_eq!(r.place_at(p.x + 3.0, p.y + 3.0, 6), Some(1));
        // A long word for File widens its place in the menu bar.
        assert_eq!(Layout::new(900.0, 600.0, 80.0, false).file_title.w, 98.0);
    }

    /// The parts touch without gaps, and a narrow window drops the date, then the size.
    #[test]
    fn regions_tile_the_window() {
        let l = layout(900.0, 600.0);
        assert_eq!(l.sidebar.w, SIDEBAR_W);
        assert_eq!(l.list.x, l.sidebar.right());
        assert_eq!(l.list.y, l.header.bottom());
        assert_eq!(l.list.bottom(), l.status.y);
        assert_eq!(l.status.bottom(), 600.0);
        let (s, m) = (l.size.unwrap(), l.modified.unwrap());
        assert!(l.name.x + l.name.w < s.x && s.x + s.w < m.x && m.x + m.w <= 900.0);
        // In a narrow window columns are dropped, but not the name.
        let n = layout(520.0, 300.0);
        assert!(n.modified.is_none() && n.size.is_some());
        let t = layout(300.0, 200.0);
        assert!(t.size.is_none() && t.name.w > 0.0);
        // A window without any size does not panic.
        let z = layout(0.0, 0.0);
        assert!(z.list.h >= 0.0);
    }

    /// A point finds its row at any scroll offset, and only the rows in view are drawn.
    #[test]
    fn rows_and_scrolling() {
        let l = layout(900.0, 600.0);
        let n = 10_000;
        let at = |i: usize, s: f32| l.row_rect(i, s);
        let r = at(3, 0.0);
        assert_eq!(l.row_at(r.x + 5.0, r.y + 1.0, 0.0, n), Some(3));
        assert_eq!(l.row_at(r.x + 5.0, r.y + 1.0, ROW_H * 2.0, n), Some(5));
        assert_eq!(
            l.row_at(r.x + 5.0, r.y + 1.0, 0.0, 2),
            None,
            "past the last row"
        );
        assert_eq!(l.row_at(10.0, r.y + 1.0, 0.0, n), None, "in the sidebar");
        let v = l.visible_rows(ROW_H * 100.5, n);
        assert_eq!(v.start, 100);
        assert!(v.len() <= (l.list.h / ROW_H) as usize + 2);
        assert_eq!(l.visible_rows(0.0, 3), 0..3);
        let max = l.max_scroll(n);
        assert_eq!(max, n as f32 * ROW_H - l.list.h);
        assert_eq!(l.max_scroll(1), 0.0);
        // Showing a row below scrolls just enough.
        let s = l.scroll_to_show(50, 0.0);
        assert_eq!(s + l.list.h, 51.0 * ROW_H);
        assert_eq!(l.scroll_to_show(2, s), 2.0 * ROW_H);
        assert_eq!(l.scroll_to_show(49, s), s);
    }

    /// A point finds its place, but only among those there are.
    #[test]
    fn places() {
        let l = layout(900.0, 600.0);
        let r = l.place_rect(2);
        assert_eq!(l.place_at(r.x + 3.0, r.y + 3.0, 6), Some(2));
        assert_eq!(l.place_at(r.x + 3.0, r.y + 3.0, 2), None);
    }
}
