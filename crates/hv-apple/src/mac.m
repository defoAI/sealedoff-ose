// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// What only a macOS guest needs: its identity, its install and its window.
//
// Apple's framework calls for macOS guests work with completion handlers and progress objects, and the window is
// AppKit, so this part is Objective-C. The rest of a macOS guest, such as starting it and its disk, is in `apple.rs`,
// as for a Linux guest.
//
// The VM of a macOS guest runs on the main queue, because `VZVirtualMachineView` requires that. The main thread runs
// AppKit (`so_mac_app_run`). A function that touches the VM says which queue it must be called on, and the Rust side
// sends it there.
//
// How it works:
// 1. `so_mac_latest` finds the newest macOS in Apple's catalog, and `so_mac_identity` makes a new machine for it.
// 2. `so_mac_configure` turns a VM's configuration into that machine.
// 3. `so_mac_install` installs macOS from Apple's restore image.
// 4. `so_mac_show` shows the guest's screen in one window. This process draws a frame and a tag in the Space's colour
//    around it, where the guest can't reach (AP-2).
//
// Where it fits:
// - `apple.rs` calls every function here; `ffi.h` declares them.
// - The windows of a Linux Space are drawn by another process, in `crates/platform-macos/src/windowhost.m`.

#import <AppKit/AppKit.h>
#import <Virtualization/Virtualization.h>
#import <QuartzCore/QuartzCore.h>
#include <string.h>
#include "ffi.h"

// Copies the message `s` into the caller's buffer `err`, cut to its length.
static void so_err(char *err, size_t len, NSString *s) {
    if (err && len) strlcpy(err, (s ?: @"unknown error").UTF8String, len);
}

// Returns an error as one line: its description, its domain and code, and every error underneath it. Apple's own reason
// is often only in the last of them, while the first says no more than "Installation failed".
static NSString *so_describe(NSError *e) {
    if (!e) return @"unknown error";
    NSString *reason = e.localizedFailureReason;
    NSMutableString *s = [NSMutableString stringWithString:
        reason && ![reason isEqualToString:e.localizedDescription]
            ? [NSString stringWithFormat:@"%@ (%@)", e.localizedDescription, reason]
            : e.localizedDescription];
    // The codes and the underlying errors go in brackets after the description.
    [s appendFormat:@" [%@ %ld", e.domain, (long)e.code];
    for (NSError *u = e.userInfo[NSUnderlyingErrorKey]; u; u = u.userInfo[NSUnderlyingErrorKey]) {
        [s appendFormat:@"; %@ %ld: %@", u.domain, (long)u.code, u.localizedDescription];
    }
    [s appendString:@"]"];
    return s;
}

// Returns a copy of the bytes in `d`, made with `malloc`, and sets `len` to their number. Freed with `so_mac_free`.
static uint8_t *so_copy(NSData *d, size_t *len) {
    *len = d.length;
    uint8_t *out = malloc(d.length ?: 1);
    memcpy(out, d.bytes, d.length);
    return out;
}

// Frees bytes that `so_mac_identity` returned.
void so_mac_free(void *p) { free(p); }

// Finds the newest macOS this Mac can run in a VM, in Apple's catalog: its address, build number and version. Waits up
// to two minutes. Must not be called on the main thread. An answer that comes after the wait is over writes nothing to
// the caller's buffers.
int so_mac_latest(char *url, size_t url_len, char *build, size_t build_len, char *version,
                  size_t version_len, char *err, size_t err_len) {
    __block VZMacOSRestoreImage *image = nil;
    __block NSError *failed = nil;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [VZMacOSRestoreImage fetchLatestSupportedWithCompletionHandler:^(VZMacOSRestoreImage *img, NSError *e) {
        image = img;
        failed = e;
        dispatch_semaphore_signal(done);
    }];
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 120 * NSEC_PER_SEC)) != 0) {
        so_err(err, err_len, @"Apple's catalog did not answer in time");
        return -1;
    }
    if (!image) {
        so_err(err, err_len, so_describe(failed));
        return -1;
    }
    NSOperatingSystemVersion v = image.operatingSystemVersion;
    NSString *ver = v.patchVersion
        ? [NSString stringWithFormat:@"%ld.%ld.%ld", (long)v.majorVersion, (long)v.minorVersion, (long)v.patchVersion]
        : [NSString stringWithFormat:@"%ld.%ld", (long)v.majorVersion, (long)v.minorVersion];
    strlcpy(url, image.URL.absoluteString.UTF8String, url_len);
    strlcpy(build, image.buildVersion.UTF8String, build_len);
    strlcpy(version, ver.UTF8String, version_len);
    return 0;
}

// Makes a new Mac for an install: the hardware model that the restore image `ipsw` asks for, a new machine identifier,
// and an NVRAM file at `aux`. Also returns the least number of processors and the least memory that the image needs.
// Must not be called on the main thread.
int so_mac_identity(const char *ipsw, const char *aux, uint8_t **hw, size_t *hw_len, uint8_t **mid,
                    size_t *mid_len, uint32_t *min_cpus, uint64_t *min_memory, char *err, size_t err_len) {
    // Load the restore image, and wait for it up to five minutes.
    __block VZMacOSRestoreImage *image = nil;
    __block NSError *loadError = nil;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [VZMacOSRestoreImage loadFileURL:[NSURL fileURLWithPath:@(ipsw)]
                   completionHandler:^(VZMacOSRestoreImage *img, NSError *e) {
        image = img;
        loadError = e;
        dispatch_semaphore_signal(done);
    }];
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 300 * NSEC_PER_SEC)) != 0) {
        so_err(err, err_len, @"the restore image did not load in time");
        return -1;
    }
    if (!image) {
        so_err(err, err_len, [@"the restore image: " stringByAppendingString:so_describe(loadError)]);
        return -1;
    }
    // The best hardware model that both the image and this Mac support.
    VZMacOSConfigurationRequirements *req = image.mostFeaturefulSupportedConfiguration;
    if (!req || !req.hardwareModel.supported) {
        so_err(err, err_len, @"this Mac cannot run the macOS in this restore image");
        return -1;
    }
    // The NVRAM file. One that is left from an earlier try is overwritten.
    NSError *e = nil;
    VZMacAuxiliaryStorage *storage =
        [[VZMacAuxiliaryStorage alloc] initCreatingStorageAtURL:[NSURL fileURLWithPath:@(aux)]
                                                  hardwareModel:req.hardwareModel
                                                        options:VZMacAuxiliaryStorageInitializationOptionAllowOverwrite
                                                          error:&e];
    if (!storage) {
        so_err(err, err_len, [@"its NVRAM: " stringByAppendingString:so_describe(e)]);
        return -1;
    }
    VZMacMachineIdentifier *machine = [[VZMacMachineIdentifier alloc] init];
    *hw = so_copy(req.hardwareModel.dataRepresentation, hw_len);
    *mid = so_copy(machine.dataRepresentation, mid_len);
    *min_cpus = (uint32_t)req.minimumSupportedCPUCount;
    *min_memory = req.minimumSupportedMemorySize;
    return 0;
}

// Returns the size of the main screen's usable area, in points. Any thread: it asks on the main thread.
static NSSize so_screen_points(void) {
    __block NSSize size = NSMakeSize(1440, 900);
    void (^ask)(void) = ^{
        NSScreen *s = NSScreen.mainScreen;
        if (s) size = s.visibleFrame.size;
    };
    if (NSThread.isMainThread) ask(); else dispatch_sync(dispatch_get_main_queue(), ask);
    return size;
}

// The measures of the window's content, in points. The guest's screen lies inside a border. Above it is the tag, with
// the Space's symbol and name at its left end and a note at its right end.
static const CGFloat kBorder = 4, kTag = 24;
static const CGFloat kInset = 4;                  // between the border and what is in the tag
static const CGFloat kMark = 18, kMarkGap = 4;    // the symbol's side, and from it to the name
static const CGFloat kNoteGap = 8;                // from the name to the note
static const CGFloat kName = 18, kNote = 16;      // the height of the name and of the note
// The part of the Mac's screen that the guest's screen covers when the window is first opened.
static const CGFloat kOfTheScreen = 0.8;

// Makes `config` (a VZVirtualMachineConfiguration) a Mac: its platform, from the identity and the NVRAM file at `aux`,
// and Apple's boot loader. `display` and `input` add the Mac's screen, and its keyboard and trackpad. Any thread.
int so_mac_configure(void *config, const uint8_t *hw, size_t hw_len, const uint8_t *mid, size_t mid_len,
                     const char *aux, int display, int input, char *err, size_t err_len) {
    VZVirtualMachineConfiguration *c = (__bridge VZVirtualMachineConfiguration *)config;
    // The identity, which Apple's framework wrote as opaque bytes when the Mac was made.
    VZMacHardwareModel *model =
        [[VZMacHardwareModel alloc] initWithDataRepresentation:[NSData dataWithBytes:hw length:hw_len]];
    if (!model || !model.supported) {
        so_err(err, err_len, @"this Mac cannot run this Space's hardware model");
        return -1;
    }
    VZMacMachineIdentifier *machine =
        [[VZMacMachineIdentifier alloc] initWithDataRepresentation:[NSData dataWithBytes:mid length:mid_len]];
    if (!machine) {
        so_err(err, err_len, @"this Space's machine identifier is damaged");
        return -1;
    }
    // The platform and the boot loader.
    VZMacPlatformConfiguration *platform = [[VZMacPlatformConfiguration alloc] init];
    platform.hardwareModel = model;
    platform.machineIdentifier = machine;
    platform.auxiliaryStorage = [[VZMacAuxiliaryStorage alloc] initWithURL:[NSURL fileURLWithPath:@(aux)]];
    c.platform = platform;
    c.bootLoader = [[VZMacOSBootLoader alloc] init];
    if (display) {
        // The guest's first screen is as large as the window opens, at the density of the Mac's own screen. Afterwards
        // it follows the window's size (`automaticallyReconfiguresDisplay`).
        NSSize screen = so_screen_points();
        NSSize points = NSMakeSize(floor(screen.width * kOfTheScreen), floor((screen.height - kTag) * kOfTheScreen));
        __block VZMacGraphicsDisplayConfiguration *shown = nil;
        void (^make)(void) = ^{
            NSScreen *s = NSScreen.mainScreen;
            shown = s ? [[VZMacGraphicsDisplayConfiguration alloc] initForScreen:s sizeInPoints:points]
                      : [[VZMacGraphicsDisplayConfiguration alloc] initWithWidthInPixels:1920
                                                                          heightInPixels:1200
                                                                           pixelsPerInch:144];
        };
        if (NSThread.isMainThread) make(); else dispatch_sync(dispatch_get_main_queue(), make);
        VZMacGraphicsDeviceConfiguration *g = [[VZMacGraphicsDeviceConfiguration alloc] init];
        g.displays = @[ shown ];
        c.graphicsDevices = @[ g ];
    }
    if (input) {
        c.keyboards = @[ [[VZMacKeyboardConfiguration alloc] init] ];
        c.pointingDevices = @[ [[VZMacTrackpadConfiguration alloc] init], [[VZUSBScreenCoordinatePointingDeviceConfiguration alloc] init] ];
    }
    return 0;
}

// An install of macOS in progress. `error` is set before `done` if it failed.
@interface SOInstall : NSObject
@property(strong) VZMacOSInstaller *installer;
@property(atomic) BOOL done;
@property(atomic, copy) NSString *error;
@end
@implementation SOInstall
@end

// Starts to install macOS from `ipsw` onto the disk of `vm`, and returns a handle at once. The caller releases the
// handle with `so_mac_install_release`. Must be called on the VM's queue.
void *so_mac_install(void *vm, const char *ipsw) {
    SOInstall *h = [SOInstall new];
    h.installer = [[VZMacOSInstaller alloc] initWithVirtualMachine:(__bridge VZVirtualMachine *)vm
                                                   restoreImageURL:[NSURL fileURLWithPath:@(ipsw)]];
    __weak SOInstall *weak = h;
    [h.installer installWithCompletionHandler:^(NSError *e) {
        SOInstall *s = weak;
        if (!s) return;
        s.error = e ? so_describe(e) : nil;
        s.done = YES;
    }];
    return (__bridge_retained void *)h;
}

// Returns how far the install has got, from 0 to 1, and sets `done` once it has ended. Returns -1 with the reason in
// `err` if it failed. Any thread.
double so_mac_install_progress(void *handle, int *done, char *err, size_t err_len) {
    SOInstall *h = (__bridge SOInstall *)handle;
    *done = h.done;
    if (h.done && h.error) {
        so_err(err, err_len, h.error);
        return -1;
    }
    return h.done ? 1.0 : h.installer.progress.fractionCompleted;
}

// Releases an install's handle.
void so_mac_install_release(void *handle) { (void)(__bridge_transfer SOInstall *)handle; }

// Asks macOS to shut down by itself, as the power button does. Must be called on the VM's queue.
int so_mac_request_stop(void *vm, char *err, size_t err_len) {
    VZVirtualMachine *v = (__bridge VZVirtualMachine *)vm;
    if (!v.canRequestStop) {
        so_err(err, err_len, @"it cannot be asked to shut down now");
        return -1;
    }
    NSError *e = nil;
    if (![v requestStopWithError:&e]) {
        so_err(err, err_len, so_describe(e));
        return -1;
    }
    return 0;
}

// ---- The window ----

// Returns whether the appearance `a` is a dark one.
static BOOL so_dark(NSAppearance *a) {
    return [[a bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]]
        isEqualToString:NSAppearanceNameDarkAqua];
}

// The one window of a Mac Space, with the frame and the tag around the guest's screen. `label` shows the Space's name,
// `mark` its symbol, and `note` one line from the app. `dash` is the dashed frame of a Space that forgets, and nil for
// any other.
@interface SOMacWindow : NSObject <NSWindowDelegate>
@property(strong) NSWindow *window;
@property(strong) VZVirtualMachineView *view;
@property(strong) NSTextField *label;
@property(strong) NSImageView *mark;
@property(strong) NSTextField *note;
@property(strong) CAShapeLayer *dash;
@end

@implementation SOMacWindow
// Hides the window instead of closing it. The Mac keeps running until the Space is stopped or locked.
- (BOOL)windowShouldClose:(NSWindow *)sender {
    [sender orderOut:nil];
    return NO;
}
// Fits the dashed frame to the window's new size.
- (void)windowDidResize:(NSNotification *)n {
    if (self.dash) {
        self.dash.frame = self.window.contentView.layer.bounds;
        CGPathRef path = CGPathCreateWithRect(CGRectInset(self.dash.frame, 1.5, 1.5), NULL);
        self.dash.path = path;
        CGPathRelease(path);
    }
}
@end

// The window, once it has been shown for the first time. A process has one VM, so it has one window.
static SOMacWindow *gMac;

// Returns the Space's colour, with one shade for a light appearance (`l`) and one for a dark one (`d`).
static NSColor *so_color(double l0, double l1, double l2, double d0, double d1, double d2) {
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *a) {
        return so_dark(a) ? [NSColor colorWithSRGBRed:d0 green:d1 blue:d2 alpha:1]
                          : [NSColor colorWithSRGBRed:l0 green:l1 blue:l2 alpha:1];
    }];
}
// Returns the colour of text on the Space's colour: white, or nearly black in a dark appearance.
static NSColor *so_on_color(void) {
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *a) {
        return so_dark(a) ? [NSColor colorWithSRGBRed:0x11 / 255.0 green:0x12 / 255.0 blue:0x14 / 255.0 alpha:1]
                          : NSColor.whiteColor;
    }];
}

// Makes the window for the VM `v`, with an empty tag, and does not show it yet.
static SOMacWindow *so_make_window(VZVirtualMachine *v) {
    SOMacWindow *mac = [SOMacWindow new];
    // The window itself, in the middle of the screen. Closing it must not release it, since it is shown again.
    NSRect screen = NSScreen.mainScreen.visibleFrame;
    NSSize content = NSMakeSize(floor(screen.size.width * kOfTheScreen) + 2 * kBorder,
                                floor((screen.size.height - kTag) * kOfTheScreen) + 2 * kBorder + kTag);
    NSWindow *w = [[NSWindow alloc]
        initWithContentRect:NSMakeRect(NSMidX(screen) - content.width / 2, NSMidY(screen) - content.height / 2,
                                       content.width, content.height)
                  styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                            NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable
                    backing:NSBackingStoreBuffered
                      defer:NO];
    w.releasedWhenClosed = NO;
    w.delegate = mac;
    w.contentView.wantsLayer = YES;
    // The tag, which the Mac draws outside the guest's pixels (AP-2): the symbol, the name and the note.
    NSImageView *mark = [NSImageView new];
    mark.frame = NSMakeRect(kBorder + kInset, content.height - kTag + (kTag - kMark) / 2, kMark, kMark);
    mark.autoresizingMask = NSViewMinYMargin;
    [w.contentView addSubview:mark];
    NSTextField *label = [NSTextField labelWithString:@""];
    label.font = [NSFont boldSystemFontOfSize:13];
    // The tag looks the same in every language: the name is beside the symbol and the note at the other end, whichever
    // way their words run.
    label.alignment = NSTextAlignmentLeft;
    label.lineBreakMode = NSLineBreakByTruncatingTail;
    label.allowsExpansionToolTips = YES;
    label.autoresizingMask = NSViewMinYMargin | NSViewWidthSizable;
    [w.contentView addSubview:label];
    NSTextField *noteField = [NSTextField labelWithString:@""];
    noteField.font = [NSFont systemFontOfSize:12];
    noteField.alignment = NSTextAlignmentRight;
    noteField.lineBreakMode = NSLineBreakByTruncatingTail;
    noteField.allowsExpansionToolTips = YES;
    noteField.autoresizingMask = NSViewMinYMargin | NSViewMinXMargin;
    [w.contentView addSubview:noteField];
    // The guest's screen, in what is left of the window.
    VZVirtualMachineView *view = [[VZVirtualMachineView alloc]
        initWithFrame:NSMakeRect(kBorder, kBorder, content.width - 2 * kBorder, content.height - 2 * kBorder - kTag)];
    view.virtualMachine = v;
    view.capturesSystemKeys = YES;
    view.automaticallyReconfiguresDisplay = YES;
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [w.contentView addSubview:view];
    mac.window = w;
    mac.view = view;
    mac.label = label;
    mac.mark = mark;
    mac.note = noteField;
    return mac;
}

// Puts the name, the note and the symbol into the tag. The note is as wide as its words, up to two thirds of the room,
// and the name has the rest.
static void so_set_tag(SOMacWindow *mac, NSString *name, NSString *note, NSString *symbol) {
    mac.window.title = name;
    mac.label.stringValue = name;
    mac.note.stringValue = note;
    NSSize all = mac.window.contentView.bounds.size;
    CGFloat start = kBorder + kInset + kMark + kMarkGap;
    CGFloat room = all.width - start - kNoteGap - kInset - kBorder;
    CGFloat wide = MIN(ceil(mac.note.fittingSize.width) + 4, room * 2 / 3);
    CGFloat bottom = all.height - kTag;
    mac.note.frame = NSMakeRect(all.width - kBorder - kInset - wide, bottom + (kTag - kNote) / 2, wide, kNote);
    mac.label.frame = NSMakeRect(start, bottom + (kTag - kName) / 2, room - wide, kName);
    NSImage *img = [NSImage imageWithSystemSymbolName:symbol accessibilityDescription:nil];
    mac.mark.image = [img imageWithSymbolConfiguration:[NSImageSymbolConfiguration
                                                           configurationWithPointSize:12
                                                                               weight:NSFontWeightSemibold]];
}

// Draws the frame in the Space's colour: dashed for a Space that forgets (SP-11), filled for any other.
static void so_set_frame(SOMacWindow *mac, NSColor *color, BOOL forgets) {
    if (forgets) {
        mac.window.backgroundColor = NSColor.windowBackgroundColor;
        mac.label.textColor = color;
        mac.mark.contentTintColor = color;
        mac.note.textColor = color;
        if (!mac.dash) {
            mac.dash = [CAShapeLayer layer];
            mac.dash.fillColor = NULL;
            mac.dash.lineWidth = 3;
            mac.dash.lineDashPattern = @[ @9, @6 ];
            [mac.window.contentView.layer addSublayer:mac.dash];
        }
        // A layer takes a fixed colour, so the shade for the window's present appearance is looked up here.
        __block CGColorRef cg = NULL;
        [mac.window.effectiveAppearance performAsCurrentDrawingAppearance:^{ cg = CGColorRetain(color.CGColor); }];
        mac.dash.strokeColor = cg;
        CGColorRelease(cg);
        [mac windowDidResize:[NSNotification notificationWithName:NSWindowDidResizeNotification object:mac.window]];
    } else {
        [mac.dash removeFromSuperlayer];
        mac.dash = nil;
        mac.window.backgroundColor = color;
        mac.label.textColor = so_on_color();
        mac.mark.contentTintColor = so_on_color();
        mac.note.textColor = so_on_color();
    }
}

// Shows the Mac's window with the Space's name, symbol, colour and note, and makes it the first time. With `front` it
// also comes to the front; without, only its look changes. Any thread: the work is done later, on the main thread.
void so_mac_show(void *vm, const char *space, const char *symbol, const double light[3], const double dark[3],
                 int forgets, const char *note, int front) {
    VZVirtualMachine *v = (__bridge VZVirtualMachine *)vm;
    NSString *name = @(space), *sym = @(symbol), *line = @(note);
    double l0 = light[0], l1 = light[1], l2 = light[2], d0 = dark[0], d1 = dark[1], d2 = dark[2];
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gMac) gMac = so_make_window(v);
        so_set_tag(gMac, name, line, sym);
        so_set_frame(gMac, so_color(l0, l1, l2, d0, d1, d2), forgets);
        if (front) {
            NSWindow *w = gMac.window;
            // macOS may refuse to make a process without a Dock icon the active app. The window therefore opens on the
            // desktop the user is looking at, and in front of the others, in either case.
            w.collectionBehavior |= NSWindowCollectionBehaviorMoveToActiveSpace;
            [NSApp activateIgnoringOtherApps:YES];
            [w makeKeyAndOrderFront:nil];
            [w orderFrontRegardless];
            [w makeFirstResponder:gMac.view];
        }
    });
}

// Runs AppKit on the main thread until the process ends. The process has no Dock icon, because its window belongs to
// SealedOff and not to an app of its own.
void so_mac_app_run(void) {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    [NSApp finishLaunching];
    [NSApp run];
}

// Connects AppKit to the window server, before any window is made. The sandbox would refuse the connection later
// (VM-1). Must be called on the main thread.
void so_mac_app_init(void) {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
}
