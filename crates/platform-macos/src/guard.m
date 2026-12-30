// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Makes sure that a yes was meant for the question that is asked.
//
// A question may come at a moment that another program chose, while the user types or clicks elsewhere. And another
// program can lay a window of its own over it, let the click through, and take it away as the mouse button goes down. So
// a press counts only if the question was up for a second, with no other program's window over it in all that time.
//
// How it works:
// 1. A timer looks ten times a second for windows over the question, also while an alert is modal.
// 2. Each time there is one, the second begins anew. so_covers decides which windows count.
// 3. It also begins anew when a look comes late. Another program can stop this one for a while, and a window could have
//    come and gone meanwhile. A press is judged by when the mouse button moved, not by when this program got to hear it.
//
// Where it fits: used by question.m and alerts.m.

#import "guard.h"
#import "quiet.h"
#import <libproc.h>

// How long the question must have been in full view, in seconds, the shortest time between two looks
// and how much is added to it by chance, and the longest one that is not late.
static const NSTimeInterval kGuard = 1.0, kLook = 0.03, kLookMore = 0.1, kLate = 0.35;

// The only program whose windows may lie over a question: it draws the pointer. The question is above everything else that
// macOS shows. Other programs of macOS are not trusted here, because some run whatever script they are given.
static NSString *const kPointer = @"/System/Library/PrivateFrameworks/SkyLight.framework/Resources/WindowServer";

// Whether one of `windows`, as the window server describes them, lies over `frame` and belongs to a program that is
// neither this one nor the one that draws the pointer. `path` gives the path of a program by its process id.
static BOOL so_covers(NSArray<NSDictionary *> *windows, CGRect frame, pid_t me, NSString * (^path)(pid_t)) {
    for (NSDictionary *w in windows) {
        CGRect at = CGRectNull;
        NSDictionary *bounds = w[(id)kCGWindowBounds];
        if (!bounds || !CGRectMakeWithDictionaryRepresentation((CFDictionaryRef)bounds, &at)) return YES;
        CGRect both = CGRectIntersection(at, frame);
        if (CGRectIsNull(both) || CGRectIsEmpty(both)) continue;
        pid_t pid = [w[(id)kCGWindowOwnerPID] intValue];
        if (pid == me) continue;
        if ([path(pid) isEqualToString:kPointer]) continue;
        return YES;
    }
    return NO;
}

// Whether another program's window lies over the window `w` now.
static BOOL so_covered(NSWindow *w) {
    if (gQuiet) return NO; // nothing is on the screen
    // Reading where windows are, without their titles or pictures, needs no permission.
    NSArray *above = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenAboveWindow, (CGWindowID)w.windowNumber));
    if (!above) return YES;
    // The window server counts from the top of the first screen, AppKit from its bottom.
    CGRect f = NSRectToCGRect(w.frame);
    f.origin.y = NSMaxY(NSScreen.screens.firstObject.frame) - NSMaxY(w.frame);
    return so_covers(above, f, getpid(), ^NSString *(pid_t pid) {
        char buf[PROC_PIDPATHINFO_MAXSIZE];
        return proc_pidpath(pid, buf, sizeof buf) > 0 ? @(buf) : nil;
    });
}

// Whether a look at `now` comes too long after the one before.
static BOOL so_late(NSTimeInterval before, NSTimeInterval now) { return now - before > kLate; }

@interface SOGuard ()
@property(weak) NSWindow *window;
@property(strong) NSTimer *timer;
// When the question was last not known to be in full view, and when that was last looked at, in seconds since the Mac
// started.
@property NSTimeInterval since;
@property NSTimeInterval looked;
// When the event happened that was the newest one at the last look.
@property NSTimeInterval seen;
@end

@implementation SOGuard
- (instancetype)initWithWindow:(NSWindow *)w {
    if (!(self = [super init])) return nil;
    _window = w;
    _since = _looked = NSProcessInfo.processInfo.systemUptime;
    [self next];
    return self;
}
// Looks again soon, but not at a time that another program can work out, and show its window in between.
- (void)next {
    __weak SOGuard *me = self;
    NSTimeInterval in = kLook + kLookMore * arc4random_uniform(1000) / 1000;
    self.timer = [NSTimer timerWithTimeInterval:in repeats:NO block:^(NSTimer *t) {
        SOGuard *g = me;
        if (!g.timer) return;
        [g look];
        [g next];
    }];
    // An alert runs its own mode of the run loop, which is one of the common ones.
    [NSRunLoop.mainRunLoop addTimer:self.timer forMode:NSRunLoopCommonModes];
}
- (BOOL)look {
    NSWindow *w = self.window;
    NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
    BOOL late = so_late(self.looked, now), open = w && !so_covered(w);
    self.looked = now;
    self.seen = NSApp.currentEvent.timestamp;
    if (late || !open) self.since = now;
    return open;
}
- (BOOL)ready {
    NSTimeInterval seen = self.seen;
    BOOL open = [self look];
    // A click or a key counts from when it happened. A press by VoiceOver is no event: the newest one is then an old one,
    // which was there at the look before too.
    NSTimeInterval pressed = NSProcessInfo.processInfo.systemUptime;
    NSEvent *e = NSApp.currentEvent;
    if (e.timestamp > 0 && e.timestamp != seen) pressed = MIN(pressed, e.timestamp);
    if (open && pressed - self.since >= kGuard) return YES;
    if (!open) {
        NSBeep();
        [self.window orderFrontRegardless];
    }
    return NO;
}
- (void)stop {
    [self.timer invalidate];
    self.timer = nil;
}
@end

#ifdef SO_SELF_TEST
// Tries so_covers on made-up windows. Returns 0 if each is judged as it should be, or the number of the first that is not.
int so_guard_check(void) {
    NSDictionary * (^at)(CGFloat, int) = ^(CGFloat x, int pid) {
        CGRect r = CGRectMake(x, 100, 300, 200);
        return @{ (id)kCGWindowBounds : CFBridgingRelease(CGRectCreateDictionaryRepresentation(r)), (id)kCGWindowOwnerPID : @(pid) };
    };
    NSString * (^path)(pid_t) = ^NSString *(pid_t pid) {
        return @{ @2 : kPointer, @5 : @"/System/Library/Frameworks/Ruby.framework/Versions/2.6/usr/bin/ruby", @3 : @"/Applications/Other.app/x", @4 : @"/tmp/System/x" }[@(pid)];
    };
    CGRect q = CGRectMake(200, 150, 400, 300);
    BOOL (^over)(NSArray *) = ^BOOL(NSArray *all) { return so_covers(all, q, 1, path); };
    if (over(@[])) return 1;
    if (over(@[ at(200, 1) ])) return 2;               // its own
    if (over(@[ at(200, 2) ])) return 3;               // the pointer's
    if (!over(@[ at(200, 5) ])) return 10;             // a program of macOS that runs scripts
    if (so_late(5, 5.1) || !so_late(5, 6)) return 11;  // a look in time, and one after a pause
    if (!over(@[ at(200, 3) ])) return 4;              // another app's
    if (over(@[ at(900, 3) ])) return 5;               // another app's, beside it
    if (!over(@[ at(200, 4) ])) return 6;              // one that only looks like macOS's
    if (!over(@[ at(200, 9) ])) return 7;              // one that has no path
    if (!over(@[ at(900, 3), at(200, 3) ])) return 8;  // the second of two
    if (!over(@[ @{ (id)kCGWindowOwnerPID : @3 } ])) return 9; // one that can't be read
    return 0;
}
#endif
