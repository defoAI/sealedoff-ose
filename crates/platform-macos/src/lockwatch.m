// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Reports the moments at which the Spaces that ask before they open must close (SE-4): the screen locks, the Mac goes
// to sleep, or the user switches to another account.
//
// The displays going dark alone is not one of them. Before the Mac sleeps, macOS waits for SealedOff's answer. The
// Spaces are therefore closed before the Mac sleeps, and not after it wakes.
//
// How it works:
// 1. so_lock_watch registers for all three. They arrive on queues of their own, because a run loop would need a main
//    thread that runs one, which a program without windows does not have.
// 2. For sleep, so_power calls Rust and then waits until so_sleep_may_proceed says that the Spaces are closed, but at
//    most 20 seconds.
//
// Where it fits:
// - lib.rs is the Rust half: watch_locks, sleep_may_proceed and screen_is_locked.
// - The app's engine/lock_guard.rs closes the Spaces, and control/serve.rs asks whether the screen is locked.

#import <AppKit/AppKit.h>
#import <IOKit/IOMessage.h>
#import <IOKit/pwr_mgt/IOPMLib.h>

// Reports one of the events below. Called on a background queue.
typedef void (*so_lock_cb)(int event);

// The events. on_event in lib.rs has the same numbers.
enum { SO_SCREEN_LOCKED = 1, SO_SYSTEM_SLEEP = 2, SO_SESSION_RESIGNED = 4 };

// The callback given to so_lock_watch, and the queue the notifications arrive on.
static so_lock_cb gCallback;
static NSOperationQueue *gQueue;
// The name of macOS's notification for a locked screen. Apple does not document it. Without it, a Space that asks
// before it opens would close when the Mac sleeps or the user switches accounts, but not when only the screen locks.
static NSString *gScreenLocked = @"com.apple.screenIsLocked";

// The connection for sleep. While it is open, macOS waits up to about 30 seconds for an answer before it sleeps.
static io_connect_t gRootPort;
static IONotificationPortRef gPowerPort;
static io_object_t gPowerNotifier;
// Signalled when the Spaces are closed and the Mac may sleep.
static dispatch_semaphore_t gSleepReady;

// Called by macOS before the Mac sleeps. It must answer with IOAllowPowerChange each time.
static void so_power(__unused void *ref, __unused io_service_t service, natural_t type, void *arg) {
    switch (type) {
    case kIOMessageCanSystemSleep:
        IOAllowPowerChange(gRootPort, (long)arg);
        break;
    case kIOMessageSystemWillSleep:
        while (dispatch_semaphore_wait(gSleepReady, DISPATCH_TIME_NOW) == 0) {} // a stale answer
        gCallback(SO_SYSTEM_SLEEP);
        dispatch_semaphore_wait(gSleepReady, dispatch_time(DISPATCH_TIME_NOW, 20 * NSEC_PER_SEC));
        IOAllowPowerChange(gRootPort, (long)arg);
        break;
    default:
        break;
    }
}

// Returns whether macOS waits for an answer before it sleeps. For tests.
int so_sleep_held(void) { return gRootPort != 0; }

// Lets the Mac sleep: the Spaces are closed.
void so_sleep_may_proceed(void) {
    if (gSleepReady) dispatch_semaphore_signal(gSleepReady);
}

// Starts watching, and calls `cb` for each event. Call it once.
void so_lock_watch(so_lock_cb cb) {
    gCallback = cb;
    gQueue = [NSOperationQueue new];
    gQueue.name = @"SealedOff lock watcher";
    // The screen locks.
    NSDistributedNotificationCenter *dist = [NSDistributedNotificationCenter defaultCenter];
    [dist addObserverForName:gScreenLocked object:nil queue:gQueue usingBlock:^(__unused NSNotification *n) {
        gCallback(SO_SCREEN_LOCKED);
    }];
    NSNotificationCenter *ws = [[NSWorkspace sharedWorkspace] notificationCenter];
    // The Mac goes to sleep.
    gSleepReady = dispatch_semaphore_create(0);
    gRootPort = IORegisterForSystemPower(NULL, &gPowerPort, so_power, &gPowerNotifier);
    if (gRootPort) {
        IONotificationPortSetDispatchQueue(gPowerPort, dispatch_queue_create("SealedOff sleep", DISPATCH_QUEUE_SERIAL));
    } else {
        // Without that connection the Spaces still close, but the Mac does not wait for it.
        [ws addObserverForName:NSWorkspaceWillSleepNotification object:nil queue:gQueue usingBlock:^(__unused NSNotification *n) {
            gCallback(SO_SYSTEM_SLEEP);
        }];
    }
    // The user switches to another account.
    [ws addObserverForName:NSWorkspaceSessionDidResignActiveNotification object:nil queue:gQueue usingBlock:^(__unused NSNotification *n) {
        gCallback(SO_SESSION_RESIGNED);
    }];
}

// Returns whether the screen is locked now, from macOS's own record of the session. Apple does not document the key.
// Without it the answer is always no, while the lock is still reported when it happens.
int so_screen_is_locked(void) {
    NSDictionary *s = CFBridgingRelease(CGSessionCopyCurrentDictionary());
    return [s[@"CGSSessionScreenIsLocked"] boolValue];
}

#ifdef SO_SELF_TEST
// Listens for a notification of this process alone in place of macOS's. Every program on the Mac receives the real one,
// and a SealedOff with open Spaces would close them. Call it before so_lock_watch.
void so_own_screen_lock_name(void) {
    gScreenLocked = [NSString stringWithFormat:@"com.defoai.sealedoff.test.screenIsLocked.%d", getpid()];
}

// Posts the notification that so_lock_watch listens for, as macOS does.
void so_post_screen_locked(void) {
    [[NSDistributedNotificationCenter defaultCenter] postNotificationName:gScreenLocked
                                                                   object:nil
                                                                 userInfo:nil
                                                       deliverImmediately:YES];
}
#endif
