// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Receives the files that the user sends with "Send to a Space…" in Finder's menu.
//
// The menu entry is a macOS Service, declared in the app's Info.plist under NSServices. macOS itself hands the chosen
// files to SealedOff. macOS does not say which program asked, so the files are only offered to the user and nothing is
// sent by this alone.
//
// Where it fits:
// - services.rs is the Rust half. It turns the bytes into paths and passes them to the app's engine/mod.rs.

#import "quiet.h"
#import <AppKit/AppKit.h>

// Receives the paths, each with a zero byte after it, `len` bytes in all.
typedef void (*so_files_cb)(const char *paths, size_t len);

// The callback given to so_services.
static so_files_cb gFiles;
// The most bytes of paths that are accepted, enough for thousands of files. A larger selection is refused as a whole,
// with the Mac's beep.
static const NSUInteger kMostPaths = 1 << 20;

// What macOS calls when the user picks the menu entry. The method's name is the one in Info.plist.
@interface SOServices : NSObject
@end

@implementation SOServices
- (void)sendToSpace:(NSPasteboard *)board userData:(__unused NSString *)data error:(__unused NSString **)error {
    NSArray *urls = [board readObjectsForClasses:@[ NSURL.class ]
                                         options:@{NSPasteboardURLReadingFileURLsOnlyKey : @YES}];
    NSMutableData *all = [NSMutableData data];
    for (NSURL *u in urls) {
        const char *p = u.fileURL ? u.path.fileSystemRepresentation : NULL;
        if (p) [all appendBytes:p length:strlen(p) + 1];
    }
    if (all.length >= kMostPaths) NSBeep();
    else if (all.length) gFiles(all.bytes, all.length);
}
@end

// Registers the Service's receiver. Call it once, on the main thread. A quiet test run registers nothing.
void so_services(so_files_cb cb) {
    static SOServices *ours;
    gFiles = cb;
    if (gQuiet) return;
    ours = [SOServices new];
    NSApp.servicesProvider = ours;
    NSUpdateDynamicServices();
}
