// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Gives a Linux guest the memory it draws its windows in, as a device.
//
// The device is a custom virtio device (new in macOS 27) with one region of shared memory. The memory behind that
// region belongs to this process. The guest's compositor writes the pictures of its windows into the region, and the
// Mac reads them in place, without a copy.
//
// How it works:
// 1. `so_shm_attach` adds the device to a VM's configuration.
// 2. `so_shm_map` puts the memory into the region, once the VM runs. Before that the framework refuses it.
// 3. `so_shm_state` tells whether that is done, and `so_shm_release` ends the device.
//
// Where it fits:
// - `SharedRegion` in `apple.rs` calls these functions, and owns the memory or has it from the engine.
// - What changed in the memory is told over the control protocol, not through this device.

#import <Foundation/Foundation.h>
#import <Virtualization/Virtualization.h>
#include <string.h>
#include "ffi.h"

// The device of one VM. `memory` is `size` bytes long, and must outlive the VM.
@interface SOShmDevice : NSObject <VZCustomVirtioDeviceConfigurationDelegate, VZCustomVirtioDeviceDelegate>
@property (nonatomic) void *memory;
@property (nonatomic) uint64_t size;
@property (nonatomic, strong) VZCustomVirtioDevice *device;
@property (atomic) int state; // 0 waiting, 1 mapped, -1 failed
@property (atomic, copy) NSString *error;
- (void)map;
@end

@implementation SOShmDevice
// Keeps the device that the framework made from the configuration.
- (void)customVirtioConfiguration:(VZCustomVirtioDeviceConfiguration *)configuration
                  didCreateDevice:(VZCustomVirtioDevice *)device {
    self.device = device;
    device.delegate = self;
}

// Maps the memory into the device's region, and sets `state` when that is done or has failed. Only a running VM takes
// it.
- (void)map {
    VZCustomVirtioDevice *device = self.device;
    if (!device) {
        self.error = @"device was never created";
        self.state = -1;
        return;
    }
    // The framework demands that a device is used on its own queue.
    dispatch_async(device.deviceQueue, ^{
        VZVirtioSharedMemoryRegion *region = device.sharedMemoryRegions.firstObject;
        if (!region) {
            self.error = @"device has no shared memory region";
            self.state = -1;
            return;
        }
        [region mapMemory:self.memory atOffset:0 size:self.size completionHandler:^(NSError *e) {
            if (e) {
                self.error = e.localizedDescription;
                self.state = -1;
            } else {
                self.state = 1;
            }
        }];
    });
}
- (void)customVirtioDevice:(VZCustomVirtioDevice *)device didReceiveNotificationForQueue:(VZVirtioQueue *)queue {
    // The guest has nothing to say through this device. Whatever it puts into the queue is taken out unread.
    while ([queue nextElement]) {}
}
// Nothing of this device is saved with a pause: the Space's compositor draws the whole region again
// after it.
- (NSData *)customVirtioDeviceSaveStateForRestore:(VZCustomVirtioDevice *)device {
    return [NSData data];
}
- (BOOL)customVirtioDeviceShouldRestore:(VZCustomVirtioDevice *)device saveState:(NSData *)state {
    return YES;
}
@end

// Adds the device to a VZVirtualMachineConfiguration, with `memory` of `size` bytes behind it. Returns a handle, which
// the caller releases with `so_shm_release`, or NULL with the reason in `err`.
void *so_shm_attach(void *configuration, void *memory, uint64_t size, uint16_t device_id, char *err, size_t err_len) {
    @try {
        VZVirtualMachineConfiguration *config = (__bridge VZVirtualMachineConfiguration *)configuration;
        SOShmDevice *delegate = [SOShmDevice new];
        delegate.memory = memory;
        delegate.size = size;
        VZCustomVirtioDeviceConfiguration *device = [VZCustomVirtioDeviceConfiguration new];
        device.deviceID = device_id;
        device.PCIClassID = 0xFF;
        device.PCISubclassID = 0x00;
        device.virtioQueueCount = 1;
        device.supportsSaveRestore = YES;
        device.sharedMemoryRegions = @[ [[VZVirtioSharedMemoryRegionConfiguration alloc] initWithRegionID:0 size:size] ];
        dispatch_queue_t q = dispatch_queue_create("sealedoff.shm-device", DISPATCH_QUEUE_SERIAL);
        device.provider = [[VZCustomVirtioDeviceDelegateProvider alloc] initWithDeviceQueue:q delegate:delegate];
        config.customVirtioDevices = [config.customVirtioDevices arrayByAddingObject:device];
        // The framework holds its delegate weakly, so the handle is what keeps it alive.
        return (__bridge_retained void *)delegate;
    } @catch (NSException *e) {
        strlcpy(err, [NSString stringWithFormat:@"%@: %@", e.name, e.reason].UTF8String, err_len);
        return NULL;
    }
}

// Begins to map the memory into the running VM, and returns at once. `so_shm_state` tells when it is done.
void so_shm_map(void *handle) {
    [(__bridge SOShmDevice *)handle map];
}

// Returns 1 once the memory is mapped, 0 before that, and -1 with the reason in `err` if it failed.
int so_shm_state(void *handle, char *err, size_t err_len) {
    SOShmDevice *d = (__bridge SOShmDevice *)handle;
    if (d.state < 0 && d.error) strlcpy(err, d.error.UTF8String, err_len);
    return d.state;
}

// Releases the device's handle.
void so_shm_release(void *handle) {
    CFBridgingRelease(handle);
}
