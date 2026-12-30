// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// The USB controller through which a Space gets a device that the user gives it.
//
// A Space whose settings allow devices has one USB controller, which is empty at first. The app asks macOS for the
// plugged-in device, since only the app has the right to. It passes the device on as bytes, from which this process
// makes the same device again. Apple's USB passthrough (new in macOS 27) then attaches it to the VM. For this the
// process needs no right besides the virtualization entitlement.
//
// How it works:
// 1. `so_usb_configure` adds the empty controller to a VM's configuration.
// 2. `so_usb_take` attaches a device, and `so_usb_let_go` detaches it.
// 3. `so_usb_holds` tells whether the VM has a device. Unplugging it, and `so_usb_forget` when the VM stops, end that
//    too.
//
// `so_usb_take` and `so_usb_let_go` use the VM and must be called on its queue. The others may be called on any thread:
// they touch only the handle, whose properties are atomic, or a configuration that no VM is made from yet.
//
// Where it fits:
// - `UsbSocket` and `AppleVm` in `apple.rs` call these functions.
// - The app's side, which gets the device from macOS, is `crates/platform-macos/src/devices.m`.

#import <Foundation/Foundation.h>
#import <Virtualization/Virtualization.h>
#import <AccessoryAccess/AccessoryAccess.h>
#include "ffi.h"

// What is known of the controller of one VM: the device in it, and whether the VM has that device.
@interface SOUsb : NSObject <VZUSBControllerDelegate>
@property (atomic) BOOL holds;
// Read on the VM's queue. When the VM stops, it is cleared from the caller's thread.
@property (atomic, strong) VZUSBPassthroughDevice *device;
@end

@implementation SOUsb
// The device was unplugged, or the Mac took it from the VM.
- (void)usbController:(VZUSBController *)usbController usbPassthroughDeviceDidDisconnect:(VZUSBPassthroughDevice *)device {
    self.holds = NO;
    self.device = nil;
}
@end

// Returns an error with the text `why`.
static NSError *failure(NSString *why) {
    return [NSError errorWithDomain:@"sealedoff.usb" code:1 userInfo:@{NSLocalizedDescriptionKey: why}];
}

// Adds the empty controller to a configuration that no VM is made from yet.
void so_usb_configure(void *config) {
    VZVirtualMachineConfiguration *c = (__bridge VZVirtualMachineConfiguration *)config;
    c.usbControllers = @[[[VZXHCIControllerConfiguration alloc] init]];
}

// Returns a new handle for the controller of one VM. The caller releases it with `so_usb_release`.
void *so_usb_new(void) {
    return (__bridge_retained void *)[[SOUsb alloc] init];
}

// Releases the handle, and the device with it.
void so_usb_release(void *handle) {
    SOUsb *usb = (__bridge_transfer SOUsb *)handle;
    usb.device = nil;
}

// Returns 1 while the VM has a device, and 0 otherwise.
int so_usb_holds(void *handle) {
    return ((__bridge SOUsb *)handle).holds ? 1 : 0;
}

// Forgets the device, because the VM is stopping or has stopped and its controller is gone.
void so_usb_forget(void *handle) {
    SOUsb *usb = (__bridge SOUsb *)handle;
    usb.holds = NO;
    usb.device = nil;
}

// Attaches the device that the `len` bytes at `token` stand for. Calls `done` once, with nil when the VM has the
// device. Fails if the VM has a device already or has no controller.
void so_usb_take(void *vm_ptr, void *handle, const uint8_t *token, size_t len, void (^done)(NSError *)) {
    VZVirtualMachine *vm = (__bridge VZVirtualMachine *)vm_ptr;
    SOUsb *usb = (__bridge SOUsb *)handle;
    if (usb.device) { done(failure(@"this Space has a device already")); return; }
    VZUSBController *controller = vm.usbControllers.firstObject;
    if (!controller) { done(failure(@"this Space has no socket for a device")); return; }
    // Read the device back from its bytes. Only an object of this one class is accepted.
    NSError *error = nil;
    AAUSBAccessory *accessory = [NSKeyedUnarchiver unarchivedObjectOfClass:[AAUSBAccessory class]
                                                                  fromData:[NSData dataWithBytes:token length:len]
                                                                     error:&error];
    if (!accessory) { done(error ?: failure(@"not a device")); return; }
    // Attach it. The handle keeps the device only once the VM has it.
    VZUSBPassthroughDeviceConfiguration *configuration =
        [[VZUSBPassthroughDeviceConfiguration alloc] initWithDevice:accessory];
    VZUSBPassthroughDevice *device = [[VZUSBPassthroughDevice alloc] initWithConfiguration:configuration error:&error];
    if (!device) { done(error ?: failure(@"the device could not be prepared")); return; }
    controller.delegate = usb;
    [controller attachDevice:device completionHandler:^(NSError *err) {
        if (!err) {
            usb.device = device;
            usb.holds = YES;
        }
        done(err);
    }];
}

// Detaches the device. It then belongs to the app again, which gives it back to the Mac. Calls `done` with an error
// only if the VM may still have the device; `so_usb_holds` stays 1 until it is detached. Succeeds at once if there is
// no device.
void so_usb_let_go(void *vm_ptr, void *handle, void (^done)(NSError *)) {
    VZVirtualMachine *vm = (__bridge VZVirtualMachine *)vm_ptr;
    SOUsb *usb = (__bridge SOUsb *)handle;
    VZUSBPassthroughDevice *device = usb.device;
    VZUSBController *controller = vm.usbControllers.firstObject;
    if (!device || !controller) {
        usb.holds = NO;
        usb.device = nil;
        done(nil);
        return;
    }
    [controller detachDevice:device completionHandler:^(NSError *err) {
        // If the device was unplugged in the meantime, `usbController:usbPassthroughDeviceDidDisconnect:` has already
        // cleared it, and an error no longer matters.
        BOOL gone = usb.device != device;
        if (!err && !gone) {
            usb.holds = NO;
            usb.device = nil;
        }
        done(gone ? nil : err);
    }];
}
