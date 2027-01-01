// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Shows a Space's app windows on the Mac: one NSWindow for each guest window, inside a frame the guest cannot touch
// (AP-1, AP-2).
//
// The guest draws its windows into the Space's display memory, and Metal draws them from there without another copy by
// the processor. Around that picture the Mac draws a border in the Space's colour, and a tag with its symbol and name.
// A window's number carries its Space's display slot in the top 8 bits, so the number alone says which memory a window
// is drawn from.
//
// How it works:
// 1. so_wh_init sets the callbacks and connects to Metal. so_wh_add_memory brings the display memory of each Space.
// 2. so_wh_open makes a window (SOWindow) with its tag, its chips and its picture (SOGuestView).
// 3. so_wh_present copies a frame from the display memory to the screen, on the GPU.
// 4. Keys, the pointer, new sizes and closes go to Rust through the callbacks (AP-3). A key that may belong to an input
//    method is offered to typing.m first.
//
// This code runs in SealedOff, and in each app's window process (sealedoff-window). Where the two differ, gKeyMoved
// tells them apart: only a window process sets it. AppKit belongs to the main thread. The functions marked "Any thread"
// go there by themselves.
//
// Where it fits:
// - windowhost.rs is the Rust half. It is the only caller of the functions here, and gives the keys and events their
//   meaning.
// - typing.m adds the Mac's input methods to the same view. front.m moves apps to the front. windowapp.m is what only a
//   window process needs.

#import "guestview.h"
#import <Carbon/Carbon.h>
#import <Metal/Metal.h>
#include <stdatomic.h>

// Reports a key. kind: 0 key down, 1 key up, 2 a modifier changed, 3 the window lost the keyboard, 4 a key pressed and
// released at once. Returns what the Mac has to do itself: 0 nothing, 1 hide the app, 2 minimize the window.
typedef int (*so_key_cb)(uint32_t window, int kind, uint16_t keycode);
// Reports the pointer. kind 0: its position x, y in guest pixels and the buttons held. kind 1: a scroll by x, y in
// guest pixels. kind 2: a pinch, where x is the phase (0 begin, 1 update, 2 end, 3 cancel) and y the scale since its
// start, times 1000.
typedef void (*so_pointer_cb)(uint32_t window, int kind, int32_t x, int32_t y, uint32_t buttons);
// Reports the new size of the guest's picture, in pixels, after the user resized the window.
typedef void (*so_resize_cb)(uint32_t window, uint32_t width, uint32_t height);
// Reports that the user switched to another keyboard layout.
typedef void (*so_keymap_cb)(void);

// The GPU, and the one queue that all drawing goes through.
static id<MTLDevice> gDevice;
static id<MTLCommandQueue> gQueue;
// The display memory of each Space, by display slot.
static NSMutableDictionary<NSNumber *, id<MTLBuffer>> *gMemories;
// The callbacks given to so_wh_init.
static so_key_cb gKeys;
static so_pointer_cb gPointer;
static so_resize_cb gResize;
static so_keymap_cb gKeymap;
// One guest window: the Mac's frame around the guest's picture. It is its own delegate, so its callbacks end when the
// window does.
@interface SOWindow : NSWindow <NSWindowDelegate>
// The window's number.
@property uint32_t guestWindow;
// The guest's picture.
@property (strong) SOGuestView *view;
// The tag: the Space's name, and its symbol. Kept so that a new name, colour or symbol reaches windows that are open.
@property (strong) NSTextField *label;
@property (strong) NSImageView *mark;
// The title the guest gave the window, without the Space's name.
@property (strong) NSString *guestTitle;
// The row of small buttons right of the tag. See SOChip.
@property (strong) NSStackView *chips;
// The dashed border of a Space that forgets its files when it closes; nil for any other Space.
@property (strong) CAShapeLayer *dash;
- (void)drawChips;
- (void)frameIn:(NSColor *)color forgets:(BOOL)forgets;
@end
// The open windows, by number. Main thread only.
static NSMutableDictionary<NSNumber *, SOWindow *> *gWindows;
// The display slots of the Spaces that are paused behind a lock. A window that opens meanwhile stays hidden too.
static NSMutableSet<NSNumber *> *gHidden;
// The guest window that has the keyboard; -1 when none of ours has it, or the app is not active. Written on the main
// thread, and read from any thread to decide whether a new window may take the keyboard.
static _Atomic int64_t gKeyWindow = -1;
// Returns the guest window that has the keyboard, or -1. Any thread.
int64_t so_wh_key_window(void) { return atomic_load(&gKeyWindow); }
// Called when the user closes a guest window, and not when the program closes it.
static void (*gClosed)(uint32_t window);
void so_wh_on_closed(void (*closed)(uint32_t)) { gClosed = closed; }
// Set only in a window process, which tells SealedOff through it when one of its windows takes or loses the keyboard.
// SealedOff passes such reports to so_wh_key_moved, like those of the windows it draws itself.
static void (*gKeyMoved)(uint32_t window, int has);
void so_wh_on_key_moved(void (*moved)(uint32_t, int)) { gKeyMoved = moved; }
// Set only in SealedOff: tells a Space which of its windows has the keyboard.
static void (*gHasKeyboard)(uint32_t window);
void so_wh_on_has_keyboard(void (*has)(uint32_t)) { gHasKeyboard = has; }
// Records that a window took the keyboard (has is 1) or lost it. A loss counts only when that window still had it,
// because the next window may have reported first. Any thread.
void so_wh_key_moved(uint32_t window, int has) {
    int64_t mine = window;
    if (has) {
        atomic_store(&gKeyWindow, mine);
        if (gHasKeyboard) gHasKeyboard(window);
    }
    else atomic_compare_exchange_strong(&gKeyWindow, &mine, -1);
}

// A chip: a small button right of the tag, which says what the Space does now, such as playing sound. The Mac draws it,
// so a Space can neither fake it nor hide it.
@interface SOChip : NSButton
// The window the chip is on, and the name under which a press is reported.
@property uint32_t window_id;
@property NSString *key;
@end
@implementation SOChip
// The first click into an inactive window presses the chip.
- (BOOL)acceptsFirstMouse:(NSEvent *)e { return YES; }
@end
// The chips of each Space, by display slot. A window that opens later shows them too.
static NSMutableDictionary<NSNumber *, NSArray *> *gChips;
// Called when a chip is pressed, with its window and its key.
static void (*gChip)(uint32_t window, const char *key);
void so_wh_on_chip(void (*pressed)(uint32_t, const char *)) { gChip = pressed; }
static NSImage *so_symbol(NSString *name);
// The target of every chip: passes a press on to gChip.
@interface SOChipPress : NSObject
@end
@implementation SOChipPress
- (void)press:(SOChip *)b { if (gChip) gChip(b.window_id, b.key.UTF8String); }
@end
// Sets the chips of all windows of one Space. json is a list of objects with key, symbol, text and say (Chip in
// wire.rs). Any thread.
void so_wh_chips(uint32_t slot, const char *json) {
    NSData *d = [NSData dataWithBytes:json length:strlen(json)];
    dispatch_async(dispatch_get_main_queue(), ^{
        NSArray *a = [NSJSONSerialization JSONObjectWithData:d options:0 error:NULL];
        if (!gChips) gChips = [NSMutableDictionary dictionary];
        gChips[@(slot)] = [a isKindOfClass:NSArray.class] ? a : @[];
        for (SOWindow *w in gWindows.allValues)
            if (SO_SLOT(w.guestWindow) == slot) [w drawChips];
    });
}
#ifdef SO_SELF_TEST
// For self-tests: clicks the window's first chip.
void so_wh_simulate_chip(uint32_t window) {
    dispatch_async(dispatch_get_main_queue(), ^{ [(SOChip *)gWindows[@(window)].chips.arrangedSubviews.firstObject performClick:nil]; });
}
#endif

// Returns whether an appearance is a dark one.
static BOOL so_is_dark(NSAppearance *a) {
    return [[a bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]]
        isEqualToString:NSAppearanceNameDarkAqua];
}
// Makes one colour from the two shades of a Space's colour. The frame then follows the Mac's light and dark mode by
// itself.
static NSColor *so_space_color(const double light[3], const double dark[3]) {
    double l0 = light[0], l1 = light[1], l2 = light[2], d0 = dark[0], d1 = dark[1], d2 = dark[2];
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *a) {
        return so_is_dark(a) ? [NSColor colorWithSRGBRed:d0 green:d1 blue:d2 alpha:1]
                             : [NSColor colorWithSRGBRed:l0 green:l1 blue:l2 alpha:1];
    }];
}
// Returns the colour for text on a Space's colour: white on the light shade, almost black on the dark one.
static NSColor *so_on_space(void) {
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *a) {
        return so_is_dark(a) ? [NSColor colorWithSRGBRed:0x11 / 255.0 green:0x12 / 255.0 blue:0x14 / 255.0 alpha:1]
                             : NSColor.whiteColor;
    }];
}
// Returns an SF Symbol at the size of the tag, or nil when there is none of that name.
static NSImage *so_symbol(NSString *name) {
    NSImage *img = [NSImage imageWithSystemSymbolName:name accessibilityDescription:nil];
    return [img imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPointSize:12 weight:NSFontWeightSemibold]];
}
// Returns the title for the title bar: the Space's name first, which the Mac knows, then the title the guest gave.
static NSString *so_window_title(NSString *space, NSString *guest) {
    if (!guest.length) return space;
    NSString *both = [NSString stringWithFormat:@"%@ — %@", space, guest];
    // Text that runs right to left could swap the two on screen. Unicode's isolate marks keep each in its place.
    BOOL rtl = [both rangeOfString:@"[\u0590-\u08FF\uFB1D-\uFDFF\uFE70-\uFEFF]" options:NSRegularExpressionSearch].location != NSNotFound;
    return rtl ? [NSString stringWithFormat:@"\u2068%@\u2069 — \u2068%@\u2069", space, guest] : both;
}

@implementation SOGuestView
- (BOOL)acceptsFirstResponder { return YES; }
// The first click into an inactive window also reaches the app, so that going from one Space's window to another's
// costs no extra click.
- (BOOL)acceptsFirstMouse:(NSEvent *)e { return YES; }
// Reports a key to Rust, and does what the Mac has to do itself.
- (void)key:(int)kind code:(uint16_t)code {
    if (!gKeys) return;
    switch (gKeys(self.guestWindow, kind, code)) {
    case 1: [NSApp hide:nil]; break;
    case 2: [self.window miniaturize:nil]; break;
    }
}
// A key that an input method uses ends in typing.m, and so does a repeat that AppKit makes: the guest repeats a held
// key by itself.
- (void)keyDown:(NSEvent *)e { if (!so_ty_key_down(self, e)) [self key:0 code:e.keyCode]; }
- (void)keyUp:(NSEvent *)e { [self key:1 code:e.keyCode]; }
// Shift, Control, Option, Command and Caps Lock are reported only here.
- (void)flagsChanged:(NSEvent *)e { [self key:2 code:e.keyCode]; so_ty_modifier(self, e); }
// Sends keys pressed with Command to the guest and not to the Mac's menus. windowhost.rs turns Command into Ctrl.
- (BOOL)performKeyEquivalent:(NSEvent *)e {
    if (self.window.firstResponder != self || self.window != NSApp.keyWindow) return NO;
    // ⌥⌘. stops every Space. The app in the window does not get these keys.
    NSEventModifierFlags held = e.modifierFlags & (NSEventModifierFlagCommand | NSEventModifierFlagOption | NSEventModifierFlagControl | NSEventModifierFlagShift);
    if (e.type == NSEventTypeKeyDown && held == (NSEventModifierFlagCommand | NSEventModifierFlagOption)
        && (e.keyCode == 47 || [e.charactersIgnoringModifiers isEqualToString:@"."])) {
        if (gChip && !e.isARepeat) gChip(self.guestWindow, "stop-everything");
        return YES;
    }
    if (e.type != NSEventTypeKeyDown || so_ty_shortcut(self, e)) return YES;
    [self keyDown:e];
    return YES;
}
// Kind 3 makes the guest release every key that is still held.
- (BOOL)resignFirstResponder { [self key:3 code:0]; return YES; }
// Reports the pointer's position and buttons. AppKit counts in points from the bottom left, the guest in pixels from
// the top left.
- (void)pointer:(NSEvent *)e {
    if (!gPointer) return;
    NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
    CGFloat s = self.window.backingScaleFactor ?: 2.0;
    int32_t x = (int32_t)MAX(0, p.x * s), y = (int32_t)MAX(0, (self.bounds.size.height - p.y) * s);
    gPointer(self.guestWindow, 0, x, y, self.buttons);
}
- (void)mouseMoved:(NSEvent *)e { [self pointer:e]; }
- (void)mouseDragged:(NSEvent *)e { [self pointer:e]; }
- (void)rightMouseDragged:(NSEvent *)e { [self pointer:e]; }
// A Control-click is a right-click, as everywhere on a Mac. A Command-click reaches the guest as a Ctrl-click.
- (void)mouseDown:(NSEvent *)e {
    so_ty_clicked(self);
    self.controlClick = (e.modifierFlags & NSEventModifierFlagControl) != 0;
    self.buttons |= self.controlClick ? 2 : 1;
    [self pointer:e];
}
- (void)mouseUp:(NSEvent *)e {
    self.buttons &= self.controlClick ? ~2u : ~1u;
    self.controlClick = NO;
    [self pointer:e];
}
- (void)rightMouseDown:(NSEvent *)e { so_ty_clicked(self); self.buttons |= 2; [self pointer:e]; }
- (void)rightMouseUp:(NSEvent *)e { self.buttons &= ~2u; [self pointer:e]; }
- (void)otherMouseDown:(NSEvent *)e { self.buttons |= 4; [self pointer:e]; }
- (void)otherMouseUp:(NSEvent *)e { self.buttons &= ~4u; [self pointer:e]; }
// Reports a pinch on the trackpad. AppKit gives the change since the last event, the guest wants the scale since the
// pinch began.
- (void)magnifyWithEvent:(NSEvent *)e {
    if (!gPointer) return;
    static double scale = 1.0;
    int phase;
    if (e.phase == NSEventPhaseBegan) { scale = 1.0; phase = 0; }
    else if (e.phase == NSEventPhaseEnded) phase = 2;
    else if (e.phase == NSEventPhaseCancelled) phase = 3;
    else phase = 1;
    scale = MIN(100.0, MAX(0.01, scale * (1.0 + e.magnification)));
    gPointer(self.guestWindow, 2, phase, (int32_t)(scale * 1000), 0);
}
// Reports a scroll, in guest pixels.
- (void)scrollWheel:(NSEvent *)e {
    if (!gPointer) return;
    CGFloat s = self.window.backingScaleFactor ?: 2.0;
    // AppKit's numbers follow the content. Wayland's have the opposite sign.
    gPointer(self.guestWindow, 1, (int32_t)(-e.scrollingDeltaX * s), (int32_t)(-e.scrollingDeltaY * s), 0);
}
@end

// Writes the id of the current keyboard layout (com.apple.keylayout.German) into out, ending in a NUL. Returns 1 when
// the keyboard is an ISO one, which has a key left of Z, else 0. Main thread.
int so_wh_keyboard(char *out, size_t len) {
    so_ty_layout_id(out, len);
    return KBGetLayoutType(LMGetKbdType()) == kKeyboardISO ? 1 : 0;
}

// Listens for the user switching to another keyboard layout.
@interface SOLayoutWatch : NSObject
@end
@implementation SOLayoutWatch
// Passes the change on, on the main thread.
- (void)changed:(NSNotification *)n { (void)n; dispatch_async(dispatch_get_main_queue(), ^{ gKeymap(); }); }
@end

// Starts the window host: keeps the callbacks, watches the keyboard layout and connects to Metal. Main thread, once.
void so_wh_init(so_key_cb keys, so_pointer_cb pointer, so_resize_cb resize, so_keymap_cb keymap) {
    gPointer = pointer;
    gResize = resize;
    gKeymap = keymap;
    // A layout chosen in the menu bar has to reach every Space's window. "Deliver immediately" is needed because
    // SealedOff is in the background while the user types in an app's window process, and AppKit holds such
    // notifications back from a background app.
    static SOLayoutWatch *watch;
    watch = [SOLayoutWatch new];
    [NSDistributedNotificationCenter.defaultCenter addObserver:watch selector:@selector(changed:)
        name:(__bridge NSString *)kTISNotifySelectedKeyboardInputSourceChanged object:nil
        suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];
    [NSApplication sharedApplication];
    // SealedOff itself belongs in the Dock. A window process enters the Dock only once it has a window (windowapp.m).
    if (!gKeyMoved) [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    gDevice = MTLCreateSystemDefaultDevice();
    gQueue = [gDevice newCommandQueue];
    gMemories = [NSMutableDictionary dictionary];
    gKeys = keys;
    gWindows = [NSMutableDictionary dictionary];
    gHidden = [NSMutableSet set];
}

// Brings a window to the front and gives it the keyboard. Any thread.
void so_wh_focus(uint32_t window) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        if (!w || [gHidden containsObject:@(SO_SLOT(window))]) return;
        if (w.miniaturized) [w deminiaturize:nil];
        [w makeKeyAndOrderFront:nil];
        // A window process waits until SealedOff tells it to come forward. If it asked before the app in front has
        // yielded, macOS would refuse, and could refuse the next request too.
        if (!gKeyMoved) [NSApp activate];
    });
}

// Forgets a Space's display memory, so that the caller can unmap it.
//
// It runs on the main thread, after the window closes that were queued before it. Then it waits until the GPU has
// finished every frame that read the memory: all drawing uses one queue, so a buffer added now completes after the
// earlier ones. The caller must hold nothing that the main thread waits for.
void so_wh_remove_memory(uint32_t slot) {
    void (^rm)(void) = ^{
        [gMemories removeObjectForKey:@(slot)];
        [gHidden removeObject:@(slot)];
        id<MTLCommandBuffer> drain = [gQueue commandBuffer];
        [drain commit];
        [drain waitUntilCompleted];
    };
    if (NSThread.isMainThread) rm();
    else dispatch_sync(dispatch_get_main_queue(), rm);
}

// Returns 1 on the main thread, else 0.
int so_wh_is_main_thread(void) { return NSThread.isMainThread ? 1 : 0; }

// Adds the display memory of the Space at a slot. memory starts at a page, is length bytes long, and stays mapped until
// so_wh_remove_memory returned. Waits for the main thread, so the caller must hold nothing that it waits for.
void so_wh_add_memory(uint32_t slot, void *memory, uint64_t length) {
    void (^add)(void) = ^{
        gMemories[@(slot)] = [gDevice newBufferWithBytesNoCopy:memory length:length options:MTLResourceStorageModeShared deallocator:nil];
    };
    if (NSThread.isMainThread) add();
    else dispatch_sync(dispatch_get_main_queue(), add);
}

// Runs AppKit's event loop. Main thread; returns only when the app stops.
void so_wh_run(void) { [NSApp run]; }

// Calls f on the main thread, later. Any thread.
void so_wh_on_main(void (*f)(void)) { dispatch_async(dispatch_get_main_queue(), ^{ f(); }); }

// Returns the view of an open window, or nil. Main thread.
SOGuestView *so_wh_view(uint32_t window) { return gWindows[@(window)].view; }

// Returns the main screen's pixels per point, at least 1. Main thread.
uint32_t so_wh_scale(void) {
    [NSApplication sharedApplication];
    CGFloat s = NSScreen.mainScreen.backingScaleFactor;
    return s >= 1.0 ? (uint32_t)s : 1;
}

// The frame's measures in points: the width of its border, the height of the tag, where the Space's name begins, and
// how much room the name has at the least. The guest chooses the size of its picture. Around a very small one the frame
// stays large enough to say which Space it belongs to.
static const CGFloat kBorder = 4, kTag = 24, kNameAt = 30, kNameLeast = 110;
// Each new window opens a step down and to the right of the last one, and after this many steps the row starts again.
// The Mac counts the windows. The guest chooses its windows' numbers, so those must not decide a place.
static const uint32_t kSteps = 12;

#ifdef SO_SELF_TEST
// For self-tests: how many SOWindow objects exist.
static _Atomic int gAlive;
// For self-tests: returns how many windows are in memory, closed ones too.
int so_wh_alive(void) { return gAlive; }
#endif

@implementation SOWindow
#ifdef SO_SELF_TEST
- (void)dealloc { gAlive--; }
#endif
// Makes the window, with room for a picture of width x height pixels, a border and the tag. It is not shown yet.
- (instancetype)initFor:(uint32_t)window width:(uint32_t)width height:(uint32_t)height {
    // Counts every window this process has made, for its place on the screen.
    static uint32_t opened;
    CGFloat scale = NSScreen.mainScreen.backingScaleFactor ?: 2.0;
    CGFloat at = 80 + 30 * ((opened++ + 3 * SO_SLOT(window)) % kSteps);
    NSRect content = NSMakeRect(at, at, width / scale + 2 * kBorder, height / scale + 2 * kBorder + kTag);
    self = [super initWithContentRect:content
                            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                      NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable
                              backing:NSBackingStoreBuffered
                                defer:NO];
#ifdef SO_SELF_TEST
    gAlive++;
#endif
    self.guestWindow = window;
    self.releasedWhenClosed = NO;
    self.restorable = NO; // macOS keeps no record of a Space's windows or their titles on disk
    self.acceptsMouseMovedEvents = YES;
    return self;
}

// Adds the tag, with the Space's symbol and name, and an empty row for the chips (AP-2).
- (void)addTag:(NSString *)space symbol:(NSString *)symbol {
    NSSize content = self.contentView.bounds.size;
    // The symbol. Like all of the tag it keeps its distance from the top edge as the window grows.
    self.mark = [NSImageView imageViewWithImage:so_symbol(symbol)];
    self.mark.contentTintColor = so_on_space();
    self.mark.frame = NSMakeRect(kBorder + 4, content.height - kTag + 3, 18, 18);
    self.mark.autoresizingMask = NSViewMinYMargin; // stays at the top as the window grows
    [self.contentView addSubview:self.mark];
    // The name. It takes the width that is left, and is cut at its end when it is too long.
    self.label = [NSTextField labelWithString:space];
    self.label.font = [NSFont boldSystemFontOfSize:13];
    self.label.textColor = so_on_space();
    self.label.lineBreakMode = NSLineBreakByTruncatingTail;
    self.label.alignment = NSTextAlignmentLeft; // beside its symbol in every language: the frame is not mirrored
    self.label.allowsExpansionToolTips = YES;
    self.label.frame = NSMakeRect(kNameAt, content.height - kTag + 3, MAX(20, content.width - kNameAt - 8), 18);
    self.label.autoresizingMask = NSViewMinYMargin | NSViewWidthSizable;
    [self.contentView addSubview:self.label];
    // The chips, at the right edge. drawChips fills the row.
    self.chips = [NSStackView new];
    self.chips.spacing = 0;
    self.chips.userInterfaceLayoutDirection = NSUserInterfaceLayoutDirectionLeftToRight;
    self.chips.autoresizingMask = NSViewMinYMargin | NSViewMinXMargin;
    [self.contentView addSubview:self.chips];
}

// Adds the view with the guest's picture, inside the border and below the tag.
- (void)addPicture:(uint32_t)width height:(uint32_t)height {
    CGFloat scale = NSScreen.mainScreen.backingScaleFactor ?: 2.0;
    SOGuestView *v = [[SOGuestView alloc] initWithFrame:NSMakeRect(kBorder, kBorder, width / scale, height / scale)];
    v.guestWindow = self.guestWindow;
    v.wantsLayer = YES;
    v.metal = [CAMetalLayer layer];
    v.metal.device = gDevice;
    v.metal.pixelFormat = MTLPixelFormatBGRA8Unorm;
    v.metal.framebufferOnly = NO;
    v.metal.contentsScale = scale;
    v.metal.drawableSize = CGSizeMake(width, height);
    v.metal.displaySyncEnabled = NO; // 42 ms from key to screen with it, about 5 ms without
    v.metal.maximumDrawableCount = 2;
    v.metal.opaque = YES;
    // A picture smaller than its view is drawn unscaled from the top left. That happens while the app catches up with a
    // new size, and when the guest asks for less than the frame allows.
    v.metal.contentsGravity = kCAGravityTopLeft;
    v.metal.backgroundColor = CGColorGetConstantColor(kCGColorBlack);
    v.layer = v.metal;
    v.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [self.contentView addSubview:v];
    self.view = v;
}

// Builds the row of chips anew from gChips, and gives the Space's name the room that is left.
- (void)drawChips {
    static SOChipPress *press;
    if (!press) press = [SOChipPress new];
    // Remove the old chips.
    NSStackView *row = self.chips;
    for (NSView *v in row.arrangedSubviews.copy) { [row removeArrangedSubview:v]; [v removeFromSuperview]; }
    CGFloat w = 0;
    // Make a button for each chip: a symbol, and text beside it where the chip has some.
    for (NSDictionary *c in gChips[@(SO_SLOT(self.guestWindow))]) {
        SOChip *b = [SOChip buttonWithImage:so_symbol(c[@"symbol"]) ?: [NSImage new] target:press action:@selector(press:)];
        b.window_id = self.guestWindow;
        b.key = c[@"key"];
        b.bordered = NO;
        b.refusesFirstResponder = YES; // the keyboard stays with the app in the window
        b.contentTintColor = self.label.textColor;
        b.accessibilityLabel = b.toolTip = c[@"say"];
        CGFloat wide = 26;
        if ([c[@"text"] length]) {
            b.attributedTitle = [[NSAttributedString alloc] initWithString:c[@"text"] attributes:@{
                NSFontAttributeName : [NSFont systemFontOfSize:11 weight:NSFontWeightSemibold], NSForegroundColorAttributeName : self.label.textColor ?: NSColor.labelColor }];
            b.imagePosition = NSImageLeading;
            wide = ceil(b.fittingSize.width) + 8;
        }
        [b.widthAnchor constraintEqualToConstant:wide].active = YES;
        w += wide;
        [b.heightAnchor constraintEqualToConstant:22].active = YES;
        [row addArrangedSubview:b];
    }
    // Widen the window if need be, then place the row at the right and end the name before it.
    [self atLeast:NSMakeSize(kNameAt + kNameLeast + 14 + w, kTag + 2 * kBorder)];
    NSRect all = self.contentView.bounds;
    row.frame = NSMakeRect(NSMaxX(all) - 6 - w, NSMaxY(all) - 25, w, 22);
    NSRect l = self.label.frame;
    l.size.width = NSMinX(row.frame) - 8 - l.origin.x;
    self.label.frame = l;
}

// Sets the smallest size of the window's content, and enlarges a window that is smaller now.
- (void)atLeast:(NSSize)least {
    self.contentMinSize = least;
    [self toContent:self.contentView.bounds.size];
}
// Resizes the window to a size the guest asked for, but not below contentMinSize. AppKit applies that limit only when
// the user drags.
- (void)toContent:(NSSize)want {
    NSSize least = self.contentMinSize;
    want = NSMakeSize(MAX(want.width, least.width), MAX(want.height, least.height));
    if (!NSEqualSizes(want, self.contentView.bounds.size)) [self setContentSize:want];
}

// Draws the frame in the Space's colour.
//
// A Space that forgets its files has a dashed frame (SP-11): the window keeps the Mac's own background, and the border
// and the tag's text take the Space's colour.
- (void)frameIn:(NSColor *)color forgets:(BOOL)forgets {
    self.contentView.wantsLayer = YES;
    self.backgroundColor = forgets ? NSColor.windowBackgroundColor : color;
    self.label.textColor = self.mark.contentTintColor = forgets ? color : so_on_space();
    if (!forgets) {
        [self.dash removeFromSuperlayer];
        self.dash = nil;
        return;
    }
    if (!self.dash) {
        self.dash = [CAShapeLayer layer];
        self.dash.fillColor = NULL;
        self.dash.lineWidth = 3;
        self.dash.lineDashPattern = @[ @9, @6 ];
        self.dash.autoresizingMask = kCALayerWidthSizable | kCALayerHeightSizable;
        [self.contentView.layer addSublayer:self.dash];
    }
    // A layer takes a fixed colour, so the shade for the window's present appearance is looked up.
    [self fitDash];
    __block CGColorRef cg = NULL;
    [self.effectiveAppearance performAsCurrentDrawingAppearance:^{ cg = CGColorRetain(color.CGColor); }];
    self.dash.strokeColor = cg;
    CGColorRelease(cg);
}
// Fits the dashed line to the window's present size, without the animation that would lag behind a resize.
- (void)fitDash {
    CGRect b = self.contentView.layer.bounds;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.dash.frame = b;
    CGPathRef path = CGPathCreateWithRect(CGRectInset(b, 1.5, 1.5), NULL);
    self.dash.path = path;
    CGPathRelease(path);
    [CATransaction commit];
}

// Shows the window. focus is as in so_wh_open.
- (void)comeUp:(int)focus {
    // Looked up here on the main thread, because the keyboard may have moved since Rust decided.
    int64_t key = atomic_load(&gKeyWindow);
    BOOL sameSpace = key >= 0 && SO_SLOT((uint32_t)key) == SO_SLOT(self.guestWindow);
    if (focus == 2 || (focus == 1 && sameSpace)) {
        [self makeKeyAndOrderFront:nil];
        if (focus == 2 && !gKeyMoved) [NSApp activate];
        return;
    }
    // The window may not take the keyboard: it opens behind the one the user types in, and the Dock icon bounces once.
    NSWindow *typing = NSApp.keyWindow;
    if (typing && NSApp.active) [self orderWindow:NSWindowBelow relativeTo:typing.windowNumber];
    else [self orderBack:nil];
    [NSApp requestUserAttention:NSInformationalRequest];
}

// The window lost the keyboard: what was being composed ends, and keys that are still held are released in the guest.
- (void)windowDidResignKey:(__unused NSNotification *)n {
    so_ty_left(self.guestWindow);
    [self.view key:3 code:0];
    so_wh_key_moved(self.guestWindow, 0);
    if (gKeyMoved) gKeyMoved(self.guestWindow, 0);
}
// The window took the keyboard.
- (void)windowDidBecomeKey:(__unused NSNotification *)n {
    so_wh_key_moved(self.guestWindow, 1);
    if (gKeyMoved) gKeyMoved(self.guestWindow, 1);
}
// Reports the new size to the guest. Its app answers with a frame of that size, or of the nearest size it allows.
- (void)windowDidResize:(__unused NSNotification *)n {
    if (self.dash) [self fitDash];
    CGFloat s = self.backingScaleFactor ?: 2.0;
    NSSize v = self.view.bounds.size;
    if (gResize) gResize(self.guestWindow, (uint32_t)(v.width * s), (uint32_t)(v.height * s));
}
// Reports that the user closed the window. When the program closes one, so_wh_close has removed it from gWindows
// before, and nothing is reported.
- (void)windowWillClose:(__unused NSNotification *)n {
    SOWindow *me = self;
    if (gWindows[@(me.guestWindow)] != me) return;
    [gWindows removeObjectForKey:@(me.guestWindow)];
    if (gClosed) gClosed(me.guestWindow);
}
@end

// Opens a guest window of width x height pixels. Any thread.
//
// light and dark are the two shades of the Space's colour (sRGB, 0 to 1), symbol is the name of an SF Symbol, and
// forgets asks for the dashed frame.
//
// focus says whether the window may take the keyboard, since a Space never takes it by itself:
// - 2: the user opened it. It takes the keyboard, and the app comes to the front.
// - 1: it takes the keyboard if a window of the same Space has it now.
// - 0: it opens behind the window the user types in, and the Dock icon bounces once.
void so_wh_open(uint32_t window, uint32_t width, uint32_t height, const double *light, const double *dark,
                const char *symbol, const char *space, const char *title, int forgets, int focus) {
    NSString *spaceName = [NSString stringWithUTF8String:space];
    NSString *guestTitle = [NSString stringWithUTF8String:title];
    NSString *symbolName = [NSString stringWithUTF8String:symbol];
    NSColor *spaceColor = so_space_color(light, dark);
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = [[SOWindow alloc] initFor:window width:width height:height];
        w.guestTitle = guestTitle;
        w.title = so_window_title(spaceName, guestTitle);
        [w addTag:spaceName symbol:symbolName];
        [w addPicture:width height:height];
        w.delegate = w;
        gWindows[@(window)] = w;
        [w frameIn:spaceColor forgets:forgets != 0];
        [w drawChips];
        [w makeFirstResponder:w.view];
        if (![gHidden containsObject:@(SO_SLOT(window))]) [w comeUp:focus];
    });
}

// Gives every open window of one Space its new name, colour and symbol. Any thread.
void so_wh_restyle(uint32_t slot, const double *light, const double *dark, const char *symbol, const char *space,
                   int forgets) {
    NSString *spaceName = [NSString stringWithUTF8String:space];
    NSString *symbolName = [NSString stringWithUTF8String:symbol];
    NSColor *spaceColor = so_space_color(light, dark);
    dispatch_async(dispatch_get_main_queue(), ^{
        for (SOWindow *w in gWindows.allValues) {
            if (SO_SLOT(w.guestWindow) != slot) continue;
            w.title = so_window_title(spaceName, w.guestTitle);
            w.label.stringValue = spaceName;
            w.mark.image = so_symbol(symbolName);
            [w frameIn:spaceColor forgets:forgets != 0];
            [w drawChips];
            [w.contentView setNeedsDisplay:YES];
        }
    });
}

// Draws a frame into a window: width x height pixels, which start at offset in the display memory, stride bytes to a
// row. Any thread.
void so_wh_present(uint32_t window, uint64_t offset, uint32_t width, uint32_t height, uint32_t stride) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOGuestView *v = so_wh_view(window);
        if (!v) return;
        // The Space may be closing. That is checked before an encoder exists, because Metal ends the app when an
        // encoder is released without endEncoding.
        id<MTLBuffer> memory = gMemories[@(SO_SLOT(window))];
        if (!memory) return;
        // window-core has checked the frame against the display memory. It is checked again because a window process
        // gets these numbers over a socket, and the GPU reads wherever it is told to.
        uint64_t bytes = (uint64_t)stride * height;
        if (offset > memory.length || bytes > memory.length - offset || (uint64_t)width * 4 > stride) return;
        // Copy the frame to the layer's next picture, and show that.
        id<CAMetalDrawable> drawable = [v.metal nextDrawable];
        if (!drawable) return;
        id<MTLTexture> to = drawable.texture;
        id<MTLCommandBuffer> cb = [gQueue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
        if (!blit) return;
        [blit copyFromBuffer:memory sourceOffset:offset sourceBytesPerRow:stride sourceBytesPerImage:bytes
                  sourceSize:MTLSizeMake(MIN(width, to.width), MIN(height, to.height), 1) toTexture:to destinationSlice:0 destinationLevel:0
           destinationOrigin:MTLOriginMake(0, 0, 0)];
        [blit endEncoding];
        [cb presentDrawable:drawable];
        [cb commit];
    });
}

// Takes over a new size of the guest's picture: from now on frames are width x height pixels. Any thread.
void so_wh_resize(uint32_t window, uint32_t width, uint32_t height) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        w.view.metal.drawableSize = CGSizeMake(width, height);
        // The window follows the app, which may have refused or rounded a size. While the user drags, the user's size
        // counts.
        if (!w || w.inLiveResize) return;
        CGFloat s = w.backingScaleFactor ?: 2.0;
        NSSize c = w.contentView.bounds.size, v = w.view.bounds.size;
        [w toContent:NSMakeSize(c.width + width / s - v.width, c.height + height / s - v.height)];
    });
}

#ifdef SO_SELF_TEST
// For self-tests: resizes the window as a drag by the user would, until the picture has width x height pixels.
void so_wh_simulate_resize(uint32_t window, uint32_t width, uint32_t height) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        if (!w) return;
        CGFloat s = w.backingScaleFactor ?: 2.0;
        NSSize c = w.contentView.bounds.size, v = w.view.bounds.size;
        [w setContentSize:NSMakeSize(c.width + width / s - v.width, c.height + height / s - v.height)];
    });
}
// For self-tests: writes where the window is, how large its content is, how much room the Space's name has, and whether
// the window is shown. Returns 1 when the window exists, else 0.
int so_wh_measure(uint32_t window, double *x, double *width, double *height, double *name, int *shown) {
    __block int there = 0;
    void (^look)(void) = ^{
        SOWindow *w = gWindows[@(window)];
        if (!w) return;
        there = 1;
        *x = w.frame.origin.x;
        *width = w.contentView.bounds.size.width;
        *height = w.contentView.bounds.size.height;
        *name = w.label.frame.size.width;
        *shown = w.isVisible;
    };
    if (NSThread.isMainThread) look();
    else dispatch_sync(dispatch_get_main_queue(), look);
    return there;
}
#endif

// Closes a window. This is not reported as a close by the user. Any thread.
void so_wh_close(uint32_t window) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        // Removed first, which is how windowWillClose knows that the user did not close it.
        [gWindows removeObjectForKey:@(window)];
        [w close];
    });
}

#ifdef SO_SELF_TEST
// For self-tests: closes a window with its close button, as the user would.
void so_wh_simulate_close(uint32_t window) {
    dispatch_async(dispatch_get_main_queue(), ^{ [gWindows[@(window)] performClose:nil]; });
}
#endif

// Hides every window of a Space that is paused behind a lock, or shows them again. Windows that open meanwhile stay
// hidden too. Any thread.
void so_wh_set_hidden(uint32_t slot, int hidden) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (hidden) [gHidden addObject:@(slot)];
        else [gHidden removeObject:@(slot)];
        for (SOWindow *w in gWindows.allValues) {
            if (SO_SLOT(w.guestWindow) != slot) continue;
            if (hidden) [w orderOut:nil];
            else [w orderFront:nil];
        }
    });
}

// Quits the app, as Quit in its menu does. Any thread.
void so_wh_quit(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ [NSApp terminate:nil]; });
}

#ifdef SO_SELF_TEST
// For self-tests: sends a key press and its release to a window, as AppKit would for a real key.
void so_wh_simulate_key(uint32_t window, uint16_t keycode) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        if (!w) return;
        // Made from a keyboard event, because an input method ignores an NSEvent that was put together here.
        CGEventSourceRef from = CGEventSourceCreate(kCGEventSourceStateHIDSystemState);
        for (int i = 0; i < 2; i++) {
            CGEventRef e = CGEventCreateKeyboardEvent(from, keycode, i == 0);
            if (!e) continue;
            CGEventSetFlags(e, 0);
            [w sendEvent:[NSEvent eventWithCGEvent:e]];
            CFRelease(e);
        }
        if (from) CFRelease(from);
    });
}

// For self-tests: clicks at the guest pixel (x, y) with the left or the right button.
void so_wh_simulate_click(uint32_t window, int32_t x, int32_t y, int right) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        SOGuestView *v = w.view;
        if (!v) return;
        CGFloat s = w.backingScaleFactor ?: 2.0;
        NSPoint inView = NSMakePoint(x / s, v.bounds.size.height - y / s);
        NSPoint inWindow = [v convertPoint:inView toView:nil];
        NSEventType types[2] = { right ? NSEventTypeRightMouseDown : NSEventTypeLeftMouseDown,
                                 right ? NSEventTypeRightMouseUp : NSEventTypeLeftMouseUp };
        for (int i = 0; i < 2; i++) {
            NSEvent *e = [NSEvent mouseEventWithType:types[i] location:inWindow modifierFlags:0 timestamp:0
                                        windowNumber:w.windowNumber context:nil eventNumber:0 clickCount:1 pressure:1];
            [w sendEvent:e];
        }
    });
}

// For self-tests: presses Shift, Command and a key, then releases Command and Shift.
//
// As with a real keyboard, there is no key-up for the key itself. The event always carries the letter S; the view uses
// only the key code.
void so_wh_simulate_shift_shortcut(uint32_t window, uint16_t keycode) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        if (!w) return;
        [w makeKeyAndOrderFront:nil];
        [w makeFirstResponder:w.view];
        NSEvent *(^flags)(NSEventModifierFlags, uint16_t) = ^(NSEventModifierFlags f, uint16_t code) {
            return [NSEvent keyEventWithType:NSEventTypeFlagsChanged location:NSZeroPoint modifierFlags:f timestamp:0
                                windowNumber:w.windowNumber context:nil characters:@"" charactersIgnoringModifiers:@""
                                   isARepeat:NO keyCode:code];
        };
        NSEventModifierFlags both = NSEventModifierFlagShift | NSEventModifierFlagCommand;
        [w sendEvent:flags(NSEventModifierFlagShift, kVK_Shift)];
        [w sendEvent:flags(both, kVK_Command)];
        [w sendEvent:[NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint modifierFlags:both
                                     timestamp:0 windowNumber:w.windowNumber context:nil characters:@"S"
                   charactersIgnoringModifiers:@"s" isARepeat:NO keyCode:keycode]];
        [w sendEvent:flags(NSEventModifierFlagShift, kVK_Command)];
        [w sendEvent:flags(0, kVK_Shift)];
    });
}

// For self-tests: presses Command and a key, then releases Command. As with a real keyboard, there is no key-up for the
// key itself.
void so_wh_simulate_shortcut(uint32_t window, uint16_t keycode) {
    dispatch_async(dispatch_get_main_queue(), ^{
        SOWindow *w = gWindows[@(window)];
        if (!w) return;
        // The events go to this window directly. NSApp would give them to whichever window has the keyboard at that
        // moment, which in the app can still be its main screen.
        [w makeKeyAndOrderFront:nil];
        [w makeFirstResponder:w.view];
        NSEvent *(^flags)(NSEventModifierFlags) = ^(NSEventModifierFlags f) {
            return [NSEvent keyEventWithType:NSEventTypeFlagsChanged location:NSZeroPoint modifierFlags:f timestamp:0
                                windowNumber:w.windowNumber context:nil characters:@"" charactersIgnoringModifiers:@""
                                   isARepeat:NO keyCode:kVK_Command];
        };
        [w sendEvent:flags(NSEventModifierFlagCommand)];
        [w sendEvent:[NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint modifierFlags:NSEventModifierFlagCommand
                                     timestamp:0 windowNumber:w.windowNumber context:nil characters:@"c"
                   charactersIgnoringModifiers:@"c" isARepeat:NO keyCode:keycode]];
        [w sendEvent:flags(0)];
    });
}
#endif

// Minimizes a window into the Dock. Any thread.
void so_wh_minimize(uint32_t window) {
    dispatch_async(dispatch_get_main_queue(), ^{ [gWindows[@(window)] miniaturize:nil]; });
}
