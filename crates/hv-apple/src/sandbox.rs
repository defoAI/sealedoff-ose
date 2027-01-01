// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The sandbox that a VM's process enters before it makes the VM (VM-1).
//!
//! A guest that escaped from its VM would run in this process. The sandbox decides what it could
//! reach then: everything is denied, and the profile allows only what this one VM needs, by the
//! paths in its own spec.
//!
//! What a profile allows:
//! - For a Linux Space: reading its kernel, its initramfs and the system's own files, writing its
//!   console log, and connecting to its own disk sockets. With a USB controller also opening a USB
//!   device.
//! - For a Mac Space more, because the process draws the Mac's window and runs Apple's installer:
//!   its NVRAM file, the services in [`MAC_WINDOW`], IOKit without a named class, two kinds of
//!   graphics cache, and permission to pass on what it may reach itself. While macOS is being
//!   installed also its restore image, and HTTPS to any address.
//!
//! How it works:
//! 1. [`profile`] writes the rules as text, in the language of Apple's own sandbox profiles.
//! 2. [`enter`] gives that text to `sandbox_init`, which holds the process to it until it ends.
//!
//! Apple documents `sandbox_init` only for its own named profiles, and has deprecated it. On a
//! macOS that refuses the profile, [`enter`] fails and no VM is made. No setting makes the program
//! go on without a sandbox.
//!
//! Where it fits:
//! - Called by `bin/sealedoff-vmm.rs`, once the engine has sent the VM's spec.
//! - `tests/sandbox.rs` runs real programs inside these profiles.

use sealedoff_hypervisor::{Device, VmSpec};
use std::path::Path;

/// Returns `p` as a string of the profile's language, in quotes.
fn quote(p: &Path) -> String {
    format!(
        "\"{}\"",
        p.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

/// Returns the socket's path in an NBD URI (`nbd+unix:///space?socket=/…`).
fn socket_of(nbd: &str) -> Option<&str> {
    nbd.split_once("socket=")
        .map(|(_, s)| s.split('&').next().unwrap_or(s))
}

/// The rules that a Mac Space's process needs to draw its window. AppKit connects to the window
/// server before the sandbox is entered, so that connection needs no rule.
///
/// Without `com.apple.windowmanager.server` the window is ordered in but never appears on the
/// screen, and the kernel logs no refusal. The temporary and cache folders are left out on purpose,
/// because other apps keep files in them.
const MAC_WINDOW: &[&str] = &[
    "(allow mach-lookup (global-name \"com.apple.windowserver.active\") (global-name \"com.apple.CARenderServer\") (global-name \"com.apple.fonts\") (global-name \"com.apple.FontObjectsServer\") (global-name \"com.apple.coreservices.launchservicesd\") (global-name \"com.apple.lsd.mapdb\") (global-name \"com.apple.distributed_notifications@Uv3\") (global-name \"com.apple.dock.server\") (global-name \"com.apple.windowmanager.server\") (global-name \"com.apple.tccd.system\") (global-name \"com.apple.system.opendirectoryd.api\") (global-name \"com.apple.cfprefsd.daemon\") (global-name \"com.apple.cfprefsd.agent\") (global-name \"com.apple.mobileasset.autoasset\"))",
    "(allow iokit-open)",
    "(allow file-read* (subpath \"/Library/Fonts\"))",
    "(allow user-preference-read)",
];

/// Returns this user's cache folder (`/var/folders/…/C/`), in which the framework keeps a Mac
/// guest's graphics caches.
fn user_cache_dir() -> Option<std::path::PathBuf> {
    let mut buf = vec![0u8; 1024];
    // SAFETY: `buf` is as long as the length passed with it.
    let n = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_CACHE_DIR,
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n == 0 || n > buf.len() {
        return None;
    }
    buf.truncate(n - 1);
    Some(std::path::PathBuf::from(String::from_utf8(buf).ok()?))
}

/// Puts a backslash before each character that has a meaning in a regular expression.
fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.^$|?*+()[]{}\"".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The rules that installing macOS needs as well: Apple's signing server over HTTPS, with the
/// services that look up names and check certificates.
const MAC_INSTALL: &[&str] = &[
    "(allow network-outbound (remote tcp \"*:443\"))",
    "(allow mach-lookup (global-name \"com.apple.dnssd.service\") (global-name \"com.apple.trustd\") (global-name \"com.apple.SecurityServer\") (global-name \"com.apple.nsurlsessiond\") (global-name \"com.apple.networkd\") (global-name \"com.apple.symptomsd\"))",
];

/// The rule that giving the VM a USB device needs: opening the user client of a USB device, and
/// nothing else of IOKit.
const USB: &[&str] =
    &["(allow iokit-open-user-client (iokit-user-client-class \"AppleUSBHostDeviceUserClient\"))"];

/// Returns the file that a VM's console is written to: a log in a development build, and
/// `/dev/null` in a release. What a Space prints belongs to that Space, and any program on the Mac
/// could read a file outside its encrypted disk.
pub fn console(log_dir: &Path, space: &str) -> std::path::PathBuf {
    match cfg!(debug_assertions) {
        true => log_dir.join(format!("{space}.console.log")),
        false => "/dev/null".into(),
    }
}

/// Returns the sandbox profile for the process of the VM `spec`, whose console log is in `log_dir`.
///
/// The kernel compares real paths, so symbolic links in the paths are resolved first.
pub fn profile(spec: &VmSpec, log_dir: &Path) -> String {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let mut rules = vec![
        "(version 1)".to_string(),
        "(deny default)".into(),
        "(import \"system.sb\")".into(),
        // The least a Linux VM runs with. Beyond `system.sb` it needs no lookup of services, no
        // IOKit, no shared memory and no `sysctl`.
        "(allow file-read* (subpath \"/System\") (subpath \"/usr/lib\") (subpath \"/private/var/db/dyld\") (subpath \"/Library/Apple\"))".into(),
        format!("(allow file-read* file-write* (literal {}))", quote(&console(&real(log_dir), &spec.space))),
    ];
    // The folder that the VM's memory is saved to, which exists only during a pause or a resume. The
    // framework opens the file in the VM's own process, so this process hands that one an extension.
    if let Some(d) = &spec.pause_dir {
        let parent = d.parent().map(real).unwrap_or_default();
        let d = quote(&parent.join(d.file_name().unwrap_or_default()));
        rules.push(format!(
            "(allow file-read* file-write* file-issue-extension (literal {d}) (subpath {d}))"
        ));
    }
    // The guest's own files, and for a Mac everything its window and its install need.
    match &spec.mac {
        None => rules.push(format!(
            "(allow file-read* (literal {}) (literal {}))",
            quote(&real(&spec.kernel)),
            quote(&real(&spec.initramfs))
        )),
        // A Mac reads and writes its NVRAM file and reads its restore image. It reaches no
        // pasteboard, no home folder and no file of another Space.
        Some(mac) => {
            // Apple's own VM process opens these two files, so this process must be allowed to pass
            // on its right to each of them (`file-issue-extension`). Without that the install stops
            // with "Unable to create sandbox extension".
            let aux = quote(&real(&mac.aux_storage));
            rules.push(format!(
                "(allow file-read* file-write* file-issue-extension (literal {aux}))"
            ));
            if let Some(ipsw) = &mac.install_from {
                rules.push(format!(
                    "(allow file-read* file-issue-extension (literal {}))",
                    quote(&real(ipsw))
                ));
                // Apple's installation service inherits this sandbox, and asks Apple's signing
                // server for a ticket over HTTPS. A profile can name no host except this Mac, so
                // the rule allows every address. It is there only for an install, not for a Mac
                // that boots.
                rules.extend(MAC_INSTALL.iter().map(|r| r.to_string()));
            }
            rules.extend(MAC_WINDOW.iter().map(|r| r.to_string()));
            // The framework makes the folders `com.apple.paravirtualizedgraphics-<n>` and
            // `com.apple.metal-<hex>` in the user's cache folder, and passes its right to them on
            // to the VM process. Without these rules the VM does not start. Only folders with these
            // names are allowed.
            if let Some(cache) = user_cache_dir() {
                let cache = real(&cache);
                let base = regex_escape(&cache.to_string_lossy());
                rules.push(format!(
                    "(allow file-read* file-write* file-issue-extension (regex #\"^{base}/com\\.apple\\.(paravirtualizedgraphics-[0-9]+|metal-[0-9a-f]+)(/|$)\"))"
                ));
            }
        }
    }
    // A Mac guest's sound card is Apple's own, for which the framework must issue an extension to
    // the VM process. The process of a Linux Space may issue none.
    if spec.mac.is_some() {
        rules.push("(allow generic-issue-extension)".into());
    }
    // Only a Space whose settings allow devices has the USB controller, and only then may its
    // process open a USB device.
    if spec.devices.contains(&Device::Usb) {
        rules.extend(USB.iter().map(|r| r.to_string()));
    }
    // Each disk is a socket of the engine's. The process may connect to its own VM's sockets and to
    // no other.
    for d in &spec.devices {
        if let Device::Disk { nbd } = d {
            if let Some(sock) = socket_of(nbd) {
                let sock = real(Path::new(sock));
                rules.push(format!(
                    "(allow network-outbound (remote unix-socket (path-literal {})))",
                    quote(&sock)
                ));
                rules.push(format!("(allow file-read* (literal {}))", quote(&sock)));
            }
        }
    }
    rules.join("\n") + "\n"
}

/// Puts this process into the sandbox `profile` until it ends. Fails with the system's reason if
/// the profile is refused.
pub fn enter(profile: &str) -> Result<(), String> {
    let c = std::ffi::CString::new(profile).map_err(|e| e.to_string())?;
    let mut err: *mut std::ffi::c_char = std::ptr::null_mut();
    // SAFETY: the profile ends in a NUL and outlives the call, and `err` has room for one pointer.
    let rc = unsafe { sandbox_init(c.as_ptr(), 0, &mut err) };
    if rc != 0 {
        let msg = if err.is_null() {
            "sandbox_init failed".into()
        } else {
            // SAFETY: `err` is not null, so it is a C string that the call made. It is freed only
            // below.
            unsafe { std::ffi::CStr::from_ptr(err) }
                .to_string_lossy()
                .into_owned()
        };
        // SAFETY: `err` is what `sandbox_init` put there, or null, which is accepted too. It is not
        // used again.
        unsafe { sandbox_free_error(err) };
        return Err(msg);
    }
    Ok(())
}

// From the system's library (`sandbox.h`).
extern "C" {
    fn sandbox_init(
        profile: *const std::ffi::c_char,
        flags: u64,
        errorbuf: *mut *mut std::ffi::c_char,
    ) -> i32;
    fn sandbox_free_error(errorbuf: *mut std::ffi::c_char);
}
