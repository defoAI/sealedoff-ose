// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Draws the window in which the user types or reads a secret: a password, a recovery key, a VPN's login.
//
// What it shows is described by the engine, row by row, as JSON. What is typed goes back to the engine in this same
// program and nowhere else. The window is left out of pictures and recordings of the screen.
//
// How it works:
// 1. so_secret_show draws the rows. If they are the same rows as before, only their words change, so that a field keeps
//    the keyboard and what is half typed in it.
// 2. Each letter and each press is reported through the callback, with what is in all fields.
// 3. so_secret_close takes the window down and empties its fields.
//
// Where it fits:
// - secret.rs is the Rust half, and the only caller.

#import <AppKit/AppKit.h>
#include <string.h>
#import "quiet.h"

// Reports `what` was done, with the fields' texts as JSON, `len` bytes. The bytes are wiped after the call.
typedef void (*so_secret_cb)(const char *what, const char *fields, size_t len);

static const CGFloat kWide = 420;

@interface SOSecret : NSObject <NSWindowDelegate, NSTextFieldDelegate>
@property(strong) NSPanel *window;
@property(strong) NSStackView *stack;
@property(strong) NSArray<NSDictionary *> *rows;
// The views of the rows by id, the fields by id, and the ids of the fields whose text is visible.
@property(strong) NSMutableDictionary<NSString *, NSView *> *views;
@property(strong) NSMutableDictionary<NSString *, NSTextField *> *fields;
@property(strong) NSMutableSet<NSString *> *plain;
@property(strong) NSButton *ok, *cancel;
@property so_secret_cb told;
@end

static SOSecret *gSecret;

static NSString *so_str(id v) { return [v isKindOfClass:NSString.class] ? v : @""; }

@implementation SOSecret
- (void)tell:(NSString *)what {
    NSMutableDictionary *all = [NSMutableDictionary dictionary];
    [self.fields enumerateKeysAndObjectsUsingBlock:^(NSString *k, NSTextField *f, __unused BOOL *stop) { all[k] = f.stringValue; }];
    NSMutableData *json = [[NSJSONSerialization dataWithJSONObject:all options:0 error:nil] mutableCopy];
    self.told(what.UTF8String, json.bytes, json.length);
    memset_s(json.mutableBytes, json.length, 0, json.length);
}
- (void)controlTextDidChange:(__unused NSNotification *)n { [self tell:@"typed"]; }
- (void)okPressed:(__unused id)s { if (self.ok.enabled) [self tell:@"ok"]; }
- (void)cancelPressed:(__unused id)s { [self tell:@"cancel"]; }
- (void)linkPressed:(NSButton *)b { [self tell:[@"link:" stringByAppendingString:b.identifier]]; }
- (void)choicePressed:(NSSegmentedControl *)c {
    NSString *v = [c.cell respondsToSelector:@selector(tagForSegment:)] ? [c toolTipForSegment:c.selectedSegment] : @"";
    [self tell:[NSString stringWithFormat:@"choice:%@:%@", c.identifier, v]];
}
- (BOOL)windowShouldClose:(__unused NSWindow *)w { [self tell:@"cancel"]; return NO; }

- (NSTextField *)label:(NSString *)s size:(CGFloat)size weight:(NSFontWeight)w color:(NSColor *)c {
    NSTextField *l = [NSTextField wrappingLabelWithString:s];
    l.font = [NSFont systemFontOfSize:size weight:w];
    l.textColor = c;
    l.preferredMaxLayoutWidth = kWide;
    l.selectable = NO;
    return l;
}
// Makes the field of a row, hidden dots or plain text, with the text `was`.
- (NSTextField *)fieldOf:(NSDictionary *)r text:(NSString *)was {
    NSString *key = so_str(r[@"id"]);
    BOOL dots = [r[@"secret"] boolValue] && ![self.plain containsObject:key];
    NSTextField *f = dots ? [NSSecureTextField new] : [NSTextField new];
    f.stringValue = was;
    f.delegate = self;
    f.identifier = key;
    f.font = [r[@"mono"] boolValue] ? [NSFont monospacedSystemFontOfSize:13 weight:NSFontWeightRegular] : [NSFont systemFontOfSize:13];
    f.accessibilityLabel = so_str(r[@"label"]);
    f.automaticTextCompletionEnabled = NO;
    f.contentType = nil;
    [f.widthAnchor constraintEqualToConstant:kWide].active = YES;
    self.fields[key] = f;
    return f;
}
- (NSView *)viewOf:(NSDictionary *)r text:(NSString *)was {
    NSString *kind = so_str(r[@"kind"]), *key = so_str(r[@"id"]), *text = so_str(r[@"text"]);
    if ([kind isEqual:@"field"]) {
        NSTextField *l = [self label:so_str(r[@"label"]) size:12 weight:NSFontWeightMedium color:NSColor.labelColor];
        NSStackView *v = [NSStackView stackViewWithViews:@[ l, [self fieldOf:r text:was] ]];
        v.orientation = NSUserInterfaceLayoutOrientationVertical;
        v.alignment = NSLayoutAttributeLeading;
        v.spacing = 4;
        return v;
    }
    if ([kind isEqual:@"link"]) {
        NSButton *b = [NSButton buttonWithTitle:text target:self action:@selector(linkPressed:)];
        b.identifier = key;
        b.bezelStyle = NSBezelStyleAccessoryBarAction;
        return b;
    }
    if ([kind isEqual:@"choice"]) {
        NSArray *of = r[@"of"];
        NSSegmentedControl *c = [NSSegmentedControl new];
        c.segmentCount = (NSInteger)of.count;
        for (NSUInteger i = 0; i < of.count; i++) {
            [c setLabel:so_str(of[i][1]) forSegment:(NSInteger)i];
            [c setToolTip:so_str(of[i][0]) forSegment:(NSInteger)i];
            if ([of[i][0] isEqual:r[@"on"]]) c.selectedSegment = (NSInteger)i;
        }
        c.identifier = key;
        c.accessibilityLabel = so_str(r[@"label"]);
        c.target = self;
        c.action = @selector(choicePressed:);
        NSTextField *l = [self label:so_str(r[@"label"]) size:12 weight:NSFontWeightMedium color:NSColor.labelColor];
        NSStackView *v = [NSStackView stackViewWithViews:@[ l, c ]];
        v.orientation = NSUserInterfaceLayoutOrientationVertical;
        v.alignment = NSLayoutAttributeLeading;
        v.spacing = 4;
        return v;
    }
    if ([kind isEqual:@"key"]) {
        NSTextField *l = [self label:text size:16 weight:NSFontWeightMedium color:NSColor.labelColor];
        l.font = [NSFont monospacedSystemFontOfSize:16 weight:NSFontWeightMedium];
        return l;
    }
    if ([kind isEqual:@"title"]) return [self label:text size:17 weight:NSFontWeightSemibold color:NSColor.labelColor];
    if ([kind isEqual:@"error"]) return [self label:text size:12 weight:NSFontWeightMedium color:NSColor.systemRedColor];
    return [self label:text size:[kind isEqual:@"note"] ? 12 : 13 weight:NSFontWeightRegular
                 color:[kind isEqual:@"note"] ? NSColor.secondaryLabelColor : NSColor.labelColor];
}
// Whether `now` has the same rows as the window, so that only their words may differ.
- (BOOL)same:(NSArray<NSDictionary *> *)now {
    if (now.count != self.rows.count) return NO;
    for (NSUInteger i = 0; i < now.count; i++)
        for (NSString *k in @[ @"id", @"kind", @"on", @"shown" ])
            if (![(now[i][k] ?: @"") isEqual:(self.rows[i][k] ?: @"")]) return NO;
    return YES;
}
- (void)draw:(NSDictionary *)d {
    NSArray<NSDictionary *> *rows = d[@"rows"];
    if (![self same:rows]) {
        NSMutableDictionary *was = [NSMutableDictionary dictionary];
        [self.fields enumerateKeysAndObjectsUsingBlock:^(NSString *k, NSTextField *f, __unused BOOL *s) { was[k] = f.stringValue; }];
        NSResponder *first = self.window.firstResponder;
        NSString *at = [first isKindOfClass:NSTextView.class] ? ((NSView *)((NSTextView *)first).delegate).identifier : nil;
        for (NSView *v in self.stack.arrangedSubviews.copy) [v removeFromSuperview];
        [self.views removeAllObjects];
        [self.fields removeAllObjects];
        [self.plain removeAllObjects];
        for (NSDictionary *r in rows) {
            NSString *key = so_str(r[@"id"]);
            if ([r[@"shown"] boolValue]) [self.plain addObject:key];
            NSView *v = [self viewOf:r text:was[key] ?: @""];
            self.views[key] = v;
            [self.stack addArrangedSubview:v];
        }
        // An empty view takes the room on the left, so that the buttons stand on the right.
        NSView *room = [NSView new];
        [room setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
        NSStackView *foot = [NSStackView stackViewWithViews:@[ room, self.cancel, self.ok ]];
        foot.spacing = 10;
        [foot.widthAnchor constraintEqualToConstant:kWide].active = YES;
        [self.stack addArrangedSubview:foot];
        NSTextField *next = self.fields[at ?: @""];
        for (NSDictionary *r in rows) if (!next) next = self.fields[so_str(r[@"id"])];
        if (next) {
            self.window.initialFirstResponder = next;
            [self.window makeFirstResponder:next];
            next.currentEditor.selectedRange = NSMakeRange(next.stringValue.length, 0);
        }
    }
    self.rows = rows;
    for (NSDictionary *r in rows) {
        NSString *kind = so_str(r[@"kind"]), *key = so_str(r[@"id"]), *text = so_str(r[@"text"]);
        NSView *v = self.views[key];
        // A text the engine puts into a field, such as a suggested password.
        if ([kind isEqual:@"field"]) {
            if ([r[@"value"] isKindOfClass:NSString.class] && ![self.fields[key].stringValue isEqual:r[@"value"]]) self.fields[key].stringValue = r[@"value"];
            self.fields[key].enabled = ![d[@"busy"] boolValue];
        } else if ([kind isEqual:@"link"]) {
            ((NSButton *)v).title = text;
            v.hidden = !text.length;
        } else if (![kind isEqual:@"choice"]) {
            ((NSTextField *)v).stringValue = text;
            v.hidden = !text.length;
        }
    }
    self.ok.title = so_str(d[@"ok"]);
    self.ok.hidden = !self.ok.title.length;
    self.ok.enabled = [d[@"okOn"] boolValue] && ![d[@"busy"] boolValue];
    self.cancel.title = so_str(d[@"cancel"]);
    self.cancel.hidden = !self.cancel.title.length;
    self.window.title = @"SealedOff";
    [self.stack layoutSubtreeIfNeeded];
    NSRect f = [self.window frameRectForContentRect:(NSRect){ NSZeroPoint, self.stack.fittingSize }];
    f.origin = NSMakePoint(NSMinX(self.window.frame), NSMaxY(self.window.frame) - NSHeight(f));
    [self.window setFrame:f display:YES];
}
@end

static SOSecret *so_secret_new(so_secret_cb told) {
    SOSecret *s = [SOSecret new];
    s.told = told;
    s.views = [NSMutableDictionary dictionary];
    s.fields = [NSMutableDictionary dictionary];
    s.plain = [NSMutableSet set];
    s.window = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, kWide + 48, 200)
                                          styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable backing:NSBackingStoreBuffered defer:YES];
    s.window.releasedWhenClosed = NO;
    s.window.hidesOnDeactivate = NO;
    s.window.sharingType = NSWindowSharingNone;
    s.window.delegate = s;
    s.stack = [NSStackView new];
    s.stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    s.stack.alignment = NSLayoutAttributeLeading;
    s.stack.spacing = 12;
    s.stack.edgeInsets = NSEdgeInsetsMake(20, 24, 20, 24);
    [s.stack.widthAnchor constraintEqualToConstant:kWide + 48].active = YES;
    s.window.contentView = s.stack;
    s.ok = [NSButton buttonWithTitle:@"" target:s action:@selector(okPressed:)];
    s.ok.keyEquivalent = @"\r";
    s.cancel = [NSButton buttonWithTitle:@"" target:s action:@selector(cancelPressed:)];
    s.cancel.keyEquivalent = @"\033";
    return s;
}
static NSDictionary *so_read(const char *json) {
    return [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)] options:0 error:nil];
}

// Shows the window as `json` says, or changes the one that is up. Main thread only.
void so_secret_show(const char *json, so_secret_cb told) {
    BOOL new = !gSecret;
    if (new) gSecret = so_secret_new(told);
    [gSecret draw:so_read(json)];
    if (!new || gQuiet) return;
    [gSecret.window center];
    [NSApp activateIgnoringOtherApps:YES];
    [gSecret.window makeKeyAndOrderFront:nil];
}

// Takes the window down and empties its fields. Main thread only.
void so_secret_close(void) {
    for (NSTextField *f in gSecret.fields.allValues) f.stringValue = @"";
    [gSecret.window orderOut:nil];
    gSecret = nil;
}

// Returns the day of `at`, in seconds since 1970, in the language `tag`, with the parts named by `parts`. Free it.
char *so_date(double at, const char *tag, const char *parts) {
    NSDateFormatter *f = [NSDateFormatter new];
    f.locale = [NSLocale localeWithLocaleIdentifier:@(tag)];
    [f setLocalizedDateFormatFromTemplate:@(parts)];
    return strdup([f stringFromDate:[NSDate dateWithTimeIntervalSince1970:at]].UTF8String ?: "");
}

#ifdef SO_SELF_TEST
// Types `text` into the field `key`, as the user would. Returns 0 if there is no such field. Main thread only.
int so_secret_type(const char *key, const char *text) {
    NSTextField *f = gSecret.fields[@(key)];
    if (!f || !f.enabled) return 0;
    f.stringValue = @(text);
    [gSecret tell:@"typed"];
    return 1;
}
// Presses `what`: ok, cancel, link:<id> or choice:<id>:<value>. Returns 0 if it can't be pressed. Main thread only.
int so_secret_press(const char *what) {
    NSString *w = @(what);
    if (!gSecret) return 0;
    if ([w isEqual:@"ok"] && (gSecret.ok.hidden || !gSecret.ok.enabled)) return 0;
    if ([w hasPrefix:@"link:"]) {
        NSView *v = gSecret.views[[w substringFromIndex:5]];
        if (!v || v.hidden) return 0;
    }
    [gSecret tell:w];
    return 1;
}
// Draws the window `json` into a PNG at `path`, without showing it. Returns 1 if the file was written.
int so_secret_picture(const char *json, const char *path, so_secret_cb told) {
    SOSecret *s = so_secret_new(told);
    [s draw:so_read(json)];
    NSView *v = s.window.contentView;
    [v layoutSubtreeIfNeeded];
    NSBitmapImageRep *rep = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
    [v cacheDisplayInRect:v.bounds toBitmapImageRep:rep];
    return [[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:@(path) atomically:YES];
}
#endif
