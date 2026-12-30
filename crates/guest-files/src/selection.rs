// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps which rows of the list are selected, and changes that as Finder does.
//!
//! Two rows matter besides the selected ones. The *anchor* is where a range begins, and the
//! *cursor* is the row the keyboard is on.
//!
//! How it works:
//! - A click selects one row, Ctrl+click adds or removes one, and Ctrl+A selects all.
//! - Shift+click selects from the anchor to that row.
//! - The arrow keys move the cursor and select its row; with Shift they extend the range.
//!
//! Where it fits:
//! - Used by `app.rs`, which knows the entries. Here a row is only a number.
//! - `view.rs` reads it to paint the selected rows.

/// The selected rows of a list with a fixed number of rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// For each row, whether it is selected.
    on: Vec<bool>,
    /// How many rows are selected.
    count: usize,
    /// The row where a range begins.
    anchor: Option<usize>,
    /// The row the keyboard is on.
    cursor: Option<usize>,
}

impl Selection {
    /// Makes a selection of nothing among `n` rows.
    pub fn new(n: usize) -> Self {
        Selection {
            on: vec![false; n],
            ..Default::default()
        }
    }

    /// Returns how many rows are selected.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Checks whether row `i` is selected. A row that does not exist is not.
    pub fn is(&self, i: usize) -> bool {
        self.on.get(i).copied().unwrap_or(false)
    }

    /// Returns the row the keyboard is on.
    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    /// Returns the selected rows, from top to bottom.
    pub fn rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.on
            .iter()
            .enumerate()
            .filter_map(|(i, &s)| s.then_some(i))
    }

    /// Selects row `i` or not, and keeps the count right. The row must exist.
    fn set(&mut self, i: usize, v: bool) {
        if self.on[i] != v {
            self.on[i] = v;
            if v {
                self.count += 1;
            } else {
                self.count -= 1;
            }
        }
    }

    /// Selects nothing, and forgets the anchor and the cursor.
    pub fn clear(&mut self) {
        self.on.iter_mut().for_each(|s| *s = false);
        self.count = 0;
        self.anchor = None;
        self.cursor = None;
    }

    /// Selects only row `i`, as a click does. The anchor and the cursor move to it.
    pub fn only(&mut self, i: usize) {
        if i >= self.on.len() {
            return;
        }
        self.clear();
        self.set(i, true);
        self.anchor = Some(i);
        self.cursor = Some(i);
    }

    /// Selects row `i`, or deselects it if it was selected, as Ctrl+click does. The anchor and the
    /// cursor move to it.
    pub fn toggle(&mut self, i: usize) {
        if i >= self.on.len() {
            return;
        }
        let v = !self.on[i];
        self.set(i, v);
        self.anchor = Some(i);
        self.cursor = Some(i);
    }

    /// Selects the rows from the anchor to row `i` and no others, as Shift+click does. Without an
    /// anchor this is a click.
    pub fn range_to(&mut self, i: usize) {
        if i >= self.on.len() {
            return;
        }
        let Some(a) = self.anchor else {
            return self.only(i);
        };
        let (lo, hi) = (a.min(i), a.max(i));
        for j in 0..self.on.len() {
            self.set(j, (lo..=hi).contains(&j));
        }
        self.cursor = Some(i);
    }

    /// Selects every row. The anchor and the cursor stay, or go to the first row if there were
    /// none.
    pub fn all(&mut self) {
        for j in 0..self.on.len() {
            self.set(j, true);
        }
        if self.anchor.is_none() && !self.on.is_empty() {
            self.anchor = Some(0);
        }
        if self.cursor.is_none() {
            self.cursor = self.anchor;
        }
    }

    /// Moves the cursor by `delta` rows, but not past the ends of the list, as an arrow key or Page
    /// Up and Page Down do. With `extend` (Shift) the range from the anchor follows it. Without a
    /// cursor, moving down starts at the first row and moving up at the last.
    pub fn step(&mut self, delta: isize, extend: bool) {
        let n = self.on.len();
        if n == 0 {
            return;
        }
        let to = match self.cursor {
            None if delta >= 0 => 0,
            None => n - 1,
            Some(c) => (c as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        self.go_to(to, extend);
    }

    /// Moves the cursor to row `i`, or to the last row if there are fewer, as Home and End do. With
    /// `extend` (Shift) the range from the anchor follows it.
    pub fn go_to(&mut self, i: usize, extend: bool) {
        let i = i.min(self.on.len().saturating_sub(1));
        if self.on.is_empty() {
            return;
        }
        if extend && self.anchor.is_some() {
            self.range_to(i);
        } else {
            self.only(i);
        }
    }

    /// Returns the same selection for a new list of `n` rows. `map` gives the new number of an old
    /// row, or `None` when it is gone.
    pub fn remap(&self, n: usize, map: impl Fn(usize) -> Option<usize>) -> Selection {
        let mut s = Selection::new(n);
        for i in self.rows() {
            if let Some(j) = map(i).filter(|&j| j < n) {
                s.set(j, true);
            }
        }
        s.anchor = self.anchor.and_then(&map).filter(|&j| j < n);
        s.cursor = self.cursor.and_then(&map).filter(|&j| j < n);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The selected rows as a list, to compare.
    fn rows(s: &Selection) -> Vec<usize> {
        s.rows().collect()
    }

    /// Clicks with and without Shift and Ctrl select what they do in Finder.
    #[test]
    fn clicks() {
        let mut s = Selection::new(10);
        s.only(3);
        assert_eq!(rows(&s), [3]);
        s.range_to(6);
        assert_eq!(rows(&s), [3, 4, 5, 6]);
        // Shift+click again from the same anchor, the other way.
        s.range_to(1);
        assert_eq!(rows(&s), [1, 2, 3]);
        assert_eq!(s.count(), 3);
        s.toggle(8);
        assert_eq!(rows(&s), [1, 2, 3, 8]);
        s.toggle(2);
        assert_eq!(rows(&s), [1, 3, 8]);
        s.only(99);
        assert_eq!(rows(&s), [1, 3, 8], "out of range is ignored");
        s.clear();
        assert_eq!(s.count(), 0);
        s.range_to(4);
        assert_eq!(rows(&s), [4], "Shift with no anchor is a click");
    }

    /// Keys move within the list, extend with Shift, and do nothing in an empty list.
    #[test]
    fn keys() {
        let mut s = Selection::new(5);
        s.step(1, false);
        assert_eq!(rows(&s), [0]);
        s.step(1, true);
        s.step(1, true);
        assert_eq!(rows(&s), [0, 1, 2]);
        s.step(-1, true);
        assert_eq!(rows(&s), [0, 1]);
        s.step(100, false);
        assert_eq!(rows(&s), [4]);
        s.step(-100, false);
        assert_eq!(rows(&s), [0]);
        s.go_to(1, true);
        assert_eq!(rows(&s), [0, 1]);
        s.go_to(99, false);
        assert_eq!(rows(&s), [4]);
        let mut t = Selection::new(5);
        t.step(-1, false);
        assert_eq!(rows(&t), [4]);
        t.all();
        assert_eq!(t.count(), 5);
        let mut e = Selection::new(0);
        e.step(1, false);
        e.all();
        assert_eq!(e.count(), 0);
    }

    #[test]
    fn remap_keeps_what_is_still_there() {
        let mut s = Selection::new(4);
        s.only(1);
        s.range_to(3);
        // Row 2 went away; everything after it moved up one.
        let t = s.remap(3, |i| match i {
            0 | 1 => Some(i),
            2 => None,
            _ => Some(i - 1),
        });
        assert_eq!(rows(&t), [1, 2]);
        assert_eq!(t.anchor, Some(1));
        assert_eq!(t.cursor(), Some(2));
        assert_eq!(t.count(), 2);
    }
}
