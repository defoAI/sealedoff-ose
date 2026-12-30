// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Gives the menu bar icon a name for VoiceOver and a press without a mouse, and sets the direction of SealedOff's
// windows.
//
// The icon itself is drawn by the library the app uses for its menu bar. That library handles clicks of the mouse in a
// view of its own above the icon's button. This file reaches the button below it, which the keyboard and VoiceOver use.
//
// Where it fits:
// - tomac.rs calls so_icon_name, and language.rs calls so_right_to_left.
// - card.m opens the panel below the icon.

#import "cardview.h"

// Makes SealedOff's windows run right to left, for a language that does, whatever the Mac would choose. Call it before
// the app has a window; it lasts for this run. Apple does not document the two settings. Without them the windows run
// left to right.
void so_right_to_left(void) {
    [NSUserDefaults.standardUserDefaults registerDefaults:@{ @"AppleTextDirection" : @YES, @"NSForceRightToLeftWritingDirection" : @YES }];
}

// The callback for a press on the icon.
static void (*gIconPressed)(void);
// The target of the icon's button.
@interface SOIconPress : NSObject
@end
@implementation SOIconPress
- (void)press:(id)sender { if (gIconPressed) gIconPressed(); }
@end

// Returns the icon's button inside `v`, or nil.
static NSStatusBarButton *so_icon_in(NSView *v) {
    if ([v isKindOfClass:NSStatusBarButton.class]) return (NSStatusBarButton *)v;
    for (NSView *s in v.subviews) {
        NSStatusBarButton *b = so_icon_in(s);
        if (b) return b;
    }
    return nil;
}
// Names the icon `says` and sets its callback. Main thread only. Returns 0 if the icon was not found; it then only has
// no name. Its window is found by the name of its class, which Apple does not document.
int so_icon_name(const char *says, void (*pressed)(void)) {
    static SOIconPress *target;
    if (!target) target = [SOIconPress new];
    gIconPressed = pressed;
    for (NSWindow *w in NSApp.windows) {
        NSStatusBarButton *b = [w.className containsString:@"StatusBarWindow"] ? so_icon_in(w.contentView) : nil;
        if (!b) continue;
        b.accessibilityLabel = S(says);
        b.target = target;
        b.action = @selector(press:);
        return 1;
    }
    return 0;
}
