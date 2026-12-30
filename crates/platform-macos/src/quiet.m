// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Keeps a self-test or a journey off the screen: every window is made, laid out and drawn, and none is ever shown.
//
// The tested code is not changed for that. Instead, AppKit's own methods that show a window, give it the keyboard or
// bring an app forward are replaced in this process by ones that only record what was asked. So the app runs the same
// code as ever and gets the same answers: a window it has shown is visible, and the one it gave the keyboard has it.
//
// How it works:
// 1. so_quiet_start replaces the methods of NSWindow, NSApplication and the panels, once, before there is a window.
// 2. Each window's state is kept as a flag on it (kUp, kSmall); gKey is the window with the keyboard.
// 3. The notifications that AppKit would post are posted from here.
//
// Where it fits:
// - quiet.rs switches it on. It is compiled only into a build with the self-tests' hooks (build.rs).
// - front.m, card.m, services.m and notify.m look at gQuiet and leave out what would reach outside this process.
// - Something that goes around AppKit's public methods is not caught here; the Mac app's test run asks the window server.

#import "quiet.h"
#import <AppKit/AppKit.h>
#import <objc/runtime.h>

// Whether this process is quiet.
_Atomic bool gQuiet;

// The window that has the keyboard, as this process is told.
static __weak NSWindow *gKey;
// The window of the modal question that is open, whether it was answered, and the answer.
static NSWindow *gModal;
static BOOL gStopped;
static NSModalResponse gAnswer;
// What the app asked to be in the Dock. In truth it is never there.
static NSApplicationActivationPolicy gPolicy = NSApplicationActivationPolicyAccessory;
// The flags on a window: it counts as shown, and it counts as minimized.
static const char kUp, kSmall;
// The view in which a mouse button went down. It gets the drags and the release too.
static __weak NSView *gPressed;

// Reads a flag on a window.
static BOOL so_flag(id of, const void *key) { return [objc_getAssociatedObject(of, key) boolValue]; }
// Sets or clears a flag on a window.
static void so_set_flag(id of, const void *key, BOOL on) {
    objc_setAssociatedObject(of, key, on ? @YES : nil, OBJC_ASSOCIATION_RETAIN);
}
// Posts one of AppKit's notifications about a window.
static void so_tell(NSString *what, NSWindow *w) {
    [NSNotificationCenter.defaultCenter postNotificationName:what object:w];
}
// Gives a window the keyboard, if it counts as shown and can have it.
static void so_take_key(NSWindow *w) {
    if (!w.canBecomeKeyWindow || !so_flag(w, &kUp)) return;
    NSWindow *was = gKey;
    gKey = w;
    if (was && was != w) so_tell(NSWindowDidResignKeyNotification, was);
    // Posted even if the window had the keyboard already, since a window of another process may have had it meanwhile.
    so_tell(NSWindowDidBecomeKeyNotification, w);
}
// Counts a window as shown or not. One that is no longer shown loses the keyboard.
static void so_up(NSWindow *w, BOOL up) {
    if (so_flag(w, &kUp) == up) return;
    so_set_flag(w, &kUp, up);
    so_tell(NSWindowDidChangeOcclusionStateNotification, w);
    if (!up && gKey == w) {
        gKey = nil;
        so_tell(NSWindowDidResignKeyNotification, w);
    }
}

// Replaces a method of a class by a block, and returns the method it had before. Ends the program when there is no such
// method, since a test must not go on and show windows.
static IMP so_instead(Class class, SEL selector, id block) {
    Method m = class_getInstanceMethod(class, selector);
    if (!m) {
        NSLog(@"quiet: no %@ in %@", NSStringFromSelector(selector), class);
        exit(1);
    }
    IMP was = method_getImplementation(m);
    class_replaceMethod(class, selector, imp_implementationWithBlock(block), method_getTypeEncoding(m));
    return was;
}

// Gives a mouse event to the view under it, as AppKit would. Returns NO for any other event.
static BOOL so_mouse(NSWindow *w, NSEvent *e) {
    if (e.type == NSEventTypeLeftMouseDown || e.type == NSEventTypeRightMouseDown) {
        NSView *all = w.contentView;
        gPressed = [all hitTest:[all.superview convertPoint:e.locationInWindow fromView:nil]];
        if (e.type == NSEventTypeLeftMouseDown) [w makeKeyWindow];
    }
    switch (e.type) {
    case NSEventTypeLeftMouseDown: [gPressed mouseDown:e]; return YES;
    case NSEventTypeLeftMouseDragged: [gPressed mouseDragged:e]; return YES;
    case NSEventTypeLeftMouseUp: [gPressed mouseUp:e]; return YES;
    case NSEventTypeRightMouseDown: [gPressed rightMouseDown:e]; return YES;
    case NSEventTypeRightMouseDragged: [gPressed rightMouseDragged:e]; return YES;
    case NSEventTypeRightMouseUp: [gPressed rightMouseUp:e]; return YES;
    default: return NO;
    }
}

// Replaces the methods of NSWindow that show it, hide it, minimize it or give it the keyboard, and those that ask about
// that.
static void so_windows(void) {
    Class c = NSWindow.class;
    so_instead(c, @selector(orderWindow:relativeTo:), ^(NSWindow *w, NSWindowOrderingMode how, __unused NSInteger to) {
        so_up(w, how != NSWindowOut);
    });
    void (^up)(NSWindow *, id) = ^(NSWindow *w, __unused id from) { so_up(w, YES); };
    so_instead(c, @selector(orderFront:), up);
    so_instead(c, @selector(orderBack:), up);
    so_instead(c, @selector(orderFrontRegardless), ^(NSWindow *w) { so_up(w, YES); });
    so_instead(c, @selector(orderOut:), ^(NSWindow *w, __unused id from) { so_up(w, NO); });
    so_instead(c, @selector(makeKeyAndOrderFront:), ^(NSWindow *w, __unused id from) {
        so_up(w, YES);
        so_take_key(w);
    });
    so_instead(c, @selector(makeKeyWindow), ^(NSWindow *w) { so_take_key(w); });
    so_instead(c, @selector(isVisible), ^BOOL(NSWindow *w) { return so_flag(w, &kUp); });
    so_instead(c, @selector(isKeyWindow), ^BOOL(NSWindow *w) { return gKey == w; });
    so_instead(c, @selector(occlusionState), ^NSWindowOcclusionState(NSWindow *w) {
        return so_flag(w, &kUp) ? NSWindowOcclusionStateVisible : 0;
    });
    // A window that is not on a screen has none, but its pixels per point depend on one. The first screen is used.
    __block NSScreen *(*screen)(id, SEL) = NULL;
    screen = (void *)so_instead(c, @selector(screen), ^NSScreen *(NSWindow *w) {
        return screen(w, @selector(screen)) ?: NSScreen.screens.firstObject;
    });
    // A closed window counts as hidden.
    __block void (*closed)(id, SEL) = NULL;
    closed = (void *)so_instead(c, @selector(close), ^(NSWindow *w) {
        NSWindow *held = w;
        closed(held, @selector(close));
        so_up(held, NO);
    });
    void (^small)(NSWindow *, id) = ^(NSWindow *w, __unused id from) {
        so_set_flag(w, &kSmall, YES);
        so_up(w, NO);
    };
    so_instead(c, @selector(miniaturize:), small);
    so_instead(c, @selector(performMiniaturize:), small);
    so_instead(c, @selector(deminiaturize:), ^(NSWindow *w, __unused id from) {
        so_set_flag(w, &kSmall, NO);
        so_up(w, YES);
    });
    so_instead(c, @selector(isMiniaturized), ^BOOL(NSWindow *w) { return so_flag(w, &kSmall); });
    // AppKit gives a window that was never on the screen its keys but not its clicks, so those are delivered here.
    __block void (*sent)(id, SEL, NSEvent *) = NULL;
    sent = (void *)so_instead(c, @selector(sendEvent:), ^(NSWindow *w, NSEvent *e) {
        if (!so_flag(w, &kUp) || !so_mouse(w, e)) sent(w, @selector(sendEvent:), e);
    });
    so_instead(c, @selector(toggleFullScreen:), ^(__unused NSWindow *w, __unused id from) {});
}

// Replaces the methods for modal questions. A question waits for its answer as ever, and is not seen.
static void so_modal_windows(Class c) {
    so_instead(c, @selector(runModalForWindow:), ^NSModalResponse(NSApplication *app, NSWindow *w) {
        NSWindow *before = gModal;
        gModal = w;
        gStopped = NO;
        [w makeKeyAndOrderFront:nil];
        // Handle events until something answers the question.
        while (!gStopped) {
            @autoreleasepool {
                NSEvent *e = [app nextEventMatchingMask:NSEventMaskAny untilDate:NSDate.distantFuture
                                                 inMode:NSModalPanelRunLoopMode dequeue:YES];
                if (e) [app sendEvent:e];
            }
        }
        gStopped = NO;
        gModal = before;
        return gAnswer;
    });
    void (^stop)(NSApplication *, NSModalResponse) = ^(NSApplication *app, NSModalResponse answer) {
        if (!gModal) return;
        gAnswer = answer;
        gStopped = YES;
        // An empty event wakes the loop above.
        [app postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint modifierFlags:0
                                         timestamp:0 windowNumber:0 context:nil subtype:0 data1:0 data2:0]
               atStart:YES];
    };
    so_instead(c, @selector(stopModalWithCode:), stop);
    so_instead(c, @selector(stopModal), ^(NSApplication *app) { stop(app, NSModalResponseStop); });
    so_instead(c, @selector(abortModal), ^(NSApplication *app) { stop(app, NSModalResponseAbort); });
    so_instead(c, @selector(modalWindow), ^NSWindow *(__unused NSApplication *app) { return gModal; });
}

// Answers every file panel with Cancel and every print job with no, since nobody is present to choose.
static void so_panels(void) {
    for (Class c in @[ NSSavePanel.class, NSOpenPanel.class ])
        so_instead(c, @selector(runModal), ^NSModalResponse(__unused id panel) { return NSModalResponseCancel; });
    so_instead(NSPrintOperation.class, @selector(runOperation), ^BOOL(__unused id op) { return NO; });
}

// Replaces the methods of NSApplication that bring the app forward or put it into the Dock.
static void so_apps(void) {
    Class c = NSApplication.class;
    so_instead(c, @selector(keyWindow), ^NSWindow *(__unused NSApplication *app) { return gKey; });
    so_instead(c, @selector(isActive), ^BOOL(__unused NSApplication *app) { return gKey != nil; });
    // An app that comes forward gives its window the keyboard again.
    so_instead(c, @selector(activate), ^(__unused NSApplication *app) { if (gKey) so_take_key(gKey); });
    so_instead(c, @selector(activateIgnoringOtherApps:), ^(__unused NSApplication *app, __unused BOOL all) {
        if (gKey) so_take_key(gKey);
    });
    so_instead(c, @selector(hide:), ^(__unused NSApplication *app, __unused id from) {});
    so_instead(c, @selector(unhide:), ^(__unused NSApplication *app, __unused id from) {});
    so_instead(c, @selector(requestUserAttention:), ^NSInteger(__unused NSApplication *app, __unused NSRequestUserAttentionType how) { return 0; });
    so_instead(c, @selector(orderFrontCharacterPalette:), ^(__unused NSApplication *app, __unused id from) {});
    __block BOOL (*set)(id, SEL, NSApplicationActivationPolicy) = NULL;
    set = (void *)so_instead(c, @selector(setActivationPolicy:), ^BOOL(NSApplication *app, NSApplicationActivationPolicy want) {
        gPolicy = want;
        return set(app, @selector(setActivationPolicy:), NSApplicationActivationPolicyAccessory);
    });
    so_instead(c, @selector(activationPolicy), ^NSApplicationActivationPolicy(__unused NSApplication *app) { return gPolicy; });
    so_modal_windows(c);
}

// Makes this process quiet until it ends. Main thread, before the process has a window.
//
// It does not create the NSApplication: which class that is, is for the app to choose.
void so_quiet_start(void) {
    if (gQuiet) return;
    gQuiet = true;
    so_windows();
    so_apps();
    so_panels();
}
