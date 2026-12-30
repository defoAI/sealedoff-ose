// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Lets the user type into a Space's window with the Mac's own input methods.
//
// These are Japanese, Pinyin and Korean, the emoji picker, dictation, and the accents of a letter that is held down.
// AppKit offers them to any view that implements NSTextInputClient, so the view of a guest window (SOGuestView) does.
// This file also reads the Mac's keyboard layouts.
//
// How it works:
// 1. so_ty_key_down asks Rust what to do with a key: give it to the input method, or to the guest.
// 2. The input method calls the view back, for example with insertText and setMarkedText. The view passes each call on
//    to Rust.
// 3. Rust decides what the guest gets, and calls the functions so_ty_discard, so_ty_show and so_ty_field_is here.
//
// Where it fits:
// - typing.rs is the Rust half, and makes every decision (with compose.rs in crates/window-core).
// - windowhost.m has the view and offers its keys, clicks and modifiers here first.
//
// Everything here runs on the main thread, except where a comment says otherwise. Text goes only to the window it was
// typed in, and nothing here may log it.

#import "guestview.h"
#import <Carbon/Carbon.h>

// The functions of typing.rs that this file calls. Each has its comment there; the order is that of Calls.
typedef struct {
    int (*press)(uint32_t window, uint16_t code, const char *chars, int flags);
    void (*end)(uint32_t window, int handled);
    void (*insert)(uint32_t window, const char *text, int64_t at, int64_t len);
    void (*mark)(uint32_t window, const char *text, int64_t at, int64_t len);
    void (*unmark)(uint32_t window);
    void (*command)(uint32_t window);
    void (*click)(uint32_t window);
    void (*leave)(uint32_t window);
    int (*open)(uint32_t window);
    void (*ranges)(uint32_t window, int64_t out[4]);
    int (*text)(uint32_t window, int64_t at, int64_t len, char *out, size_t cap, int64_t *from);
    int (*cursor)(uint32_t window, int32_t out[4]);
    void (*fields)(void);
} SOTyping;
// Those functions, once so_ty_init was called.
static SOTyping gTy;
// Takes over the functions of typing.rs.
void so_ty_init(const SOTyping *calls) { gTy = *calls; }

// Shows the text being composed for an app that cannot show it itself, at the bottom left of its window.
static NSTextField *gShown;

// The part of a guest window's view that macOS's input methods talk to.
@interface SOGuestView (Typing) <NSTextInputClient>
// Returns the view's input context, even when nothing may be composed now.
- (NSTextInputContext *)so_context;
@end

// Offers a key in a guest window to the input method. Returns whether the key is used up; if not, the guest gets it.
BOOL so_ty_key_down(SOGuestView *v, NSEvent *e) {
    // 英数 and かな on a Japanese keyboard switch the input method, and only the call below does that. It is not public and
    // is therefore looked up by name; without it the two keys do nothing.
    if (e.keyCode == kVK_JIS_Eisu || e.keyCode == kVK_JIS_Kana) {
        SEL sel = NSSelectorFromString(@"processInputKeyBindings:");
        if ([NSTextInputContext respondsToSelector:sel])
            ((void (*)(id, SEL, NSEvent *))[NSTextInputContext methodForSelector:sel])(NSTextInputContext.class, sel, e);
        return YES;
    }
    // Input methods work only in the window that has the keyboard. A self-test types into others too, and there a key
    // goes to the guest, except for repeats.
    if (!v.window.isKeyWindow) return e.isARepeat;
    NSEventModifierFlags f = e.modifierFlags;
    int flags = (e.isARepeat ? 1 : 0) | (f & NSEventModifierFlagCommand ? 2 : 0) |
                (f & NSEventModifierFlagControl ? 4 : 0) | (f & NSEventModifierFlagOption ? 8 : 0);
    // Rust says 0 for a key of the guest's, 1 for the input method, 2 for nobody.
    int way = gTy.press(v.guestWindow, e.keyCode, e.characters.UTF8String ?: "", flags);
    if (way == 1) gTy.end(v.guestWindow, [v.inputContext handleEvent:e]);
    return way != 0;
}

// Opens the Mac's emoji picker on Control-Command-Space, which no menu here offers. Returns whether that was the key.
// The globe key needs nothing: AppKit handles it.
BOOL so_ty_shortcut(SOGuestView *v, NSEvent *e) {
    NSEventModifierFlags both = NSEventModifierFlagCommand | NSEventModifierFlagControl;
    if (e.keyCode != kVK_Space || (e.modifierFlags & both) != both || !v.inputContext) return NO;
    if (!e.isARepeat) [NSApp orderFrontCharacterPalette:nil];
    return YES;
}

// Tells the input method about a modifier key, which some use to switch, such as Shift alone. The guest gets the key as
// well.
void so_ty_modifier(SOGuestView *v, NSEvent *e) { [v.inputContext handleEvent:e]; }

// Reports a click in a guest window: what is being composed ends at its place.
void so_ty_clicked(SOGuestView *v) { gTy.click(v.guestWindow); }
// Reports that a window lost the keyboard: what is being composed is dropped.
void so_ty_left(uint32_t window) { gTy.leave(window); }

// Makes the input method drop what is being composed. It uses so_context, because the view may already refuse its
// context when the text field is gone.
void so_ty_discard(uint32_t window) { [so_wh_view(window).so_context discardMarkedText]; }

// Shows the text being composed over the window, for an app that cannot show it itself. An empty text removes it.
void so_ty_show(uint32_t window, const char *text) {
    SOGuestView *v = so_wh_view(window);
    NSString *s = [NSString stringWithUTF8String:text];
    if (!v || !s.length) {
        gShown.stringValue = @"";
        [gShown removeFromSuperview];
        return;
    }
    if (!gShown) {
        gShown = [NSTextField labelWithString:@""];
        gShown.font = [NSFont systemFontOfSize:16];
        gShown.drawsBackground = YES;
        gShown.backgroundColor = NSColor.textBackgroundColor;
        gShown.textColor = NSColor.textColor;
        gShown.lineBreakMode = NSLineBreakByTruncatingHead;
    }
    gShown.stringValue = s;
    [gShown sizeToFit];
    NSRect f = gShown.frame;
    f.origin = NSMakePoint(8, 8);
    f.size.width = MIN(f.size.width, MAX(0, v.bounds.size.width - 16));
    gShown.frame = f;
    if (gShown.superview != v) [v addSubview:gShown];
}

// Has Rust look at the reported text fields on the main thread, later. Any thread.
void so_ty_fields_soon(void) {
    dispatch_async(dispatch_get_main_queue(), ^{ gTy.fields(); });
}

// Reports that the text field in a window changed. opened is 1 when input methods may work in the window now and could
// not before, or the reverse.
void so_ty_field_is(uint32_t window, int opened) {
    SOGuestView *v = so_wh_view(window);
    // Makes AppKit ask for the view's input context again.
    if (opened) [NSApp updateWindows];
    // The input method's list of candidates follows the cursor.
    if (v.hasMarkedText) [v.inputContext invalidateCharacterCoordinates];
}

@implementation SOGuestView (Typing)

// Returns nil where nothing may be composed: when there is no text field, or it is for a password. The Mac then turns
// its input methods off.
- (NSTextInputContext *)inputContext { return gTy.open && gTy.open(self.guestWindow) ? super.inputContext : nil; }

- (NSTextInputContext *)so_context { return super.inputContext; }

// Returns the plain text of what an input method gives, which may be an attributed string.
static NSString *so_plain(id s) { return [s isKindOfClass:NSAttributedString.class] ? [s string] : s; }

// The input method has final text. r is the text it replaces, if any.
- (void)insertText:(id)s replacementRange:(NSRange)r {
    // Only in the window that has the keyboard. A dictated word or an emoji that comes late must not land in another
    // one.
    if (!self.window.isKeyWindow) return;
    BOOL none = r.location == NSNotFound;
    gTy.insert(self.guestWindow, so_plain(s).UTF8String ?: "", none ? -1 : (int64_t)r.location, none ? 0 : (int64_t)r.length);
}
// The input method shows text that is still being composed, with the part sel of it selected.
- (void)setMarkedText:(id)s selectedRange:(NSRange)sel replacementRange:(NSRange)r {
    (void)r;
    if (!self.window.isKeyWindow) return;
    BOOL none = sel.location == NSNotFound;
    gTy.mark(self.guestWindow, so_plain(s).UTF8String ?: "", none ? 0 : (int64_t)sel.location, none ? 0 : (int64_t)sel.length);
}
// The text being composed is final as it is.
- (void)unmarkText { gTy.unmark(self.guestWindow); }
// The input method did not use the key, so the guest gets it.
- (void)doCommandBySelector:(SEL)s { (void)s; gTy.command(self.guestWindow); }

// Returns whether text is being composed.
- (BOOL)hasMarkedText { return self.markedRange.location != NSNotFound; }
// Returns where the text being composed is.
- (NSRange)markedRange {
    int64_t r[4];
    gTy.ranges(self.guestWindow, r);
    return r[0] < 0 ? NSMakeRange(NSNotFound, 0) : NSMakeRange((NSUInteger)r[0], (NSUInteger)r[1]);
}
// Returns where the selection is.
- (NSRange)selectedRange {
    int64_t r[4];
    gTy.ranges(self.guestWindow, r);
    return NSMakeRange((NSUInteger)r[2], (NSUInteger)r[3]);
}
// Returns the text in a range, as far as this process knows it: the word just typed and the text being composed. The
// rest of the app's text never leaves the Space.
- (NSAttributedString *)attributedSubstringForProposedRange:(NSRange)r actualRange:(NSRangePointer)actual {
    char text[4096];
    int64_t from;
    if (r.location == NSNotFound || r.location > INT32_MAX || r.length > INT32_MAX) return nil;
    if (!gTy.text(self.guestWindow, (int64_t)r.location, (int64_t)r.length, text, sizeof text, &from)) return nil;
    NSString *s = [NSString stringWithUTF8String:text];
    memset(text, 0, sizeof text);
    if (!s) return nil;
    if (actual) *actual = NSMakeRange((NSUInteger)from, s.length);
    return [[NSAttributedString alloc] initWithString:s];
}
- (NSArray<NSAttributedStringKey> *)validAttributesForMarkedText { return @[]; }
- (NSUInteger)characterIndexForPoint:(NSPoint)p { (void)p; return NSNotFound; }

// Returns where the input method opens its list of candidates, on the screen: at the cursor that the app in the Space
// reports. The place is kept inside this view, whatever the Space says.
- (NSRect)firstRectForCharacterRange:(NSRange)r actualRange:(NSRangePointer)actual {
    if (actual) *actual = r;
    NSRect b = self.bounds, at = NSMakeRect(8, 8, 1, 18);
    CGFloat s = self.window.backingScaleFactor ?: 2.0;
    int32_t c[4];
    if (gTy.cursor(self.guestWindow, c)) at = NSMakeRect(c[0] / s, b.size.height - (c[1] + c[3]) / s, c[2] / s, c[3] / s);
    else if (gShown.superview == self) at = gShown.frame;
    CGFloat x = MIN(MAX(at.origin.x, 0), b.size.width), y = MIN(MAX(at.origin.y, 0), b.size.height);
    at = NSMakeRect(x, y, MIN(at.size.width, b.size.width - x), MIN(at.size.height, b.size.height - y));
    return [self.window convertRectToScreen:[self convertRect:at toView:nil]];
}
@end

// Reads the Mac's input source: whether an input method is on (method), and whether the Mac offers accents for a letter
// held down (accents). Main thread: macOS 27 ends an app that asks on another.
void so_ty_source(int *method, int *accents) {
    *method = 0;
    TISInputSourceRef src = TISCopyCurrentKeyboardInputSource();
    if (src) {
        CFStringRef type = TISGetInputSourceProperty(src, kTISPropertyInputSourceType);
        *method = type && !CFEqual(type, kTISTypeKeyboardLayout);
        CFRelease(src);
    }
    id hold = [NSUserDefaults.standardUserDefaults objectForKey:@"ApplePressAndHoldEnabled"];
    *accents = hold ? [hold boolValue] : 1;
}

// Writes the id of the keyboard layout the user types with into out. Returns 1 when there is one. Main thread.
//
// While an input method is on, this is the Latin layout beside it. The method's own layout (한글, 注音) types nothing
// without the method.
int so_ty_layout_id(char *out, size_t len) {
    int method, accents;
    so_ty_source(&method, &accents);
    TISInputSourceRef src = method ? TISCopyCurrentASCIICapableKeyboardLayoutInputSource() : TISCopyCurrentKeyboardLayoutInputSource();
    out[0] = 0;
    if (!src) return 0;
    CFStringRef sid = TISGetInputSourceProperty(src, kTISPropertyInputSourceID);
    if (sid) CFStringGetCString(sid, out, (CFIndex)len, kCFStringEncodingUTF8);
    CFRelease(src);
    return out[0] != 0;
}

// What one key types in one state: up to 16 UTF-16 units, how many there are, and whether the key is a dead key. Typed
// in typing.rs has the same fields.
typedef struct {
    uint16_t units[16];
    uint8_t len;
    uint8_t dead;
} SOTyped;

// Returns what a key types in a layout with the modifiers state.
static SOTyped so_ty_typed(const UCKeyboardLayout *layout, uint16_t code, uint8_t state) {
    SOTyped t = {0};
    UInt32 waiting = 0, kind = LMGetKbdType();
    UniCharCount n = 0;
    if (UCKeyTranslate(layout, code, kUCKeyActionDown, state, kind, 0, &waiting, 16, &n, t.units) != noErr) n = 0;
    if (!n && waiting) {
        // A dead key types nothing by itself. What it types before a space is its accent.
        t.dead = 1;
        if (UCKeyTranslate(layout, kVK_Space, kUCKeyActionDown, 0, kind, 0, &waiting, 16, &n, t.units) != noErr) n = 0;
    }
    t.len = (uint8_t)MIN(n, (UniCharCount)16);
    return t;
}

// Reads the layout with the given id: its name in the Mac's menu, and what each key types in each of the modifier
// states. out has one row for each key and one column for each state. Returns 1 when the keys were read. Main thread.
int so_ty_layout(const char *id, const uint8_t *states, size_t states_len, SOTyped *out, size_t keys, char *name, size_t name_len) {
    name[0] = 0;
    NSString *want = [NSString stringWithUTF8String:id];
    if (!want.length) return 0;
    NSDictionary *filter = @{(__bridge NSString *)kTISPropertyInputSourceID : want};
    // The layouts that are switched on are searched first, since a search in all of them reads every layout the Mac
    // has.
    NSArray *found = CFBridgingRelease(TISCreateInputSourceList((__bridge CFDictionaryRef)filter, false));
    if (!found.count) found = CFBridgingRelease(TISCreateInputSourceList((__bridge CFDictionaryRef)filter, true));
    if (!found.count) return 0;
    TISInputSourceRef src = (__bridge TISInputSourceRef)found.firstObject;
    CFStringRef called = TISGetInputSourceProperty(src, kTISPropertyLocalizedName);
    if (called && !CFStringGetCString(called, name, (CFIndex)name_len, kCFStringEncodingUTF8)) name[0] = 0;
    CFDataRef data = TISGetInputSourceProperty(src, kTISPropertyUnicodeKeyLayoutData);
    if (!data || !out) return 0;
    const UCKeyboardLayout *layout = (const UCKeyboardLayout *)CFDataGetBytePtr(data);
    for (size_t k = 0; k < keys; k++)
        for (size_t s = 0; s < states_len; s++) out[k * states_len + s] = so_ty_typed(layout, (uint16_t)k, states[s]);
    return 1;
}
