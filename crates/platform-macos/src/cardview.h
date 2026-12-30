// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Declares what card.m and panel.m share: the window under the menu bar icon, its buttons, and the helpers that each of
// the two files offers the other.
//
// Where it fits:
// - card.m makes the window and the clipboard's card, and drops presses that come too early.
// - panel.m fills the sections around the card.
// - statusicon.m uses the helper S from here.

#import <AppKit/AppKit.h>

// The width of the panel's content, and the space left and right of a copied text, in points.
static const CGFloat kWidth = 312, kInset = 4;
// How many lines of a copied text are visible at once. A longer text scrolls.
static const int kInView = 6;

// A button of the panel. The Tab key reaches it, and its first click counts although SealedOff is not in front.
@interface SOCardButton : NSButton
@end

// A button of the sections around the card. `key` is the name it is known by, such as "open:<space>" (see Panel in
// panel.rs).
@interface SOMoreButton : SOCardButton
@property NSString *key;
@end

// A switch with such a name. The panel has one, for the sound of all Spaces.
@interface SOSwitch : NSSwitch
@property NSString *key;
@end

// A Space's volume slider with such a name. It reports each step while it moves, and once more when it is released.
@interface SOVolume : NSSlider
@property NSString *key;
// The user is dragging the slider.
@property BOOL held;
@end

// Has VoiceOver read `what` aloud once.
void so_announce(NSString *what, NSAccessibilityPriorityLevel how);

// The window under the menu bar icon: the line, or the panel with the clipboard's card and the sections around it.
// There is at most one, gCard. New content for the card replaces the window; new content for the sections is put into
// it.
@interface SOCard : NSPanel
// The number Rust gave this card. Presses are reported with it.
@property uint64_t card;
// 1 the line, 2 a question about a text, 3 a message. The same numbers as so_card.kind in card.m.
@property int kind;
@property BOOL byItself; // the panel opened without the user asking, so a press is dropped for longer
// When the window appeared, in seconds since the Mac started.
@property NSTimeInterval since;
// The copied text: its view, the view it scrolls in, the text itself, and whether dots are shown in its place.
@property NSTextView *words;
@property NSScrollView *scroll;
@property NSString *text;
@property BOOL dots;
// The card's buttons: yes, no, show or hide the text, and the action beside the note.
@property NSButton *yes, *no, *eye, *newer;
// The card's texts: what is asked, a note that may come later, and the title.
@property NSTextField *body, *note, *heading;
// Everything in the window from top to bottom, and the row of the note.
@property NSStackView *stack, *noteRow;
// The height of the copied text's view.
@property NSLayoutConstraint *height;
// The words of the button that shows or hides the text, and what VoiceOver says while the text is hidden.
@property NSString *show, *hide, *hiddenLabel;
@property NSTextField *under; // the line below the text: what of it is not visible at once
// Where the window hangs: its top and right edge, and the greatest height the screen has room for.
@property CGFloat top, right, room;
// The sections below the card.
@property NSStackView *more;
@property NSStackView *first; // above the card: the open Spaces and the microphone
@property BOOL bare;          // nothing is copied, so the card is left out
// What was last announced about the microphone, so that it is announced only once.
@property NSString *said;
// The shape of the sections as they are drawn (Panel::shape in panel.rs).
@property NSString *shape;
// Every named view of the sections, by its name.
@property NSMutableDictionary<NSString *, NSView *> *parts;
// What brings each part of the sections up to date in place, given the new content.
@property NSMutableArray<void (^)(NSDictionary *)> *updates;
// The list that scrolls, and the height of the view it scrolls in; nil when no list is shown.
@property NSView *rows;
@property NSLayoutConstraint *rowsHeight;
// When rows last moved. A press soon after that is dropped.
@property NSTimeInterval moreSince;
// Reports the volume of `v`; `over` says that the user has let go of it.
- (void)volume:(SOVolume *)v over:(BOOL)over;
// Reports a press of the switch, or puts the switch back if the press came too early.
- (void)switchPressed:(SOSwitch *)s;
// Sets the window's size to its content and the screen, and keeps its top right corner in place.
- (void)fit;
// Returns whether a press now is too early to count.
- (BOOL)moreEarly;
@end

// The window that is open, or nil. Main thread only.
extern SOCard *gCard;

// Returns a C string as an NSString; "" for NULL.
static inline NSString *S(const char *s) { return s ? [NSString stringWithUTF8String:s] : @""; }

// In card.m.
NSColor *so_shade(NSArray *light, NSArray *dark);
NSTextField *so_words(NSString *s, NSFont *f, NSColor *c);
void so_main(void (^f)(void));

// In panel.m.
NSView *so_rule(void);
NSStackView *so_pair(NSArray<NSButton *> *two, CGFloat width);
NSDictionary *so_parsed(const char *json);
void so_more_build(SOCard *c, NSDictionary *m);
