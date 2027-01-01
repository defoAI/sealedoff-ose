// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Declares the guard of a question: whether the user could read it before they pressed yes.
//
// Where it fits: guard.m does the work. question.m and alerts.m ask it before a press counts, and turn their buttons off
// while none would.
#import <AppKit/AppKit.h>

// The level of a window that asks something: above everything that apps show in the ordinary way.
#define SO_ASKING_LEVEL CGShieldingWindowLevel()

// Makes the line of a question in which the guard says what is in the way. It is empty at first, and keeps its height, so
// that no button moves when it is filled in.
NSTextField *so_guard_note(CGFloat width);
// The width of that line in a question without checkboxes: as wide as the text above it.
static const CGFloat kGuardNote = 242;

// Watches the window of a question from when it is shown until it is let go of or `stop` is called. Main thread only.
@interface SOGuard : NSObject
// `note` is the line from so_guard_note. `counts` is called at once, and whenever it changes whether a press would count:
// the buttons that need the guard are off while it would not, so that no press is ignored without a sign.
- (instancetype)initWithWindow:(NSWindow *)w note:(NSTextField *)note counts:(void (^)(BOOL))counts;
// Whether the question was up, and in full view, for the whole last second. If not, the second begins anew.
- (BOOL)ready;
// Whether no press has counted so far because something is in the way. A no then says nothing about what the user wants:
// it was the only button that worked.
- (BOOL)never;
- (void)stop;
@end
