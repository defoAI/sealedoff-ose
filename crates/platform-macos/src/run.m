// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Runs the engine as a program of the Mac: its run loop, its icon in the menu bar, and the app that it belongs to.
//
// The engine has no icon in the Dock and no menus on the screen. The app, which has both, is another program. The one
// menu made here is never seen: without it, ⌘C and ⌘V would do nothing in a password window.
//
// Where it fits:
// - run.rs is the Rust half.
// - card.m opens the panel below the icon, and statusicon.m gives the icon its name for VoiceOver.

#import "cardview.h"
#import "quiet.h"

// What the Mac tells this program: 1 quit was asked, and the answer says whether it may; 2 it was opened again; 3 it
// ends now.
typedef int (*so_run_cb)(int what);
static so_run_cb gTold;

@interface SORunDelegate : NSObject <NSApplicationDelegate>
@end
@implementation SORunDelegate
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)__unused app {
    return gTold(1) ? NSTerminateNow : NSTerminateCancel;
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)__unused app hasVisibleWindows:(BOOL)__unused some {
    gTold(2);
    return NO;
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)__unused app { return NO; }
- (void)applicationWillTerminate:(NSNotification *)__unused n { gTold(3); }
@end

// Makes the menu that gives a text field its usual keys. The titles are never shown.
static NSMenu *so_edit_keys(void) {
    NSMenu *bar = [NSMenu new], *edit = [NSMenu new];
    [edit addItemWithTitle:@"" action:@selector(undo:) keyEquivalent:@"z"];
    [edit addItemWithTitle:@"" action:@selector(cut:) keyEquivalent:@"x"];
    [edit addItemWithTitle:@"" action:@selector(copy:) keyEquivalent:@"c"];
    [edit addItemWithTitle:@"" action:@selector(paste:) keyEquivalent:@"v"];
    [edit addItemWithTitle:@"" action:@selector(selectAll:) keyEquivalent:@"a"];
    NSMenuItem *it = [NSMenuItem new];
    it.submenu = edit;
    [bar addItem:it];
    return bar;
}

// Makes this program ready to draw. Call it once, on the main thread, before anything is drawn.
void so_run_ready(so_run_cb told) {
    static SORunDelegate *delegate;
    gTold = told;
    [NSApplication sharedApplication];
    NSApp.activationPolicy = NSApplicationActivationPolicyAccessory;
    delegate = [SORunDelegate new];
    NSApp.delegate = delegate;
    NSApp.mainMenu = so_edit_keys();
}

// Runs until the program ends. Main thread only. It does not return.
void so_run(void) { [NSApp run]; }

// Runs `f` with `with` on the main thread, soon. Any thread.
void so_on_main(void (*f)(void *), void *with) { dispatch_async_f(dispatch_get_main_queue(), with, f); }

// The icon in the menu bar, once there is one.
static NSStatusItem *gItem;
static void (*gItemPressed)(void);
@interface SOItemPress : NSObject
@end
@implementation SOItemPress
- (void)press:(id)__unused sender { gItemPressed(); }
@end

// Makes the icon, whose every press calls `pressed`. Main thread only. A quiet test run has none.
void so_item_make(void (*pressed)(void)) {
    static SOItemPress *target;
    if (gItem || gQuiet) return;
    target = [SOItemPress new];
    gItemPressed = pressed;
    gItem = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    gItem.button.target = target;
    gItem.button.action = @selector(press:);
    [gItem.button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
}

// Draws the icon from a PNG and gives it its words, for the pointer and for VoiceOver. Main thread only.
void so_item_dress(const void *png, size_t len, const char *says) {
    if (!gItem) return;
    NSImage *image = [[NSImage alloc] initWithData:[NSData dataWithBytes:png length:len]];
    // The pictures have two pixels for each point of the menu bar's 18.
    image.size = NSMakeSize(18 * image.size.width / image.size.height, 18);
    image.template = YES;
    gItem.button.image = image;
    gItem.button.toolTip = S(says);
    gItem.button.accessibilityLabel = S(says);
}

// Returns the app that this program is inside of, or nil. The engine is in <app>/Contents/Resources.
static NSURL *so_app_around(void) {
    NSURL *u = NSBundle.mainBundle.bundleURL;
    for (int up = 0; up < 3; up++) u = u.URLByDeletingLastPathComponent;
    return [u.pathExtension isEqualToString:@"app"] ? u : nil;
}

// Opens the app around this program, or brings it to the front. Any thread. Returns 0 if there is none.
int so_open_app_around(void) {
    NSURL *u = so_app_around();
    if (!u || gQuiet) return 0;
    NSWorkspaceOpenConfiguration *how = [NSWorkspaceOpenConfiguration configuration];
    [NSWorkspace.sharedWorkspace openApplicationAtURL:u configuration:how completionHandler:nil];
    return 1;
}
