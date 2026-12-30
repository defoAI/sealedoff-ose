// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Shows the Mac's panels to choose files, and does what else SealedOff needs with files: the kind of place a path is
// in, the recovery key's page, printing, the text of a PDF, and the Bin.
//
// How it works:
// 1. The panels for the recovery key open on a USB stick if one is plugged in, and so_file_place says what kind of
//    place the user chose.
// 2. so_save_panel_as may show a panel for an assistant's request. so_save_panel_end takes that panel away from any
//    thread. gPanelEnds counts these calls, so that a panel asked for before the last of them is not shown.
// 3. so_key_page draws the recovery key's page for languages whose script needs the Mac's own fonts.
//
// Where it fits:
// - files.rs is the Rust half, and the only caller.
// - The app uses it for the recovery key (waysin.rs) and for Space files (spacefile.rs). waysin.rs also writes the
//   recovery key's page for all other languages, with the same layout.
// - The panels and printing run on the main thread, and the caller must be on it.

#import <AppKit/AppKit.h>
#import <CoreText/CoreText.h>
#import <DiskArbitration/DiskArbitration.h>
#import <PDFKit/PDFKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

// Returns a C string as an NSString; nil for NULL or an empty one.
static NSString *str(const char *s) { return s && *s ? [NSString stringWithUTF8String:s] : nil; }

// Returns whether `at` is on a mounted disk image. Such a volume is really on the disk that holds the image's file.
static BOOL is_image(NSURL *at) {
    NSURL *volume = nil;
    [at getResourceValue:&volume forKey:NSURLVolumeURLKey error:nil];
    DASessionRef s = volume ? DASessionCreate(NULL) : NULL;
    DADiskRef d = s ? DADiskCreateFromVolumePath(NULL, s, (__bridge CFURLRef)volume) : NULL;
    NSDictionary *say = d ? CFBridgingRelease(DADiskCopyDescription(d)) : nil;
    BOOL image = [say[(__bridge NSString *)kDADiskDescriptionDeviceProtocolKey] isEqual:@"Virtual Interface"] ||
                 [say[(__bridge NSString *)kDADiskDescriptionDeviceModelKey] isEqual:@"Disk Image"];
    if (d) CFRelease(d);
    if (s) CFRelease(s);
    return image;
}

// Returns the kind of place `url` is in: 1 a disk that can be taken out, 2 iCloud Drive, 3 this Mac, 4 a file server.
static int place_of(NSURL *url) {
    // If the file does not exist yet, its folder tells where it will be.
    NSURL *at = [NSFileManager.defaultManager fileExistsAtPath:url.path] ? url : url.URLByDeletingLastPathComponent;
    if ([NSFileManager.defaultManager isUbiquitousItemAtURL:at] ||
        [at.URLByResolvingSymlinksInPath.path containsString:@"/Library/Mobile Documents/"])
        return 2;
    NSNumber *local = nil, *internal = nil, *out = nil, *eject = nil;
    [at getResourceValue:&local forKey:NSURLVolumeIsLocalKey error:nil];
    [at getResourceValue:&internal forKey:NSURLVolumeIsInternalKey error:nil];
    [at getResourceValue:&out forKey:NSURLVolumeIsRemovableKey error:nil];
    [at getResourceValue:&eject forKey:NSURLVolumeIsEjectableKey error:nil];
    if (local && !local.boolValue) return 4;
    if ((internal ? !internal.boolValue : (out.boolValue && eject.boolValue)) && !is_image(at)) return 1;
    return 3;
}

// Returns the kind of place `path` is in, as place_of does, and sets `name` to the name of its disk or folder. The
// caller frees `name`.
int32_t so_file_place(const char *path, char **name) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithPath:str(path) ?: @"/"];
        int kind = place_of(url);
        NSURL *folder = url.URLByDeletingLastPathComponent;
        NSString *said = nil;
        [folder getResourceValue:&said forKey:kind == 1 ? NSURLVolumeLocalizedNameKey : NSURLLocalizedNameKey error:nil];
        if (name) *name = strdup((said ?: folder.lastPathComponent ?: @"").UTF8String);
        return kind;
    }
}

// Returns the first disk that can be taken out and written to, or nil. The panels open there.
static NSURL *stick(void) {
    NSArray *keys = @[ NSURLVolumeIsInternalKey, NSURLVolumeIsReadOnlyKey, NSURLVolumeIsBrowsableKey ];
    for (NSURL *v in [NSFileManager.defaultManager mountedVolumeURLsIncludingResourceValuesForKeys:keys
                                                                                          options:NSVolumeEnumerationSkipHiddenVolumes]) {
        NSNumber *ro = nil;
        [v getResourceValue:&ro forKey:NSURLVolumeIsReadOnlyKey error:nil];
        if (!ro.boolValue && place_of([v URLByAppendingPathComponent:@"x"]) == 1) return v;
    }
    return nil;
}

// Shows a panel and returns the path the user chose, or NULL if the user cancelled. The caller frees it, here and for
// each panel below.
static char *chosen(NSSavePanel *p) {
    [NSApp activateIgnoringOtherApps:YES];
    if ([p runModal] != NSModalResponseOK || !p.URL.isFileURL) return NULL;
    return strdup(p.URL.path.UTF8String);
}

// Asks where to save a PDF called `name`.
char *so_save_panel(const char *name, const char *message) {
    @autoreleasepool {
        NSSavePanel *p = [NSSavePanel savePanel];
        p.nameFieldStringValue = str(name) ?: @"";
        p.message = str(message) ?: @"";
        p.allowedContentTypes = @[ UTTypePDF ];
        p.canCreateDirectories = YES;
        NSURL *s = stick();
        if (s) p.directoryURL = s;
        return chosen(p);
    }
}

// Asks for a PDF or a text file.
char *so_open_panel(const char *message) {
    @autoreleasepool {
        NSOpenPanel *p = [NSOpenPanel openPanel];
        p.message = str(message) ?: @"";
        p.allowedContentTypes = @[ UTTypePDF, UTTypePlainText ];
        p.allowsMultipleSelection = NO;
        NSURL *s = stick();
        if (s) p.directoryURL = s;
        return chosen(p);
    }
}

// Returns the file type of an ending, such as that of a Space file, as the panels take it.
static NSArray<UTType *> *ending_types(const char *ending) {
    UTType *t = [UTType typeWithFilenameExtension:str(ending) ?: @""];
    return t ? @[ t ] : @[];
}

// The save panel shown for an assistant's request, or nil. Main thread only.
static NSSavePanel *gPanel;
// How often that panel was to be taken away so far.
static _Atomic uint32_t gPanelEnds;
// The value of gPanelEnds that the caller of the open panel read. Only a later end takes the panel away.
static uint32_t gPanelAsked;

// Cancels the panel if it was to be taken away since it was asked for.
static void panel_over(void) {
    if (gPanel && gPanelAsked != gPanelEnds) [gPanel cancel:nil];
}

// Returns how often the panel was to be taken away so far. Any thread.
uint32_t so_save_panel_ends(void) { return gPanelEnds; }

// Takes the panel away, if one is up. Any thread. An open panel runs the main thread's loop in a mode of its own, so
// the work is queued for that mode too.
void so_save_panel_end(void) {
    gPanelEnds++;
    CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{ panel_over(); });
    CFRunLoopPerformBlock(CFRunLoopGetMain(), (__bridge CFStringRef)NSModalPanelRunLoopMode, ^{ panel_over(); });
    CFRunLoopWakeUp(CFRunLoopGetMain());
}

// Asks where to save a file called `name` with the ending `ending`. With an `ends` of 0 or more, which is what
// so_save_panel_ends returned earlier, so_save_panel_end can take the panel away. With -1 it stays until the user
// answers.
char *so_save_panel_as(const char *name, const char *message, const char *ending, int64_t ends) {
    @autoreleasepool {
        NSSavePanel *p = [NSSavePanel savePanel];
        p.nameFieldStringValue = str(name) ?: @"";
        p.message = str(message) ?: @"";
        p.allowedContentTypes = ending_types(ending);
        p.canCreateDirectories = YES;
        if (ends >= 0) {
            gPanelAsked = (uint32_t)ends;
            gPanel = p;
            // An end that came before this point is noticed here; a later one finds the panel in gPanel.
            if (gPanelEnds != (uint32_t)ends) {
                gPanel = nil;
                return NULL;
            }
        }
        char *at = chosen(p);
        gPanel = nil;
        return at;
    }
}

// Asks for a file with the ending `ending`.
char *so_open_panel_for(const char *message, const char *ending) {
    @autoreleasepool {
        NSOpenPanel *p = [NSOpenPanel openPanel];
        p.message = str(message) ?: @"";
        p.allowedContentTypes = ending_types(ending);
        p.allowsMultipleSelection = NO;
        p.canChooseDirectories = NO;
        return chosen(p);
    }
}

// Asks for a folder.
char *so_open_folder(const char *message) {
    @autoreleasepool {
        NSOpenPanel *p = [NSOpenPanel openPanel];
        p.message = str(message) ?: @"";
        p.canChooseDirectories = YES;
        p.canChooseFiles = NO;
        p.allowsMultipleSelection = NO;
        return chosen(p);
    }
}

// Draws `s` across the page, wrapped, with its upper edge at `top`. Returns where the next text may start.
static CGFloat key_words(CGContextRef c, NSString *s, NSFont *font, NSString *language, BOOL rtl, CGFloat top) {
    CTWritingDirection way = rtl ? kCTWritingDirectionRightToLeft : kCTWritingDirectionLeftToRight;
    CTTextAlignment side = kCTTextAlignmentNatural;
    CTParagraphStyleSetting set[] = {
        { kCTParagraphStyleSpecifierBaseWritingDirection, sizeof way, &way },
        { kCTParagraphStyleSpecifierAlignment, sizeof side, &side },
    };
    CTParagraphStyleRef p = CTParagraphStyleCreate(set, 2);
    // The language chooses the shapes of the letters: some characters are drawn differently in Japanese and in Chinese.
    NSAttributedString *a = [[NSAttributedString alloc] initWithString:s attributes:@{
        (__bridge NSString *)kCTFontAttributeName : font,
        (__bridge NSString *)kCTParagraphStyleAttributeName : (__bridge id)p,
        (__bridge NSString *)kCTLanguageAttributeName : language,
    }];
    CFRelease(p);
    // Measure the text, then draw it into a box of that height.
    CTFramesetterRef set_ = CTFramesetterCreateWithAttributedString((__bridge CFAttributedStringRef)a);
    CGFloat high = ceil(CTFramesetterSuggestFrameSizeWithConstraints(set_, CFRangeMake(0, 0), NULL, CGSizeMake(468, CGFLOAT_MAX), NULL).height) + 1;
    CGPathRef box = CGPathCreateWithRect(CGRectMake(72, top - high, 468, high), NULL);
    CTFrameRef f = CTFramesetterCreateFrame(set_, CFRangeMake(0, 0), box, NULL);
    CTFrameDraw(f, c);
    CFRelease(f);
    CGPathRelease(box);
    CFRelease(set_);
    return top - high;
}

// Draws `s` on one line, starting at x, y.
static void key_part(CGContextRef c, NSString *s, NSFont *font, CGFloat x, CGFloat y) {
    NSAttributedString *a = [[NSAttributedString alloc] initWithString:s attributes:@{ (__bridge NSString *)kCTFontAttributeName : font }];
    CTLineRef l = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)a);
    CGContextSetTextPosition(c, x, y);
    CTLineDraw(l, c);
    CFRelease(l);
}

// Draws the recovery key's page as a PDF, for a language whose script is not in the fonts every PDF reader has. The
// Mac's fonts are put into the file. The key is at the same place in every language and always runs left to right.
// `notes` holds one line for each note. Returns `len` bytes, which the caller wipes and frees, or NULL.
uint8_t *so_key_page(const char *language, int32_t rtl, const char *title, const char *made, const char *key, const char *notes, uint64_t *len) {
    @autoreleasepool {
        NSString *said = str(title), *when = str(made), *all = str(key), *lang = str(language), *under = str(notes);
        // The texts and fonts. Without one of them there is no page.
        NSFont *plain = [NSFont fontWithName:@"Helvetica" size:11], *small = [NSFont fontWithName:@"Helvetica" size:10];
        NSFont *bold = [NSFont fontWithName:@"Helvetica-Bold" size:24];
        NSFont *big = [NSFont fontWithName:@"Courier-Bold" size:22], *line = [NSFont fontWithName:@"Courier-Bold" size:10];
        if (!said || !when || !all || !lang || !under || !plain || !small || !bold || !big || !line) return NULL;
        NSMutableData *data = [NSMutableData data];
        CGDataConsumerRef to = CGDataConsumerCreateWithCFData((__bridge CFMutableDataRef)data);
        // US Letter, the same as for the other languages. On A4 paper it is scaled to fit.
        CGRect page = CGRectMake(0, 0, 612, 792);
        CGContextRef c = to ? CGPDFContextCreate(to, &page, (__bridge CFDictionaryRef)@{ (__bridge NSString *)kCGPDFContextTitle : said }) : NULL;
        if (to) CGDataConsumerRelease(to);
        if (!c) return NULL;
        CGPDFContextBeginPage(c, NULL);
        CGContextSetTextMatrix(c, CGAffineTransformIdentity);
        // The title and the date.
        CGFloat y = key_words(c, said, bold, lang, rtl != 0, 728);
        key_words(c, when, plain, lang, rtl != 0, y - 2);
        // The key in groups with their numbers, three in a row.
        [[all componentsSeparatedByString:@"-"] enumerateObjectsUsingBlock:^(NSString *g, NSUInteger i, __unused BOOL *stop) {
            CGFloat x = 72 + 156 * (i % 3), at = 616 - 44.0 * (i / 3);
            key_part(c, [NSString stringWithFormat:@"%lu", (unsigned long)i + 1], small, x, at);
            key_part(c, g, big, x + 18, at);
        }];
        // The whole key once more on one line, then the notes.
        key_part(c, all, line, 72, 480);
        y = 452;
        for (NSString *n in [under componentsSeparatedByString:@"\n"]) y = key_words(c, n, plain, lang, rtl != 0, y) - 8;
        CGPDFContextEndPage(c);
        CGPDFContextClose(c);
        CGContextRelease(c);
        // Return a copy, and wipe the original, since it contains the key.
        uint8_t *out = malloc(data.length);
        if (!out) return NULL;
        memcpy(out, data.bytes, data.length);
        *len = data.length;
        memset_s(data.mutableBytes, data.length, 0, data.length);
        return out;
    }
}

// Shows the Mac's print panel for a PDF. Returns 1 if it was sent to a printer, 0 if the user cancelled or it failed.
int32_t so_print_pdf(const uint8_t *bytes, uint64_t len, const char *title) {
    @autoreleasepool {
        PDFDocument *d = [[PDFDocument alloc] initWithData:[NSData dataWithBytes:bytes length:len]];
        NSPrintOperation *op = [d printOperationForPrintInfo:[NSPrintInfo.sharedPrintInfo copy]
                                                 scalingMode:kPDFPrintPageScaleDownToFit
                                                  autoRotate:YES];
        if (!op) return 0;
        op.jobTitle = str(title) ?: @"";
        [NSApp activateIgnoringOtherApps:YES];
        return [op runOperation];
    }
}

// Returns the text of the first three pages of a PDF, or NULL if it is no PDF or is locked. Nothing in the file is run
// or fetched. The caller frees the text.
char *so_pdf_text(const uint8_t *bytes, uint64_t len) {
    @autoreleasepool {
        PDFDocument *d = [[PDFDocument alloc] initWithData:[NSData dataWithBytes:bytes length:len]];
        if (!d || d.isLocked) return NULL;
        NSMutableString *all = [NSMutableString string];
        for (NSUInteger i = 0; i < MIN(d.pageCount, 3u); i++) [all appendFormat:@"%@\n", [d pageAtIndex:i].string ?: @""];
        return strdup(all.UTF8String ?: "");
    }
}

// Moves a file or folder to the Bin, from where the user can put it back. Returns 0 if that failed.
int so_trash(const char *path) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
        return [NSFileManager.defaultManager trashItemAtURL:url resultingItemURL:nil error:nil] ? 1 : 0;
    }
}
