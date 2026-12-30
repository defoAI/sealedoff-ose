// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Opens the Mac's microphone, and starts the program that may.
//
// This is the half of the crate `listen-macos` that needs Apple's frameworks. Its functions run in two programs:
// `so_open_app` and `so_microphones` in SealedOff's app, `so_know_myself` and `so_listen` in the listener.
//
// How it works:
// 1. `so_open_app` starts the listener as macOS starts any app.
// 2. `so_listen` asks macOS for the microphone, and opens it (`so_open`).
// 3. An `SOEar` receives the sound and passes it on.
//
// Where it fits:
// - `host.rs` calls the functions for the app, `listen.rs` those for the listener. `lib.rs` declares them all.
#import <AVFoundation/AVFoundation.h>
#import <AppKit/AppKit.h>

// Starts the app at `path` with `argument`.
//
// macOS starts it like any app, so it counts as an app of its own: macOS asks the user in its name, and gives the
// microphone to it and not to SealedOff. macOS asks in `language`, which is stored as the language the user chose for
// that app.
void so_open_app(const char *path, const char *argument, const char *language) {
    @autoreleasepool {
        NSURL *app = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
        NSArray *speaks = @[ [NSString stringWithUTF8String:language] ];
        NSString *id = [NSBundle bundleWithURL:app].bundleIdentifier;
        if (id) {
            CFPreferencesSetAppValue(CFSTR("AppleLanguages"), (__bridge CFArrayRef)speaks, (__bridge CFStringRef)id);
            CFPreferencesAppSynchronize((__bridge CFStringRef)id);
        }
        NSWorkspaceOpenConfiguration *c = [NSWorkspaceOpenConfiguration configuration];
        c.arguments = @[ [NSString stringWithUTF8String:argument] ];
        c.createsNewApplicationInstance = YES;
        c.activates = NO;
        c.addsToRecentItems = NO;
        c.promptsUserIfNeeded = NO;
        [NSWorkspace.sharedWorkspace openApplicationAtURL:app
                                            configuration:c
                                        completionHandler:^(__unused NSRunningApplication *a, NSError *e) {
            if (e) fprintf(stderr, "SealedOff: the listener did not start: %ld\n", (long)e.code);
        }];
    }
}

// Returns the microphones that are built in or connected.
static NSArray<AVCaptureDevice *> *so_found_microphones(void) {
    return [AVCaptureDeviceDiscoverySession
               discoverySessionWithDeviceTypes:@[ AVCaptureDeviceTypeMicrophone, AVCaptureDeviceTypeExternal ]
                                     mediaType:AVMediaTypeAudio
                                      position:AVCaptureDevicePositionUnspecified].devices;
}

// Returns a list of the microphones, one on each line, as its id, a tab and its name. The one that the Mac uses comes
// first. This opens no microphone, and macOS asks the user nothing. The caller frees the text.
char *so_microphones(void) {
    @autoreleasepool {
        AVCaptureDevice *usual = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];
        NSMutableArray<AVCaptureDevice *> *all = [NSMutableArray array];
        if (usual) [all addObject:usual];
        for (AVCaptureDevice *d in so_found_microphones()) if (![d.uniqueID isEqual:usual.uniqueID]) [all addObject:d];
        NSMutableString *s = [NSMutableString string];
        // A line break or a tab in a name would break the list. In a name it becomes a space; a microphone with one in
        // its id is left out.
        NSCharacterSet *odd = NSCharacterSet.controlCharacterSet;
        for (AVCaptureDevice *d in all) {
            NSString *name = [[d.localizedName componentsSeparatedByCharactersInSet:odd] componentsJoinedByString:@" "];
            if ([d.uniqueID rangeOfCharacterFromSet:odd].length) continue;
            [s appendFormat:@"%@\t%@\n", d.uniqueID, name];
        }
        return strdup(s.UTF8String ?: "");
    }
}

// Looks up which app this is. The Mac's sound code asks for that later, and can crash if the sandbox hides the answer.
// Once it was asked for, macOS remembers it.
void so_know_myself(void) {
    @autoreleasepool {
        (void)NSBundle.mainBundle.bundleIdentifier;
        (void)NSBundle.mainBundle.infoDictionary;
    }
}

// Called with sound from the microphone.
typedef void (*SOSamples)(const int16_t *mono, size_t frames);
// Called with one of the numbers below.
typedef void (*SOSay)(uint8_t what);
// What happened to the microphone. The numbers are those of `says` in `lib.rs`; SO_FAILED has no name there.
enum { SO_OPEN = 1, SO_REFUSED = 2, SO_GONE = 3, SO_FAILED = 4 };

// An open microphone, and the functions that its sound and its news go to.
@interface SOEar : NSObject <AVCaptureAudioDataOutputSampleBufferDelegate>
@property AVCaptureSession *session;
@property SOSamples samples;
@property SOSay say;
// Whether the first sound has arrived, which is when the microphone counts as open.
@property BOOL open;
@end
@implementation SOEar
// Receives a piece of sound from macOS, and passes it on in small parts. The copy is wiped afterwards.
- (void)captureOutput:(AVCaptureOutput *)o didOutputSampleBuffer:(CMSampleBufferRef)b fromConnection:(AVCaptureConnection *)c {
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(b);
    if (!block) return;
    if (!self.open) {
        self.open = YES;
        self.say(SO_OPEN);
    }
    size_t all = CMBlockBufferGetDataLength(block);
    int16_t part[480];
    for (size_t at = 0; at + 2 <= all;) {
        size_t n = MIN(sizeof part, (all - at) & ~(size_t)1);
        if (CMBlockBufferCopyDataBytes(block, at, n, part) != kCMBlockBufferNoErr) break;
        self.samples(part, n / 2);
        at += n;
    }
    memset_s(part, sizeof part, 0, sizeof part);
}
@end

// The one open microphone, kept so that it stays open.
static SOEar *gEar;

// Opens the microphone with the id `which`, or the one that the Mac uses if `which` is empty. Reports through `say` if
// that fails, and also if the microphone disappears later.
static void so_open(NSString *which, SOSamples samples, SOSay say) {
    AVCaptureDevice *d = which.length ? [AVCaptureDevice deviceWithUniqueID:which] : [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];
    if (!d) return say(SO_GONE);
    SOEar *ear = [SOEar new];
    ear.samples = samples;
    ear.say = say;
    ear.session = [AVCaptureSession new];
    AVCaptureDeviceInput *in = [AVCaptureDeviceInput deviceInputWithDevice:d error:nil];
    AVCaptureAudioDataOutput *out = [AVCaptureAudioDataOutput new];
    // Whatever the microphone delivers, macOS converts it to one format: 48 kHz, one channel, 16-bit integers.
    out.audioSettings = @{
        AVFormatIDKey : @(kAudioFormatLinearPCM), AVSampleRateKey : @48000, AVNumberOfChannelsKey : @1,
        AVLinearPCMBitDepthKey : @16, AVLinearPCMIsFloatKey : @NO, AVLinearPCMIsBigEndianKey : @NO,
        AVLinearPCMIsNonInterleaved : @NO,
    };
    [out setSampleBufferDelegate:ear queue:dispatch_queue_create("so.ear", DISPATCH_QUEUE_SERIAL)];
    if (!in || ![ear.session canAddInput:in] || ![ear.session canAddOutput:out]) return say(SO_FAILED);
    [ear.session addInput:in];
    [ear.session addOutput:out];
    // Report when the microphone is unplugged, or recording fails.
    NSNotificationCenter *c = NSNotificationCenter.defaultCenter;
    [c addObserverForName:AVCaptureDeviceWasDisconnectedNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
        if ([[(AVCaptureDevice *)n.object uniqueID] isEqual:d.uniqueID]) say(SO_GONE);
    }];
    [c addObserverForName:AVCaptureSessionRuntimeErrorNotification object:ear.session queue:nil usingBlock:^(__unused NSNotification *n) {
        say(SO_FAILED);
    }];
    gEar = ear;
    [ear.session startRunning];
    if (!ear.session.running) say(SO_FAILED);
}

// Opens microphone `which` (NULL for the one that the Mac uses), and never returns. If macOS has not asked the user yet
// whether the listener may use the microphone, it does so first.
void so_listen(const char *which, SOSamples samples, SOSay say) {
    NSString *w = which ? [NSString stringWithUTF8String:which] : nil;
    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL yes) {
        dispatch_async(dispatch_get_main_queue(), ^{ yes ? so_open(w, samples, say) : say(SO_REFUSED); });
    }];
    [NSRunLoop.mainRunLoop addPort:[NSPort port] forMode:NSDefaultRunLoopMode];
    for (;;) @autoreleasepool { [NSRunLoop.mainRunLoop runUntilDate:NSDate.distantFuture]; }
}
