// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Draws the window under the menu bar icon: the line that says something was copied in a Space, and the panel with the
// question whether the text may go to the Mac's clipboard (PO-10).
//
// A yes in this window lets a Space's text out, so the window is built to be answered on purpose only. It belongs to
// SealedOff's own process and does not make SealedOff the app in front. The text can't be selected or copied from it.
// Return never answers, Escape closes, and a press right after the window appeared or after its rows moved is dropped.
//
// How it works:
// 1. so_card_show gets a so_card from Rust. so_card_build replaces the open window with a new one: so_card_window,
//    so_card_head, then so_card_line for the line, or so_card_words and so_card_answers for the panel.
// 2. so_card_around makes room for the sections around the card, and panel.m fills them.
// 3. so_place puts the window below the icon. A click outside closes it.
// 4. Presses go to Rust through the callback of so_card_on, and those of the sections through so_more_on.
//
// Where it fits:
// - tomac.rs is the Rust half. It fills so_card and gives each press its meaning. What it guarantees is written at its
//   top.
// - panel.m draws the sections around the card. cardview.h declares what the two files share.
// - crates/desktop-macos/src/to_mac.rs decides when the window opens and what a yes does.

#import "cardview.h"
#import "quiet.h"
#import <Carbon/Carbon.h>
#import <objc/runtime.h>

// What was pressed on a card. 1 to 6 are the numbers of `Press` in tomac.rs. 7 is the button that shows or hides the
// text, which is handled here and not reported.
enum { SOPressShow = 1, SOPressYes = 2, SOPressNo = 3, SOPressClosed = 4, SOPressNewer = 5, SOPressClear = 6, SOPressEye = 7 };
// Reports a press on card `id`.
typedef void (*so_card_cb)(int what, uint64_t id);
static so_card_cb gPressed;
// Sets the callback for presses on the card.
void so_card_on(so_card_cb cb) { gPressed = cb; }

// Everything a card says, as Rust fills it. The layout is the same as `Raw` in tomac.rs.
typedef struct {
    uint64_t id;
    int kind;       // 1 the line, 2 a question about a text, 3 a message (`yes` may be empty)
    int hidden;     // the text starts as dots
    int at_mouse;   // on the screen the pointer is on (the icon was clicked)
    int quiet;      // it opened by itself, so the keyboard stays where it is
    int bare;       // nothing is copied: only the sections are shown, without a card
    const char *title, *text, *count, *body, *yes, *no, *show, *hide, *hidden_label, *spoken;
    const char *symbol;
    double light[3], dark[3];
    const char *more; // the sections around the card (Panel in panel.rs, as JSON); NULL: the card alone
} so_card;

// For this long after the window appeared or its rows moved, a press is dropped: it was aimed at what was there before.
// The time is short when the user opened the panel. It is as long as for any other question that comes unexpectedly
// (question.m) when the panel opened by itself.
static const NSTimeInterval kGuard = 0.3, kGuardByItself = 1.0;

// Returns the font and the line breaking of a copied text.
static NSDictionary *so_type(void) {
    NSMutableParagraphStyle *p = [NSMutableParagraphStyle new];
    p.lineBreakMode = NSLineBreakByCharWrapping; // a long number wraps and is never cut
    return @{ NSFontAttributeName : [NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular], NSParagraphStyleAttributeName : p };
}

// Returns how many lines `text` takes in the panel if they are not all visible at once, otherwise 0. Any thread.
uint64_t so_card_lines(const char *text) {
    @autoreleasepool {
        NSDictionary *type = so_type();
        NSTextStorage *st = [[NSTextStorage alloc] initWithString:[NSString stringWithUTF8String:text] ?: @"" attributes:type];
        NSLayoutManager *lm = [NSLayoutManager new];
        [st addLayoutManager:lm];
        NSTextContainer *tc = [[NSTextContainer alloc] initWithSize:NSMakeSize(kWidth - 2 * kInset, CGFLOAT_MAX)];
        [lm addTextContainer:tc];
        [lm ensureLayoutForTextContainer:tc];
        uint64_t n = 0;
        CGFloat bottom = 0;
        NSRange line;
        for (NSUInteger g = 0; g < lm.numberOfGlyphs; g = NSMaxRange(line), n++)
            bottom = NSMaxY([lm lineFragmentRectForGlyphAtIndex:g effectiveRange:&line]);
        // Compared by height and not by the number of lines, because the lines of some scripts are taller.
        return bottom > ceil([lm defaultLineHeightForFont:type[NSFontAttributeName]] * kInView) ? n : 0;
    }
}

@implementation SOCardButton
- (BOOL)acceptsFirstResponder { return self.enabled; }
- (BOOL)canBecomeKeyView { return self.enabled && !self.hidden; }
- (BOOL)acceptsFirstMouse:(NSEvent *)e { return YES; }
@end

// Returns a colour that follows the Mac's light and dark appearance. Each argument is red, green and blue, 0 to 1.
NSColor *so_shade(NSArray *light, NSArray *dark) {
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *a) {
        BOOL night = [[a bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]]
            isEqualToString:NSAppearanceNameDarkAqua];
        NSArray *v = night ? dark : light;
        return [NSColor colorWithSRGBRed:[v[0] doubleValue] green:[v[1] doubleValue] blue:[v[2] doubleValue] alpha:1];
    }];
}

// Declared in cardview.h. A quiet test run announces nothing.
void so_announce(NSString *what, NSAccessibilityPriorityLevel how) {
    if (gQuiet) return;
    NSAccessibilityPostNotificationWithUserInfo(NSApp, NSAccessibilityAnnouncementRequestedNotification,
        @{ NSAccessibilityAnnouncementKey : what, NSAccessibilityPriorityKey : @(how) });
}

SOCard *gCard;
// What watches for clicks in other apps and in SealedOff's own windows, while a panel is open.
static id gOutside, gInside;
#ifdef SO_SELF_TEST
// For tests of the whole app: a click of the real mouse outside does not close the panel.
static BOOL gNoHands;
void so_card_no_hands(int on) { gNoHands = on != 0; }
#endif
// The callback for a press in the sections around the card: the button's name and the number of the card.
static void (*gMore)(const char *key, uint64_t id);
void so_more_on(void (*cb)(const char *, uint64_t)) { gMore = cb; }

// Closes the window and forgets its text. `say` reports to Rust that the user closed it.
static void so_card_gone(BOOL say) {
    SOCard *c = gCard;
    if (!c) return;
    gCard = nil;
    if (gOutside) [NSEvent removeMonitor:gOutside];
    if (gInside) [NSEvent removeMonitor:gInside];
    gOutside = gInside = nil;
    c.text = nil;
    c.words.string = @"";
    [c orderOut:nil];
    if (say && gPressed) gPressed(SOPressClosed, c.card);
}

@implementation SOCard
// The line never takes the keyboard. The panel does, without making SealedOff the app in front.
- (BOOL)canBecomeKeyWindow { return self.kind != 1; }
- (BOOL)canBecomeMainWindow { return NO; }
// Returns whether `since` is so recent that a press now must be dropped.
- (BOOL)within:(NSTimeInterval)since {
    return NSProcessInfo.processInfo.systemUptime - since < (self.byItself ? kGuardByItself : kGuard);
}
// Returns whether the window has only just appeared.
- (BOOL)early { return [self within:self.since]; }
// Returns whether the window has just appeared or its rows have just moved.
- (BOOL)moreEarly { return self.early || [self within:self.moreSince]; }
// Handles the keyboard itself, so that no key answers by accident, and drops clicks that come too early.
- (void)sendEvent:(NSEvent *)e {
    if (e.type == NSEventTypeKeyDown) {
        switch (e.keyCode) {
            case kVK_Escape: so_card_gone(YES); return; // Escape closes
            case kVK_Return: case kVK_ANSI_KeypadEnter: return; // Return never answers
            case kVK_Tab:
                if (e.modifierFlags & NSEventModifierFlagShift) [self selectPreviousKeyView:nil];
                else [self selectNextKeyView:nil];
                return;
            case kVK_LeftArrow: case kVK_RightArrow: case kVK_DownArrow: case kVK_UpArrow: {
                if (![self.firstResponder isKindOfClass:SOVolume.class]) break;
                // On a volume slider the arrow keys change the volume. Where text runs right to left, the slider fills
                // from the right, and the left arrow makes it louder.
                SOVolume *v = (SOVolume *)self.firstResponder;
                // The arrow along the slider: right to left it fills the other way.
                BOOL up = e.keyCode == kVK_UpArrow || e.keyCode == (v.userInterfaceLayoutDirection == NSUserInterfaceLayoutDirectionRightToLeft ? kVK_LeftArrow : kVK_RightArrow);
                v.integerValue += up ? 5 : -5;
                [self volume:v over:YES];
                return;
            }
            default: break;
        }
        // Everywhere else they scroll the text. Space presses the button that has the keyboard. All other keys do
        // nothing.
        switch (e.keyCode) {
            case kVK_DownArrow: [self.words scrollLineDown:nil]; return;
            case kVK_UpArrow: [self.words scrollLineUp:nil]; return;
            case kVK_PageDown: [self.words scrollPageDown:nil]; return;
            case kVK_PageUp: [self.words scrollPageUp:nil]; return;
            case kVK_Space: if (self.moreEarly || e.isARepeat) return; break;
            default: return;
        }
    }
    if (e.type == NSEventTypeLeftMouseDown && self.moreEarly) return;
    [super sendEvent:e];
}
// Takes every shortcut without acting on it: ⌘Q and ⌘W do nothing here, and ⌘C copies nothing.
- (BOOL)performKeyEquivalent:(NSEvent *)e { return YES; }
- (void)fit {
    [self.contentView layoutSubtreeIfNeeded];
    // The copied text gets the height it needs, up to kInView lines.
    if (self.scroll) {
        NSLayoutManager *lm = self.words.layoutManager;
        [lm ensureLayoutForTextContainer:self.words.textContainer];
        CGFloat line = [lm defaultLineHeightForFont:self.words.font];
        CGFloat used = [lm usedRectForTextContainer:self.words.textContainer].size.height;
        self.height.constant = ceil(MIN(MAX(used, line), line * kInView)) + 2 * self.words.textContainerInset.height;
    }
    // If the window is too high for the screen, the list of Spaces gets less room and scrolls. Nothing else shrinks.
    if (self.rowsHeight) {
        // Only the Spaces scroll, when there are more than the screen has room for.
        CGFloat all = ceil(self.rows.fittingSize.height);
        self.rowsHeight.constant = all;
        [self.contentView layoutSubtreeIfNeeded];
        CGFloat over = self.contentView.fittingSize.height - self.room;
        if (over > 0) self.rowsHeight.constant = MAX(48, all - over);
        [self.contentView layoutSubtreeIfNeeded];
    }
    NSSize s = self.contentView.fittingSize;
    [self setFrame:NSMakeRect(self.right - s.width, self.top - s.height, s.width, s.height) display:YES];
}
// Shows the text, or dots in its place.
- (void)showWords {
    self.words.string = self.dots ? @"••••••••••••" : (self.text ?: @"");
    self.words.accessibilityLabel = self.dots ? self.hiddenLabel : nil;
    self.eye.title = self.dots ? self.show : self.hide;
    [self fit];
    [self.words scrollPoint:NSZeroPoint];
    [self.scroll flashScrollers];
}
// Reports a press on one of the card's own buttons. Show and Hide are handled here.
- (void)pressed:(NSButton *)b {
    if (self.moreEarly) return;
    int what = (int)b.tag;
    if (what == SOPressEye) { self.dots = !self.dots; [self showWords]; return; }
    uint64_t id = self.card;
    if (gPressed) gPressed(what, id);
}
// Called by the slider for each step. A step with no drag, such as from VoiceOver, is final at once.
- (void)volumeMoved:(SOVolume *)v { [self volume:v over:!v.held]; }
// Reports "<key>:<volume>:<1 if final>".
- (void)volume:(SOVolume *)v over:(BOOL)over {
    NSString *key = [NSString stringWithFormat:@"%@:%ld:%d", v.key, (long)v.integerValue, over];
    if (gMore) gMore(key.UTF8String, self.card);
}
// Reports a press on a button of the sections.
- (void)morePressed:(SOMoreButton *)b {
    if (self.moreEarly) return;
    NSString *key = b.key;
    uint64_t id = self.card;
    if (gMore) gMore(key.UTF8String, id);
}
// The switch shows the press at once. The next update from Rust shows the true state.
- (void)switchPressed:(SOSwitch *)s {
    if (self.moreEarly) {
        s.state = s.state == NSControlStateValueOn ? NSControlStateValueOff : NSControlStateValueOn;
        return;
    }
    uint64_t id = self.card;
    if (gMore) gMore(s.key.UTF8String, id);
}
@end

// Makes a text that wraps and can't be selected.
NSTextField *so_words(NSString *s, NSFont *f, NSColor *c) {
    NSTextField *t = [NSTextField wrappingLabelWithString:s];
    t.font = f;
    t.textColor = c;
    t.selectable = NO;
    return t;
}
// Makes a button of the card with the number `tag` (SOPress…). No key presses it.
static NSButton *so_button(SOCard *c, NSString *title, int tag) {
    SOCardButton *b = [SOCardButton buttonWithTitle:title target:c action:@selector(pressed:)];
    b.tag = tag;
    b.keyEquivalent = @"";
    return b;
}

// Decides where window `c` hangs: below the menu bar icon if the icon is visible, otherwise at the top right of the
// screen in use. `atMouse` chooses the screen the pointer is on. The icon's window is found by the name of its class,
// which Apple does not document.
static void so_place(SOCard *c, BOOL atMouse) {
    NSScreen *screen = NSScreen.mainScreen ?: NSScreen.screens.firstObject;
    if (atMouse)
        for (NSScreen *s in NSScreen.screens)
            if (NSMouseInRect(NSEvent.mouseLocation, s.frame, NO)) screen = s;
    NSRect v = screen.visibleFrame;
    c.top = NSMaxY(v) - 8;
    c.right = NSMaxX(v) - 12;
    c.room = c.top - NSMinY(v) - 8;
    for (NSWindow *w in NSApp.windows) {
        if (![w.className containsString:@"StatusBarWindow"] || !w.isVisible) continue;
        NSRect f = w.frame;
        if (!NSIntersectsRect(f, screen.frame) || f.size.width < 4 || !(w.occlusionState & NSWindowOcclusionStateVisible)) continue;
        // The window's right edge is a little right of the icon, but never off the screen.
        c.right = MIN(NSMaxX(v) - 12, MAX(NSMidX(f) + 170, NSMinX(v) + 372));
        c.top = NSMinY(f) - 6;
        c.room = c.top - NSMinY(v) - 8;
    }
}

// Makes the window with its background, still empty.
static SOCard *so_card_window(const so_card *in) {
    SOCard *c = [[SOCard alloc] initWithContentRect:NSMakeRect(0, 0, 340, 60)
                                          styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                                            backing:NSBackingStoreBuffered defer:NO];
    c.releasedWhenClosed = NO;
    c.card = in->id;
    c.kind = in->kind;
    c.byItself = in->quiet != 0;
    c.level = NSStatusWindowLevel;
    c.hidesOnDeactivate = NO;
    c.floatingPanel = YES;
    c.becomesKeyOnlyIfNeeded = NO;
    c.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary |
                           NSWindowCollectionBehaviorStationary | NSWindowCollectionBehaviorIgnoresCycle;
    c.animationBehavior = NSWindowAnimationBehaviorNone; // no animation, whether or not Reduce motion is on
    c.opaque = NO;
    c.backgroundColor = NSColor.clearColor;
    c.hasShadow = YES;
    c.title = S(in->title);
    c.show = S(in->show);
    c.hide = S(in->hide);
    c.hiddenLabel = S(in->hidden_label);

    NSVisualEffectView *back = [NSVisualEffectView new];
    back.material = NSVisualEffectMaterialPopover;
    back.state = NSVisualEffectStateActive;
    back.wantsLayer = YES;
    back.layer.cornerRadius = 12;
    back.layer.cornerCurve = kCACornerCurveContinuous;
    back.layer.masksToBounds = YES;
    c.contentView = back;
    return c;
}

// Makes the first row: the Space's symbol in its colour, and the title.
static NSStackView *so_card_head(SOCard *c, const so_card *in) {
    const double *l = in->light, *d = in->dark;
    NSImageView *badge = [NSImageView new];
    badge.image = [[NSImage imageWithSystemSymbolName:S(in->symbol) accessibilityDescription:nil]
        imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPointSize:13 weight:NSFontWeightSemibold]];
    badge.contentTintColor = so_shade(@[ @(l[0]), @(l[1]), @(l[2]) ], @[ @(d[0]), @(d[1]), @(d[2]) ]);
    badge.accessibilityElement = NO;
    [badge setContentHuggingPriority:NSLayoutPriorityRequired forOrientation:NSLayoutConstraintOrientationHorizontal];

    c.heading = so_words(S(in->title), [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold], NSColor.labelColor);
    NSStackView *head = [NSStackView stackViewWithViews:@[ badge, c.heading ]];
    head.spacing = 8;
    return head;
}

// Fills the window as the line: the title and one button.
static void so_card_line(SOCard *c, const so_card *in, NSStackView *head) {
    c.heading.maximumNumberOfLines = 1;
    [c.heading setContentCompressionResistancePriority:NSLayoutPriorityDefaultHigh forOrientation:NSLayoutConstraintOrientationHorizontal];
    c.yes = so_button(c, S(in->yes), SOPressShow);
    c.yes.bezelStyle = NSBezelStyleAccessoryBarAction;
    [head addArrangedSubview:c.yes];
    head.spacing = 10;
    c.stack = head;
}

// Makes the view for the copied text. The text can be read there but not selected.
static NSTextView *so_card_text(void) {
    NSTextView *t = [[NSTextView alloc] initWithFrame:NSMakeRect(0, 0, kWidth, 20)
                                        textContainer:({
        // Built by hand to use TextKit 1, whose layout manager gives the measured height of a line.
        NSTextStorage *st = [NSTextStorage new];
        NSLayoutManager *lm = [NSLayoutManager new];
        [st addLayoutManager:lm];
        NSTextContainer *tc = [[NSTextContainer alloc] initWithSize:NSMakeSize(kWidth, CGFLOAT_MAX)];
        tc.widthTracksTextView = YES;
        [lm addTextContainer:tc];
        objc_setAssociatedObject(tc, @selector(textStorage), st, OBJC_ASSOCIATION_RETAIN);
        tc;
    })];
    t.editable = NO;
    t.selectable = NO; // a selected text could be copied to the Mac without an answer
    t.richText = NO;
    t.drawsBackground = NO;
    NSDictionary *type = so_type();
    t.font = type[NSFontAttributeName];
    t.textColor = NSColor.labelColor;
    NSParagraphStyle *p = type[NSParagraphStyleAttributeName];
    t.defaultParagraphStyle = p;
    t.typingAttributes = @{ NSFontAttributeName : t.font, NSForegroundColorAttributeName : t.textColor, NSParagraphStyleAttributeName : p };
    t.textContainerInset = NSMakeSize(kInset, 7);
    t.verticallyResizable = YES;
    t.autoresizingMask = NSViewWidthSizable;
    t.maxSize = NSMakeSize(CGFLOAT_MAX, CGFLOAT_MAX);
    return t;
}

// Adds the copied text and, below it, what is not visible at once and the button to show a hidden text.
static void so_card_words(SOCard *c, const so_card *in) {
    NSFont *small = [NSFont systemFontOfSize:11];
    c.text = S(in->text);
    c.dots = in->hidden != 0;
    NSScrollView *sv = [NSScrollView new];
    sv.hasVerticalScroller = YES;
    sv.autohidesScrollers = YES;
    sv.drawsBackground = YES;
    sv.backgroundColor = NSColor.textBackgroundColor;
    sv.wantsLayer = YES;
    sv.layer.cornerRadius = 6;
    NSTextView *t = so_card_text();
    sv.documentView = t;
    c.words = t;
    c.scroll = sv;
    c.height = [sv.heightAnchor constraintEqualToConstant:30];
    c.height.active = YES;
    [sv.widthAnchor constraintEqualToConstant:kWidth].active = YES;
    [c.stack addArrangedSubview:sv];
    [c.stack setCustomSpacing:6 afterView:sv];
    NSStackView *under = [NSStackView new];
    if (in->count && *in->count) {
        c.under = so_words(S(in->count), small, NSColor.secondaryLabelColor);
        [under addView:c.under inGravity:NSStackViewGravityLeading];
    }
    if (in->hidden) {
        c.eye = so_button(c, c.show, SOPressEye);
        c.eye.bezelStyle = NSBezelStyleAccessoryBarAction;
        c.eye.controlSize = NSControlSizeSmall;
        c.eye.font = small;
        [under addView:c.eye inGravity:NSStackViewGravityTrailing];
    }
    if (under.views.count) {
        [under.widthAnchor constraintEqualToConstant:kWidth].active = YES;
        [c.stack addArrangedSubview:under];
    }
}

// Adds the question's body, a row for a later note, and the answers.
static void so_card_answers(SOCard *c, const so_card *in) {
    NSFont *small = [NSFont systemFontOfSize:11];
    c.body = so_words(S(in->body), small, NSColor.secondaryLabelColor);
    c.body.preferredMaxLayoutWidth = kWidth;
    c.body.hidden = c.body.stringValue.length == 0;
    [c.stack addArrangedSubview:c.body];
    // The note comes later, with so_card_say: a newer copy, or that something failed.
    c.note = so_words(@"", small, NSColor.labelColor);
    c.newer = so_button(c, @"", SOPressNewer);
    c.newer.bezelStyle = NSBezelStyleAccessoryBarAction;
    c.newer.controlSize = NSControlSizeSmall;
    c.newer.font = small;
    c.noteRow = [NSStackView stackViewWithViews:@[ c.note, c.newer ]];
    c.noteRow.hidden = YES;
    [c.stack addArrangedSubview:c.noteRow];
    if (*in->yes) {
        c.yes = so_button(c, S(in->yes), in->kind == 2 ? SOPressYes : SOPressClear);
        if (*in->no) c.no = so_button(c, S(in->no), SOPressNo);
        [c.stack addArrangedSubview:so_pair(c.no ? @[ c.yes, c.no ] : @[ c.yes ], kWidth)];
    }
}

// Makes the places above and below the card that panel.m fills with the sections.
static void so_card_around(SOCard *c, const so_card *in, NSStackView *head) {
    // If nothing is copied, the card itself is left out.
    c.bare = in->bare != 0;
    if (c.bare) head.hidden = c.body.hidden = YES;
    else [c.stack insertArrangedSubview:so_rule() atIndex:0];
    c.more = [NSStackView new];
    c.more.orientation = NSUserInterfaceLayoutOrientationVertical;
    c.more.alignment = NSLayoutAttributeLeading;
    c.more.spacing = 8;
    [c.stack addArrangedSubview:c.more];
    c.first = [NSStackView new];
    c.first.orientation = NSUserInterfaceLayoutOrientationVertical;
    c.first.alignment = NSLayoutAttributeLeading;
    c.first.spacing = 6;
    [c.stack insertArrangedSubview:c.first atIndex:0];
}

// Closes the window on a click anywhere else, like a menu. With gNoHands a click of the real mouse is left out, so that
// somebody who uses the Mac during a test does not close what the test looks at.
static void so_card_watch_clicks(SOCard *c) {
    uint64_t id = c.card;
    void (^away)(NSEvent *) = ^(__unused NSEvent *e) {
#ifdef SO_SELF_TEST
        if (gNoHands && e.CGEvent && CGEventGetIntegerValueField(e.CGEvent, kCGEventSourceStateID) == kCGEventSourceStateHIDSystemState) return;
#endif
        if (gCard && gCard.card == id && !gCard.early) so_card_gone(YES);
    };
    NSEventMask downs = NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown;
    // A quiet test run shows no window on the screen, so clicks in other apps say nothing about it.
    if (!gQuiet) gOutside = [NSEvent addGlobalMonitorForEventsMatchingMask:downs handler:^(NSEvent *e) { away(e); }];
    gInside = [NSEvent addLocalMonitorForEventsMatchingMask:downs handler:^NSEvent *(NSEvent *e) {
        if (e.window != gCard) away(e);
        return e;
    }];
}

// Builds the line or the panel from `in`, in place of the one that is open. Main thread.
static void so_card_build(const so_card *in) {
    // A panel that replaces a panel stays where it is, even if the pointer has moved to another screen.
    SOCard *was = gCard.kind > 1 && in->kind > 1 ? gCard : nil;
    NSDictionary *more = in->kind == 1 ? nil : so_parsed(in->more);
    so_card_gone(NO);
    SOCard *c = so_card_window(in);
    NSStackView *head = so_card_head(c, in);
    // The content: the line, or the card and the sections around it.
    if (in->kind == 1) {
        so_card_line(c, in, head);
    } else {
        c.stack = [NSStackView stackViewWithViews:@[ head ]];
        c.stack.orientation = NSUserInterfaceLayoutOrientationVertical;
        c.stack.alignment = NSLayoutAttributeLeading;
        c.stack.spacing = 10;
        if (in->text) so_card_words(c, in);
        so_card_answers(c, in);
        [head.widthAnchor constraintLessThanOrEqualToConstant:kWidth].active = YES;
        c.heading.preferredMaxLayoutWidth = kWidth - 28;
        if (more) so_card_around(c, in, head);
    }
    // Put the content into the window, with a margin.
    NSView *back = c.contentView;
    c.stack.translatesAutoresizingMaskIntoConstraints = NO;
    [back addSubview:c.stack];
    CGFloat pad = in->kind == 1 ? 9 : 14;
    [NSLayoutConstraint activateConstraints:@[
        [c.stack.topAnchor constraintEqualToAnchor:back.topAnchor constant:pad],
        [c.stack.bottomAnchor constraintEqualToAnchor:back.bottomAnchor constant:-pad],
        [c.stack.leadingAnchor constraintEqualToAnchor:back.leadingAnchor constant:14],
        [c.stack.trailingAnchor constraintEqualToAnchor:back.trailingAnchor constant:-14],
    ]];
    c.autorecalculatesKeyViewLoop = YES;
    // Give the window its place and fill the sections, then set its size.
    gCard = c;
    so_place(c, in->at_mouse != 0);
    if (was) { c.top = was.top; c.right = was.right; c.room = was.room; }
    if (more) so_more_build(c, more);
    if (c.words) [c showWords];
    else [c fit];
    c.since = NSProcessInfo.processInfo.systemUptime;
    // Show it. A panel that the user opened takes the keyboard, which starts on No.
    if (c.kind == 1) {
        [c orderFrontRegardless];
    } else {
        c.initialFirstResponder = c.no ?: c.yes;
        [c orderFrontRegardless];
        if (!in->quiet) [c makeKeyWindow];
        if (c.initialFirstResponder) [c makeFirstResponder:c.initialFirstResponder];
        so_card_watch_clicks(c);
    }
    // VoiceOver reads the announcement, which does not contain the text.
    so_announce(S(in->spoken), NSAccessibilityPriorityMedium);
}

// Runs `f` on the main thread and returns when it is done.
void so_main(void (^f)(void)) {
    if (NSThread.isMainThread) f();
    else dispatch_sync(dispatch_get_main_queue(), f);
}
// Shows a card in place of the one that is open. Any thread that holds nothing the main thread waits for; the same goes
// for the functions below.
void so_card_show(const so_card *in) { so_main(^{ so_card_build(in); }); }
// Closes card `id` if it is the one that is open.
void so_card_close(uint64_t id) {
    so_main(^{ if (gCard && gCard.card == id) so_card_gone(NO); });
}
// Changes what card `id` says, if it is open and not the line. `body` replaces the text of the question. `note` is the
// line below it with its button `action`; an empty text removes either. NULL leaves the body or the note as it is.
// `may` says whether a question can still be answered with yes.
void so_card_say(uint64_t id, const char *body, const char *note, const char *action, int may) {
    so_main(^{
        SOCard *c = gCard;
        if (!c || c.card != id || c.kind == 1) return;
        CGFloat was = NSHeight(c.frame);
        BOOL other = note && ![c.newer.title isEqualToString:S(action)];
        if (body) c.body.stringValue = S(body);
        if (note) {
            c.note.stringValue = S(note);
            c.newer.title = S(action);
            c.newer.hidden = !*action;
            c.note.preferredMaxLayoutWidth = kWidth - (*action ? c.newer.fittingSize.width + 8 : 0);
            c.noteRow.hidden = !*note;
            if (*note) so_announce(S(note), NSAccessibilityPriorityMedium);
        }
        // If a button changed or the window's height did, a press now may be aimed at what was there before.
        other = other || (c.kind == 2 && may && !c.yes.enabled);
        if (c.kind == 2) c.yes.enabled = may != 0;
        [c fit];
        if (other || NSHeight(c.frame) != was) c.moreSince = NSProcessInfo.processInfo.systemUptime;
    });
}

// For tests: what the window shows, and presses of its real buttons.

#ifdef SO_SELF_TEST
// Returns `s` without the character that separates the fields below.
static NSString *so_seen(NSString *s) { return [s ?: @"" stringByReplacingOccurrencesOfString:@"\x1f" withString:@" "]; }
// Returns what the window shows: kind, title, text as shown, body, note, yes, no, whether yes is enabled, whether the
// window has the keyboard, and the line under the text, separated by 0x1f. NULL if no window is open. The caller frees
// it.
char *so_card_seen(void) {
    __block char *out = NULL;
    so_main(^{
        SOCard *c = gCard;
        if (!c || !c.isVisible) return;
        NSArray *a = @[ [NSString stringWithFormat:@"%d", c.kind], so_seen(c.bare ? @"" : c.heading.stringValue), so_seen(c.words.string),
            so_seen(c.body.stringValue), c.noteRow.hidden ? @"" : so_seen(c.note.stringValue), so_seen(c.yes.title), so_seen(c.no.title),
            c.yes.enabled ? @"1" : @"0", c.isKeyWindow ? @"1" : @"0", so_seen(c.under.stringValue) ];
        out = strdup([a componentsJoinedByString:@"\x1f"].UTF8String);
    });
    return out;
}
// Presses the button with the number `what` (SOPress…) as a user would. Returns 0 if it is not there or is disabled.
int so_card_press(int what) {
    __block int ok = 0;
    so_main(^{
        SOCard *c = gCard;
        if (!c) return;
        if (what == SOPressClosed) { so_card_gone(YES); ok = 1; return; }
        for (NSButton *b in @[ c.yes ?: (id)NSNull.null, c.no ?: (id)NSNull.null, c.eye ?: (id)NSNull.null, c.newer ?: (id)NSNull.null ]) {
            if ((id)b == NSNull.null || b.tag != what || !b.enabled || b.isHiddenOrHasHiddenAncestor) continue;
            [b performClick:nil];
            ok = 1;
            return;
        }
    });
    return ok;
}
// Draws the window into a PNG at `path`. Returns 0 if the file was written.
int so_card_picture(const char *path) {
    __block int rc = -1;
    so_main(^{
        NSView *v = gCard.contentView;
        if (!v) return;
        NSBitmapImageRep *rep = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
        [v cacheDisplayInRect:v.bounds toBitmapImageRep:rep];
        rc = [[rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:S(path) atomically:YES] ? 0 : -2;
    });
    return rc;
}
#endif
