// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Follows which app is in front on the Mac, and lets one of SealedOff's processes hand that place to another.
//
// macOS lets only the app in front give its place away. SealedOff and each app's window process are different apps to
// macOS, so every change between them starts in the process that is in front.
//
// Where it fits:
// - windowhost.rs declares the so_wh_ functions for Rust. apps/front.rs decides who should come to the front, and calls
//   them.
// - tomac.rs is told of each change through so_front_on: it needs to know when the user goes from a Space to another
//   app.
// - In a quiet process (quiet.m) macOS is not asked, and so_front_taken says who is in front.

#import "quiet.h"
#import <AppKit/AppKit.h>
#include <stdatomic.h>

// Called when the user goes from one app to another, with both processes.
static void (*gMoved)(int32_t from, int32_t to);
// Sets the function to call when the user goes from one app to another.
void so_front_on(void (*moved)(int32_t, int32_t)) { gMoved = moved; }
// Reports that the front moved from process from to an app the user went to.
//
// The lock screen, the screen saver and the system's questions for Touch ID or a password also come to the front, but
// the user did not go to them, so they are not reported.
void so_front_moved(int32_t from, NSRunningApplication *to) {
    if (!gMoved || from == to.processIdentifier) return;
    static NSSet *not;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        not = [NSSet setWithArray:@[ @"com.apple.loginwindow", @"com.apple.ScreenSaver.Engine", @"com.apple.SecurityAgent",
            @"com.apple.LocalAuthentication.UIAgent", @"com.apple.coreservices.uiagent" ]];
    });
    if (to.bundleIdentifier && [not containsObject:to.bundleIdentifier]) return;
    gMoved(from, to.processIdentifier);
}

// The process in front, as last reported; -1 before so_wh_watch_front.
static _Atomic int32_t gFront = -1;
// Called with each process that comes to the front.
static void (*gCame)(int32_t pid);
// Sets the function to call with each process that comes to the front.
void so_front_came_on(void (*came)(int32_t)) { gCame = came; }
// Records that an app is in front from now on, and reports it.
static void so_front_is(NSRunningApplication *app) {
    int32_t pid = app.processIdentifier, was = atomic_exchange(&gFront, pid);
    if (gCame) gCame(pid);
    so_front_moved(was, app);
}

// Starts to follow which app is in front. Main thread; only the first call counts.
void so_wh_watch_front(void) {
    static BOOL watching;
    if (watching) return;
    watching = YES;
    NSWorkspace *ws = NSWorkspace.sharedWorkspace;
    atomic_store(&gFront, ws.frontmostApplication.processIdentifier);
    if (gQuiet) return; // the front is what so_front_taken says
    [ws.notificationCenter addObserverForName:NSWorkspaceDidActivateApplicationNotification object:nil queue:nil
                                   usingBlock:^(NSNotification *n) {
        so_front_is(n.userInfo[NSWorkspaceApplicationKey]);
    }];
}

// Returns the process in front, as last reported. Any thread.
int32_t so_wh_front(void) { return atomic_load(&gFront); }

// Runs f on the main thread and waits for it, for a second at most, because a question may hold that thread. Returns
// whether f was done in time.
static BOOL so_on_main(void (^f)(void)) {
    if (NSThread.isMainThread) { f(); return YES; }
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_main_queue(), ^{ f(); dispatch_semaphore_signal(done); });
    return dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC)) == 0;
}

// Asks macOS now which process is in front. Returns -1 when the main thread is busy. Any thread.
int32_t so_wh_front_now(void) {
    if (gQuiet) return so_wh_front();
    __block int32_t pid = -1;
    BOOL ok = so_on_main(^{ pid = NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier; });
    return ok ? pid : -1;
}

#ifdef SO_SELF_TEST
// For self-tests in a quiet process: SealedOff takes process pid for the one in front. Nothing changes on the Mac.
void so_front_taken(int32_t pid) {
    so_on_main(^{
        NSRunningApplication *a = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (a) so_front_is(a);
    });
}
#endif

// Lets process pid take the front from this app, which has it. Waits until that is done, for a second at most. Any
// thread.
void so_wh_yield_to(int32_t pid) {
    so_on_main(^{
        NSRunningApplication *a = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if (!a) return;
        [NSApp yieldActivationToApplication:a];
        // This app also makes the change itself. When only the other app asked for it, macOS often refused the change
        // from one app's window process to another's.
        [a activateFromApplication:NSRunningApplication.currentApplication options:0];
    });
}

// Asks macOS to bring this app to the front. Any thread.
void so_wh_activate(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ [NSApp activate]; });
}
// Hides this app, as Hide in its menu does. Any thread.
void so_wh_hide_app(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ [NSApp hide:nil]; });
}

// Does the same as so_wh_watch_front, from any thread.
void so_front_watch_soon(void) {
    if (NSThread.isMainThread) so_wh_watch_front();
    else dispatch_async(dispatch_get_main_queue(), ^{ so_wh_watch_front(); });
}

// Keeps macOS from slowing SealedOff down (App Nap), while on is 1. Any thread.
//
// While the user works in an app's window process, SealedOff is in the background, but still carries every key and
// serves every disk. The Mac itself may go to sleep.
void so_wh_stay_awake(int on) {
    dispatch_async(dispatch_get_main_queue(), ^{
        static id<NSObject> held;
        if (on && !held)
            held = [NSProcessInfo.processInfo
                beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical
                                  reason:@"Apps open in Spaces"];
        else if (!on && held) {
            [NSProcessInfo.processInfo endActivity:held];
            held = nil;
        }
    });
}
