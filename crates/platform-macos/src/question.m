// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Shows a question that stops nothing else: SealedOff goes on working while it is up, and any thread can take it down.
//
// A program asks for this question at a moment that the user did not choose, so nothing may answer it by accident. Its
// yes button is off in its first second and just after another program's window lay over it (guard.m), Return does
// nothing, and Escape means no.
//
// How it works:
// 1. so_question_ask runs on a thread of the caller. It has the main thread build an alert (SOQuestion) and show it as
//    an ordinary window, not a modal one.
// 2. The caller's thread waits for the answer, or until the time is up.
// 3. so_question_end takes the question down from any thread. gEnds counts these calls, so that a question asked for
//    before the last of them is not shown any more.
//
// Where it fits:
// - question.rs is the Rust half, and the only caller.
// - alerts.m has the questions that do stop the app until they are answered.

#import "guard.h"

// What became of a question. question.rs has the same numbers. SO_BUSY: another question or a sheet is up. SO_TOO_MUCH:
// the question is too tall for the screen. SO_COVERED: no, but something was in the way of a yes all the time.
enum { SO_WAITING = -1, SO_NO = 0, SO_YES = 1, SO_TAKEN_DOWN = 2, SO_BUSY = 3, SO_TOO_MUCH = 4, SO_COVERED = 5 };

// One question, and the thread that waits for its answer.
@interface SOQuestion : NSObject
@property(strong) NSAlert *alert;
// The yes button, and the line that says what is in the way.
@property(strong) NSButton *yes;
@property(strong) NSTextField *note;
// Signalled when the question has an answer.
@property(strong) dispatch_semaphore_t answered;
// Whether a press counts yet.
@property(strong) SOGuard *guard;
// The answer, SO_WAITING until there is one.
@property int answer;
// The two buttons, and what ends the question with the answer `how`. Only the first answer counts.
- (void)pressedYes:(id)sender;
- (void)no:(id)sender;
- (void)end:(int)how;
@end

@implementation SOQuestion
- (void)pressedYes:(__unused id)sender {
    if ([self.guard ready]) [self end:SO_YES];
}
- (void)no:(__unused id)sender {
    // A no can do no harm, so a window that covers the question does not keep it up.
    [self end:self.guard.never ? SO_COVERED : SO_NO];
}
- (void)end:(int)how {
    if (self.answer != SO_WAITING) return;
    self.answer = how;
    [self.guard stop];
    [self.alert.window orderOut:nil];
    self.alert = nil;
    dispatch_semaphore_signal(self.answered);
}
@end

// The question that is up; there is one at a time. Main thread only.
static SOQuestion *gQuestion;
// How often questions were taken down so far.
static _Atomic uint32_t gEnds;

// Makes the alert of a question without showing it. The keyboard starts on No.
static SOQuestion *so_question(const char *title, const char *body, const char *yes, const char *no) {
    SOQuestion *q = [SOQuestion new];
    q.answer = SO_WAITING;
    q.answered = dispatch_semaphore_create(0);
    NSAlert *a = [NSAlert new];
    a.messageText = [NSString stringWithUTF8String:title] ?: @"";
    a.informativeText = [NSString stringWithUTF8String:body] ?: @"";
    NSButton *y = [a addButtonWithTitle:[NSString stringWithUTF8String:yes] ?: @""];
    NSButton *n = [a addButtonWithTitle:[NSString stringWithUTF8String:no] ?: @""];
    y.target = q;
    y.action = @selector(pressedYes:);
    y.keyEquivalent = @"";
    n.target = q;
    n.action = @selector(no:);
    n.keyEquivalent = @"\033";
    q.yes = y;
    q.note = so_guard_note(kGuardNote);
    a.accessoryView = q.note;
    [a layout];
    a.window.initialFirstResponder = n;
    q.alert = a;
    return q;
}

// Brings the window of a question to the front, on the desktop the user is on, with the keyboard.
static void so_question_forward(NSWindow *w) {
    [NSApp activateIgnoringOtherApps:YES];
    [w makeKeyAndOrderFront:nil];
}

// Shows a question and waits at most `seconds` for its answer (SO_NO to SO_TOO_MUCH). `ends` is what so_question_ends
// returned earlier: if a question was taken down since then, this one is not shown. Must not be called on the main
// thread, nor while holding anything the main thread may wait for.
int so_question_ask(const char *title, const char *body, const char *yes, const char *no, uint32_t seconds, uint32_t ends) {
    if (NSThread.isMainThread) return SO_BUSY;
    __block SOQuestion *q = nil;
    __block BOOL over = NO, tall = NO;
    dispatch_semaphore_t up = dispatch_semaphore_create(0);
    char *t = strdup(title), *b = strdup(body), *y = strdup(yes), *n = strdup(no);
    dispatch_async(dispatch_get_main_queue(), ^{
        // Not shown when it was called off, or when SealedOff already has a question or a sheet up.
        over = gEnds != ends;
        if (!over && !gQuestion && !NSApp.modalWindow) {
            q = so_question(t, b, y, n);
            NSWindow *w = q.alert.window;
            // Everything that is asked must be visible, with the buttons, on the smallest screen connected.
            CGFloat room = CGFLOAT_MAX;
            for (NSScreen *s in NSScreen.screens) room = MIN(room, NSHeight(s.visibleFrame));
            tall = NSHeight(w.frame) > room;
        }
        // Show it in front of everything else.
        if (q && !tall) {
            gQuestion = q;
            NSWindow *w = q.alert.window;
            w.level = SO_ASKING_LEVEL;
            w.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace | NSWindowCollectionBehaviorFullScreenAuxiliary;
            [w center];
            so_question_forward(w);
            [w makeFirstResponder:w.initialFirstResponder];
            NSButton *press = q.yes;
            q.guard = [[SOGuard alloc] initWithWindow:w note:q.note counts:^(BOOL counts) { press.enabled = counts; }];
        }
        free(t); free(b); free(y); free(n);
        dispatch_semaphore_signal(up);
    });
    // Wait until it is up, then for the answer.
    dispatch_semaphore_wait(up, DISPATCH_TIME_FOREVER);
    if (over) return SO_TAKEN_DOWN;
    if (tall) return SO_TOO_MUCH;
    if (!q) return SO_BUSY;
    long late = dispatch_semaphore_wait(q.answered, dispatch_time(DISPATCH_TIME_NOW, (int64_t)seconds * NSEC_PER_SEC));
    // Read the answer on the main thread. If the time ran out, the question is taken down first.
    __block int answer = SO_TAKEN_DOWN;
    dispatch_semaphore_t down = dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (late) [q end:SO_TAKEN_DOWN];
        answer = q.answer;
        if (gQuestion == q) gQuestion = nil;
        dispatch_semaphore_signal(down);
    });
    dispatch_semaphore_wait(down, DISPATCH_TIME_FOREVER);
    return answer;
}

// Takes the question down, if one is up; its caller gets SO_TAKEN_DOWN. Any thread.
void so_question_end(void) {
    gEnds++;
    dispatch_async(dispatch_get_main_queue(), ^{ [gQuestion end:SO_TAKEN_DOWN]; });
}

// Brings the question to the front again, if one is up. Any thread.
void so_question_show(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (gQuestion.alert) so_question_forward(gQuestion.alert.window);
    });
}

// Returns how often questions were taken down so far. Any thread.
uint32_t so_question_ends(void) { return gEnds; }

#ifdef SO_SELF_TEST
// Where a test puts a window: past the right edge of the last screen, with two points of it on the screen. macOS then
// treats it like any other window, and nobody is disturbed.
static NSPoint so_edge(void) {
    NSScreen *last = NSScreen.screens.firstObject;
    for (NSScreen *s in NSScreen.screens)
        if (NSMaxX(s.frame) > NSMaxX(last.frame)) last = s;
    return NSMakePoint(NSMaxX(last.frame) - 2, NSMinY(last.frame) + 200);
}
static void so_at_edge(NSWindow *w, NSInteger level) {
    w.level = level;
    w.ignoresMouseEvents = YES;
    [w setFrameOrigin:so_edge()];
    [w orderFrontRegardless];
    [w setFrameOrigin:so_edge()];
}
// Lets AppKit work for `seconds`. Main thread only.
static void so_pump(double seconds) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (end.timeIntervalSinceNow > 0) {
        NSEvent *e = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate dateWithTimeIntervalSinceNow:0.02] inMode:NSDefaultRunLoopMode dequeue:YES];
        if (e) [NSApp sendEvent:e];
    }
}
// Shows a window of this process at the edge for `seconds`, in front of a question or behind it. Returns 0, or -1 if this
// Mac has no screen.
int so_question_test_window(int front, double seconds) {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    if (!NSScreen.screens.count) return -1;
    NSWindow *w = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 300, 300) styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
    w.releasedWhenClosed = NO;
    so_at_edge(w, front ? SO_ASKING_LEVEL + 1 : NSNormalWindowLevel);
    so_pump(seconds);
    [w orderOut:nil];
    return 0;
}
// Shows a real question at the edge, with its guard, without taking the front. Returns 0, or -1 without a screen.
int so_question_test_show(void) {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    if (!NSScreen.screens.count) return -1;
    gQuestion = so_question("test", "at the edge", "yes", "no");
    NSButton *press = gQuestion.yes;
    so_at_edge(gQuestion.alert.window, SO_ASKING_LEVEL);
    gQuestion.guard = [[SOGuard alloc] initWithWindow:gQuestion.alert.window note:gQuestion.note counts:^(BOOL counts) { press.enabled = counts; }];
    return 0;
}
// Waits at most `seconds` until the yes button is on, or off. Returns whether it is, and whether the question names a
// window in the way exactly while there is one.
int so_question_test_until(int on, double seconds) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    BOOL is = NO;
    while (!is && end.timeIntervalSinceNow > 0) {
        so_pump(0.05);
        is = gQuestion.yes.enabled == (BOOL)on && (gQuestion.note.stringValue.length == 0) == (BOOL)on;
    }
    return is;
}
// Presses yes or no and returns what became of the question.
int so_question_test_press(int yes) {
    SOQuestion *q = gQuestion;
    [yes ? q.yes : q.alert.buttons.lastObject performClick:nil];
    int answer = q.answer;
    [q end:SO_TAKEN_DOWN];
    gQuestion = nil;
    return answer;
}

// Draws a question into a PNG at `path` without showing it, for a look by eye. Returns 0 if the file was written.
int so_question_picture(const char *title, const char *body, const char *yes, const char *no, const char *path) {
    __block int rc = -1;
    void (^draw)(void) = ^{
        SOQuestion *q = so_question(title, body, yes, no);
        NSView *v = q.alert.window.contentView;
        [v layoutSubtreeIfNeeded];
        NSBitmapImageRep *rep = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
        if (!rep) return;
        [v cacheDisplayInRect:v.bounds toBitmapImageRep:rep];
        NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        rc = [png writeToFile:[NSString stringWithUTF8String:path] atomically:YES] ? 0 : -2;
    };
    if (NSThread.isMainThread) draw(); else dispatch_sync(dispatch_get_main_queue(), draw);
    return rc;
}
#endif
