// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Asks and tells the Mac what a Space that keeps running needs: SealedOff as a login item, a Mac that stays awake,
// power, and the end of the session.
//
// It also has two small questions of the same kind: how long the Mac has been idle, and whether another copy of
// SealedOff runs.
//
// Where it fits:
// - lib.rs is the Rust half: set_login_item, KeepAwake, on_power, session_ending, idle_seconds and other_copy_to_front.
// - The app uses most of them in crates/host/src/alwayson.rs, and other_copy_to_front in its engine/paths.rs.
//   crates/desktop-macos keeps the Mac awake while a Space listens to the microphone.

#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <IOKit/ps/IOPSKeys.h>
#import <IOKit/ps/IOPowerSources.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#import <ServiceManagement/ServiceManagement.h>
#include <stdatomic.h>
#include <stdint.h>

// Converts the login item's status: 0 not registered, 1 on, 2 waiting for the user's approval in System Settings, 3 not
// found.
static int status_code(SMAppServiceStatus s) {
    switch (s) {
        case SMAppServiceStatusEnabled: return 1;
        case SMAppServiceStatusRequiresApproval: return 2;
        case SMAppServiceStatusNotFound: return 3;
        default: return 0;
    }
}

// Returns whether this program runs from an app bundle. A development build does not, and can't be a login item.
static int bundled(void) {
    NSString *path = [[NSBundle mainBundle] bundlePath];
    return [path hasSuffix:@".app"] && [[NSBundle mainBundle] bundleIdentifier] != nil;
}

// Returns the login item's status, as status_code gives it; 3 also when there is no bundle.
int so_login_item_status(void) {
    if (!bundled()) return 3;
    return status_code([SMAppService mainAppService].status);
}

// Turns the login item on or off. Returns the new status, or -1 if macOS refused.
int so_login_item_set(int on) {
    if (!bundled()) return 3;
    SMAppService *s = [SMAppService mainAppService];
    NSError *e = nil;
    BOOL ok = on ? [s registerAndReturnError:&e] : [s unregisterAndReturnError:&e];
    // Registering it twice, or removing it twice, gives an error although the state is the wanted one.
    if (!ok && status_code(s.status) != (on ? 1 : 0) && !(on && s.status == SMAppServiceStatusRequiresApproval)) {
        NSLog(@"SealedOff: login item %@: %@", on ? @"on" : @"off", e);
        return -1;
    }
    return status_code(s.status);
}

// Keeps the Mac from going to sleep when it is idle, and with `display` the screen too. `reason` is what macOS shows
// for it. Returns a number for so_awake_release, or 0 if macOS refused.
uint32_t so_awake_hold(const char *reason, int display) {
    IOPMAssertionID id = kIOPMNullAssertionID;
    CFStringRef r = CFStringCreateWithCString(NULL, reason, kCFStringEncodingUTF8);
    IOReturn rc = IOPMAssertionCreateWithName(display ? kIOPMAssertPreventUserIdleDisplaySleep : kIOPMAssertPreventUserIdleSystemSleep, kIOPMAssertionLevelOn, r, &id);
    CFRelease(r);
    return rc == kIOReturnSuccess ? id : 0;
}

// Lets the Mac sleep again. 0 is ignored.
void so_awake_release(uint32_t id) {
    if (id != 0) IOPMAssertionRelease(id);
}

// Returns whether the Mac is plugged in.
int so_on_power(void) {
    CFTypeRef info = IOPSCopyPowerSourcesInfo();
    if (info == NULL) return 1;  // a Mac with no battery reports nothing: it is plugged in
    CFStringRef type = IOPSGetProvidingPowerSourceType(info);
    int ac = type == NULL || CFStringCompare(type, CFSTR(kIOPMACPowerKey), 0) == kCFCompareEqualTo;
    CFRelease(info);
    return ac;
}

// Returns the seconds since the keyboard, the pointer or another input device of the Mac was last used.
double so_idle_seconds(void) {
    return CGEventSourceSecondsSinceLastEventType(kCGEventSourceStateHIDSystemState, kCGAnyInputEventType);
}

// Brings another running copy of SealedOff to the front, wherever it was started from. Returns 0 if there is none.
int so_other_copy_to_front(void) {
    NSString *me = NSBundle.mainBundle.bundleIdentifier;
    if (!me) return 0;
    for (NSRunningApplication *a in [NSRunningApplication runningApplicationsWithBundleIdentifier:me])
        if (a.processIdentifier != getpid()) return [a activateWithOptions:NSApplicationActivateAllWindows];
    return 0;
}

// 1 once the user logs out, restarts or shuts down.
static atomic_int ending_ = 0;

// Starts watching for the end of the session. Later calls do nothing.
void so_watch_session_end(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        [[[NSWorkspace sharedWorkspace] notificationCenter]
            addObserverForName:NSWorkspaceWillPowerOffNotification
                        object:nil
                         queue:nil
                    usingBlock:^(NSNotification *__unused n) {
                        atomic_store(&ending_, 1);
                    }];
    });
}

// Returns whether the session is ending. Quitting must not wait for a question then.
int so_session_ending(void) {
    return atomic_load(&ending_);
}
