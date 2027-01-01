// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Paints the window of Files.
//!
//! It looks calm and light, like Finder. The icons are simple shapes drawn here; there are no image
//! files. In a right-to-left language each text begins at the right (`put`), and arrows point the
//! other way.
//!
//! How it works:
//! 1. [`paint`] draws the whole window each time: the two bars at the top, the sidebar, the list
//!    and the status bar.
//! 2. Of the list only the rows in view are drawn, so a folder may hold any number of files.
//! 3. An open menu comes last, over everything else.
//!
//! Where it fits:
//! - Called by `shell.rs` when something changed. It reads the state in `app.rs` and changes
//!   nothing.
//! - `layout.rs` says where each part is, `canvas.rs` draws shapes and `text.rs` draws text.

use std::time::Instant;

use crate::app::{Files, PlaceIcon, CRUMB_GAP};
use crate::canvas::{Canvas, Rect};
use crate::human;
use crate::layout::{Column, Layout, SMALL, TEXT};
use crate::listing::Kind;
use crate::menu::{self, Item, Panel};
use crate::text::{Fonts, Look};
use crate::words;

// The colours, as 0xRRGGBB.
pub const BG: u32 = 0xffffff;
/// The menu bar, the toolbar and the status bar.
pub const BAR: u32 = 0xf5f5f7;
pub const SIDEBAR: u32 = 0xeeeef1;
/// The thin lines between the parts.
pub const LINE: u32 = 0xdedee3;
/// Text.
pub const INK: u32 = 0x1d1d1f;
/// Text that matters less: titles of columns, sizes, dates.
pub const DIM: u32 = 0x86868b;
pub const DISABLED: u32 = 0xbdbdc2;
/// Every second row of the list.
pub const STRIPE: u32 = 0xf8f8fa;
/// A selected row.
pub const SELECTED: u32 = 0xd3e4fb;
/// The open folder in the sidebar, and the word File while its menu is open.
pub const PLACE_ON: u32 = 0xdcdce2;
/// The highlighted item of a menu, and the sidebar's icons.
pub const ACCENT: u32 = 0x2f7bf5;
pub const FOLDER: u32 = 0x7ab6ee;
/// The tab at the top of a folder's icon.
pub const FOLDER_TAB: u32 = 0x5c9fe2;
/// The outline of a file's icon.
pub const PAGE_EDGE: u32 = 0xa4a4ab;
pub const WHITE: u32 = 0xffffff;

/// Returns the baseline at which text of `size` looks centred in a box that begins at `y` and is
/// `h` high.
fn baseline(fonts: &Fonts, y: f32, h: f32, size: f32) -> f32 {
    (y + (h + fonts.cap_height(size)) / 2.0).round()
}

/// Which end of its place a text stands at. The start is the left, or the right in a right-to-left
/// language.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    Start,
    End,
}

/// Returns the look of a text that runs in the window's direction.
fn words_look(fonts: &Fonts, size: f32, bold: bool, color: u32) -> Look {
    Look {
        size,
        bold,
        color,
        rtl: fonts.rtl(),
    }
}

/// Draws `text` at one end of `place`, with its baseline at `base`.
fn put(c: &mut Canvas, fonts: &Fonts, text: &str, place: Column, at: At, base: f32, look: Look) {
    let Column { x, w } = place;
    let left = (at == At::Start) != fonts.rtl();
    let x = if left {
        x
    } else {
        x + w - fonts.width(text, look.size, look.bold)
    };
    fonts.draw(c, text, x, base, look);
}

/// Paints the whole window into `c`. `now` decides whether the status bar still shows a notice.
pub fn paint(f: &Files, c: &mut Canvas, now: Instant) {
    let l = *f.layout();
    let fonts = &f.fonts;
    c.set_clip(None);
    c.fill(Rect::new(0.0, 0.0, l.w, l.h), BG);
    bars(f, c, &l);
    sidebar(f, c, &l);
    list(f, c, &l);
    status(f, c, &l, now);
    if let Some(m) = f.menu() {
        panel(c, fonts, &m.main, m.sub.as_ref().map(|(i, _)| *i));
        if let Some((_, p)) = &m.sub {
            panel(c, fonts, p, None);
        }
    }
}

/// Paints the menu bar and the toolbar.
fn bars(f: &Files, c: &mut Canvas, l: &Layout) {
    let fonts = &f.fonts;
    c.fill(Rect::new(0.0, 0.0, l.w, l.toolbar.bottom()), BAR);
    // The menu bar, with the word File.
    let file_open = f.menu().is_some_and(|m| m.kind == menu::Kind::File);
    if file_open {
        c.fill_round(l.file_title, 5.0, PLACE_ON);
    }
    let w = &f.language().words;
    let file = words::menu_file(w);
    let t = l.file_title;
    fonts.draw(
        c,
        &file,
        t.x + (t.w - fonts.width(&file, TEXT, false)) / 2.0,
        baseline(fonts, t.y, t.h, TEXT),
        words_look(fonts, TEXT, false, INK),
    );
    // Back and Up, grey when they lead nowhere. Back points to the side where the window begins.
    let on = if fonts.rtl() { -1.0 } else { 1.0 };
    let (bx, by) = (l.back.x + l.back.w / 2.0, l.back.y + l.back.h / 2.0);
    let col = if f.can_go_back() { INK } else { DISABLED };
    c.line((bx + 3.0 * on, by - 6.0), (bx - 3.0 * on, by), 1.8, col);
    c.line((bx - 3.0 * on, by), (bx + 3.0 * on, by + 6.0), 1.8, col);
    let (ux, uy) = (l.up.x + l.up.w / 2.0, l.up.y + l.up.h / 2.0);
    let col = if f.can_go_up() { INK } else { DISABLED };
    c.line((ux, uy + 6.5), (ux, uy - 6.0), 1.8, col);
    c.line((ux - 5.0, uy - 1.0), (ux, uy - 6.0), 1.8, col);
    c.line((ux + 5.0, uy - 1.0), (ux, uy - 6.0), 1.8, col);
    // The breadcrumb, with a small arrow between two folders.
    let crumbs = f.crumbs();
    let base = baseline(fonts, l.toolbar.y, l.toolbar.h, TEXT);
    for (i, cr) in crumbs.iter().enumerate() {
        let (col, bold) = if cr.current {
            (INK, true)
        } else {
            (DIM, false)
        };
        let look = Look {
            rtl: fonts.runs_rtl(&cr.label),
            ..words_look(fonts, TEXT, bold, col)
        };
        fonts.draw(c, &cr.label, cr.rect.x, base, look);
        if i + 1 < crumbs.len() {
            let x = if fonts.rtl() {
                cr.rect.x - CRUMB_GAP / 2.0
            } else {
                cr.rect.right() + CRUMB_GAP / 2.0
            };
            let y = l.toolbar.y + l.toolbar.h / 2.0;
            c.line((x - 2.0 * on, y - 4.0), (x + 2.0 * on, y), 1.3, DIM);
            c.line((x + 2.0 * on, y), (x - 2.0 * on, y + 4.0), 1.3, DIM);
        }
    }
    c.hline(0.0, l.toolbar.bottom() - 0.5, l.w, LINE);
}

/// Paints the sidebar: each place with its icon, and the open one highlighted.
fn sidebar(f: &Files, c: &mut Canvas, l: &Layout) {
    let fonts = &f.fonts;
    c.fill(l.sidebar, SIDEBAR);
    let edge = if fonts.rtl() {
        l.sidebar.x
    } else {
        l.sidebar.right() - 0.5
    };
    c.vline(edge, l.sidebar.y, l.sidebar.h, LINE);
    c.set_clip(Some(l.sidebar));
    for (i, p) in f.places().iter().enumerate() {
        let r = l.place_rect(i);
        if p.path == f.dir() {
            c.fill_round(r, 6.0, PLACE_ON);
        }
        let (icon, text) = if fonts.rtl() {
            (r.right() - 24.0, r.x + 8.0)
        } else {
            (r.x + 8.0, r.x + 32.0)
        };
        place_icon(c, p.icon, icon, r.y + (r.h - 16.0) / 2.0);
        let label = fonts.ellipsize_end(&p.label, TEXT, false, (r.w - 40.0).max(0.0));
        let base = baseline(fonts, r.y, r.h, TEXT);
        let look = words_look(fonts, TEXT, false, INK);
        let place = Column {
            x: text,
            w: r.w - 40.0,
        };
        put(c, fonts, &label, place, At::Start, base, look);
    }
    c.set_clip(None);
}

/// Paints the list: its header, the rows in view, a message when there are none, and the scroll
/// bar.
fn list(f: &Files, c: &mut Canvas, l: &Layout) {
    let fonts = &f.fonts;
    // The header.
    let h = l.header;
    let hb = baseline(fonts, h.y, h.h, SMALL);
    let look = words_look(fonts, SMALL, true, DIM);
    let w = &f.language().words;
    let mut column = |text: String, place: Column, at: At| {
        let text = fonts.ellipsize_end(&text, SMALL, true, place.w);
        put(c, fonts, &text, place, at, hb, look);
    };
    // The title of the name column begins above the icons.
    let from = l.icon.x.min(l.name.x);
    let to = (l.icon.x + l.icon.w).max(l.name.x + l.name.w);
    let place = Column {
        x: from,
        w: to - from,
    };
    column(words::column_name(w), place, At::Start);
    if let Some(s) = l.size {
        column(words::column_size(w), s, At::End);
    }
    if let Some(m) = l.modified {
        column(words::column_modified(w), m, At::Start);
    }
    for col in [l.size, l.modified].into_iter().flatten() {
        let x = if fonts.rtl() {
            col.x + col.w + 6.0
        } else {
            col.x - 6.0
        };
        c.vline(x, h.y + 6.0, h.h - 12.0, LINE);
    }
    c.hline(h.x, h.bottom() - 0.5, h.w, LINE);

    // The rows.
    c.set_clip(Some(l.list));
    let entries = f.entries();
    let sel = f.selection();
    let scroll = f.scroll();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    for i in l.visible_rows(scroll, entries.len()) {
        let e = &entries[i];
        let r = l.row_rect(i, scroll);
        if i % 2 == 1 {
            c.fill(r, STRIPE);
        }
        if sel.is(i) {
            c.fill_round(r.inset(5.0, 1.0), 5.0, SELECTED);
        }
        let iy = r.y + (r.h - 16.0) / 2.0;
        match e.kind {
            Kind::Folder => folder_icon(c, l.icon.x, iy),
            Kind::File => file_icon(c, l.icon.x, iy),
        }
        let base = baseline(fonts, r.y, r.h, TEXT);
        let name = fonts.ellipsize_middle(&e.shown, TEXT, false, l.name.w);
        // A name runs in the direction of its own first letter, whichever part of it is shown. It
        // is clipped to its row, because many accents piled on one letter would reach into the next
        // row.
        let look = Look {
            rtl: fonts.runs_rtl(&e.shown),
            ..words_look(fonts, TEXT, false, INK)
        };
        let (top, bottom) = (r.y.max(l.list.y), r.bottom().min(l.list.bottom()));
        c.set_clip(Some(Rect::new(r.x, top, r.w, (bottom - top).max(0.0))));
        put(c, fonts, &name, l.name, At::Start, base, look);
        c.set_clip(Some(l.list));
        let look = words_look(fonts, TEXT, false, DIM);
        if let Some(s) = l.size {
            let text = match e.kind {
                // A folder's size is not known. Finder writes the same sign, in every language.
                Kind::Folder => "--".to_string(),
                Kind::File => w.size(e.size),
            };
            put(c, fonts, &text, s, At::End, base, look);
        }
        if let (Some(m), Some(t)) = (l.modified, e.modified) {
            let text = human::modified(w, t, now_unix, f.utc_offset);
            let text = fonts.ellipsize_end(&text, TEXT, false, m.w);
            put(c, fonts, &text, m, At::Start, base, look);
        }
    }
    // A message in place of the rows.
    let message = if !f.readable() {
        Some(words::cant_read(w))
    } else if entries.is_empty() {
        Some(words::empty_folder(w))
    } else {
        None
    };
    if let Some(m) = message {
        let m = fonts.ellipsize_end(&m, TEXT, false, (l.list.w - 16.0).max(0.0));
        let x = l.list.x + (l.list.w - fonts.width(&m, TEXT, false)) / 2.0;
        let look = words_look(fonts, TEXT, false, DIM);
        fonts.draw(c, &m, x, l.list.y + 60.0, look);
    }
    // A thin scroll bar, when the list is longer than its area.
    let max = l.max_scroll(entries.len());
    if max > 0.0 && l.list.h > 20.0 {
        let content = entries.len() as f32 * crate::layout::ROW_H;
        let th = (l.list.h * l.list.h / content).max(28.0).min(l.list.h);
        let ty = l.list.y + (l.list.h - th) * (scroll / max);
        let x = if fonts.rtl() {
            l.list.x + 3.0
        } else {
            l.list.right() - 9.0
        };
        c.fill_round_alpha(Rect::new(x, ty + 2.0, 6.0, th - 4.0), 3.0, 0x000000, 80);
    }
    c.set_clip(None);
}

/// Paints the status bar: what is selected at the start, a send or a notice at the end.
fn status(f: &Files, c: &mut Canvas, l: &Layout, now: Instant) {
    let fonts = &f.fonts;
    let s = l.status;
    c.fill(s, BAR);
    c.hline(0.0, s.y, l.w, LINE);
    let size = SMALL + 1.0;
    let base = baseline(fonts, s.y, s.h, size);
    let left = f.status_left();
    let lw = fonts.width(&left, size, false);
    let place = Column {
        x: s.x + 12.0,
        w: s.w - 24.0,
    };
    let look = words_look(fonts, size, false, DIM);
    put(c, fonts, &left, place, At::Start, base, look);
    if let Some(right) = f.status_right(now) {
        let room = (s.w - lw - 48.0).max(0.0);
        let text = fonts.ellipsize_end(&right, size, false, room);
        let look = Look { color: INK, ..look };
        put(c, fonts, &text, place, At::End, base, look);
    }
}

/// Paints one column of a menu. `open` is the item whose submenu is open.
fn panel(c: &mut Canvas, fonts: &Fonts, p: &Panel, open: Option<usize>) {
    let r = p.rect;
    // A soft shadow, then the menu itself.
    c.fill_round_alpha(
        Rect::new(r.x - 2.0, r.y, r.w + 4.0, r.h + 4.0),
        9.0,
        0x000000,
        10,
    );
    c.fill_round_alpha(
        Rect::new(r.x - 1.0, r.y, r.w + 2.0, r.h + 2.0),
        8.0,
        0x000000,
        16,
    );
    c.fill_round(r, 7.0, WHITE);
    c.stroke_round(r, 7.0, 1.0 / c.scale(), 0xc9c9cf);
    for (i, item) in p.items.iter().enumerate() {
        let ir = p.item_rect(i);
        if *item == Item::Separator {
            c.hline(ir.x + 10.0, ir.y + ir.h / 2.0, ir.w - 20.0, LINE);
            continue;
        }
        // The item of an open submenu stays highlighted until another one is.
        let hot = p.hot == Some(i) || (open == Some(i) && p.hot.is_none());
        if hot {
            c.fill_round(ir.inset(5.0, 1.0), 4.0, ACCENT);
        }
        let ink = if hot {
            WHITE
        } else if item.enabled() {
            INK
        } else {
            DISABLED
        };
        let base = baseline(fonts, ir.y, ir.h, menu::TEXT);
        let place = Column {
            x: ir.x + menu::SIDE,
            w: ir.w - 2.0 * menu::SIDE,
        };
        let look = words_look(fonts, menu::TEXT, false, ink);
        put(c, fonts, item.label(), place, At::Start, base, look);
        match item {
            Item::Action {
                shortcut: Some(s), ..
            } => {
                // A shortcut is written from left to right in every language, with ⌘ or ⇧ first.
                let look = Look {
                    color: if hot { WHITE } else { DIM },
                    rtl: false,
                    ..look
                };
                put(c, fonts, s, place, At::End, base, look);
            }
            Item::Submenu { .. } => {
                let (x, on) = if fonts.rtl() {
                    (ir.x + menu::SIDE + 3.0, -1.0)
                } else {
                    (ir.right() - menu::SIDE - 3.0, 1.0)
                };
                let y = ir.y + ir.h / 2.0;
                c.line((x - 2.5 * on, y - 4.0), (x + 1.5 * on, y), 1.5, ink);
                c.line((x + 1.5 * on, y), (x - 2.5 * on, y + 4.0), 1.5, ink);
            }
            _ => {}
        }
    }
}

/// Draws a folder's icon, 16 × 16, with its top left corner at (x, y).
pub fn folder_icon(c: &mut Canvas, x: f32, y: f32) {
    c.fill_round(Rect::new(x + 1.0, y + 2.0, 7.0, 4.0), 1.5, FOLDER_TAB);
    c.fill_round(Rect::new(x + 1.0, y + 4.0, 14.0, 10.5), 2.0, FOLDER);
    c.hline(x + 1.5, y + 5.0, 13.0, FOLDER_TAB);
}

/// Draws a file's icon, a page with a folded corner, 16 × 16, with its top left corner at (x, y).
pub fn file_icon(c: &mut Canvas, x: f32, y: f32) {
    let outer = [
        (x + 2.5, y + 0.5),
        (x + 10.0, y + 0.5),
        (x + 14.0, y + 4.5),
        (x + 14.0, y + 15.5),
        (x + 2.5, y + 15.5),
    ];
    c.polygon(&outer, PAGE_EDGE);
    let inner = [
        (x + 3.5, y + 1.5),
        (x + 9.6, y + 1.5),
        (x + 13.0, y + 4.9),
        (x + 13.0, y + 14.5),
        (x + 3.5, y + 14.5),
    ];
    c.polygon(&inner, WHITE);
    c.polygon(
        &[(x + 9.5, y + 1.0), (x + 9.5, y + 5.0), (x + 13.5, y + 5.0)],
        PAGE_EDGE,
    );
}

/// Draws an icon of the sidebar, an outline in the accent colour, 16 × 16, with its top left corner
/// at (x, y).
pub fn place_icon(c: &mut Canvas, icon: PlaceIcon, x: f32, y: f32) {
    let a = ACCENT;
    let w = 1.4;
    match icon {
        PlaceIcon::Home => {
            c.line((x + 1.5, y + 8.0), (x + 8.0, y + 1.5), w, a);
            c.line((x + 8.0, y + 1.5), (x + 14.5, y + 8.0), w, a);
            c.line((x + 3.5, y + 7.0), (x + 3.5, y + 14.5), w, a);
            c.line((x + 12.5, y + 7.0), (x + 12.5, y + 14.5), w, a);
            c.line((x + 3.5, y + 14.5), (x + 12.5, y + 14.5), w, a);
            c.fill(Rect::new(x + 6.8, y + 10.0, 2.4, 4.5), a);
        }
        PlaceIcon::Documents => {
            let p = [
                (x + 3.0, y + 1.0),
                (x + 10.0, y + 1.0),
                (x + 13.5, y + 4.5),
                (x + 13.5, y + 15.0),
                (x + 3.0, y + 15.0),
            ];
            for k in 0..p.len() {
                c.line(p[k], p[(k + 1) % p.len()], w, a);
            }
            c.line((x + 5.5, y + 8.0), (x + 11.0, y + 8.0), 1.1, a);
            c.line((x + 5.5, y + 11.0), (x + 11.0, y + 11.0), 1.1, a);
        }
        PlaceIcon::Downloads => {
            ring(c, (x + 8.0, y + 8.0), 7.0, w, a);
            c.line((x + 8.0, y + 4.0), (x + 8.0, y + 11.5), w, a);
            c.line((x + 5.0, y + 8.5), (x + 8.0, y + 11.5), w, a);
            c.line((x + 11.0, y + 8.5), (x + 8.0, y + 11.5), w, a);
        }
        PlaceIcon::Pictures => {
            c.stroke_round(Rect::new(x + 0.5, y + 2.0, 15.0, 12.0), 2.5, w, a);
            c.polygon(
                &[
                    (x + 2.5, y + 12.5),
                    (x + 6.5, y + 7.0),
                    (x + 10.0, y + 12.5),
                ],
                a,
            );
            c.polygon(
                &[
                    (x + 8.0, y + 12.5),
                    (x + 10.5, y + 9.0),
                    (x + 13.5, y + 12.5),
                ],
                a,
            );
            c.circle((x + 11.0, y + 5.8), 1.4, a);
        }
        PlaceIcon::Music => {
            // Two notes, joined by a beam.
            c.line((x + 5.5, y + 3.5), (x + 5.5, y + 12.0), w, a);
            c.line((x + 13.0, y + 2.0), (x + 13.0, y + 10.5), w, a);
            c.line((x + 5.5, y + 3.5), (x + 13.0, y + 2.0), 2.0, a);
            c.circle((x + 3.8, y + 12.2), 2.3, a);
            c.circle((x + 11.3, y + 10.7), 2.3, a);
        }
        PlaceIcon::Videos => {
            c.stroke_round(Rect::new(x + 0.5, y + 2.0, 15.0, 12.0), 2.5, w, a);
            c.polygon(
                &[(x + 6.0, y + 5.0), (x + 6.0, y + 11.0), (x + 11.0, y + 8.0)],
                a,
            );
        }
        PlaceIcon::Desktop => {
            c.stroke_round(Rect::new(x + 0.5, y + 1.5, 15.0, 10.5), 2.0, w, a);
            c.line((x + 8.0, y + 12.0), (x + 8.0, y + 14.5), w, a);
            c.line((x + 4.5, y + 14.8), (x + 11.5, y + 14.8), w, a);
        }
        PlaceIcon::FromOtherSpaces => {
            c.line((x + 1.0, y + 9.0), (x + 1.0, y + 14.5), w, a);
            c.line((x + 1.0, y + 14.5), (x + 15.0, y + 14.5), w, a);
            c.line((x + 15.0, y + 14.5), (x + 15.0, y + 9.0), w, a);
            c.line((x + 8.0, y + 1.0), (x + 8.0, y + 10.5), w, a);
            c.line((x + 4.5, y + 7.0), (x + 8.0, y + 10.5), w, a);
            c.line((x + 11.5, y + 7.0), (x + 8.0, y + 10.5), w, a);
        }
    }
}

/// Draws a circle's outline, `w` thick, inside the radius `r`.
fn ring(c: &mut Canvas, center: (f32, f32), r: f32, w: f32, color: u32) {
    let (cx, cy) = center;
    c.shape(
        Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r),
        color,
        255,
        |x, y| {
            let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
            d <= r && d >= r - w
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Button, Mods};
    use crate::testdir::TestDir;
    use crate::Start;

    /// Draws sample windows as pictures, for a person to look at. `SEALEDOFF_FONTS` names the
    /// folders of the image's fonts, separated by `:`, and `SEALEDOFF_SAMPLES` the folder for the
    /// pictures.
    #[test]
    #[ignore = "draws pictures to look at"]
    fn samples() {
        use crate::language::Language;
        let env = |n: &str| std::env::var(n).expect("SEALEDOFF_FONTS and SEALEDOFF_SAMPLES");
        let to = std::path::PathBuf::from(env("SEALEDOFF_SAMPLES"));
        let d = TestDir::new();
        crate::ensure_home_folders(d.path());
        std::fs::create_dir(d.path().join(crate::FROM_OTHER_SPACES)).unwrap();
        for name in [
            "Ünïcode café.txt",
            "Отчёт за год.docx",
            "Ελληνικά.pdf",
            "تقرير السنة 2026.pdf",
            "דוח שנתי.pdf",
            "हिन्दी दस्तावेज़.txt",
            "বাংলা.txt",
            "தமிழ்.txt",
            "ภาษาไทย น้ำที่.pdf",
            "ខ្មែរ ភាសា.txt",
            "ລາວ.txt",
            "မြန်မာ.txt",
            "አማርኛ.txt",
            "ქართული.txt",
            "Հայերեն.txt",
            "日本語の資料 直骨.pdf",
            "한국어 문서.hwp",
            "简体中文 直骨.txt",
            "family 👨\u{200d}👩\u{200d}👧 🇸🇪 😀.png",
            "∑ ∞ ⌘ ☂ ➜.txt",
            "photo\u{202e}gpj.exe",
            "Z\u{301}\u{302}\u{303}\u{304}\u{305}\u{306}\u{307}algo.txt",
            "a name that goes on and on until nobody can read all of it — تقرير.pdf",
        ] {
            std::fs::write(d.path().join(name), vec![0; name.len() * 9000]).unwrap();
        }
        for tag in ["en-GB", "ar", "ja", "zh-Hant", "de"] {
            let language = Language::of(tag, None);
            let folders = env("SEALEDOFF_FONTS").split(':').map(Into::into).collect();
            let fonts = Fonts::from_folders(folders, language.rtl(), language.han);
            assert!(fonts.available());
            let (w, h) = (900usize, 860usize);
            let size = (w as f32, h as f32);
            let mut f = Files::new(d.path(), &Start::default(), language, fonts, size);
            let r = f.layout().row_rect(7, 0.0);
            f.pointer_motion(r.x + r.w / 2.0, r.y + 5.0);
            f.button(Button::Right, Mods::default(), 0);
            let send = f.menu().unwrap().main.item_rect(2);
            f.pointer_motion(send.x + 20.0, send.y + 5.0);
            let mut px = vec![0u32; w * h * 4];
            paint(
                &f,
                &mut Canvas::new(&mut px, w * 2, h * 2, 2.0),
                Instant::now(),
            );
            let file = std::fs::File::create(to.join(format!("{tag}.png"))).unwrap();
            let mut e = png::Encoder::new(file, w as u32 * 2, h as u32 * 2);
            e.set_color(png::ColorType::Rgb);
            let rgb: Vec<u8> = px
                .iter()
                .flat_map(|p| p.to_be_bytes()[1..].to_vec())
                .collect();
            e.write_header().unwrap().write_image_data(&rgb).unwrap();
        }
    }

    /// A home with a menu open is painted at 1× and 2× without a panic. The selection, the menu's
    /// highlight, the sidebar and, with a font, the text are there.
    #[test]
    fn paints_at_both_scales() {
        let d = TestDir::new();
        crate::ensure_home_folders(d.path());
        std::fs::create_dir(d.path().join(crate::FROM_OTHER_SPACES)).unwrap();
        std::fs::write(
            d.path()
                .join("a very long file name that will not fit in the column at all, really.pdf"),
            b"x",
        )
        .unwrap();
        let fonts = crate::text::tests::fonts(false, crate::text::Han::Simplified);
        let has_font = fonts.available();
        let mut f = Files::new(
            d.path(),
            &Start::default(),
            crate::language::Language::of("en-GB", None),
            fonts,
            (640.0, 400.0),
        );
        let r = f.layout().row_rect(5, 0.0);
        f.pointer_motion(r.x + 40.0, r.y + 5.0);
        f.button(Button::Right, Mods::default(), 0);
        let send = f.menu().unwrap().main.item_rect(2);
        f.pointer_motion(send.x + 20.0, send.y + 5.0);
        for scale in [1usize, 2] {
            let (w, h) = (640 * scale, 400 * scale);
            let mut px = vec![0u32; w * h];
            let mut c = Canvas::new(&mut px, w, h, scale as f32);
            paint(&f, &mut c, Instant::now());
            assert!(px.contains(&SELECTED));
            assert!(px.contains(&ACCENT));
            assert!(px.contains(&SIDEBAR));
            if has_font {
                assert!(px.contains(&INK));
            }
        }
        // A tiny window is painted without a panic.
        f.resize(10.0, 10.0);
        let mut px = vec![0u32; 20 * 20];
        let mut c = Canvas::new(&mut px, 20, 20, 2.0);
        paint(&f, &mut c, Instant::now());
    }
}
