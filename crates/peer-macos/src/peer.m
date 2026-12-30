// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

// Asks macOS which program is at the other end of a local socket, and checks its signature.
//
// The kernel identifies a program by an *audit token*. A process number would not do, since the number of a program
// that has ended is given to another one.
//
// How it works:
// 1. The kernel gives the token of the program at the other end, which must run as the same user.
// 2. In a signed build, the program must have the right bundle id and be signed by the same team. It must also run with
//    Apple's hardened runtime, and without permissions that would let another program put code into it.
// 3. In a build without a signature, it must be the very program at a given path.
//
// Where it fits:
// - `lib.rs`, the Rust half of the crate `peer-macos`, calls the three functions that are not static, and watches the
//   program afterwards.
#import <Foundation/Foundation.h>
#import <Security/Security.h>
#import <bsm/libbsm.h>
#import <sys/socket.h>
#import <sys/un.h>

// Returns what the signature of `code` contains, or nil if it can't be read.
static NSDictionary *so_says(SecStaticCodeRef code) {
    CFDictionaryRef d = NULL;
    if (SecCodeCopySigningInformation(code, kSecCSSigningInformation | kSecCSRequirementInformation, &d) != errSecSuccess) return nil;
    return CFBridgingRelease(d);
}

// Reads which team this program is signed by. Returns nil for a program without a team, such as a development build.
static NSString *so_read_team(void) {
    SecCodeRef me = NULL;
    SecStaticCodeRef still = NULL;
    NSString *team = nil;
    if (SecCodeCopySelf(kSecCSDefaultFlags, &me) == errSecSuccess
        && SecCodeCopyStaticCode(me, kSecCSDefaultFlags, &still) == errSecSuccess)
        team = so_says(still)[(__bridge NSString *)kSecCodeInfoTeamIdentifier];
    if (still) CFRelease(still);
    if (me) CFRelease(me);
    return team;
}

// Returns the team of this program. It is read only once, before anybody could put another file in the program's place.
static NSString *so_own_team(void) {
    static NSString *team;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ team = so_read_team(); });
    return team;
}

// Returns whether this program is signed by a team.
int so_peer_has_team(void) {
    @autoreleasepool { return so_own_team() != nil; }
}

// Copies the kernel's token for the program at the other end of socket `fd` to `out`. Returns 0 if there is none.
int so_peer_token(int fd, audit_token_t *out) {
    socklen_t size = sizeof *out;
    return getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, out, &size) == 0 && size == sizeof *out;
}

// Returns the process number of the program at the other end of socket `fd` if it is the right one, and 0 otherwise.
//
// In a build that is signed by a team, that is the program `identifier` signed by the same team. Otherwise it is the
// program at `path`.
int32_t so_peer_is(int fd, const char *identifier, const char *path) {
    @autoreleasepool {
        // Ask the kernel for the program at the other end. It must belong to the same user.
        audit_token_t token;
        socklen_t size = sizeof token;
        if (getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &size) != 0 || size != sizeof token) return 0;
        if (audit_token_to_euid(token) != geteuid()) return 0;
        NSDictionary *who = @{ (__bridge NSString *)kSecGuestAttributeAudit : [NSData dataWithBytes:&token length:sizeof token] };
        SecCodeRef code = NULL;
        SecStaticCodeRef still = NULL, there = NULL;
        SecRequirementRef is = NULL;
        BOOL ok = SecCodeCopyGuestWithAttributes(NULL, (__bridge CFDictionaryRef)who, kSecCSDefaultFlags, &code) == errSecSuccess;
        NSString *team = so_own_team();
        // Check the signature of the running program against this team and the bundle id.
        if (ok && team) {
            NSString *text = [NSString stringWithFormat:@"anchor apple generic and identifier \"%s\" and certificate leaf[subject.OU] = \"%@\"", identifier, team];
            ok = SecRequirementCreateWithString((__bridge CFStringRef)text, kSecCSDefaultFlags, &is) == errSecSuccess
                && SecCodeCheckValidity(code, kSecCSDefaultFlags, is) == errSecSuccess
                && SecCodeCopyStaticCode(code, kSecCSDefaultFlags, &still) == errSecSuccess;
            NSDictionary *says = ok ? so_says(still) : nil;
            uint32_t flags = [says[(__bridge NSString *)kSecCodeInfoFlags] unsignedIntValue];
            NSDictionary *may = says[(__bridge NSString *)kSecCodeInfoEntitlementsDict];
            // A program that others can read or load code into could be made to do anything, so it is refused.
            ok = ok && (flags & kSecCodeSignatureRuntime)
                && ![may[@"com.apple.security.get-task-allow"] boolValue]
                && ![may[@"com.apple.security.cs.disable-library-validation"] boolValue]
                && ![may[@"com.apple.security.cs.allow-dyld-environment-variables"] boolValue];
        } else if (ok) {
            // Without a team, compare the running program with the file at `path`.
            NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path] ?: @"/"];
            ok = SecStaticCodeCreateWithPath((__bridge CFURLRef)url, kSecCSDefaultFlags, &there) == errSecSuccess
                && SecCodeCopyDesignatedRequirement(there, kSecCSDefaultFlags, &is) == errSecSuccess
                && SecCodeCheckValidity(code, kSecCSDefaultFlags, is) == errSecSuccess;
        }
        if (is) CFRelease(is);
        if (there) CFRelease(there);
        if (still) CFRelease(still);
        if (code) CFRelease(code);
        return ok ? audit_token_to_pid(token) : 0;
    }
}
