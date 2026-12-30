// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Declares the guard of a question: whether the user could read it before they pressed yes.
//
// Where it fits: guard.m does the work. question.m and alerts.m ask it before a press counts.
#import <AppKit/AppKit.h>

// The level of a window that asks something: above everything that apps show in the ordinary way.
#define SO_ASKING_LEVEL CGShieldingWindowLevel()

// Watches the window of a question from when it is shown until it is let go of or `stop` is called. Main thread only.
@interface SOGuard : NSObject
- (instancetype)initWithWindow:(NSWindow *)w;
// Whether the question was up, and in full view, for the whole last second. If not, it comes to the front again and the
// second begins anew.
- (BOOL)ready;
- (void)stop;
@end
