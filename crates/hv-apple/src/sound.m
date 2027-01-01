// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// The Objective-C half of a Linux Space's sound card: it moves bytes and keeps the time.
//
// The card is a custom virtio device (new in macOS 27) that Linux's own `virtio_snd` driver takes for a sound card.
// This file passes each buffer that the guest lends to the Rust half, `sound.rs`, and calls it every 5 ms while sound
// runs. What the bytes mean is decided there and in `crates/sound`.
//
// How it works:
// 1. `so_snd_attach` adds the card to a VM's configuration.
// 2. When the guest puts buffers into a queue, `drain:` hands each one to `so_snd_take`.
// 3. While an app plays or listens, a timer calls `so_snd_tick`, which moves the sound on. Rust tells after each call
//    whether the timer must go on.
// 4. Rust reads and writes a buffer with `so_snd_read` and `so_snd_write`, and gives it back to the guest with
//    `so_snd_return`.
//
// Everything runs on the device's own queue, except `so_snd_attach` and `so_snd_release`.
//
// Where it fits:
// - Used only by `sound.rs`; `ffi.h` declares the functions of both halves.

#import <Foundation/Foundation.h>
#import <Virtualization/Virtualization.h>
#include "ffi.h"

// The number of virtio queues of the card, the timer's interval in milliseconds, and the most buffers taken from the
// guest before the timer gets its turn.
enum {
    kQueues = 4,
    kTickMs = 5,
    // Buffers taken from the Space before the clock gets its turn.
    kPerTurn = 64,
};

// The sound card of one VM. `card` is the Rust half, which this object owns until `so_snd_release`. `timer` is nil
// while the clock stands still. `paused` is set while the VM is paused.
@interface SOSoundCard : NSObject <VZCustomVirtioDeviceConfigurationDelegate, VZCustomVirtioDeviceDelegate>
@property (nonatomic) void *card;
@property (nonatomic, strong) dispatch_queue_t queue;
@property (nonatomic, strong) dispatch_source_t timer;
@property (nonatomic) BOOL paused;
@end

@implementation SOSoundCard
// Makes this object the delegate of the device that the framework has made.
- (void)customVirtioConfiguration:(VZCustomVirtioDeviceConfiguration *)configuration
                  didCreateDevice:(VZCustomVirtioDevice *)device {
    device.delegate = self;
}

// Starts or stops the timer. While the VM is paused the timer stays off, whatever is asked for.
- (void)clock:(BOOL)on {
    if (on && !self.paused) {
        if (self.timer) return;
        self.timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, DISPATCH_TIMER_STRICT, self.queue);
        dispatch_source_set_timer(self.timer, DISPATCH_TIME_NOW, kTickMs * NSEC_PER_MSEC, NSEC_PER_MSEC / 4);
        // After each step Rust says whether the clock must go on.
        __weak SOSoundCard *me = self;
        dispatch_source_set_event_handler(self.timer, ^{
            SOSoundCard *s = me;
            if (s.card && s.timer) [s clock:so_snd_tick(s.card) != 0];
        });
        dispatch_resume(self.timer);
    } else if (self.timer) {
        dispatch_source_cancel(self.timer);
        self.timer = nil;
    }
}

// Hands the buffers in `queue` to Rust, at most `kPerTurn` of them, and then sets the clock as Rust asks.
- (void)drain:(VZVirtioQueue *)queue {
    if (!self.card || queue.queueIndex >= kQueues) return;
    // -1 means that no buffer has been handed over yet, so the clock is left as it is.
    int runs = -1;
    for (int i = 0; i < kPerTurn; i++) {
        VZVirtioQueueElement *e = [queue nextElement];
        if (!e) {
            if (runs >= 0) [self clock:runs != 0];
            return;
        }
        runs = so_snd_take(self.card, queue.queueIndex, (__bridge_retained void *)e);
    }
    [self clock:runs != 0];
    // There may be more. The rest is taken in a new block, so that a guest that never stops sending delays the clock by
    // one turn at most.
    __weak SOSoundCard *me = self;
    dispatch_async(self.queue, ^{ [me drain:queue]; });
}

// Called when the guest has put buffers into `queue`.
- (void)customVirtioDevice:(VZCustomVirtioDevice *)device didReceiveNotificationForQueue:(VZVirtioQueue *)queue {
    [self drain:queue];
}
// Called when the guest's driver is ready. Linux lends the buffers for the card's own messages before that, and sends
// no notice of them, so every queue is looked at once.
- (void)customVirtioDeviceDidAcceptDriverOk:(VZCustomVirtioDevice *)device {
    for (uint16_t q = 0; q < kQueues; q++) {
        VZVirtioQueue *queue = [device queueAtIndex:q];
        if (queue) [self drain:queue];
    }
}
// Stops the clock and gives every buffer back to the guest.
- (void)forget {
    [self clock:NO];
    if (self.card) so_snd_reset(self.card);
}
// The guest resets the card, or the VM stops: nothing of the old state is kept.
- (void)customVirtioDeviceWillReset:(VZCustomVirtioDevice *)device {
    [self forget];
}
- (void)customVirtioDeviceWillStop:(VZCustomVirtioDevice *)device {
    [self forget];
}
// A paused VM hears and plays nothing. When it goes on, the clock starts again, and stops at its first step if nothing
// runs.
- (void)customVirtioDeviceWillPause:(VZCustomVirtioDevice *)device {
    self.paused = YES;
    [self clock:NO];
}
- (void)customVirtioDeviceWillResume:(VZCustomVirtioDevice *)device {
    self.paused = NO;
    [self clock:YES];
}
// For a pause to the disk. The buffers that the Space lent go back to it, and what each stream was
// doing is saved.
- (NSData *)customVirtioDeviceSaveStateForRestore:(VZCustomVirtioDevice *)device {
    uint8_t b[512];
    size_t n = self.card ? so_snd_save(self.card, b, sizeof b) : 0;
    return [NSData dataWithBytes:b length:n];
}
- (BOOL)customVirtioDeviceShouldRestore:(VZCustomVirtioDevice *)device saveState:(NSData *)state {
    self.paused = YES;
    return self.card && so_snd_restore(self.card, state.bytes, state.length);
}
@end

// Returns how many bytes of the buffer `e` can still be read.
size_t so_snd_readable(void *e) {
    return ((__bridge VZVirtioQueueElement *)e).readBuffersAvailableByteCount;
}
// Returns how many bytes can still be written to the buffer `e`.
size_t so_snd_writable(void *e) {
    return ((__bridge VZVirtioQueueElement *)e).writeBuffersAvailableByteCount;
}
// Reads exactly the next `n` bytes of the buffer `e`. Returns 0 if that fails.
int so_snd_read(void *e, void *into, size_t n) {
    return [(__bridge VZVirtioQueueElement *)e readBytesIntoBuffer:into exactLength:n error:nil];
}
// Writes exactly `n` bytes to the buffer `e`, after those already written. Returns 0 if that fails.
int so_snd_write(void *e, const void *from, size_t n) {
    return [(__bridge VZVirtioQueueElement *)e writeBuffer:(void *)from exactLength:n error:nil];
}
// Gives the buffer `e` back to the guest. It must not be used again.
void so_snd_return(void *e) {
    [(__bridge_transfer VZVirtioQueueElement *)e returnToQueue];
}

// Adds the card to a VZVirtualMachineConfiguration. `config` is the card's configuration space, which the guest reads.
// Returns a handle that also owns `card`; `so_snd_release` ends both.
void *so_snd_attach(void *configuration, void *card, const void *config, size_t config_len) {
    VZVirtualMachineConfiguration *vm = (__bridge VZVirtualMachineConfiguration *)configuration;
    SOSoundCard *s = [SOSoundCard new];
    s.card = card;
    s.queue = dispatch_queue_create("sealedoff.sound-card",
        dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0));
    VZCustomVirtioDeviceConfiguration *d = [VZCustomVirtioDeviceConfiguration new];
    d.deviceID = 25;      // virtio's sound device
    d.PCIClassID = 0x04;  // multimedia
    d.PCISubclassID = 0x01;
    d.virtioQueueCount = kQueues;
    d.supportsSaveRestore = YES;
    d.deviceSpecificConfiguration = [[VZVirtioDeviceSpecificConfiguration alloc]
        initWithConfigurationData:[NSData dataWithBytes:config length:config_len]];
    d.provider = [[VZCustomVirtioDeviceDelegateProvider alloc] initWithDeviceQueue:s.queue delegate:s];
    vm.customVirtioDevices = [vm.customVirtioDevices arrayByAddingObject:d];
    return (__bridge_retained void *)s;
}

// Releases the handle, and the Rust half with it. Waits for the device's queue, so that no call is still using the
// card.
void so_snd_release(void *handle) {
    SOSoundCard *s = (__bridge_transfer SOSoundCard *)handle;
    dispatch_sync(s.queue, ^{
        [s forget];
        void *card = s.card;
        s.card = NULL;
        so_snd_free(card);
    });
}
