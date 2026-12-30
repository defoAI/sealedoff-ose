// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Draws the sections of the menu bar panel around the clipboard's card: the open Spaces, Start, Sound, USB, Activity,
// and the buttons at the bottom.
//
// Rust sends the whole content as JSON (Panel in panel.rs), with every word already in the user's language. This file
// draws it, and reports which button was pressed by that button's name, such as "open:<space>". It decides nothing.
// Every view that has a name is kept in c.parts under it, for the keyboard's place and for the tests.
//
// How it works:
// 1. so_more_build fills the panel from the JSON: so_first_build above the card, then one function for each section
//    below it. Each part that can change in place adds a block to c.updates.
// 2. so_card_more brings newer content. If its "shape" is the same, only the blocks in c.updates run, so no row moves
//    under the pointer. Otherwise the sections are built again.
// 3. A press goes through SOCard in card.m, which drops one that comes too early, and from there to Rust.
//
// Where it fits:
// - panel.rs is the Rust half. It describes the content, lists the names of the buttons and computes the shape.
// - card.m has the window itself and the clipboard's card. cardview.h is what the two files share.
// - What the panel says is decided in the app, in crates/host/src/menubar.

#import "cardview.h"

@implementation SOMoreButton
@end

// The switch, slider and rows can be reached with the Tab key, and take the first click although SealedOff is not in
// front.
@implementation SOSwitch
- (BOOL)acceptsFirstResponder { return self.enabled; }
- (BOOL)canBecomeKeyView { return self.enabled && !self.hidden; }
- (BOOL)acceptsFirstMouse:(NSEvent *)e { return YES; }
@end

// A whole row that acts as one button. Its texts and pictures are inside it and take no clicks themselves.
@interface SORow : SOMoreButton
// The pointer is over the row, which is then drawn slightly darker.
@property BOOL over;
@end
@implementation SORow
- (NSView *)hitTest:(NSPoint)p { return [super hitTest:p] ? self : nil; }
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    for (NSTrackingArea *a in self.trackingAreas.copy) if (a.owner == self) [self removeTrackingArea:a];
    [self addTrackingArea:[[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect owner:self userInfo:nil]];
}
- (void)mouseEntered:(NSEvent *)e { self.over = YES; self.needsDisplay = YES; }
- (void)mouseExited:(NSEvent *)e { self.over = NO; self.needsDisplay = YES; }
- (void)drawRect:(NSRect)r {
    if (!self.over && !self.highlighted) return;
    [[NSColor.labelColor colorWithAlphaComponent:self.highlighted ? .12 : .06] setFill];
    [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:7 yRadius:7] fill];
}
- (NSRect)focusRingMaskBounds { return self.bounds; }
- (void)drawFocusRingMask { [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:7 yRadius:7] fill]; }
@end

// A small drawing that VoiceOver skips: a Space's tile, its busy mark, its graph of the last minute, or a dot.
@interface SOMark : NSView
@property int kind; // 1 a tile, 2 the busy mark, 3 a graph, 4 a dot
@property NSColor *color;
// How many of the busy mark's five bars are filled.
@property int level;
// The graph's values, each 0 to 100.
@property NSArray *values;
@end
@implementation SOMark
- (BOOL)isAccessibilityElement { return NO; }
- (void)drawRect:(NSRect)r {
    NSRect b = self.bounds;
    [self.color setFill];
    if (self.kind == 1) [[NSBezierPath bezierPathWithRoundedRect:b xRadius:7 yRadius:7] fill];
    if (self.kind == 4) [[NSBezierPath bezierPathWithOvalInRect:b] fill];
    if (self.kind == 2)
        for (int i = 0; i < 5; i++) {
            [(i < self.level ? self.color : NSColor.quaternaryLabelColor) setFill];
            BOOL rtl = self.userInterfaceLayoutDirection == NSUserInterfaceLayoutDirectionRightToLeft;
            CGFloat x = rtl ? b.size.width - i * 6 - 4 : i * 6;
            [[NSBezierPath bezierPathWithRoundedRect:NSMakeRect(x, 0, 4, b.size.height) xRadius:1.5 yRadius:1.5] fill];
        }
    if (self.kind == 3) {
        NSUInteger n = self.values.count;
        CGFloat w = n ? b.size.width / n : 0;
        for (NSUInteger i = 0; i < n; i++) {
            CGFloat h = MAX(1, b.size.height * MIN(1, [self.values[i] doubleValue] / 100));
            NSRectFill(NSMakeRect(i * w, 0, MAX(1, w - 1), h));
        }
    }
}
@end

// The clip view of the list that scrolls. It is flipped, so that the list starts at its top.
@interface SOTopClip : NSClipView
@end
@implementation SOTopClip
- (BOOL)isFlipped { return YES; }
@end

@implementation SOVolume
- (BOOL)acceptsFirstResponder { return self.enabled; }
- (BOOL)canBecomeKeyView { return self.enabled && !self.hidden; }
- (BOOL)acceptsFirstMouse:(NSEvent *)e { return YES; }
// Follows a drag until the mouse button is released, and then reports the volume once more as final.
- (void)mouseDown:(NSEvent *)e {
    self.held = YES;
    [super mouseDown:e]; // returns when the mouse button is released
    self.held = NO;
    [(SOCard *)self.window volume:self over:YES];
}
@end

// Remembers `v` under the name `key`. Does nothing without a key.
static void so_keep(SOCard *c, NSString *key, NSView *v) { if (key) c.parts[key] = v; }

// Makes a text named `key`. It wraps at `width`; with a width of 0 it is one line, cut at its end.
static NSTextField *so_line(SOCard *c, NSString *key, NSString *s, CGFloat size, NSFontWeight weight, NSColor *color, CGFloat width) {
    NSTextField *l = so_words(s, [NSFont monospacedDigitSystemFontOfSize:size weight:weight], color);
    if (width > 0) l.preferredMaxLayoutWidth = width;
    else {
        l.maximumNumberOfLines = 1;
        l.lineBreakMode = NSLineBreakByTruncatingTail;
        l.allowsExpansionToolTips = YES; // a cut text is shown whole under the pointer
        [l setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow forOrientation:NSLayoutConstraintOrientationHorizontal];
    }
    so_keep(c, key, l);
    return l;
}
// Makes the small heading of a section.
static NSTextField *so_section(NSString *s) {
    return so_words(s, [NSFont systemFontOfSize:11 weight:NSFontWeightSemibold], NSColor.secondaryLabelColor);
}
// Makes the button named `key`. `quiet` gives it the small, plain style.
static SOMoreButton *so_more_button(SOCard *c, NSString *key, NSString *title, BOOL quiet) {
    SOMoreButton *b = [SOMoreButton buttonWithTitle:title target:c action:@selector(morePressed:)];
    b.key = key;
    b.keyEquivalent = @"";
    if (quiet) {
        b.bezelStyle = NSBezelStyleAccessoryBarAction;
        b.controlSize = NSControlSizeSmall;
        b.font = [NSFont systemFontOfSize:11];
    }
    so_keep(c, key, b);
    return b;
}
// Returns the SF Symbol `name` at `size` points.
static NSImage *so_glyph(NSString *name, CGFloat size) {
    return [[NSImage imageWithSystemSymbolName:name accessibilityDescription:nil]
        imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPointSize:size weight:NSFontWeightRegular]];
}
// Makes a mark of the given kind (see SOMark) and size.
static SOMark *so_drawn(int kind, NSColor *color, CGFloat w, CGFloat h) {
    SOMark *m = [SOMark new];
    m.kind = kind;
    m.color = color;
    [m.widthAnchor constraintEqualToConstant:w].active = YES;
    [m.heightAnchor constraintEqualToConstant:h].active = YES;
    return m;
}
// Puts views side by side, `width` wide; a width of 0 leaves the width open.
static NSStackView *so_across(NSArray *views, CGFloat width) {
    NSStackView *s = [NSStackView stackViewWithViews:views];
    s.spacing = 8;
    if (width > 0) [s.widthAnchor constraintEqualToConstant:width].active = YES;
    return s;
}
// Makes an empty view that takes the space left over in a row.
static NSView *so_filler(void) {
    NSView *v = [NSView new];
    [v setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
    return v;
}
// Puts buttons side by side, and continues on the next line when a line is full. A button wider than a whole line is
// cut, and shows its full title as a tooltip.
static NSStackView *so_flow(NSArray<NSButton *> *buttons, CGFloat width) {
    NSStackView *all = [NSStackView new];
    all.orientation = NSUserInterfaceLayoutOrientationVertical;
    all.alignment = NSLayoutAttributeLeading;
    all.spacing = 6;
    NSMutableArray<NSView *> *line = [NSMutableArray new];
    CGFloat used = 0;
    for (NSButton *b in buttons) {
        CGFloat w = b.fittingSize.width;
        if (line.count && used + 8 + w > width) {
            [all addArrangedSubview:so_across([line arrayByAddingObject:so_filler()], width)];
            [line removeAllObjects];
            used = 0;
        }
        if (w > width) {
            b.lineBreakMode = NSLineBreakByTruncatingTail;
            b.toolTip = b.title;
            [b setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow forOrientation:NSLayoutConstraintOrientationHorizontal];
        }
        used += (line.count ? 8 : 0) + w;
        [line addObject:b];
    }
    if (line.count) [all addArrangedSubview:so_across([line arrayByAddingObject:so_filler()], width)];
    return all;
}
// Puts one or two buttons beside each other at the same width. If a title needs more than half of `width`, the two are
// placed one under the other.
NSStackView *so_pair(NSArray<NSButton *> *two, CGFloat width) {
    NSStackView *s = [NSStackView stackViewWithViews:two];
    s.spacing = 8;
    BOOL high = NO;
    for (NSButton *b in two) high = high || (two.count > 1 && b.fittingSize.width > (width - 8) / 2);
    if (high) {
        s.orientation = NSUserInterfaceLayoutOrientationVertical;
        for (NSButton *b in two) {
            b.lineBreakMode = NSLineBreakByTruncatingTail;
            if (b.fittingSize.width > width) b.toolTip = b.title;
            [b.widthAnchor constraintEqualToConstant:width].active = YES;
        }
    } else {
        s.distribution = NSStackViewDistributionFillEqually;
    }
    [s.widthAnchor constraintEqualToConstant:width].active = YES;
    return s;
}
// Makes the thin line between two sections.
NSView *so_rule(void) {
    NSBox *b = [NSBox new];
    b.boxType = NSBoxSeparator;
    [b.widthAnchor constraintEqualToConstant:kWidth].active = YES;
    return b;
}

// Makes a Space's tile: its symbol on its colour, or on grey when the Space is not open.
static NSView *so_row_tile(NSDictionary *r, NSColor *color) {
    BOOL on = [r[@"on"] boolValue];
    SOMark *tile = so_drawn(1, color, 28, 28);
    NSImageView *symbol = [NSImageView new];
    symbol.image = [[NSImage imageWithSystemSymbolName:r[@"symbol"] accessibilityDescription:nil]
        imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPointSize:13 weight:NSFontWeightSemibold]];
    symbol.contentTintColor = on ? so_shade(@[ @1, @1, @1 ], @[ @.067, @.071, @.078 ]) : NSColor.whiteColor;
    symbol.accessibilityElement = NO;
    symbol.translatesAutoresizingMaskIntoConstraints = NO;
    [tile addSubview:symbol];
    [symbol.centerXAnchor constraintEqualToAnchor:tile.centerXAnchor].active = YES;
    [symbol.centerYAnchor constraintEqualToAnchor:tile.centerYAnchor].active = YES;
    return tile;
}

// Adds the volume slider under the row of a Space that is playing.
static SOVolume *so_row_volume(SOCard *c, NSStackView *list, NSString *id, NSDictionary *sound) {
    SOVolume *volume = [SOVolume sliderWithValue:[sound[@"volume"] doubleValue] minValue:0 maxValue:100 target:c action:@selector(volumeMoved:)];
    volume.key = [@"vol:" stringByAppendingString:id];
    volume.continuous = YES;
    volume.controlSize = NSControlSizeSmall;
    volume.accessibilityLabel = sound[@"volume_say"];
    [volume.widthAnchor constraintEqualToConstant:kWidth - 46].active = YES;
    so_keep(c, volume.key, volume);
    [list addArrangedSubview:so_across(@[ so_drawn(4, NSColor.clearColor, 32, 1), volume ], kWidth)];
    return volume;
}

// Adds what an expanded row shows: the Space's windows, its network, and its processor use with a graph. `i` is the
// row's index in the content, by which its update finds the new values.
static void so_row_more(SOCard *c, NSStackView *list, NSString *id, NSDictionary *more, NSColor *color, NSUInteger i) {
    NSStackView *in = [NSStackView new];
    in.orientation = NSUserInterfaceLayoutOrientationVertical;
    in.alignment = NSLayoutAttributeLeading;
    in.spacing = 5;
    CGFloat w = kWidth - 46;
    for (NSDictionary *win in more[@"windows"]) {
        SOMoreButton *wb = so_more_button(c, [NSString stringWithFormat:@"win:%@:%@", id, win[@"id"]], win[@"text"], YES);
        wb.lineBreakMode = NSLineBreakByTruncatingTail;
        [wb.widthAnchor constraintLessThanOrEqualToConstant:w].active = YES;
        [in addArrangedSubview:wb];
    }
    NSTextField *net = so_line(c, [@"net:" stringByAppendingString:id], more[@"net"], 11, NSFontWeightRegular, NSColor.labelColor, w);
    NSTextField *cpu = so_line(c, [@"cpu:" stringByAppendingString:id], more[@"cpu"], 11, NSFontWeightRegular, NSColor.labelColor, 0);
    SOMark *graph = so_drawn(3, color, 90, 16);
    graph.values = more[@"graph"];
    [in addArrangedSubview:net];
    [in addArrangedSubview:so_across(@[ cpu, so_filler(), graph ], w)];
    [in addArrangedSubview:so_more_button(c, [@"see:" stringByAppendingString:id], more[@"see"], YES)];
    [list addArrangedSubview:so_across(@[ so_drawn(4, NSColor.clearColor, 32, 1), in ], kWidth)];
    [c.updates addObject:^(NSDictionary *m) {
        NSDictionary *n = m[@"running"][@"rows"][i][@"more"];
        net.stringValue = n[@"net"];
        cpu.stringValue = n[@"cpu"];
        graph.values = n[@"graph"];
        graph.needsDisplay = YES;
    }];
}

// Adds the row of one Space to `list`: tile, name and state, then its buttons. `i` is the row's index in the content.
static void so_row(SOCard *c, NSStackView *list, NSDictionary *r, NSUInteger i) {
    NSString *id = r[@"id"];
    BOOL on = [r[@"on"] boolValue];
    NSColor *color = on ? so_shade(r[@"light"], r[@"dark"]) : NSColor.systemGrayColor;

    NSTextField *name = so_line(c, [@"name:" stringByAppendingString:id], r[@"name"], 13, NSFontWeightSemibold, NSColor.labelColor, 0);
    NSTextField *sub = so_line(c, [@"sub:" stringByAppendingString:id], r[@"sub"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, 0);
    name.accessibilityElement = sub.accessibilityElement = NO;
    // The row's button is made first, because the state under the name may use only the width that the button and the
    // marks leave. The state wraps to a second line where its words are long.
    SOMoreButton *act = nil;
    CGFloat room = kWidth - 10 - 28 - 8;
    if ([r[@"button"] length]) {
        act = so_more_button(c, r[@"button_key"], r[@"button"], YES);
        act.enabled = [r[@"enabled"] boolValue];
        act.accessibilityLabel = r[@"button_say"];
        [act.widthAnchor constraintGreaterThanOrEqualToConstant:52].active = YES;
        room -= MAX(52, act.fittingSize.width) + 8;
    }
    if ([r[@"sound"] isKindOfClass:NSDictionary.class]) room -= 26 + 8;
    if ([r[@"meter"] intValue] > 0) room -= 28 + 8;
    if ([r[@"expands"] boolValue]) room -= 12 + 8;
    sub.lineBreakMode = NSLineBreakByWordWrapping;
    sub.cell.truncatesLastVisibleLine = YES;
    sub.maximumNumberOfLines = 2;
    sub.preferredMaxLayoutWidth = MAX(80, room);
    // A Space that is not open has no state, and then no second line.
    sub.hidden = [r[@"sub"] length] == 0;
    NSStackView *words = [NSStackView stackViewWithViews:@[ name, sub ]];
    words.orientation = NSUserInterfaceLayoutOrientationVertical;
    words.alignment = NSLayoutAttributeLeading;
    words.spacing = 1;
    [words setHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];

    // What is inside the row: tile, texts, busy mark, and an arrow if the row expands.
    NSStackView *inside = so_across(@[ so_row_tile(r, color), words ], 0);
    SOMark *meter = nil;
    if ([r[@"meter"] intValue] > 0) {
        meter = so_drawn(2, color, 28, 10);
        meter.level = [r[@"meter"] intValue];
        [inside addArrangedSubview:meter];
    }
    if ([r[@"expands"] boolValue]) {
        NSImageView *chevron = [NSImageView new];
        chevron.image = [[NSImage imageWithSystemSymbolName:[r[@"more"] isKindOfClass:NSDictionary.class] ? @"chevron.down" : @"chevron.forward" accessibilityDescription:nil]
            imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPointSize:9 weight:NSFontWeightSemibold]];
        chevron.contentTintColor = NSColor.secondaryLabelColor;
        chevron.accessibilityElement = NO;
        [inside addArrangedSubview:chevron];
    }

    // The row itself, as one large button around all that.
    SORow *b = [SORow buttonWithTitle:@"" target:c action:@selector(morePressed:)];
    b.key = [@"go:" stringByAppendingString:id];
    b.bordered = NO;
    b.keyEquivalent = @"";
    b.focusRingType = NSFocusRingTypeExterior;
    b.enabled = [r[@"enabled"] boolValue];
    b.accessibilityLabel = r[@"say"];
    so_keep(c, b.key, b);
    inside.translatesAutoresizingMaskIntoConstraints = NO;
    [b addSubview:inside];
    [NSLayoutConstraint activateConstraints:@[
        [inside.leadingAnchor constraintEqualToAnchor:b.leadingAnchor constant:4],
        [inside.trailingAnchor constraintEqualToAnchor:b.trailingAnchor constant:-6],
        [inside.centerYAnchor constraintEqualToAnchor:b.centerYAnchor],
        [b.heightAnchor constraintGreaterThanOrEqualToConstant:38],
        [b.heightAnchor constraintGreaterThanOrEqualToAnchor:inside.heightAnchor constant:6],
    ]];
    [b setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
    [b setContentCompressionResistancePriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];

    // Beside the row: the speaker button, then Open or Start.
    NSMutableArray *across = [NSMutableArray arrayWithObject:b];
    NSDictionary *sound = [r[@"sound"] isKindOfClass:NSDictionary.class] ? r[@"sound"] : nil;
    if (sound) {
        SOMoreButton *speaker = so_more_button(c, [@"sound:" stringByAppendingString:id], @"", YES);
        speaker.image = so_glyph(sound[@"symbol"], 12);
        speaker.imagePosition = NSImageOnly;
        speaker.accessibilityLabel = speaker.toolTip = sound[@"say"];
        [speaker.widthAnchor constraintEqualToConstant:26].active = YES;
        [across addObject:speaker];
    }
    if (act) [across addObject:act];
    NSStackView *line = so_across(across, kWidth);
    line.spacing = sound ? 4 : 8;
    [list addArrangedSubview:line];

    // Under the row: the volume, a note about the last press, and the expanded part.
    SOVolume *volume = [sound[@"volume"] isKindOfClass:NSNumber.class] ? so_row_volume(c, list, id, sound) : nil;
    if ([r[@"note"] length])
        [list addArrangedSubview:so_across(@[ so_drawn(4, NSColor.clearColor, 32, 1), so_line(c, [@"note:" stringByAppendingString:id], r[@"note"], 11, NSFontWeightRegular, NSColor.labelColor, kWidth - 46) ], kWidth)];

    NSDictionary *more = [r[@"more"] isKindOfClass:NSDictionary.class] ? r[@"more"] : nil;
    if (more) so_row_more(c, list, id, more, color, i);

    // What changes in place. A slider that the user is moving keeps its value.
    [c.updates addObject:^(NSDictionary *m) {
        NSDictionary *n = m[@"running"][@"rows"][i];
        sub.stringValue = n[@"sub"];
        b.accessibilityLabel = n[@"say"];
        meter.level = [n[@"meter"] intValue];
        meter.needsDisplay = YES;
        if (volume && !volume.held) volume.integerValue = [n[@"sound"][@"volume"] integerValue];
    }];
}

// Makes a small label beside a name, such as "New", in white on the Mac's accent colour.
static NSView *so_badge(SOCard *c, NSString *key, NSString *s) {
    NSTextField *l = so_words(s, [NSFont systemFontOfSize:10 weight:NSFontWeightSemibold], NSColor.whiteColor);
    l.maximumNumberOfLines = 1;
    l.translatesAutoresizingMaskIntoConstraints = NO;
    NSView *v = [NSView new];
    v.wantsLayer = YES;
    v.layer.cornerRadius = 5;
    v.layer.backgroundColor = NSColor.controlAccentColor.CGColor;
    [v addSubview:l];
    [NSLayoutConstraint activateConstraints:@[
        [l.leadingAnchor constraintEqualToAnchor:v.leadingAnchor constant:5],
        [l.trailingAnchor constraintEqualToAnchor:v.trailingAnchor constant:-5],
        [l.topAnchor constraintEqualToAnchor:v.topAnchor constant:1],
        [l.bottomAnchor constraintEqualToAnchor:v.bottomAnchor constant:-1],
    ]];
    [v setContentHuggingPriority:NSLayoutPriorityRequired forOrientation:NSLayoutConstraintOrientationHorizontal];
    so_keep(c, key, l);
    return v;
}

// Adds rows that can ask something, for USB devices and the microphone: a name, a state, lines of text and buttons. The
// parts are named "<kind>:name:<id>", "<kind>:sub:<id>" and so on. Returns the text of each row's state by the row's
// id, so that the caller can update it.
static NSDictionary<NSString *, NSTextField *> *so_things(SOCard *c, NSStackView *to, NSString *kind, NSArray *rows) {
    NSMutableDictionary<NSString *, NSTextField *> *subs = [NSMutableDictionary new];
    for (NSDictionary *r in rows) {
        NSString *id = r[@"id"];
        NSString *(^of)(NSString *) = ^(NSString *what) { return [NSString stringWithFormat:@"%@:%@:%@", kind, what, id]; };
        if ([r[@"badge"] length]) {
            NSTextField *name = so_line(c, of(@"name"), r[@"name"], 13, NSFontWeightMedium, NSColor.labelColor, 0);
            [to addArrangedSubview:so_across(@[ name, so_badge(c, of(@"badge"), r[@"badge"]), so_filler() ], kWidth)];
        } else {
            [to addArrangedSubview:so_line(c, of(@"name"), r[@"name"], 13, NSFontWeightMedium, NSColor.labelColor, kWidth)];
        }
        if ([r[@"sub"] length]) {
            NSTextField *sub = so_line(c, of(@"sub"), r[@"sub"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, kWidth);
            [to addArrangedSubview:sub];
            subs[id] = sub;
        }
        [(NSArray *)r[@"body"] enumerateObjectsUsingBlock:^(NSString *line, NSUInteger i, __unused BOOL *stop) {
            [to addArrangedSubview:so_line(c, [NSString stringWithFormat:@"%@:body:%@:%lu", kind, id, (unsigned long)i], line, 11, NSFontWeightRegular, NSColor.labelColor, kWidth)];
        }];
        NSMutableArray *buttons = [NSMutableArray new];
        for (NSDictionary *b in r[@"buttons"]) {
            SOMoreButton *button = so_more_button(c, b[@"key"], b[@"title"], YES);
            button.enabled = [b[@"enabled"] boolValue];
            [buttons addObject:button];
        }
        // Answers stand side by side. A list to choose from, such as the Spaces a device could go to, stands one under
        // another.
        if ([r[@"list"] boolValue]) {
            for (NSView *b in buttons) [to addArrangedSubview:b];
        } else if (buttons.count) {
            [to addArrangedSubview:so_flow(buttons, kWidth)];
        }
        if ([r[@"note"] length]) [to addArrangedSubview:so_line(c, of(@"note"), r[@"note"], 11, NSFontWeightRegular, NSColor.systemOrangeColor, kWidth)];
        if (r != rows.lastObject && to.arrangedSubviews.count) [to setCustomSpacing:14 afterView:to.arrangedSubviews.lastObject];
    }
    return subs;
}

// Builds what is above the clipboard's card: SealedOff's name with how much is open, each Space that is open or
// starting, and who uses the microphone or asks to. The card comes below, so that no row moves under the pointer when
// something is copied.
static void so_first_build(SOCard *c, NSDictionary *m) {
    for (NSView *v in c.first.arrangedSubviews.copy) { [c.first removeArrangedSubview:v]; [v removeFromSuperview]; }
    NSDictionary *run = m[@"running"], *mic = m[@"microphone"];
    NSTextField *name = so_words(m[@"name"], [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold], NSColor.labelColor);
    NSTextField *status = so_line(c, @"status", m[@"status"], 12, NSFontWeightRegular, NSColor.secondaryLabelColor, 0);
    [name setContentCompressionResistancePriority:NSLayoutPriorityRequired forOrientation:NSLayoutConstraintOrientationHorizontal];
    [c.first addArrangedSubview:so_across(@[ name, so_filler(), status ], kWidth)];
    [c.updates addObject:^(NSDictionary *n) { status.stringValue = n[@"status"]; }];

    // The Spaces that are open or starting ("top"). The others are listed by so_running_build.
    NSStackView *tops = [NSStackView new];
    tops.orientation = NSUserInterfaceLayoutOrientationVertical;
    tops.alignment = NSLayoutAttributeLeading;
    tops.spacing = 2;
    [(NSArray *)run[@"rows"] enumerateObjectsUsingBlock:^(NSDictionary *r, NSUInteger i, __unused BOOL *stop) {
        if ([r[@"top"] boolValue]) so_row(c, tops, r, i);
    }];
    if (tops.arrangedSubviews.count) [c.first addArrangedSubview:tops];
    if ([run[@"empty"] length]) [c.first addArrangedSubview:so_line(c, @"empty", run[@"empty"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, kWidth)];

    // The microphone.
    NSArray *rows = mic[@"rows"];
    if (rows.count) {
        [c.first addArrangedSubview:so_rule()];
        NSDictionary<NSString *, NSTextField *> *subs = so_things(c, c.first, @"mic", rows);
        [c.updates addObject:^(NSDictionary *n) {
            for (NSDictionary *r in n[@"microphone"][@"rows"]) {
                NSTextField *sub = subs[r[@"id"]];
                if (![sub.stringValue isEqualToString:r[@"sub"]]) sub.stringValue = r[@"sub"];
            }
        }];
    }
    // A change of the microphone is announced once to VoiceOver.
    NSString *say = mic[@"say"];
    if (say.length && ![say isEqualToString:c.said])
        so_announce(say, NSAccessibilityPriorityHigh);
    c.said = say;
}

// Returns when the newest activity was, as text; or the text for no activity yet.
static NSString *so_last(NSDictionary *today) {
    if (![today[@"at"] isKindOfClass:NSNumber.class]) return today[@"none"];
    // The time is written in the language and region of the panel's words and on the user's 12 or 24 hour clock, always
    // with the digits 0 to 9.
    NSDateFormatter *clock = [NSDateFormatter new];
    clock.locale = [NSLocale localeWithLocaleIdentifier:[today[@"locale"] stringByAppendingString:@"@numbers=latn"]];
    [clock setLocalizedDateFormatFromTemplate:[today[@"hour24"] boolValue] ? @"Hmm" : @"hmm"];
    NSString *at = [clock stringFromDate:[NSDate dateWithTimeIntervalSince1970:[today[@"at"] doubleValue]]];
    return [today[@"last"] stringByReplacingOccurrencesOfString:@"{time}" withString:at];
}

// Gives a button that opens or closes what is below it an arrow for the direction.
static void so_opens(SOMoreButton *b, BOOL open) {
    b.image = [[NSImage imageWithSystemSymbolName:open ? @"chevron.up" : @"chevron.down" accessibilityDescription:nil]
        imageWithSymbolConfiguration:[NSImageSymbolConfiguration configurationWithPointSize:8 weight:NSFontWeightSemibold]];
    b.imagePosition = NSImageTrailing;
}

// Returns `v` if it is a dictionary, otherwise nil: a missing part of the JSON is null.
static NSDictionary *so_dict(id v) { return [v isKindOfClass:NSDictionary.class] ? v : nil; }

// Adds the button "Start a Space". While it is open, the Spaces that can be started go into `list`.
static void so_start_build(SOCard *c, NSStackView *list, NSDictionary *start) {
    BOOL open = [start[@"open"] boolValue];
    SOMoreButton *b = so_more_button(c, @"start", start[@"title"], ![start[@"primary"] boolValue]);
    if ([start[@"primary"] boolValue]) {
        b.controlSize = NSControlSizeLarge;
        b.bezelColor = NSColor.controlAccentColor;
        [b.widthAnchor constraintEqualToConstant:kWidth].active = YES;
    }
    so_opens(b, open);
    [b setAccessibilityExpanded:open];
    [c.more addArrangedSubview:b];
    for (NSDictionary *o in open ? start[@"list"] : @[]) {
        SOMoreButton *one = so_more_button(c, o[@"key"], o[@"title"], YES);
        one.enabled = [o[@"enabled"] boolValue];
        one.alignment = NSTextAlignmentNatural;
        one.lineBreakMode = NSLineBreakByTruncatingTail;
        if (one.fittingSize.width > kWidth) one.toolTip = one.title;
        [one.widthAnchor constraintEqualToConstant:kWidth].active = YES;
        [list addArrangedSubview:one];
    }
}

// Builds the part behind More: how busy the Mac is, "Stop all", and every Space that is not already above the card.
static void so_running_build(SOCard *c, NSStackView *list, NSDictionary *run) {
    NSTextField *title = so_section(run[@"title"]);
    so_keep(c, @"running", title);
    NSTextField *load = so_line(c, @"load", run[@"load"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, 0);
    [title setContentCompressionResistancePriority:NSLayoutPriorityRequired forOrientation:NSLayoutConstraintOrientationHorizontal];
    SOMoreButton *stop = [run[@"stop_all"] length] ? so_more_button(c, @"stop-all", run[@"stop_all"], YES) : nil;
    // How busy the Mac is stands beside the heading, or under it where the words are too long.
    BOOL beside = title.fittingSize.width + load.fittingSize.width + stop.fittingSize.width + 20 <= kWidth;
    NSStackView *head = so_across(beside ? @[ title, load, so_filler() ] : @[ title, so_filler() ], kWidth);
    head.spacing = 5;
    if (stop) [head addArrangedSubview:stop];
    [c.more addArrangedSubview:head];
    if (!beside) {
        [c.more setCustomSpacing:2 afterView:head];
        [c.more addArrangedSubview:load];
        [load.widthAnchor constraintLessThanOrEqualToConstant:kWidth].active = YES;
    }
    [c.updates addObject:^(NSDictionary *n) { load.stringValue = n[@"running"][@"load"]; }];
    [(NSArray *)run[@"rows"] enumerateObjectsUsingBlock:^(NSDictionary *r, NSUInteger i, __unused BOOL *stop) {
        if (![r[@"top"] boolValue]) so_row(c, list, r, i);
    }];
}

// Puts `list` into a view that scrolls. How high the view may be is set in -[SOCard fit].
static void so_scrolls(SOCard *c, NSStackView *list) {
    NSScrollView *sv = [NSScrollView new];
    sv.contentView = [SOTopClip new];
    sv.drawsBackground = NO;
    sv.hasVerticalScroller = YES;
    sv.autohidesScrollers = YES;
    sv.scrollerStyle = NSScrollerStyleOverlay;
    sv.documentView = list;
    [NSLayoutConstraint activateConstraints:@[
        [list.topAnchor constraintEqualToAnchor:sv.contentView.topAnchor],
        [list.leadingAnchor constraintEqualToAnchor:sv.contentView.leadingAnchor],
        [list.widthAnchor constraintEqualToConstant:kWidth],
        [sv.widthAnchor constraintEqualToConstant:kWidth],
    ]];
    c.rows = list;
    c.rowsHeight = [sv.heightAnchor constraintEqualToConstant:40];
    c.rowsHeight.active = YES;
    [c.more addArrangedSubview:sv];
}

// Adds the one switch for the sound of all Spaces, a line that explains its state, and a button beside that line.
static void so_sound_build(SOCard *c, NSDictionary *m, NSDictionary *all) {
    NSTextField *name = so_line(c, @"sound", all[@"title"], 13, NSFontWeightRegular, NSColor.labelColor, 0);
    name.accessibilityElement = NO;
    SOSwitch *sw = [SOSwitch new];
    sw.key = @"sound-toggle";
    sw.target = c;
    sw.action = @selector(switchPressed:);
    sw.controlSize = NSControlSizeSmall;
    sw.accessibilityLabel = all[@"title"];
    so_keep(c, sw.key, sw);
    NSStackView *top = so_across(@[ name, so_filler(), sw ], kWidth);
    [c.more addArrangedSubview:top];
    NSTextField *how = nil;
    if ([all[@"how"] length] || [all[@"undo"] length]) {
        [c.more setCustomSpacing:2 afterView:top];
        SOMoreButton *undo = [all[@"undo"] length] ? so_more_button(c, all[@"undo_key"], all[@"undo"], YES) : nil;
        CGFloat left = kWidth - (undo ? undo.fittingSize.width + 16 : 8);
        how = so_line(c, @"sound:how", all[@"how"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, left);
        NSStackView *under = so_across(@[ how, so_filler() ], kWidth);
        if (undo) [under addArrangedSubview:undo];
        [c.more addArrangedSubview:under];
    }
    void (^say)(NSDictionary *) = ^(NSDictionary *n) {
        how.stringValue = n[@"running"][@"sound"][@"how"];
        sw.state = [n[@"running"][@"sound"][@"on"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
    };
    say(m);
    [c.updates addObject:say];
}

// Adds the line that says which microphone the Spaces hear, and the button to choose another.
static void so_picker_build(SOCard *c, NSDictionary *picker) {
    NSDictionary<NSString *, NSTextField *> *subs;
    if ([picker[@"list"] boolValue] || [picker[@"note"] length] || [(NSArray *)picker[@"body"] count]) {
        // There is a list or a note to show, so it is drawn like any other row.
        subs = so_things(c, c.more, @"mic", @[ picker ]);
    } else {
        // Otherwise one line is enough: which microphone, and the button to change it.
        NSTextField *name = so_line(c, @"mic:name:which", picker[@"name"], 13, NSFontWeightRegular, NSColor.labelColor, 0);
        NSMutableArray *across = [NSMutableArray arrayWithObjects:name, so_filler(), nil];
        for (NSDictionary *b in picker[@"buttons"]) {
            SOMoreButton *button = so_more_button(c, b[@"key"], b[@"title"], YES);
            button.enabled = [b[@"enabled"] boolValue];
            [across addObject:button];
        }
        NSStackView *line = so_across(across, kWidth);
        [c.more addArrangedSubview:line];
        NSTextField *sub = so_line(c, @"mic:sub:which", picker[@"sub"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, kWidth);
        sub.hidden = [picker[@"sub"] length] == 0;
        if (!sub.hidden) [c.more setCustomSpacing:2 afterView:line];
        [c.more addArrangedSubview:sub];
        subs = @{ @"which" : sub };
    }
    [c.updates addObject:^(NSDictionary *n) {
        NSDictionary *r = n[@"microphone"][@"picker"];
        NSTextField *sub = subs[@"which"];
        if ([r isKindOfClass:NSDictionary.class] && ![sub.stringValue isEqualToString:r[@"sub"]]) sub.stringValue = r[@"sub"];
    }];
}

// Adds the USB section: the devices plugged into the Mac or, behind More, a line that there are none.
static void so_usb_build(SOCard *c, NSDictionary *devices) {
    if ([(NSArray *)devices[@"rows"] count] || [devices[@"empty"] length]) {
        [c.more addArrangedSubview:so_rule()];
        NSTextField *heading = so_section(devices[@"title"]);
        so_keep(c, @"devices", heading);
        [c.more addArrangedSubview:so_across(@[ heading, so_filler() ], kWidth)];
        if ([(NSArray *)devices[@"rows"] count]) so_things(c, c.more, @"dev", devices[@"rows"]);
        else [c.more addArrangedSubview:so_line(c, @"devices:empty", devices[@"empty"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, kWidth)];
    }
}

// Adds the Activity line: when something last happened, as a button that opens the list.
static void so_today_build(SOCard *c, NSDictionary *today) {
    [c.more addArrangedSubview:so_rule()];
    NSTextField *name = so_line(c, @"activity", today[@"title"], 13, NSFontWeightRegular, NSColor.labelColor, 0);
    SOMoreButton *last = so_more_button(c, @"today", so_last(today), YES);
    [c.more addArrangedSubview:so_across(@[ name, so_filler(), last ], kWidth)];
    [c.updates addObject:^(NSDictionary *n) {
        NSString *now = so_last(n[@"today"]);
        if (![last.title isEqualToString:now]) last.title = now;
    }];
}

// Adds the last lines: More, Open and Quit; or, after Quit was pressed, the question whether to quit. Returns whether
// the question is shown. `long_` says that the part behind More is open.
static BOOL so_foot_build(SOCard *c, NSDictionary *foot, BOOL long_) {
    NSDictionary *ask = [foot[@"ask"] isKindOfClass:NSDictionary.class] ? foot[@"ask"] : nil;
    NSArray *two;
    if (ask) {
        [c.more addArrangedSubview:so_line(c, @"ask", ask[@"title"], 13, NSFontWeightSemibold, NSColor.labelColor, kWidth)];
        if ([ask[@"body"] length]) [c.more addArrangedSubview:so_line(c, @"ask:body", ask[@"body"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, kWidth)];
        two = @[ so_more_button(c, @"quit-yes", ask[@"yes"], NO), so_more_button(c, @"quit-no", ask[@"no"], NO) ];
        so_announce(ask[@"title"], NSAccessibilityPriorityMedium);
    } else {
        // More opens the rest of the panel in place.
        SOMoreButton *rest = so_more_button(c, @"more", foot[@"more"], YES);
        so_opens(rest, long_);
        [rest setAccessibilityExpanded:long_];
        [c.more addArrangedSubview:so_across(@[ so_filler(), rest ], kWidth)];
        two = @[ so_more_button(c, @"open-app", foot[@"open"], NO), so_more_button(c, @"quit", foot[@"quit"], NO) ];
    }
    [c.more addArrangedSubview:so_pair(two, kWidth)];
    return ask != nil;
}

// Builds all sections of panel `c` from the content `m`, in place of those it has.
void so_more_build(SOCard *c, NSDictionary *m) {
    // Remember where the keyboard and the scrolled list were, then remove the old views.
    NSResponder *had = c.firstResponder;
    NSString *key = [had respondsToSelector:@selector(key)] ? [(id)had key] : nil;
    NSPoint at = c.rows ? c.rows.enclosingScrollView.contentView.bounds.origin : NSZeroPoint;
    for (NSView *v in c.more.arrangedSubviews.copy) { [c.more removeArrangedSubview:v]; [v removeFromSuperview]; }
    c.parts = [NSMutableDictionary new];
    c.updates = [NSMutableArray new];
    c.shape = m[@"shape"];
    c.rows = nil;
    c.rowsHeight = nil;
    so_first_build(c, m);

    NSDictionary *run = m[@"running"], *mic = m[@"microphone"];
    BOOL long_ = [m[@"more"] boolValue];
    // A line separates the sections from the card. Without a card there is none, since the sections belong together.
    if (!c.bare) [c.more addArrangedSubview:so_rule()];

    // The list that scrolls when the screen has no room for all of it: the Spaces to start, and behind More every Space
    // that is not open.
    NSStackView *list = [NSStackView new];
    list.orientation = NSUserInterfaceLayoutOrientationVertical;
    list.alignment = NSLayoutAttributeLeading;
    list.spacing = 2;
    list.translatesAutoresizingMaskIntoConstraints = NO;

    NSDictionary *start = so_dict(run[@"start"]);
    if (start) so_start_build(c, list, start);
    if (long_) so_running_build(c, list, run);
    if (list.arrangedSubviews.count) so_scrolls(c, list);
    if ([start[@"note"] length]) [c.more addArrangedSubview:so_line(c, @"start:note", start[@"note"], 11, NSFontWeightRegular, NSColor.labelColor, kWidth)];
    if ([run[@"work"] length]) {
        NSTextField *work = so_line(c, @"work", run[@"work"], 11, NSFontWeightRegular, NSColor.secondaryLabelColor, kWidth);
        [c.more addArrangedSubview:work];
        [c.updates addObject:^(NSDictionary *n) { work.stringValue = n[@"running"][@"work"]; }];
    }

    // Sound: one switch for all Spaces, and the microphone.
    NSDictionary *all = so_dict(run[@"sound"]), *picker = so_dict(mic[@"picker"]);
    if (all || picker) {
        if (c.more.arrangedSubviews.count) [c.more addArrangedSubview:so_rule()];
        NSTextField *heading = so_section(all ? all[@"heading"] : mic[@"title"]);
        so_keep(c, @"sound:heading", heading);
        [c.more addArrangedSubview:so_across(@[ heading, so_filler() ], kWidth)];
    }
    if (all) so_sound_build(c, m, all);
    if (picker) so_picker_build(c, picker);
    so_usb_build(c, so_dict(m[@"devices"]));
    if ([m[@"today"][@"title"] length]) so_today_build(c, m[@"today"]);

    // Updates: one line while an update waits for the user. It names no Space, and a press opens the page.
    if ([m[@"updates"] isKindOfClass:NSString.class] && [m[@"updates"] length]) {
        [c.more addArrangedSubview:so_rule()];
        SOMoreButton *updates = so_more_button(c, @"updates", m[@"updates"], YES);
        [c.more addArrangedSubview:so_across(@[ updates, so_filler() ], kWidth)];
    }

    [c.more addArrangedSubview:so_rule()];
    BOOL asks = so_foot_build(c, m[@"foot"], long_);

    // Rows have moved: presses are ignored for a moment (moreEarly in card.m).
    c.moreSince = NSProcessInfo.processInfo.systemUptime;
    [c recalculateKeyViewLoop];
    if (key) {
        // The keyboard returns to the button of the same name. If that is gone, it goes to Quit, or to No in the
        // question whether to quit.
        NSView *now = c.parts[key] ?: c.parts[asks ? @"quit-no" : @"quit"];
        if (now) [c makeFirstResponder:now];
    }
    [c layoutIfNeeded];
    if (c.rows) [list scrollPoint:at];
}

// Returns the JSON object in `json`, or nil if it is no object or NULL.
NSDictionary *so_parsed(const char *json) {
    id v = json ? [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)] options:0 error:NULL] : nil;
    return [v isKindOfClass:NSDictionary.class] ? v : nil;
}

// Shows newer content in the sections of card `id`, if that card is still open. The sections are built again only when
// their shape has changed, so that a new number moves nothing and the keyboard keeps its place. Any thread that holds
// nothing the main thread waits for.
void so_card_more(uint64_t id, const char *json) {
    so_main(^{
        SOCard *c = gCard;
        NSDictionary *m = so_parsed(json);
        if (!c || c.card != id || !c.more || !m) return;
        // While the user moves a slider, nothing is updated.
        for (NSView *v in c.parts.allValues) if ([v isKindOfClass:SOVolume.class] && ((SOVolume *)v).held) return;
        CGFloat was = NSHeight(c.frame);
        if ([c.shape isEqualToString:m[@"shape"]]) for (void (^f)(NSDictionary *) in c.updates) f(m);
        else so_more_build(c, m);
        [c fit];
        // A text that now takes another line has moved what is below it, too.
        if (NSHeight(c.frame) != was) c.moreSince = NSProcessInfo.processInfo.systemUptime;
    });
}

#ifdef SO_SELF_TEST
// For tests: what the sections show, and presses of their real buttons.

// Returns what a part shows: a switch's state, a slider's value, or its text.
static NSString *so_part_says(NSView *v) {
    if ([v isKindOfClass:SOSwitch.class]) return ((SOSwitch *)v).state == NSControlStateValueOn ? @"on" : @"off";
    if ([v isKindOfClass:SOVolume.class]) return [NSString stringWithFormat:@"%ld", (long)((SOVolume *)v).integerValue];
    NSString *title = @"";
    if ([v isKindOfClass:NSTextField.class]) return ((NSTextField *)v).stringValue;
    if ([v isKindOfClass:NSButton.class] && ![v isKindOfClass:SORow.class]) title = ((NSButton *)v).title;
    return title.length ? title : v.accessibilityLabel ?: @"";
}
// Returns the texts of the sections on the screen, by name, as JSON; NULL if there are none. The caller frees it.
char *so_more_seen(void) {
    __block char *out = NULL;
    so_main(^{
        SOCard *c = gCard;
        if (!c.more || !c.isVisible) return;
        NSMutableDictionary *d = [NSMutableDictionary new];
        [c.parts enumerateKeysAndObjectsUsingBlock:^(NSString *k, NSView *v, __unused BOOL *stop) {
            d[k] = so_part_says(v);
        }];
        NSData *j = [NSJSONSerialization dataWithJSONObject:d options:0 error:NULL];
        out = strndup(j.bytes, j.length);
    });
    return out;
}
// Presses the button or switch `key` as a user would. Returns 0 if it is not there, is disabled, or was pressed too
// early.
int so_more_press(const char *key) {
    __block int ok = 0;
    so_main(^{
        SOCard *c = gCard;
        SOMoreButton *b = (SOMoreButton *)c.parts[S(key)];
        if ([b isKindOfClass:SOSwitch.class]) {
            SOSwitch *s = (SOSwitch *)b;
            if (!s.enabled || c.moreEarly) return;
            s.state = s.state == NSControlStateValueOn ? NSControlStateValueOff : NSControlStateValueOn;
            [c switchPressed:s];
            ok = 1;
            return;
        }
        if (![b isKindOfClass:SOMoreButton.class] || !b.enabled || c.moreEarly) return;
        [b performClick:nil];
        ok = 1;
    });
    return ok;
}
// Moves the volume slider `key` to `to`, like a drag that ends there. Returns 0 if there is no such slider.
int so_more_slide(const char *key, int to) {
    __block int ok = 0;
    so_main(^{
        SOCard *c = gCard;
        SOVolume *v = (SOVolume *)c.parts[S(key)];
        if (![v isKindOfClass:SOVolume.class] || !v.enabled) return;
        v.integerValue = to;
        [v sendAction:v.action to:v.target];
        ok = 1;
    });
    return ok;
}
#endif
