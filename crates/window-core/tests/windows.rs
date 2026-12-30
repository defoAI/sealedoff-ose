// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that a guest can't point the Mac outside its display memory, at another window, or at a
//! window that does not exist.
//!
//! Each test sends the messages of a guest to [`Windows`] and looks at what it holds afterwards.
//!
//! Where it fits:
//! - The checks are in `src/lib.rs`. The other files of the crate have their tests in themselves.

use sealedoff_protocol::{FieldKind, GuestMsg, Rect, TextField};
use sealedoff_window_core::*;

/// The size of the display memory in these tests: 64 MiB.
const MEM: u64 = 64 << 20;

/// Returns the message that opens window `id` with its slots at `offset`.
fn create(id: u32, w: u32, h: u32, offset: u64) -> GuestMsg {
    GuestMsg::WindowCreated {
        window: id,
        width: w,
        height: h,
        offset,
        title: "Firefox".into(),
    }
}

/// The current frame is the one in the slot that the last damage message named, and changed parts
/// are handed out once.
#[test]
fn a_window_lives_in_its_two_slots() {
    let mut ws = Windows::new(MEM);
    assert_eq!(
        ws.apply(&create(1, 1440, 900, 0)).unwrap(),
        Some(Change::Opened(1))
    );
    let frame = 1440 * 900 * 4;
    assert_eq!(ws.get(1).unwrap().frame(), (0, 1440 * 4));
    ws.apply(&GuestMsg::WindowDamage {
        window: 1,
        slot: 1,
        rects: vec![Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        }],
    })
    .unwrap();
    assert_eq!(ws.get(1).unwrap().frame(), (frame, 1440 * 4));
    assert_eq!(
        ws.take_damage(1),
        vec![Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10
        }]
    );
    assert!(ws.take_damage(1).is_empty());
}

#[test]
fn a_window_past_the_end_of_memory_is_refused() {
    let mut ws = Windows::new(MEM);
    // Two slots of this size need 41.5 MB: they fit at 0 but not at 32 MiB.
    assert!(ws.apply(&create(1, 2880, 1800, 0)).is_ok());
    assert_eq!(
        ws.apply(&create(2, 2880, 1800, 32 << 20)),
        Err(WindowError::OutOfBounds(2))
    );
}

#[test]
fn windows_may_not_overlap() {
    let mut ws = Windows::new(MEM);
    ws.apply(&create(1, 1000, 1000, 0)).unwrap(); // 8 MB
    assert_eq!(
        ws.apply(&create(2, 1000, 1000, 4 << 20)),
        Err(WindowError::Overlap(2, 1))
    );
    assert!(ws.apply(&create(2, 1000, 1000, 8 << 20)).is_ok());
}

/// Changed parts are cut to the window. A window that is not open can't change, and an id can't be
/// used twice.
#[test]
fn damage_is_clipped_and_unknown_windows_are_refused() {
    let mut ws = Windows::new(MEM);
    ws.apply(&create(1, 100, 100, 0)).unwrap();
    ws.apply(&GuestMsg::WindowDamage {
        window: 1,
        slot: 0,
        rects: vec![
            Rect {
                x: 90,
                y: 90,
                w: 50,
                h: 50,
            },
            Rect {
                x: 200,
                y: 0,
                w: 5,
                h: 5,
            },
        ],
    })
    .unwrap();
    assert_eq!(
        ws.take_damage(1),
        vec![Rect {
            x: 90,
            y: 90,
            w: 10,
            h: 10
        }]
    );
    assert_eq!(
        ws.apply(&GuestMsg::WindowDamage {
            window: 9,
            slot: 0,
            rects: vec![Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1
            }]
        }),
        Err(WindowError::Unknown(9))
    );
    assert_eq!(
        ws.apply(&create(1, 10, 10, 1 << 20)),
        Err(WindowError::Exists(1))
    );
}

#[test]
fn closing_frees_the_space() {
    let mut ws = Windows::new(MEM);
    ws.apply(&create(1, 1000, 1000, 0)).unwrap();
    assert_eq!(
        ws.apply(&GuestMsg::WindowClosed { window: 1 }).unwrap(),
        Some(Change::Closed(1))
    );
    assert!(
        ws.apply(&create(2, 1000, 1000, 0)).is_ok(),
        "the same memory can be reused"
    );
}

/// Returns the message that gives window `id` a new size and new slots at `offset`.
fn resize(id: u32, w: u32, h: u32, offset: u64) -> GuestMsg {
    GuestMsg::WindowResized {
        window: id,
        width: w,
        height: h,
        offset,
    }
}

#[test]
fn a_resized_window_keeps_its_id_and_moves_to_its_new_slots() {
    let mut ws = Windows::new(MEM);
    ws.apply(&create(1, 800, 600, 0)).unwrap();
    // A window may overlap its own old slots.
    assert_eq!(
        ws.apply(&resize(1, 1000, 700, 0)).unwrap(),
        Some(Change::Resized(1))
    );
    let w = ws.get(1).unwrap();
    assert_eq!(
        (w.width, w.height, w.title.as_str()),
        (1000, 700, "Firefox")
    );
    assert_eq!(w.frame(), (0, 1000 * 4));
}

#[test]
fn a_resize_is_checked_like_a_new_window() {
    let mut ws = Windows::new(MEM);
    ws.apply(&create(1, 800, 600, 0)).unwrap();
    ws.apply(&create(2, 800, 600, 8 << 20)).unwrap();
    assert_eq!(
        ws.apply(&resize(1, 1440, 900, 0)),
        Err(WindowError::Overlap(1, 2)),
        "growing into window 2"
    );
    assert_eq!(
        ws.apply(&resize(2, 2880, 1800, 32 << 20)),
        Err(WindowError::OutOfBounds(2))
    );
    assert_eq!(
        ws.apply(&resize(9, 100, 100, 0)),
        Err(WindowError::Unknown(9))
    );
    assert_eq!(
        ws.get(1).unwrap().width,
        800,
        "refused resizes change nothing"
    );
}

/// Past the limit, the list becomes one rectangle for the whole window.
#[test]
fn damage_nobody_reads_stays_bounded() {
    let mut ws = Windows::new(MEM);
    ws.apply(&create(1, 1440, 900, 0)).unwrap();
    let rects: Vec<Rect> = (0..64)
        .map(|i| Rect {
            x: i,
            y: i,
            w: 1,
            h: 1,
        })
        .collect();
    for _ in 0..10_000 {
        ws.apply(&GuestMsg::WindowDamage {
            window: 1,
            slot: 0,
            rects: rects.clone(),
        })
        .unwrap();
        assert!(ws.get(1).unwrap().damage.len() <= MAX_DAMAGE);
    }
    let d = ws.take_damage(1);
    assert!(d.contains(&Rect {
        x: 0,
        y: 0,
        w: 1440,
        h: 900
    }));
}

/// The Mac's candidate window opens beside the text cursor, so the guest must not place the cursor
/// outside its window, nor leave it there when the window gets smaller.
#[test]
fn a_text_cursor_stays_inside_its_window() {
    let mut ws = Windows::new(MEM);
    ws.apply(&create(1, 800, 600, 0)).unwrap();
    assert_eq!(ws.get(1).unwrap().field(), TextField::None);
    let field = |x, y, w, h| TextField::Text {
        kind: FieldKind::Plain,
        cursor: Some(Rect { x, y, w, h }),
    };
    let mut say = |window, field| ws.apply(&GuestMsg::TextField { window, field });
    assert_eq!(say(1, field(5000, 590, 9, 90)), Ok(Some(Change::Field(1))));
    assert_eq!(say(2, TextField::Keys), Err(WindowError::Unknown(2)));
    assert_eq!(ws.get(1).unwrap().field(), field(800, 590, 0, 10));
    ws.apply(&GuestMsg::WindowResized {
        window: 1,
        width: 300,
        height: 200,
        offset: 8 << 20,
    })
    .unwrap();
    assert_eq!(ws.get(1).unwrap().field(), field(300, 200, 0, 0));
}
