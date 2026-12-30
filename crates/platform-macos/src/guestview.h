// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Declares the view that shows one guest window's picture, and what windowhost.m and typing.m call in each other.
//
// Where it fits:
// - windowhost.m implements the view: its picture, its mouse and its keys.
// - typing.m adds the Mac's text input to the same view, and has the so_ty_ functions.

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

// The display slot of the Space that a window belongs to: the top 8 bits of its number, as slot_of in windowhost.rs.
#define SO_SLOT(window) ((uint32_t)(window) >> 24)

// The picture of one guest window, and the receiver of its keys and its mouse events.
@interface SOGuestView : NSView
// The window's number.
@property uint32_t guestWindow;
// The mouse buttons that are held: 1 left, 2 right, 4 middle. Counted from the events this view got and not read from
// the mouse, since an event made by a program changes no real button.
@property uint32_t buttons;
// Whether the left button is held as a Control-click, which counts as the right button.
@property BOOL controlClick;
// The layer the guest's frames are drawn into.
@property (strong) CAMetalLayer *metal;
@end

// Returns the view of an open window, or nil once the window is closed. Main thread.
SOGuestView *so_wh_view(uint32_t window);

// In typing.m, where each has its comment. A BOOL says whether the event was used up.
BOOL so_ty_key_down(SOGuestView *v, NSEvent *e);
BOOL so_ty_shortcut(SOGuestView *v, NSEvent *e);
void so_ty_modifier(SOGuestView *v, NSEvent *e);
void so_ty_clicked(SOGuestView *v);
void so_ty_left(uint32_t window);
int so_ty_layout_id(char *out, size_t len);
