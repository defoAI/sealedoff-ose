// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Hands a USB device from the Mac to a Space: lists what is plugged in, closes a drive on the Mac, and gets the device
// from macOS.
//
// Any app may read the list of devices from the IORegistry, the Mac's own record of its hardware, and doing so takes
// nothing. A device itself comes only from Apple's Accessory Access framework, after the user has handed it over in a
// menu of the Mac's own. SealedOff has to listen for the device to receive it. While SealedOff listens for any device,
// the Mac can use none of the plugged-in devices that were ever handed to SealedOff. It gets them back when SealedOff
// listens for none. So a listener exists only from the user's click until the device is given back (DV-6).
//
// How it works:
// 1. so_dev_plugged lists the devices as JSON.
// 2. so_dev_close_here closes a drive that the Mac has open, as Eject would.
// 3. so_dev_claim starts listening for one device, by its maker and model, and is called again until macOS has given
//    it. It returns the device as bytes for the VM process of the Space.
// 4. so_dev_release stops listening.
//
// Where it fits:
// - devices.rs is the Rust half, and the only caller. The steps of a handover are in
//   crates/desktop-macos/src/devices.rs.
// - crates/hv-apple/src/usb.m turns the bytes back into a device, inside the Space's VM process.

#import <Foundation/Foundation.h>
#import <AccessoryAccess/AccessoryAccess.h>
#import <DiskArbitration/DiskArbitration.h>
#import <IOKit/IOKitLib.h>
#import <IOKit/IOBSD.h>
#import <IOKit/storage/IOMedia.h>
#import <IOUSBHost/IOUSBHost.h>
#import <Security/Security.h>
#include <string.h>
#include <sys/mount.h>

// Returns the number a registry entry has under `key`, or nil.
static NSNumber *number(io_registry_entry_t e, NSString *key) {
    id v = CFBridgingRelease(IORegistryEntryCreateCFProperty(e, (__bridge CFStringRef)key, kCFAllocatorDefault, 0));
    return [v isKindOfClass:[NSNumber class]] ? v : nil;
}

// Returns the first text a registry entry has under one of `keys`, or "".
static NSString *string(io_registry_entry_t e, NSArray<NSString *> *keys) {
    for (NSString *key in keys) {
        id v = CFBridgingRelease(IORegistryEntryCreateCFProperty(e, (__bridge CFStringRef)key, kCFAllocatorDefault, 0));
        if ([v isKindOfClass:[NSString class]]) return v;
    }
    return @"";
}

// Returns the registry ID of the USB device that `entry` belongs to: its nearest ancestor that is one. The nearest
// counts, because everything plugged into a hub is below the hub's own entry too. Returns 0 if there is none.
static uint64_t owner_of(io_registry_entry_t entry) {
    io_registry_entry_t e = entry;
    IOObjectRetain(e);
    uint64_t id = 0;
    while (e) {
        io_registry_entry_t parent = IO_OBJECT_NULL;
        kern_return_t kr = IORegistryEntryGetParentEntry(e, kIOServicePlane, &parent);
        IOObjectRelease(e);
        if (kr != KERN_SUCCESS || !parent) break;
        if (IOObjectConformsTo(parent, "IOUSBHostDevice")) {
            IORegistryEntryGetRegistryEntryID(parent, &id);
            IOObjectRelease(parent);
            break;
        }
        e = parent;
    }
    return id;
}

// Returns the BSD name (such as "disk4") of the whole disk that a USB device carries, and its size in `bytes`. Returns
// nil if the device is no drive that the Mac has read.
static NSString *disk_of(io_registry_entry_t device, uint64_t *bytes) {
    uint64_t me = 0;
    IORegistryEntryGetRegistryEntryID(device, &me);
    io_iterator_t it = IO_OBJECT_NULL;
    if (IORegistryEntryCreateIterator(device, kIOServicePlane, kIORegistryIterateRecursively, &it) != KERN_SUCCESS) return nil;
    NSString *name = nil;
    io_registry_entry_t e;
    while ((e = IOIteratorNext(it))) {
        if (!name && IOObjectConformsTo(e, kIOMediaClass) && [number(e, @kIOMediaWholeKey) boolValue] && owner_of(e) == me) {
            name = string(e, @[@kIOBSDNameKey]);
            if (bytes) *bytes = [number(e, @kIOMediaSizeKey) unsignedLongLongValue];
            if (!name.length) name = nil;
        }
        IOObjectRelease(e);
    }
    IOObjectRelease(it);
    return name;
}

// Returns whether the Mac has any part of `disk` mounted as a volume.
static BOOL open_here(NSString *disk) {
    struct statfs *mounts = NULL;
    int n = getmntinfo(&mounts, MNT_NOWAIT);
    NSString *whole = [@"/dev/" stringByAppendingString:disk];
    for (int i = 0; i < n; i++) {
        NSString *from = @(mounts[i].f_mntfromname);
        if ([from isEqualToString:whole] || [from hasPrefix:[whole stringByAppendingString:@"s"]]) return YES;
    }
    return NO;
}

// Returns the registry entry of the USB device in port `at`, which the caller releases, or IO_OBJECT_NULL.
static io_registry_entry_t device_at(uint64_t at) {
    io_iterator_t it = IO_OBJECT_NULL;
    if (IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOUSBHostDevice"), &it) != KERN_SUCCESS) return IO_OBJECT_NULL;
    io_registry_entry_t found = IO_OBJECT_NULL, e;
    while ((e = IOIteratorNext(it))) {
        if (!found && [number(e, @"locationID") unsignedLongLongValue] == at) found = e;
        else IOObjectRelease(e);
    }
    IOObjectRelease(it);
    return found;
}

// Returns every USB device that is plugged in, as JSON (`Raw` in devices.rs). The caller frees it.
char *so_dev_plugged(void) {
    @autoreleasepool {
        NSMutableArray *out = [NSMutableArray array];
        io_iterator_t it = IO_OBJECT_NULL;
        if (IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOUSBHostDevice"), &it) == KERN_SUCCESS) {
            io_registry_entry_t d;
            while ((d = IOIteratorNext(it))) {
                // The device's interfaces tell what kind of device it is.
                NSMutableArray *interfaces = [NSMutableArray array];
                io_iterator_t kids = IO_OBJECT_NULL;
                if (IORegistryEntryGetChildIterator(d, kIOServicePlane, &kids) == KERN_SUCCESS) {
                    io_registry_entry_t k;
                    while ((k = IOIteratorNext(kids))) {
                        NSNumber *cls = number(k, @"bInterfaceClass");
                        if (cls) [interfaces addObject:@[cls, number(k, @"bInterfaceSubClass") ?: @0, number(k, @"bInterfaceProtocol") ?: @0]];
                        IOObjectRelease(k);
                    }
                    IOObjectRelease(kids);
                }
                // If it is a drive: its size, and whether the Mac has it open.
                uint64_t bytes = 0;
                NSString *disk = disk_of(d, &bytes);
                NSString *owner = string(d, @[@"UsbExclusiveOwner"]);
                [out addObject:@{
                    @"at": number(d, @"locationID") ?: @0,
                    @"vendor": number(d, @"idVendor") ?: @0,
                    @"product": number(d, @"idProduct") ?: @0,
                    @"class": number(d, @"bDeviceClass") ?: @0,
                    @"interfaces": interfaces,
                    @"maker": string(d, @[@"USB Vendor Name", @"kUSBVendorString"]),
                    @"name": string(d, @[@"USB Product Name", @"kUSBProductString"]),
                    @"serial": string(d, @[@"USB Serial Number", @"kUSBSerialNumberString"]),
                    @"bytes": disk ? @(bytes) : [NSNull null],
                    @"open_here": (disk && open_here(disk)) ? @YES : @NO,
                    // Apple's service or a VM holds the device for an app, so the Mac itself can't use it. Apple does
                    // not document these words, and the kernel cuts the name after 16 characters.
                    @"held": ([owner containsString:@"accessoryaccessd"] || [owner containsString:@"com.apple.Virtua"]) ? @YES : @NO,
                }];
                IOObjectRelease(d);
            }
            IOObjectRelease(it);
        }
        NSData *json = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
        if (!json) return NULL;
        char *s = malloc(json.length + 1);
        if (!s) return NULL;
        memcpy(s, json.bytes, json.length);
        s[json.length] = 0;
        return s;
    }
}

// Returns whether this copy of SealedOff was signed with Apple's permission to take devices.
int so_dev_can_take(void) {
    SecTaskRef task = SecTaskCreateFromSelf(kCFAllocatorDefault);
    if (!task) return 0;
    id v = CFBridgingRelease(SecTaskCopyValueForEntitlement(task, CFSTR("com.apple.developer.accessory-access.usb"), NULL));
    CFRelease(task);
    return [v isKindOfClass:[NSNumber class]] && [v boolValue] ? 1 : 0;
}

// Receives the result of DADiskUnmount: 1 closed, 0 refused.
static void unmounted(DADiskRef disk, DADissenterRef dissenter, void *context) {
    (void)disk;
    int *result = context;
    *result = dissenter ? 0 : 1;
}

// Closes the drive in port `at` on the Mac, as Eject would and never by force. Waits at most `wait` seconds. Returns 1
// if it is closed or was not open, 0 if the Mac did not let go in time, -1 if it is no drive that the Mac has read.
int so_dev_close_here(uint64_t at, double wait) {
    @autoreleasepool {
        io_registry_entry_t device = device_at(at);
        if (!device) return -1;
        NSString *name = disk_of(device, NULL);
        IOObjectRelease(device);
        if (!name) return -1;
        if (!open_here(name)) return 1;
        DASessionRef session = DASessionCreate(kCFAllocatorDefault);
        if (!session) return 0;
        DADiskRef disk = DADiskCreateFromBSDName(kCFAllocatorDefault, session, name.UTF8String);
        if (!disk) { CFRelease(session); return 0; }
        // The answer arrives on this thread's run loop, so the run loop runs here until it has come or the time is up.
        __block int result = -2;
        DASessionScheduleWithRunLoop(session, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
        DADiskUnmount(disk, kDADiskUnmountOptionWhole, unmounted, &result);
        NSDate *until = [NSDate dateWithTimeIntervalSinceNow:wait];
        while (result == -2 && [until timeIntervalSinceNow] > 0) {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.1, true);
        }
        DASessionUnscheduleFromRunLoop(session, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
        CFRelease(disk);
        CFRelease(session);
        return result == 1 ? 1 : 0;
    }
}

// Listens for the device in port `at`, and keeps it once macOS has given it.
@interface SODeviceListener : NSObject <AAUSBAccessoryListener>
@property (nonatomic) uint64_t at;
@property (atomic, strong) AAUSBAccessory *accessory;
// Why macOS refused to listen; nil if it did not.
@property (atomic, copy) NSString *error;
@end

// Returns the port of the device with this registry ID, or 0.
static uint64_t location_of(uint64_t registry_id) {
    io_registry_entry_t e = IOServiceGetMatchingService(kIOMainPortDefault, IORegistryEntryIDMatching(registry_id));
    if (!e) return 0;
    uint64_t at = [number(e, @"locationID") unsignedLongLongValue];
    IOObjectRelease(e);
    return at;
}

@implementation SODeviceListener
// macOS gave a device, which the user handed over now or earlier. macOS matches by maker and model, so a second device
// of the same model in another port is ignored here.
- (void)usbAccessoryDidConnect:(AAUSBAccessory *)accessory {
    if (location_of(accessory.registryID) == self.at) self.accessory = accessory;
}
- (void)usbAccessoryDidDisconnect:(AAUSBAccessory *)accessory {
    AAUSBAccessory *mine = self.accessory;
    if (mine && mine.registryID == accessory.registryID) self.accessory = nil;
}
@end

// Returns the listeners by port. Every use locks the dictionary.
static NSMutableDictionary<NSNumber *, id> *listeners(void) {
    static NSMutableDictionary *d;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ d = [NSMutableDictionary dictionary]; });
    return d;
}

// Writes `what` into `err`, cut to its size.
static void say(char *err, size_t cap, NSString *what) {
    if (err && cap) strlcpy(err, what.UTF8String ?: "", cap);
}

// Listens for the device in port `at` with maker `vendor` and model `product`, and returns whether macOS has given it
// yet: 1 with the device's bytes in `token`; 0 if not yet, because the user has to hand it over in the Mac's menu; -1
// with the reason in `err`. Call it again until the answer is not 0.
int so_dev_claim(uint64_t at, uint16_t vendor, uint16_t product, uint8_t *token, size_t cap, size_t *len, char *err, size_t errcap) {
    @autoreleasepool {
        SODeviceListener *l;
        @synchronized (listeners()) {
            // The first call for a port makes its listener. Later calls find it.
            l = listeners()[@(at)];
            if (!l) {
                NSDictionary *match = CFBridgingRelease([IOUSBHostDevice createMatchingDictionaryWithVendorID:@(vendor) productID:@(product)
                    bcdDevice:nil deviceClass:nil deviceSubclass:nil deviceProtocol:nil speed:nil productIDArray:nil]);
                AAUSBAccessoryMatchingCriteria *criteria = [[AAUSBAccessoryMatchingCriteria alloc] initWithDeviceMatchingDictionary:match];
                if (!criteria) { say(err, errcap, @"the Mac would not look for this device"); return -1; }
                l = [[SODeviceListener alloc] init];
                l.at = at;
                listeners()[@(at)] = l;
                SODeviceListener *mine = l;
                [[AAUSBAccessoryManager sharedManager] registerListener:l withMatchingCriteria:@[criteria]
                    completionHandler:^(NSArray<AAUSBAccessory *> *already, NSError *error) {
                        if (error) { mine.error = error.localizedDescription ?: @"the Mac refused"; return; }
                        for (AAUSBAccessory *a in already) [mine usbAccessoryDidConnect:a];
                    }];
            }
        }
        // What has the listener received so far?
        NSString *error = l.error;
        if (error) {
            say(err, errcap, error);
            @synchronized (listeners()) { [listeners() removeObjectForKey:@(at)]; }
            return -1;
        }
        AAUSBAccessory *accessory = l.accessory;
        if (!accessory) return 0;
        NSError *e = nil;
        // Archive the device, so that it can be sent to another process.
        NSData *bytes = [NSKeyedArchiver archivedDataWithRootObject:accessory requiringSecureCoding:YES error:&e];
        if (!bytes || bytes.length > cap) { say(err, errcap, e.localizedDescription ?: @"the device could not be passed on"); return -1; }
        memcpy(token, bytes.bytes, bytes.length);
        *len = bytes.length;
        return 1;
    }
}

// Stops listening for the device in port `at`. When nothing is listened for any more, the Mac has its devices back.
void so_dev_release(uint64_t at) {
    @autoreleasepool {
        SODeviceListener *l;
        @synchronized (listeners()) {
            l = listeners()[@(at)];
            [listeners() removeObjectForKey:@(at)];
        }
        if (l && !l.error) [[AAUSBAccessoryManager sharedManager] unregisterListener:l completionHandler:^{}];
    }
}

// Returns how many devices are being listened for.
int so_dev_listening(void) {
    @synchronized (listeners()) { return (int)listeners().count; }
}
