// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Posts notifications on the Mac, and reports when the user clicks one.
//
// Each notification has an identifier chosen by the caller. A new one replaces an older one with the same identifier,
// and a click is reported with it. macOS shows notifications only for a program in an app bundle. In a development
// build outside a bundle nothing is posted, and the caller is told so.
//
// How it works:
// 1. so_notify asks macOS for permission. macOS asks the user the first time only.
// 2. With permission it posts the notification; without, the callback gets 2.
// 3. SONotifyDelegate passes a click on, and the callback gets 1.
//
// Where it fits:
// - lib.rs is the Rust half (notify and on_notification). The app calls it from crates/host/src/notify.rs.

#import "quiet.h"
#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>

// Reports what became of a notification. code: 1 the user clicked it, 2 it could not be shown, because notifications
// are off for SealedOff or macOS refused it.
typedef void (*so_notify_cb)(int code, const char *identifier);

// Receives what macOS says about SealedOff's notifications.
@interface SONotifyDelegate : NSObject <UNUserNotificationCenterDelegate>
@property(nonatomic) so_notify_cb cb;
@end

@implementation SONotifyDelegate
// Shows the banner even while SealedOff is the app in front.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
    completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionSound);
}
// Reports a click on the notification or on its button. Dismissing it is not reported.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completionHandler {
    if (self.cb && ([response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier] ||
                    [response.actionIdentifier isEqualToString:@"open"])) {
        self.cb(1, response.notification.request.identifier.UTF8String);
    }
    completionHandler();
}
@end

// The one delegate, made with the first notification.
static SONotifyDelegate *delegate_ = nil;

// Posts a notification. `action` is the title of its one button, which does the same as a click; empty for no button.
// Returns 1 if macOS was asked to show it, 0 if it can't be shown here at all.
int so_notify(const char *identifier, const char *title, const char *body, const char *action, so_notify_cb cb) {
    if (gQuiet) return 0;
    // Outside an app bundle the notification centre would raise an exception.
    NSString *bundle = [[NSBundle mainBundle] bundlePath];
    if (![bundle hasSuffix:@".app"] || [[NSBundle mainBundle] bundleIdentifier] == nil) {
        return 0;
    }
    @try {
        UNUserNotificationCenter *center = [UNUserNotificationCenter currentNotificationCenter];
        if (delegate_ == nil) {
            delegate_ = [SONotifyDelegate new];
            center.delegate = delegate_;
        }
        delegate_.cb = cb;
        NSString *i = [NSString stringWithUTF8String:identifier];
        NSString *t = [NSString stringWithUTF8String:title];
        NSString *b = [NSString stringWithUTF8String:body];
        NSString *a = [NSString stringWithUTF8String:action];
        // A button belongs to a category, which is registered before the notification that uses it.
        if (a.length > 0) {
            UNNotificationAction *open =
                [UNNotificationAction actionWithIdentifier:@"open"
                                                     title:a
                                                   options:UNNotificationActionOptionForeground];
            [center setNotificationCategories:[NSSet
                setWithObject:[UNNotificationCategory categoryWithIdentifier:@"ready"
                                                                     actions:@[ open ]
                                                           intentIdentifiers:@[]
                                                                     options:0]]];
        }
        // Ask for permission, then post. The answer comes later, on another thread.
        [center requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound)
                              completionHandler:^(BOOL granted, NSError *_Nullable __unused error) {
            if (!granted) {
                if (cb) cb(2, i.UTF8String);
                return;
            }
            UNMutableNotificationContent *c = [UNMutableNotificationContent new];
            c.title = t;
            c.body = b;
            if (a.length > 0) c.categoryIdentifier = @"ready";
            c.sound = [UNNotificationSound defaultSound];
            UNNotificationRequest *r = [UNNotificationRequest requestWithIdentifier:i content:c trigger:nil];
            [center addNotificationRequest:r withCompletionHandler:^(NSError *e) {
                if (e != nil && cb) cb(2, i.UTF8String);
            }];
        }];
        return 1;
    } @catch (NSException *e) {
        return 0;
    }
}
