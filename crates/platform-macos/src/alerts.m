// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Asks the user questions in the Mac's own alerts, one at a time, and answers them all with no when the Mac locks.
//
// Such an alert is modal: SealedOff's other windows take no input until it is answered. It may come up while the user
// is typing, so Return never says yes to a question.
//
// How it works:
// 1. so_wh_ask and so_wh_ask_ticks may be called on any thread. so_modal lets one of them at a time run its alert on
//    the main thread, and the caller waits.
// 2. A yes counts only once the question was in full view for a second (guard.m). An alert with one button only tells
//    something, and takes a press at once.
// 3. so_wh_end_questions answers no to the alert that is up, and to those that wait for their turn.
//
// Where it fits:
// - alerts.rs is the Rust half, and the only caller.
// - question.m has the question that does not stop the app.

#import "guard.h"
#include <stdatomic.h>

// The alert that is up. Main thread only.
static NSAlert *gAlert;
// How often so_wh_end_questions was called.
static _Atomic uint32_t gQuestionsEnded;

// Runs `ask`, which shows a modal alert, on the main thread, and returns when it is answered. One at a time; must not
// be called on the main thread.
//
// It is a block of the run loop and not of the main queue. The main queue would stand still until the user answers, and
// a Space's memory is released on that queue, so an open question would keep every Space from closing when the Mac
// locks.
static void so_modal(void (^ask)(void)) {
    static dispatch_semaphore_t one;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ one = dispatch_semaphore_create(1); });
    uint32_t ended = gQuestionsEnded;
    dispatch_semaphore_wait(one, DISPATCH_TIME_FOREVER);
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{
        // If the Mac locked while this question waited for its turn, it is not asked.
        if (ended == gQuestionsEnded) ask();
        dispatch_semaphore_signal(done);
    });
    CFRunLoopWakeUp(CFRunLoopGetMain());
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    dispatch_semaphore_signal(one);
}

// Runs the alert and returns which button ended it. gAlert names it meanwhile.
static NSModalResponse so_run(NSAlert *a) {
    NSAlert *before = gAlert;
    gAlert = a;
    NSModalResponse r = [a runModal];
    gAlert = before;
    return r;
}

// Answers no to every question that is up or waits for its turn. Called when the Mac locks. Any thread; returns at
// once.
void so_wh_end_questions(void) {
    gQuestionsEnded++;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gAlert || NSApp.modalWindow != gAlert.window) return;
        [NSApp stopModalWithCode:NSModalResponseCancel];
        // The modal loop notices the stop only after its next event, so it gets one.
        [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint modifierFlags:0
                                           timestamp:0 windowNumber:0 context:nil subtype:0 data1:0 data2:0]
                 atStart:YES];
    });
}

// Takes the presses on the buttons of a question. A press on `no` counts at once, and any other only when the guard says
// that the question could be read.
@interface SOPresses : NSObject
@property(strong) SOGuard *guard;
@property(weak) NSButton *no;
- (void)pressed:(NSButton *)b;
@end
@implementation SOPresses
- (void)pressed:(NSButton *)b {
    if (b == self.no || [self.guard ready]) [NSApp stopModalWithCode:b.tag];
}
@end

// Runs the question `a`, whose buttons are `buttons` in their order, with a guard, and returns which one ended it.
static NSModalResponse so_guarded(NSAlert *a, NSArray<NSButton *> *buttons, NSButton *no) {
    SOPresses *p = [SOPresses new];
    p.no = no;
    NSInteger tag = NSAlertFirstButtonReturn;
    for (NSButton *b in buttons) {
        b.tag = tag++;
        b.target = p;
        b.action = @selector(pressed:);
    }
    a.window.level = SO_ASKING_LEVEL;
    p.guard = [[SOGuard alloc] initWithWindow:a.window];
    NSModalResponse r = so_run(a);
    [p.guard stop];
    return r;
}

// Asks a question in a modal alert (PO-1). Returns 1 for `yes` and 0 for `no`. With an empty `no` it only tells
// something, and has one button, which Return presses. Any thread.
int so_wh_ask(const char *title, const char *body, const char *yes, const char *no) {
    // On another thread, wait for a turn and call this function again on the main thread.
    if (!NSThread.isMainThread) {
        __block int answer = 0;
        so_modal(^{ answer = so_wh_ask(title, body, yes, no); });
        return answer;
    }
    NSAlert *a = [NSAlert new];
    a.messageText = [NSString stringWithUTF8String:title];
    a.informativeText = [NSString stringWithUTF8String:body];
    NSButton *y = [a addButtonWithTitle:[NSString stringWithUTF8String:yes]];
    if (!*no) return so_run(a) == NSAlertFirstButtonReturn ? 1 : 0;
    NSButton *n = [a addButtonWithTitle:[NSString stringWithUTF8String:no]];
    // Return may arrive while the user is typing, so it presses nothing. Escape means no, and the keyboard starts on
    // No.
    y.keyEquivalent = @"";
    n.keyEquivalent = @"\033";
    [a layout];
    a.window.initialFirstResponder = n;
    return so_guarded(a, @[ y, n ], n) == NSAlertFirstButtonReturn ? 1 : 0;
}

// The checkboxes of one question. They decide the title of the yes button, and turn it off while none is ticked.
@interface SOTicks : NSObject
@property(strong) NSArray<NSButton *> *boxes;
// Whether each line erases something.
@property(strong) NSArray<NSNumber *> *erases;
@property(strong) NSButton *yes;
// The yes button's title, and its title while a ticked line erases something.
@property(copy) NSString *plain;
@property(copy) NSString *erasing;
- (void)changed:(id)sender;
@end

@implementation SOTicks
- (void)changed:(id)sender {
    BOOL any = NO, erase = NO;
    for (NSUInteger i = 0; i < self.boxes.count; i++) {
        if (self.boxes[i].state != NSControlStateValueOn) continue;
        any = YES;
        if (self.erases[i].boolValue) erase = YES;
    }
    self.yes.title = erase ? self.erasing : self.plain;
    self.yes.enabled = any;
}
@end

// Makes the alert of so_wh_ask_ticks without showing it. `held` receives the object behind the checkboxes, which the
// caller must keep while the alert is up, and `later` the middle button, or nil.
static NSAlert *so_ticks_alert(const char *title, const char *body, const char *const *lines,
                               const uint8_t *ticks, uint32_t n, const char *yes,
                               const char *yes_erasing, const char *middle, const char *no,
                               SOTicks **held, NSButton **later) {
    const CGFloat width = 440;
    NSAlert *a = [NSAlert new];
    a.messageText = [NSString stringWithUTF8String:title];
    a.informativeText = [NSString stringWithUTF8String:body];
    // One checkbox for each line, under each other. A long line wraps.
    SOTicks *t = [SOTicks new];
    NSMutableArray<NSButton *> *boxes = [NSMutableArray array];
    NSMutableArray<NSNumber *> *erases = [NSMutableArray array];
    NSStackView *stack = [NSStackView new];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeLeading;
    stack.spacing = 8;
    for (uint32_t i = 0; i < n; i++) {
        NSString *line = [NSString stringWithUTF8String:lines[i]] ?: @"";
        NSButton *b = [NSButton checkboxWithTitle:line target:t action:@selector(changed:)];
        b.state = (ticks[i] & 1) ? NSControlStateValueOn : NSControlStateValueOff;
        b.enabled = !(ticks[i] & 2);
        b.lineBreakMode = NSLineBreakByWordWrapping;
        b.cell.wraps = YES;
        [b.widthAnchor constraintLessThanOrEqualToConstant:width].active = YES;
        [b setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow
                                    forOrientation:NSLayoutConstraintOrientationHorizontal];
        [stack addArrangedSubview:b];
        [boxes addObject:b];
        [erases addObject:@((ticks[i] & 4) != 0)];
    }
    [stack.widthAnchor constraintEqualToConstant:width].active = YES;
    [stack layoutSubtreeIfNeeded];
    stack.frame = NSMakeRect(0, 0, width, stack.fittingSize.height);
    a.accessoryView = stack;
    // The buttons. Return presses none of them, Escape means no, and the keyboard starts on No.
    NSButton *y = [a addButtonWithTitle:[NSString stringWithUTF8String:yes]];
    y.keyEquivalent = @"";
    NSButton *m = nil;
    if (*middle) {
        m = [a addButtonWithTitle:[NSString stringWithUTF8String:middle]];
        m.keyEquivalent = @"";
    }
    NSButton *nn = [a addButtonWithTitle:[NSString stringWithUTF8String:no]];
    nn.keyEquivalent = @"\033";
    t.boxes = boxes;
    t.erases = erases;
    t.yes = y;
    t.plain = [NSString stringWithUTF8String:yes];
    t.erasing = [NSString stringWithUTF8String:yes_erasing];
    [t changed:nil];
    [a layout];
    a.window.initialFirstResponder = nn;
    *held = t;
    *later = m;
    return a;
}

// Asks a question with a checkbox for each of `n` lines (UP-13). Returns 1 for `yes`, 2 for `middle` (left out when it
// is empty) and 0 for `no`. Any thread.
//
// `ticks[i]` comes in as the sum of 1 (ticked), 2 (can't be changed) and 4 (erases something), and goes out as 1 or 0.
// The yes button reads `yes_erasing` while a ticked line erases something, and is off while nothing is ticked.
int so_wh_ask_ticks(const char *title, const char *body, const char *const *lines, uint8_t *ticks,
                    uint32_t n, const char *yes, const char *yes_erasing, const char *middle,
                    const char *no) {
    if (!NSThread.isMainThread) {
        __block int answer = 0;
        so_modal(^{
            answer = so_wh_ask_ticks(title, body, lines, ticks, n, yes, yes_erasing, middle, no);
        });
        return answer;
    }
    SOTicks *t = nil;
    NSButton *m = nil;
    NSAlert *a = so_ticks_alert(title, body, lines, ticks, n, yes, yes_erasing, middle, no, &t, &m);
    NSModalResponse r = so_guarded(a, a.buttons, a.buttons.lastObject);
    for (uint32_t i = 0; i < n; i++) ticks[i] = t.boxes[i].state == NSControlStateValueOn ? 1 : 0;
    if (r == NSAlertFirstButtonReturn) return 1;
    if (m && r == NSAlertSecondButtonReturn) return 2;
    return 0;
}

#ifdef SO_SELF_TEST
// Draws the same question into a PNG at `path` without showing or asking it, for tests and a look by eye. Returns 0 if
// the file was written, -1 if there was no picture, -2 if it could not be written.
int32_t so_wh_ask_ticks_picture(const char *title, const char *body, const char *const *lines,
                                const uint8_t *ticks, uint32_t n, const char *yes,
                                const char *yes_erasing, const char *middle, const char *no,
                                const char *path) {
    if (!NSThread.isMainThread) {
        __block int32_t rc = 0;
        dispatch_sync(dispatch_get_main_queue(), ^{
            rc = so_wh_ask_ticks_picture(title, body, lines, ticks, n, yes, yes_erasing, middle, no, path);
        });
        return rc;
    }
    SOTicks *t = nil;
    NSButton *m = nil;
    NSAlert *a = so_ticks_alert(title, body, lines, ticks, n, yes, yes_erasing, middle, no, &t, &m);
    NSView *v = a.window.contentView;
    [v layoutSubtreeIfNeeded];
    NSBitmapImageRep *rep = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
    if (!rep) return -1;
    [v cacheDisplayInRect:v.bounds toBitmapImageRep:rep];
    NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    return [png writeToFile:[NSString stringWithUTF8String:path] atomically:YES] ? 0 : -2;
}
#endif
