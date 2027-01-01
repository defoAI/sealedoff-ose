// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Makes sure that a yes was meant for the question that is asked.
//
// A question may come at a moment that another program chose, while the user types or clicks elsewhere. And another
// program can lay a window of its own over it, let the click through, and take it away as the mouse button goes down. So
// a press counts only if the question was up for a second, with no other program's window over it in all that time.
//
// How it works:
// 1. A timer looks ten times a second for windows over the question, also while an alert is modal.
// 2. Each time there is one, the second begins anew. so_ahead finds the windows in front of the question, and so_covers
//    decides which of them count.
// 3. While no press would count, the question's buttons are off. If a window is in the way, a line in the question says
//    so, with the name of its app.
// 4. The second also begins anew when a look comes late. Another program can stop this one for a while, and a window could have
//    come and gone meanwhile. A press is judged by when the mouse button moved, not by when this program got to hear it.
//
// Where it fits: used by question.m and alerts.m. guard.rs sets the words.

#import "guard.h"
#import "quiet.h"
#import <libproc.h>

// How long the question must have been in full view, in seconds, the shortest time between two looks
// and how much is added to it by chance, and the longest one that is not late.
static const NSTimeInterval kGuard = 1.0, kLook = 0.03, kLookMore = 0.1, kLate = 0.35;

// The only program whose windows may lie over a question: it draws the pointer. The question is above everything else that
// macOS shows. Other programs of macOS are not trusted here, because some run whatever script they are given.
static NSString *const kPointer = @"/System/Library/PrivateFrameworks/SkyLight.framework/Resources/WindowServer";

// What so_covers returns when no window is in the way, and when one is whose program is not known.
enum { SO_CLEAR = 0, SO_SOMEBODY = -1 };

// Returns where a path leads once its links are followed, or nil if it leads nowhere.
static NSString *so_real(const char *path) {
    char real[PATH_MAX];
    return realpath(path, real) ? @(real) : nil;
}

// Whether `path` is the program that draws the pointer. A framework's short path leads through links, and macOS names a
// program by the path without them, so where both lead is compared.
static BOOL so_is_pointer(NSString *path) {
    static NSString *pointer;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ pointer = so_real(kPointer.fileSystemRepresentation); });
    return pointer && path && [so_real(path.fileSystemRepresentation) isEqualToString:pointer];
}

// Returns the path of a program by its process id, or nil.
static NSString *so_path(pid_t pid) {
    char buf[PROC_PIDPATHINFO_MAXSIZE];
    return proc_pidpath(pid, buf, sizeof buf) > 0 ? @(buf) : nil;
}

// Returns the program of the first of `windows`, as the window server describes them, that lies over `frame` and belongs
// to neither this program nor the one that draws the pointer. Returns SO_CLEAR if there is none. `path` gives the path of
// a program by its process id.
static pid_t so_covers(NSArray<NSDictionary *> *windows, CGRect frame, pid_t me, NSString * (^path)(pid_t)) {
    for (NSDictionary *w in windows) {
        CGRect at = CGRectNull;
        NSDictionary *bounds = w[(id)kCGWindowBounds];
        if (!bounds || !CGRectMakeWithDictionaryRepresentation((CFDictionaryRef)bounds, &at)) return SO_SOMEBODY;
        CGRect both = CGRectIntersection(at, frame);
        if (CGRectIsNull(both) || CGRectIsEmpty(both)) continue;
        pid_t pid = [w[(id)kCGWindowOwnerPID] intValue];
        if (pid == me) continue;
        if (so_is_pointer(path(pid))) continue;
        return pid > 0 ? pid : SO_SOMEBODY;
    }
    return SO_CLEAR;
}

// Returns those of `windows`, which are all on the screen from front to back, that are in front of the question at `frame`
// of program `me`. Returns nil if the question is not among them.
//
// The question is not looked for by its number. macOS 27 puts an alert on the screen as another window, which is larger
// than the alert's own and has a number that AppKit does not tell. Asked for what is above a window that is not on the
// screen, it names every window there is, and then no yes would ever count. So the question is the window of this program
// that lies around `frame`, as high as only a question is. If there are several, it is the one furthest back, so that
// nothing between them is missed.
static NSArray<NSDictionary *> *so_ahead(NSArray<NSDictionary *> *windows, CGRect frame, pid_t me) {
    // Half a point less on each side, as the window server may round.
    CGRect inner = CGRectInset(frame, 0.5, 0.5);
    NSUInteger at = NSNotFound;
    for (NSUInteger i = 0; i < windows.count; i++) {
        NSDictionary *w = windows[i];
        CGRect has = CGRectNull;
        NSDictionary *bounds = w[(id)kCGWindowBounds];
        if ([w[(id)kCGWindowOwnerPID] intValue] != me || [w[(id)kCGWindowLayer] longLongValue] < SO_ASKING_LEVEL) continue;
        if (bounds && CGRectMakeWithDictionaryRepresentation((CFDictionaryRef)bounds, &has) && CGRectContainsRect(has, inner)) at = i;
    }
    return at == NSNotFound ? nil : [windows subarrayWithRange:NSMakeRange(0, at)];
}

// Returns the program whose window lies over the window `w` now, as so_covers does.
static pid_t so_covered(NSWindow *w) {
    if (gQuiet) return SO_CLEAR; // nothing is on the screen
    // Reading where windows are, without their titles or pictures, needs no permission.
    NSArray *all = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly, kCGNullWindowID));
    // The window server counts from the top of the first screen, AppKit from its bottom.
    CGRect f = NSRectToCGRect(w.frame);
    f.origin.y = NSMaxY(NSScreen.screens.firstObject.frame) - NSMaxY(w.frame);
    NSArray *above = all ? so_ahead(all, f, getpid()) : nil;
    if (!above) return SO_SOMEBODY;
    return so_covers(above, f, getpid(), ^NSString *(pid_t pid) { return so_path(pid); });
}

// Whether a look at `now` comes too long after the one before.
static BOOL so_late(NSTimeInterval before, NSTimeInterval now) { return now - before > kLate; }

// The line for a window in the way: of an app that is not known, and of one that is, with {app} for its name.
static NSString *gCovered = @"", *gCoveredBy = @"";

// Sets these lines, in the user's language. Any thread.
void so_guard_words(const char *covered, const char *by) {
    NSString *c = [NSString stringWithUTF8String:covered] ?: @"", *b = [NSString stringWithUTF8String:by] ?: @"";
    @synchronized(SOGuard.class) {
        gCovered = c;
        gCoveredBy = b;
    }
}

// Returns an app's name so that it can stand in a question. The app chose it, so it is kept short and on one line.
static NSString *so_short(NSString *name) {
    NSMutableCharacterSet *not = [NSMutableCharacterSet controlCharacterSet];
    [not formUnionWithCharacterSet:NSCharacterSet.newlineCharacterSet];
    NSString *one = [[name componentsSeparatedByCharactersInSet:not] componentsJoinedByString:@""];
    const NSUInteger most = 40;
    if (one.length <= most) return one;
    NSRange all = [one rangeOfComposedCharacterSequencesForRange:NSMakeRange(0, most)];
    return [[one substringWithRange:all] stringByAppendingString:@"…"];
}

// Returns what the question says about a window of program `pid` in the way.
static NSString *so_says(pid_t pid) {
    if (pid == SO_CLEAR) return @"";
    NSString *name = pid > 0 ? so_short([NSRunningApplication runningApplicationWithProcessIdentifier:pid].localizedName ?: @"") : @"";
    @synchronized(SOGuard.class) {
        return name.length ? [gCoveredBy stringByReplacingOccurrencesOfString:@"{app}" withString:name] : gCovered;
    }
}

NSTextField *so_guard_note(CGFloat width) {
    NSTextField *l = [NSTextField wrappingLabelWithString:@""];
    l.selectable = NO;
    l.font = [NSFont systemFontOfSize:NSFont.smallSystemFontSize];
    l.textColor = NSColor.secondaryLabelColor;
    l.preferredMaxLayoutWidth = width;
    // Room for three lines, which the longest language needs with a long name.
    l.maximumNumberOfLines = 3;
    l.stringValue = @"1\n2\n3";
    CGFloat height = ceil([l.cell cellSizeForBounds:NSMakeRect(0, 0, width, 1000)].height);
    l.stringValue = @"";
    l.frame = NSMakeRect(0, 0, width, height);
    l.translatesAutoresizingMaskIntoConstraints = NO;
    [l.widthAnchor constraintEqualToConstant:width].active = YES;
    [l.heightAnchor constraintEqualToConstant:height].active = YES;
    return l;
}

@interface SOGuard ()
@property(weak) NSWindow *window;
@property(strong) NSTimer *timer;
@property(strong) NSTextField *note;
@property(copy) void (^counts)(BOOL);
// Whether `counts` was last told that a press counts, and whose window was in the way at the last look.
@property BOOL open;
@property pid_t over;
// Whether a press has counted at any time so far.
@property BOOL opened;
// Keeps macOS from slowing this program's timers down while the question is up. The user may be in another app, and each
// look that came late would begin the second anew.
@property(strong) id<NSObject> awake;
// When the question was last not known to be in full view, and when that was last looked at, in seconds since the Mac
// started.
@property NSTimeInterval since;
@property NSTimeInterval looked;
// When the event happened that was the newest one at the last look.
@property NSTimeInterval seen;
@end

@implementation SOGuard
- (instancetype)initWithWindow:(NSWindow *)w note:(NSTextField *)note counts:(void (^)(BOOL))counts {
    if (!(self = [super init])) return nil;
    _window = w;
    _note = note;
    _counts = [counts copy];
    _awake = [NSProcessInfo.processInfo
        beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical
                          reason:@"A question waits for its answer"];
    _counts(NO);
    _since = _looked = NSProcessInfo.processInfo.systemUptime;
    [self next];
    return self;
}
// Looks again soon, but not at a time that another program can work out, and show its window in between.
- (void)next {
    __weak SOGuard *me = self;
    NSTimeInterval in = kLook + kLookMore * arc4random_uniform(1000) / 1000;
    self.timer = [NSTimer timerWithTimeInterval:in repeats:NO block:^(NSTimer *t) {
        SOGuard *g = me;
        if (!g.timer) return;
        [g look];
        [g tell];
        [g next];
    }];
    // An alert runs its own mode of the run loop, which is one of the common ones.
    [NSRunLoop.mainRunLoop addTimer:self.timer forMode:NSRunLoopCommonModes];
}
- (BOOL)look {
    NSWindow *w = self.window;
    NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
    // AppKit gives a modal window a level of its own when it shows it.
    if (w && w.level < SO_ASKING_LEVEL) w.level = SO_ASKING_LEVEL;
    pid_t over = w ? so_covered(w) : SO_SOMEBODY;
    BOOL late = so_late(self.looked, now), open = over == SO_CLEAR;
    if (over != self.over) {
        self.over = over;
        self.note.stringValue = w ? so_says(over) : @"";
        // Once for each window that comes, or two programs could go on covering each other.
        if (!open) [w orderFrontRegardless];
    }
    self.looked = now;
    self.seen = NSApp.currentEvent.timestamp;
    if (late || !open) self.since = now;
    return open;
}
// Says whether a press counts now, if that has changed.
- (void)tell {
    BOOL open = self.looked - self.since >= kGuard;
    if (open == self.open) return;
    self.open = open;
    if (open) self.opened = YES;
    self.counts(open);
}
- (BOOL)never { return !self.opened && self.over != SO_CLEAR; }
- (BOOL)ready {
    NSTimeInterval seen = self.seen;
    BOOL open = [self look];
    // A click or a key counts from when it happened. A press by VoiceOver is no event: the newest one is then an old one,
    // which was there at the look before too.
    NSTimeInterval pressed = NSProcessInfo.processInfo.systemUptime;
    NSEvent *e = NSApp.currentEvent;
    if (e.timestamp > 0 && e.timestamp != seen) pressed = MIN(pressed, e.timestamp);
    if (open && pressed - self.since >= kGuard) return YES;
    // For the Mac's log: without it, nobody could tell later why a press did nothing.
    NSLog(@"SealedOff: a press on a question did not count: %@", open ? @"it was not in view for long enough" : @"a window lay over it");
    // The buttons go off, so that the user sees that it has to be pressed again.
    self.since = self.looked;
    [self tell];
    return NO;
}
- (void)dealloc { [self stop]; }
- (void)stop {
    if (_awake) [NSProcessInfo.processInfo endActivity:_awake];
    _awake = nil;
    [self.timer invalidate];
    self.timer = nil;
}
@end

#ifdef SO_SELF_TEST
// Tries so_covers on made-up windows, and on the program that draws the pointer on this Mac. Returns 0 if each is judged as it should be, or the number of the first that is not.
int so_guard_check(void) {
    NSDictionary * (^at)(CGFloat, int) = ^(CGFloat x, int pid) {
        CGRect r = CGRectMake(x, 100, 300, 200);
        return @{ (id)kCGWindowBounds : CFBridgingRelease(CGRectCreateDictionaryRepresentation(r)), (id)kCGWindowOwnerPID : @(pid) };
    };
    NSString * (^path)(pid_t) = ^NSString *(pid_t pid) {
        return @{ @2 : so_real(kPointer.fileSystemRepresentation) ?: @"", @6 : kPointer, @5 : @"/System/Library/Frameworks/Ruby.framework/Versions/2.6/usr/bin/ruby", @3 : @"/Applications/Other.app/x", @4 : @"/tmp/System/x" }[@(pid)];
    };
    CGRect q = CGRectMake(200, 150, 400, 300);
    BOOL (^over)(NSArray *) = ^BOOL(NSArray *all) { return so_covers(all, q, 1, path) != SO_CLEAR; };
    if (over(@[])) return 1;
    if (over(@[ at(200, 1) ])) return 2;               // its own
    if (over(@[ at(200, 2) ])) return 3;               // the pointer's
    if (!over(@[ at(200, 5) ])) return 10;             // a program of macOS that runs scripts
    if (so_late(5, 5.1) || !so_late(5, 6)) return 11;  // a look in time, and one after a pause
    if (!over(@[ at(200, 3) ])) return 4;              // another app's
    if (over(@[ at(900, 3) ])) return 5;               // another app's, beside it
    if (!over(@[ at(200, 4) ])) return 6;              // one that only looks like macOS's
    if (!over(@[ at(200, 9) ])) return 7;              // one that has no path
    if (!over(@[ at(900, 3), at(200, 3) ])) return 8;  // the second of two
    if (!over(@[ @{ (id)kCGWindowOwnerPID : @3 } ])) return 9; // one that can't be read
    if (over(@[ at(200, 6) ])) return 12;              // the pointer's, by the path with links in it
    if (so_covers(@[ at(200, 3) ], q, 1, path) != 3) return 13; // whose window it is
    // The program as macOS itself names it. If a new macOS moves it, this fails, and not every question of the app.
    pid_t all[8192], pointer = 0;
    int many = proc_listallpids(all, sizeof all);
    for (int i = 0; i < many && !pointer; i++)
        if ([so_path(all[i]).lastPathComponent isEqualToString:@"WindowServer"]) pointer = all[i];
    if (!pointer) return 14;
    NSString * (^real)(pid_t) = ^NSString *(pid_t pid) { return so_path(pid); };
    if (so_covers(@[ at(200, pointer) ], q, getpid(), real) != SO_CLEAR) return 15;
    if (so_covers(@[ at(200, 1) ], q, getpid(), real) != 1) return 16; // another program of macOS
    // Which windows are in front of the question, and that those behind it don't count.
    NSDictionary * (^mine)(CGFloat, int, long long) = ^(CGFloat more, int pid, long long layer) {
        CGRect r = CGRectInset(q, -more, -more);
        return @{ (id)kCGWindowBounds : CFBridgingRelease(CGRectCreateDictionaryRepresentation(r)), (id)kCGWindowOwnerPID : @(pid), (id)kCGWindowLayer : @(layer) };
    };
    NSDictionary *ask = mine(75, 1, SO_ASKING_LEVEL), *page = mine(75, 1, 0), *other = at(200, 3);
    if (so_ahead(@[ ask, other, page ], q, 1).count != 0) return 19;         // all else is behind it
    if (so_ahead(@[ other, ask, at(200, 4) ], q, 1).count != 1) return 20;   // one is in front
    if (so_ahead(@[ ask, other, mine(0, 1, SO_ASKING_LEVEL) ], q, 1).count != 2) return 21; // between two of its own
    if (so_ahead(@[ other, page ], q, 1)) return 22;                         // the question is not there
    if (so_ahead(@[ mine(75, 3, SO_ASKING_LEVEL) ], q, 1)) return 23;        // another program's, in its place
    if (so_ahead(@[ mine(-20, 1, SO_ASKING_LEVEL) ], q, 1)) return 24;       // a smaller one of its own
    // The words, and a name that tries to be more than a name.
    so_guard_words("covered", "covered by {app}");
    if (![so_says(SO_CLEAR) isEqualToString:@""] || ![so_says(SO_SOMEBODY) isEqualToString:@"covered"]) return 17;
    if (![so_short(@"a\nb") isEqualToString:@"ab"] || so_short([@"" stringByPaddingToLength:90 withString:@"x" startingAtIndex:0]).length != 41) return 18;
    return 0;
}
#endif
