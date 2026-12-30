// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Makes an app's window process (sealedoff-window) an app of its own on the Mac, and locks it in its sandbox.
//
// The Dock and the app switcher show one entry for each process. So that each app of each Space gets one, a process of
// its own draws its windows, with the app's name, icon and menu bar. That process draws what a Space sends, so it may
// reach almost nothing else on the Mac.
//
// How it works:
// 1. so_wa_confine connects to the window server and the GPU, and then enters the sandbox.
// 2. so_wa_identity sets the name, the icon and the menus.
// 3. so_wa_run runs AppKit, and tells Rust when the process has finished launching.
// 4. so_wa_in_dock puts the app into the Dock while it has windows to show.
//
// Where it fits:
// - helper.rs is the Rust half: the main function of the process, the sandbox's profile, and the messages to and from
//   SealedOff.
// - The windows themselves are made by windowhost.m, as in SealedOff itself.

#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#include <dlfcn.h>

// Enters a sandbox with a profile of our own. Apple's sandbox.h marks this call as deprecated and does not document
// such profiles, but offers no other way for a program to lock itself in with one. If a later macOS removes or refuses
// it, the process ends before it has read anything, and SealedOff draws the windows itself (helper.rs).
extern int sandbox_init(const char *profile, uint64_t flags, char **errorbuf);

// Returns a C string as an NSString; an empty one when it is not UTF-8.
static NSString *so_str(const char *s) { return [NSString stringWithUTF8String:s] ?: @""; }

// Sets the name that the Dock and the app switcher show. Returns 1 when that worked.
//
// macOS takes the name from the app's bundle, but one signed bundle serves every app here. So the name is set while the
// process runs, by calls that are not public and are therefore looked up by name. Without them the bundle's own name
// shows, and nothing else changes.
static int so_set_name(NSString *name) {
    CFTypeRef (*asn)(void) = (CFTypeRef(*)(void))dlsym(RTLD_DEFAULT, "_LSGetCurrentApplicationASN");
    OSStatus (*set)(int, CFTypeRef, CFStringRef, CFTypeRef, CFDictionaryRef *) =
        (OSStatus(*)(int, CFTypeRef, CFStringRef, CFTypeRef, CFDictionaryRef *))dlsym(RTLD_DEFAULT, "_LSSetApplicationInformationItem");
    CFStringRef *key = (CFStringRef *)dlsym(RTLD_DEFAULT, "_kLSDisplayNameKey");
    if (!asn || !set || !key || !*key) return 0;
    CFTypeRef me = asn();
    return me && set(-2 /* this session */, me, *key, (__bridge CFStringRef)name, NULL) == noErr;
}

// Draws an SF Symbol in one colour, with its middle at a point.
static void so_draw_symbol(NSString *name, CGFloat size, NSColor *color, NSPoint center) {
    NSImageSymbolConfiguration *c =
        [[NSImageSymbolConfiguration configurationWithPointSize:size weight:NSFontWeightMedium]
            configurationByApplyingConfiguration:[NSImageSymbolConfiguration configurationWithPaletteColors:@[ color ]]];
    NSImage *i = [[NSImage imageWithSystemSymbolName:name accessibilityDescription:nil] imageWithSymbolConfiguration:c];
    [i drawInRect:NSMakeRect(center.x - i.size.width / 2, center.y - i.size.height / 2, i.size.width, i.size.height)];
}

// Makes an image from side x side pixels of four bytes each (red, green, blue, alpha).
static NSImage *so_pixels(const uint8_t *rgba, int side) {
    NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:side pixelsHigh:side
        bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace
        bitmapFormat:NSBitmapFormatAlphaNonpremultiplied bytesPerRow:side * 4 bitsPerPixel:32];
    memcpy(rep.bitmapData, rgba, (size_t)side * side * 4);
    NSImage *i = [[NSImage alloc] initWithSize:NSMakeSize(side, side)];
    [i addRepresentation:rep];
    return i;
}

// Makes the icon for the Dock: the app's own picture on a plate in the colour of its Space.
//
// The picture says which app it is, the colour says which Space it is in. An app without a picture gets a white symbol
// instead: glyph if there is one, otherwise mark, the Space's own symbol.
static NSImage *so_icon(NSImage *picture, NSString *glyph, NSColor *color, NSString *mark) {
    NSImage *icon = [[NSImage alloc] initWithSize:NSMakeSize(512, 512)];
    NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:512 pixelsHigh:512
        bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSCalibratedRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
    NSGraphicsContext.currentContext.imageInterpolation = NSImageInterpolationHigh;
    [color setFill];
    [[NSBezierPath bezierPathWithRoundedRect:NSMakeRect(50, 50, 412, 412) xRadius:92 yRadius:92] fill];
    if (picture) [picture drawInRect:NSMakeRect(106, 106, 300, 300)];
    else so_draw_symbol(glyph.length ? glyph : mark, 190, NSColor.whiteColor, NSMakePoint(256, 256));
    [NSGraphicsContext restoreGraphicsState];
    [icon addRepresentation:rep];
    return icon;
}

// Makes the menu bar. words holds the eight titles in this order: hide, hide others, show all, quit, Window, minimize,
// zoom, bring all to front.
static void so_menus(NSString *name, NSArray<NSString *> *words) {
    NSMenu *bar = [NSMenu new];
    NSMenuItem *appItem = [bar addItemWithTitle:name action:nil keyEquivalent:@""];
    NSMenu *app = [[NSMenu alloc] initWithTitle:name];
    // The items have no shortcuts, because keys pressed with Command go to the app inside the Space (Command-Q arrives
    // there as Ctrl-Q).
    [app addItemWithTitle:words[0] action:@selector(hide:) keyEquivalent:@""];
    [app addItemWithTitle:words[1] action:@selector(hideOtherApplications:) keyEquivalent:@""];
    [app addItemWithTitle:words[2] action:@selector(unhideAllApplications:) keyEquivalent:@""];
    [app addItem:NSMenuItem.separatorItem];
    [app addItemWithTitle:words[3] action:@selector(terminate:) keyEquivalent:@""];
    appItem.submenu = app;
    NSMenuItem *winItem = [bar addItemWithTitle:words[4] action:nil keyEquivalent:@""];
    NSMenu *win = [[NSMenu alloc] initWithTitle:words[4]];
    [win addItemWithTitle:words[5] action:@selector(performMiniaturize:) keyEquivalent:@""];
    [win addItemWithTitle:words[6] action:@selector(performZoom:) keyEquivalent:@""];
    [win addItem:NSMenuItem.separatorItem];
    [win addItemWithTitle:words[7] action:@selector(arrangeInFront:) keyEquivalent:@""];
    winItem.submenu = win;
    NSApp.mainMenu = bar;
    NSApp.windowsMenu = win;
}

// The name and the icon, kept because macOS forgets them when the app enters the Dock.
static NSString *gName;
static NSImage *gIcon;
// Gives the app its name and its icon, if they are known yet.
static void so_apply(void) {
    if (gName) so_set_name(gName);
    if (gIcon) NSApp.applicationIconImage = gIcon;
}

// Sets the app's name, icon and menus. Any thread.
//
// rgba holds side x side pixels, or is NULL. glyph is an SF Symbol to use instead, or empty. color is the Space's
// colour as three numbers from 0 to 1, mark its symbol, and words are the eight titles of so_menus.
void so_wa_identity(const char *name, const uint8_t *rgba, int side, const char *glyph, const double *color,
                    const char *mark, const char *const *words) {
    NSString *n = so_str(name), *g = so_str(glyph), *m = so_str(mark);
    NSImage *picture = rgba ? so_pixels(rgba, side) : nil;
    NSColor *c = [NSColor colorWithSRGBRed:color[0] green:color[1] blue:color[2] alpha:1];
    NSMutableArray *w = [NSMutableArray array];
    for (int i = 0; i < 8; i++) [w addObject:so_str(words[i])];
    dispatch_async(dispatch_get_main_queue(), ^{
        gName = n;
        gIcon = so_icon(picture, g, c, m);
        so_menus(n, w);
        so_apply();
    });
}

// Puts the app into the Dock and the app switcher (on is 1), or takes it out of both. Any thread.
void so_wa_in_dock(int on) {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSApplicationActivationPolicy want = on ? NSApplicationActivationPolicyRegular : NSApplicationActivationPolicyAccessory;
        if (NSApp.activationPolicy == want) return;
        [NSApp setActivationPolicy:want];
        so_apply();
    });
}

// Called when the process has finished launching.
static void (*gReady)(void);

// The app's delegate: it reports the end of launching, and handles Quit.
@interface SOWindowApp : NSObject <NSApplicationDelegate>
@end
@implementation SOWindowApp
- (void)applicationDidFinishLaunching:(NSNotification *)n { (void)n; gReady(); }
// Quit, from the Dock or the menu, closes each window as its close button would, so that the app inside the Space is
// told. Quit is never refused, so it cannot hold up a logout.
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)app {
    for (NSWindow *w in app.windows.copy) if (w.styleMask & NSWindowStyleMaskClosable) [w close];
    return NSTerminateNow;
}
@end

// Connects to the window server and the GPU, then enters the sandbox described by profile. Returns NULL, or a message
// that says what went wrong.
//
// Main thread, and before the process reads anything that a Space had a hand in.
const char *so_wa_confine(const char *profile) {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    NSWindow.allowsAutomaticWindowTabbing = NO;
    (void)MTLCreateSystemDefaultDevice();
    char *err = NULL;
    if (sandbox_init(profile, 0, &err) != 0) return err ? err : "sandbox_init failed";
    return NULL;
}

// Runs AppKit's event loop and calls ready once the process has finished launching. Main thread.
void so_wa_run(void (*ready)(void)) {
    static SOWindowApp *delegate;
    gReady = ready;
    delegate = [SOWindowApp new];
    NSApp.delegate = delegate;
    [NSApp run];
}
