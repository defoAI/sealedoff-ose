// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Reads the Mac's clipboard, and writes a Space's text to it so that SealedOff can recognise and remove that text later
// (PO-10).
//
// SealedOff's own text carries a mark: the name of a data type that no other program uses. macOS lets any program read
// the type names without asking the user, so the mark can be checked without reading what is on the clipboard. Only
// text with the mark is ever cleared.
//
// How it works:
// 1. so_pb_put writes the text with its mark, and returns the change count of the clipboard at that moment.
// 2. so_pb_is_ours compares both. so_pb_clear removes the text if both still match.
// 3. so_pb_clear_left removes a text left by a SealedOff that ended without clearing.
//
// Where it fits:
// - clipboard.rs is the Rust half, and the only caller.
// - crates/desktop-macos/src/to_mac.rs decides when a text is written and cleared.

#import <AppKit/AppKit.h>
#include <os/lock.h>
#include <libproc.h>

#ifdef SO_SELF_TEST
// The name of a clipboard for tests, so that no test touches the user's; nil for the Mac's own.
static NSString *gBoard;
void so_pb_use(const char *name) { gBoard = name ? [NSString stringWithUTF8String:name] : nil; }
// Returns the clipboard in use.
static NSPasteboard *so_board(void) {
    return gBoard ? [NSPasteboard pasteboardWithName:gBoard] : NSPasteboard.generalPasteboard;
}
#else
static NSPasteboard *so_board(void) { return NSPasteboard.generalPasteboard; }
#endif

// Returns the lock that every use of the clipboard holds. macOS gives all threads the same clipboard object, and two
// threads in it at once can crash the app: its list of types is freed by one while the other reads it.
static NSRecursiveLock *so_board_lock(void) {
    static NSRecursiveLock *lock;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ lock = [NSRecursiveLock new]; });
    return lock;
}
// Called when a variable made by SO_BOARD_HELD goes out of scope.
static void so_unlock(NSRecursiveLock *__strong *lock) { [*lock unlock]; }
// Holds the lock until the end of the block this stands in.
#define SO_BOARD_HELD \
    __attribute__((cleanup(so_unlock), unused)) NSRecursiveLock *held = so_board_lock(); \
    [held lock]

// Returns how often the clipboard has changed. This is called often, by threads that may not wait. Another thread may
// hold the lock for seconds, while it reads a text from another app or from the user's phone. The last known count is
// returned then.
int64_t so_wh_pasteboard_count(void) {
    static int64_t last;
    static BOOL known;
    static os_unfair_lock kept = OS_UNFAIR_LOCK_INIT;
    @autoreleasepool {
        NSRecursiveLock *lock = so_board_lock();
        BOOL held = [lock tryLock];
        if (!held) {
            os_unfair_lock_lock(&kept);
            BOOL ok = known;
            int64_t was = last;
            os_unfair_lock_unlock(&kept);
            if (ok) return was;
            [lock lock];
        }
        int64_t now = so_board().changeCount;
        os_unfair_lock_lock(&kept);
        last = now;
        known = YES;
        os_unfair_lock_unlock(&kept);
        [lock unlock];
        return now;
    }
}

// Returns the clipboard's text, or NULL if there is none. The caller wipes and frees it.
char *so_wh_pasteboard_text(void) {
    @autoreleasepool {
        SO_BOARD_HELD;
        NSString *t = [so_board() stringForType:NSPasteboardTypeString];
        return t ? strdup(t.UTF8String) : NULL;
    }
}

// The mark is a type name: this prefix, the process ID, a dot and a random number. It says nothing about the Space. The
// prefix must not change, because a new version clears by it what an older one left behind.
static NSString *const kMark = @"com.sealedoff.from-a-space.";
// Returns the mark with the number `n` for this process.
static NSString *so_mark(uint64_t n) {
    return [NSString stringWithFormat:@"%@%d.%016llx", kMark, getpid(), n];
}

// Writes `len` bytes of UTF-8 with the mark `n`. The text stays on this Mac and is not sent to the user's other
// devices. Returns the clipboard's change count, or -1 if nothing was written.
int64_t so_pb_put(const uint8_t *text, uint64_t len, uint64_t n) {
    @autoreleasepool {
        NSString *s = [[NSString alloc] initWithBytes:text length:len encoding:NSUTF8StringEncoding];
        if (!s) return -1;
        SO_BOARD_HELD;
        NSPasteboard *pb = so_board();
        NSPasteboardItem *item = [NSPasteboardItem new];
        if (![item setString:s forType:NSPasteboardTypeString]) return -1;
        // The first two types ask clipboard managers not to keep the text (nspasteboard.org). They are a request, not a
        // lock.
        for (NSString *t in @[ @"org.nspasteboard.ConcealedType", @"org.nspasteboard.TransientType", so_mark(n) ])
            [item setData:[NSData data] forType:t];
        NSInteger count = [pb prepareForNewContentsWithOptions:NSPasteboardContentsCurrentHostOnly];
        // If only a part was written, it is removed, unless another program has copied something in the meantime.
        if (![pb writeObjects:@[ item ]]) {
            // Half of it must not stay, unless someone else copied in that moment.
            if (pb.changeCount == count) [pb clearContents];
            return -1;
        }
        return pb.changeCount == count ? count : -1;
    }
}

// Returns whether the clipboard still holds the text written with mark `n` at change count `count`.
int so_pb_is_ours(int64_t count, uint64_t n) {
    @autoreleasepool {
        SO_BOARD_HELD;
        NSPasteboard *pb = so_board();
        return pb.changeCount == count && [pb.types containsObject:so_mark(n)];
    }
}

// Returns whether the clipboard holds a text written with mark `n`, whatever its change count.
int so_pb_has_mark(uint64_t n) {
    @autoreleasepool {
        SO_BOARD_HELD;
        return [so_board().types containsObject:so_mark(n)];
    }
}

// Clears that text. Returns the new change count, or -1 if something else is on the clipboard, which then stays.
int64_t so_pb_clear(int64_t count, uint64_t n) {
    @autoreleasepool {
        SO_BOARD_HELD;
        return so_pb_is_ours(count, n) ? [so_board() clearContents] : -1;
    }
}

// Returns whether the clipboard holds text, by its type names alone.
int so_pb_has_text(void) {
    @autoreleasepool {
        SO_BOARD_HELD;
        return [so_board() availableTypeFromArray:@[ NSPasteboardTypeString ]] != nil;
    }
}

// Returns whether process `pid` is a SealedOff. The number alone may belong to another program by now.
static BOOL so_is_sealedoff(pid_t pid) {
    char name[2 * MAXCOMLEN + 1] = {0};
    return pid > 0 && proc_name(pid, name, sizeof name) > 0 && strncasecmp(name, "sealedoff", 9) == 0;
}

// Clears a text that an earlier run of SealedOff left behind. Returns 1 if it did. Called at the start.
int so_pb_clear_left(void) {
    @autoreleasepool {
        SO_BOARD_HELD;
        NSPasteboard *pb = so_board();
        for (NSString *t in pb.types) {
            if (![t hasPrefix:kMark]) continue;
            pid_t pid = [t substringFromIndex:kMark.length].intValue;
            // Another SealedOff that still runs clears its own text.
            if (pid != getpid() && so_is_sealedoff(pid)) return 0;
            [pb clearContents];
            return 1;
        }
        return 0;
    }
}
