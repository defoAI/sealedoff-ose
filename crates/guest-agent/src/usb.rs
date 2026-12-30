// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lets a Space use the one USB device that the user handed to it: a drive, or a security key or
//! wallet.
//!
//! A Space that may have devices has a USB controller, which is empty until the Mac hands a device
//! over. A device can claim to be anything, and it can be several things at once. So the kernel is
//! told to switch on none of a device's parts (its *interfaces*) by itself, and the agent switches
//! on only those that belong to the kind of device the Mac named. A device that calls itself a
//! drive and also carries a network card gets its storage part and nothing else. The image has no
//! driver for the rest either (DV-4).
//!
//! How it works:
//! 1. When the VM boots, `load` loads the drivers and turns off the automatic switching on.
//! 2. When the Mac hands a device over, `arrived` waits for it to appear and switches on the parts
//!    that [`switched_on`] allows.
//! 3. A drive is mounted at a fixed folder in the home ([`DRIVE_FOLDER`]), where Files and every
//!    app find it.
//! 4. For a key or wallet, each part's own description is checked with [`keys_own`], and its device
//!    files in `/dev` are given to the Space's user. A security key is also asked a question, to
//!    see that it works.
//! 5. Before the device goes, `leaving` unmounts the drive and takes the device files back.
//!
//! Where it fits:
//! - `init.rs` calls `load`, and `agent.rs` calls the other two for `Device` and `DeviceLeaving`.
//!   The Mac's side is `crates/desktop-macos/src/devices.rs`.
//! - The functions outside the module `linux` only look at bytes, so they are tested on any
//!   computer.

/// The drivers, in the order they are loaded from the initramfs, which happens only in a VM with a
/// USB controller. None of them is for a network card, a camera or sound, nor for a keyboard that
/// types into a console.
pub const MODULES: &[&str] = &[
    "usb-common.ko",
    "usbcore.ko",
    "xhci-hcd.ko",
    "xhci-pci.ko",
    "hid.ko",
    "hid-generic.ko",
    "usbhid.ko",
    "scsi_common.ko",
    "scsi_mod.ko",
    "sd_mod.ko",
    "usb-storage.ko",
    "nls_cp437.ko",
    "nls_iso8859-1.ko",
    "nls_utf8.ko",
    "fat.ko",
    "vfat.ko",
    "exfat.ko",
];

/// The folder in the home where a drive is mounted.
pub const DRIVE_FOLDER: &str = "USB drive";

/// Returns whether an interface is switched on. `interface` is its class, subclass and protocol,
/// and `drive` is the kind of device the Mac named.
///
/// A drive gets its storage interface only. A key or wallet gets its HID interfaces, except those
/// of a keyboard or mouse that works in a computer's firmware, and those for a smart card, for the
/// maker's own use and for updates.
pub fn switched_on(drive: bool, interface: (u8, u8, u8)) -> bool {
    let (class, subclass, protocol) = interface;
    if drive {
        return class == 0x08;
    }
    match class {
        // HID. Subclass 1 with protocol 1 or 2 is a keyboard or a mouse.
        0x03 => !(subclass == 1 && (protocol == 1 || protocol == 2)),
        // Smart card, update, and the maker's own.
        0x0b | 0xfe | 0xff => true,
        _ => false,
    }
}

/// The filesystems that are tried on a drive, each with its mount options. FAT and exFAT record no
/// owners, so the options give the files to the Space's user.
pub const FILESYSTEMS: &[(&str, &str)] = &[
    ("vfat", "uid=1000,gid=1000,umask=077,utf8"),
    ("exfat", "uid=1000,gid=1000,umask=077"),
    ("ext4", ""),
];

/// Returns whether a HID report descriptor is that of a security key (FIDO): it begins with the
/// FIDO usage page, `06 D0 F1`.
pub fn is_fido(report_descriptor: &[u8]) -> bool {
    report_descriptor.starts_with(&[0x06, 0xd0, 0xf1])
}

/// Returns whether `page` is a HID usage page that a key or wallet uses for itself: FIDO's, or one
/// of those left to the makers.
fn keys_page(page: u32) -> bool {
    page == 0xf1d0 || (0xff00..=0xffff).contains(&page)
}

/// Returns whether a HID interface really belongs to a key or wallet, whatever it claims to be.
///
/// That is so when every collection in its report descriptor, at any depth, is on a page that
/// [`keys_page`] accepts. A keyboard, a mouse, a joystick and volume keys are not. Neither is a
/// descriptor that is empty or cannot be read to its end. So nothing that types or points gets into
/// a Space (DV-4).
///
/// The descriptor is read as the kernel reads it (`drivers/hid/hid-core.c`). A usage of four bytes
/// brings its own page, and the current page can be pushed on a stack and popped again. A less
/// exact reader could be made to overlook a keyboard.
pub fn keys_own(report_descriptor: &[u8]) -> bool {
    let d = report_descriptor;
    let (mut i, mut page, mut aside) = (0usize, 0u32, Vec::new());
    // `usages_ok` is false as soon as a usage since the last main item names a page of its own that
    // is not allowed.
    let (mut usages_ok, mut collections) = (true, 0);
    while i < d.len() {
        // Each item is a prefix byte, whose two lowest bits give the size, and then its data.
        let prefix = d[i];
        let size = [0usize, 1, 2, 4][usize::from(prefix & 3)];
        let Some(data) = d.get(i + 1..i + 1 + size) else {
            return false;
        };
        let value = data.iter().rev().fold(0u32, |v, b| v << 8 | u32::from(*b));
        match prefix & 0xfc {
            // Set the usage page, push it, and pop it.
            0x04 => page = value & 0xffff,
            // The kernel's stack holds four pages.
            0xa4 if aside.len() < 4 => aside.push(page),
            0xb4 => match aside.pop() {
                Some(p) => page = p,
                None => return false,
            },
            // A usage, or the first or last one of a range.
            0x08 | 0x18 | 0x28 => usages_ok &= size < 4 || keys_page(value >> 16),
            // A collection begins. This is where the page and the usages before it count.
            0xa0 => {
                if !keys_page(page) || !usages_ok {
                    return false;
                }
                collections += 1;
            }
            // The other main items (input, output, feature, end of collection) end the usages
            // before them.
            0x80 | 0x90 | 0xb0 | 0xc0 => usages_ok = true,
            // A push too many, and the long form of an item, which no device uses.
            0xa4 | 0xfc => return false,
            _ => {}
        }
        i += 1 + size;
    }
    collections > 0
}

/// Returns the first packet that a computer sends to a security key: CTAPHID_INIT on the broadcast
/// channel, with `nonce`. It is as written to the device file: a report number, then 64 bytes.
pub fn fido_hello(nonce: [u8; 8]) -> [u8; 65] {
    let mut p = [0u8; 65];
    p[1..5].copy_from_slice(&[0xff; 4]);
    p[5] = 0x86;
    p[7] = 8;
    p[8..16].copy_from_slice(&nonce);
    p
}

/// Reads a key's answer to [`fido_hello`].
///
/// Returns the channel the key assigned, and whether it speaks the newer protocol CTAP2, in which
/// it can be asked something without a touch. Returns `None` when `answer` does not belong to
/// `nonce`.
pub fn fido_channel(answer: &[u8], nonce: [u8; 8]) -> Option<([u8; 4], bool)> {
    if answer.len() < 24 || answer[..4] != [0xff; 4] || answer[4] != 0x86 || answer[7..15] != nonce
    {
        return None;
    }
    Some((
        [answer[15], answer[16], answer[17], answer[18]],
        answer[23] & 0x04 != 0,
    ))
}

/// Returns the question that every browser asks a key first: authenticatorGetInfo on `channel`, as
/// written to the device file. The key answers without being touched, and nothing on it changes.
pub fn fido_question(channel: [u8; 4]) -> [u8; 65] {
    let mut p = [0u8; 65];
    p[1..5].copy_from_slice(&channel);
    p[5] = 0x90;
    p[7] = 1;
    p[8] = 0x04;
    p
}

/// What one packet from a key means as an answer to [`fido_question`].
#[derive(Debug, PartialEq, Eq)]
pub enum FidoSaid {
    /// The answer begins here, and `more` packets complete it.
    Answer { more: usize },
    /// The key is still working on the answer.
    Working,
    /// The key refuses, because something else keeps it busy or it does not know the question.
    Refused,
    /// The packet belongs to something else.
    Other,
}

/// Returns what a security key's packet means for a question asked on `channel`.
pub fn fido_said(packet: &[u8], channel: [u8; 4]) -> FidoSaid {
    if packet.len() < 8 || packet[..4] != channel {
        return FidoSaid::Other;
    }
    let length = usize::from(packet[5]) << 8 | usize::from(packet[6]);
    match packet[4] {
        // The first byte of the answer is its status, and zero means success.
        0x90 if packet[7] == 0 => FidoSaid::Answer {
            more: length.saturating_sub(57).div_ceil(59),
        },
        0x90 | 0xbf => FidoSaid::Refused,
        0xbb => FidoSaid::Working,
        _ => FidoSaid::Other,
    }
}

/// Returns whether `name` is the name of a device in sysfs, such as `1-1` or `2-1.3`. A root hub
/// (`usb1`) and an interface (`1-1:1.0`) are not.
pub fn is_device_name(name: &str) -> bool {
    !name.contains(':')
        && name.split_once('-').is_some_and(|(bus, port)| {
            !bus.is_empty()
                && bus.bytes().all(|b| b.is_ascii_digit())
                && !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        })
}

#[cfg(target_os = "linux")]
pub use linux::{arrived, leaving, load};

/// The part that works on the real device, through sysfs, `/dev` and `mount`.
#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::sys::locked;
    use std::ffi::CString;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Where the kernel lists USB devices and their interfaces.
    const SYS: &str = "/sys/bus/usb/devices";

    /// What this Space was given of its device, which is taken back when the device goes.
    #[derive(Default)]
    struct Held {
        /// The device files that belong to the user now.
        nodes: Vec<PathBuf>,
        /// The folder a drive is mounted at.
        mount: Option<PathBuf>,
    }

    /// What the Space holds now. `None` while it has no device.
    static HELD: Mutex<Option<Held>> = Mutex::new(None);

    /// Returns whether this VM has a USB controller, which is a PCI device of the class 0x0c03.
    fn has_socket() -> bool {
        let Ok(dir) = fs::read_dir("/sys/bus/pci/devices") else {
            return false;
        };
        dir.flatten().any(|d| {
            fs::read_to_string(d.path().join("class")).is_ok_and(|c| c.trim().starts_with("0x0c03"))
        })
    }

    /// Loads the USB drivers, if this VM has a controller, and tells the kernel to switch on
    /// nothing by itself.
    ///
    /// `load_module` is the agent's own loader. A driver the image lacks is skipped.
    pub fn load(load_module: impl Fn(&str) -> std::io::Result<()>) {
        if !has_socket() {
            return;
        }
        for m in MODULES {
            // A missing driver shows when a device needs it, and the Mac is told then.
            let _ = load_module(&format!("/modules/{m}"));
        }
        if let Ok(dir) = fs::read_dir(SYS) {
            for hub in dir.flatten() {
                if hub.file_name().to_string_lossy().starts_with("usb") {
                    // Whether this worked is checked by `gate_closed` before any device is used.
                    let _ = fs::write(hub.path().join("interface_authorized_default"), "0");
                }
            }
        }
    }

    /// Returns whether every controller still switches on nothing by itself.
    ///
    /// When that is not so, because the setting could not be written, no device is used at all.
    fn gate_closed() -> bool {
        let Ok(dir) = fs::read_dir(SYS) else {
            return false;
        };
        dir.flatten()
            .filter(|hub| hub.file_name().to_string_lossy().starts_with("usb"))
            .all(|hub| {
                fs::read_to_string(hub.path().join("interface_authorized_default"))
                    .is_ok_and(|v| v.trim() == "0")
            })
    }

    /// Reads a number in hexadecimal from a file in sysfs. Returns 0 when that fails, which is a
    /// class that is never switched on.
    fn hex(path: &Path) -> u8 {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| u8::from_str_radix(s.trim(), 16).ok())
            .unwrap_or(0)
    }

    /// Reads a decimal number from a file in sysfs.
    fn number(path: &Path) -> Option<u32> {
        fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    /// Returns the device on the controller. Waits for up to `within` for it to appear.
    fn device(within: Duration) -> Option<PathBuf> {
        let until = Instant::now() + within;
        loop {
            if let Ok(dir) = fs::read_dir(SYS) {
                let mut found: Vec<PathBuf> = dir
                    .flatten()
                    .filter(|d| is_device_name(&d.file_name().to_string_lossy()))
                    .map(|d| d.path())
                    .collect();
                found.sort();
                if let Some(d) = found.into_iter().next() {
                    return Some(d);
                }
            }
            if Instant::now() >= until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Switches on the interfaces that this kind of device may use, and returns how many. The
    /// others stay off.
    ///
    /// The kernel does not look for a driver when an interface is switched on this way. The second
    /// write tells it to (`Documentation/usb/authorization.rst` in the kernel's sources).
    fn switch_on(device: &Path, drive: bool) -> usize {
        let Ok(dir) = fs::read_dir(device) else {
            return 0;
        };
        let mut on = 0;
        for i in dir.flatten() {
            if !i.file_name().to_string_lossy().contains(':') {
                continue;
            }
            let p = i.path();
            let interface = (
                hex(&p.join("bInterfaceClass")),
                hex(&p.join("bInterfaceSubClass")),
                hex(&p.join("bInterfaceProtocol")),
            );
            if switched_on(drive, interface) && fs::write(p.join("authorized"), "1").is_ok() {
                let name = i.file_name();
                if let Err(e) = fs::write(
                    "/sys/bus/usb/drivers_probe",
                    name.to_string_lossy().as_bytes(),
                ) {
                    eprintln!(
                        "sealedoff-agent: device: no driver was looked for ({}): {e}",
                        name.to_string_lossy()
                    );
                }
                on += 1;
            }
        }
        on
    }

    /// Reads one packet from the key. Returns `None` when none arrives within `wait`.
    fn packet(f: &mut fs::File, wait: Duration) -> Option<[u8; 64]> {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let mut fds = libc::pollfd {
            fd: f.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `fds` is one `pollfd`, which is the count that is passed.
        if unsafe { libc::poll(&mut fds, 1, wait.as_millis() as i32) } <= 0 {
            return None;
        }
        let mut p = [0u8; 64];
        (f.read(&mut p).ok()? == 64).then_some(p)
    }

    /// Returns whether the security key at `node` answers the first question every browser asks.
    /// Returns `None` for a device that does not describe itself as a security key, which is asked
    /// nothing.
    ///
    /// The key answers without being touched, and nothing on it changes. A key can be left busy by
    /// something that never ended, and then answers nothing until it is unplugged. The user is told
    /// so, instead of being left with a sign-in that does nothing.
    fn answers(node: &Path, sys: &Path) -> Option<bool> {
        use std::io::Write;
        let descriptor = fs::read(sys.join("device/report_descriptor")).ok()?;
        if !is_fido(&descriptor) {
            return None;
        }
        // Any eight bytes will do to recognise the answer, because nobody else talks to the key
        // now.
        let nonce = *b"SealedOf";
        let mut f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(node)
            .ok()?;
        if f.write_all(&fido_hello(nonce)).is_err() {
            return Some(false);
        }
        // Say hello. The key assigns a channel for the question.
        let Some((channel, newer)) =
            packet(&mut f, Duration::from_secs(1)).and_then(|p| fido_channel(&p, nonce))
        else {
            return Some(false);
        };
        if !newer {
            return Some(true);
        }
        if f.write_all(&fido_question(channel)).is_err() {
            return Some(false);
        }
        // Wait for the answer to the question.
        let until = Instant::now() + Duration::from_secs(2);
        while let Some(p) = packet(&mut f, until.saturating_duration_since(Instant::now())) {
            match fido_said(&p, channel) {
                FidoSaid::Answer { more } => {
                    // Read the rest of the answer, so that the key has finished with it. An answer
                    // is a few hundred bytes long; a key that announces far more does not work.
                    if more > 32 {
                        return Some(false);
                    }
                    let rest = (0..more)
                        .take_while(|_| {
                            packet(&mut f, until.saturating_duration_since(Instant::now()))
                                .is_some()
                        })
                        .count();
                    return Some(rest == more);
                }
                FidoSaid::Refused => return Some(false),
                FidoSaid::Working | FidoSaid::Other => {}
            }
        }
        Some(false)
    }

    /// Gives the device file `path` to `uid` and `gid` with the permissions `mode`. This follows
    /// links, so it is only for files in `/dev`, which belongs to the system.
    fn own(path: &Path, uid: u32, gid: u32, mode: u32) -> bool {
        let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: the path ends in a NUL; the rest is numbers.
        unsafe { libc::chown(c.as_ptr(), uid, gid) == 0 && libc::chmod(c.as_ptr(), mode) == 0 }
    }

    /// Returns whether `sys`, an entry of a class in sysfs, belongs to the device at `device`.
    fn under(sys: &Path, device: &Path) -> bool {
        match (fs::canonicalize(sys), fs::canonicalize(device)) {
            (Ok(s), Ok(d)) => s.starts_with(d),
            _ => false,
        }
    }

    /// Gives a key's or wallet's device files to the Space's user.
    ///
    /// These are its HID files, and the file of the device itself for apps that talk to it
    /// directly. Returns whether there were any, and whether the device can be used, which is false
    /// only for a security key that did not answer.
    fn give_nodes(device: &Path, held: &mut Held) -> (bool, bool) {
        let (uid, gid) = (crate::user::UID, crate::user::GID);
        let until = Instant::now() + Duration::from_secs(5);
        let mut answered = None;
        let mut refused = 0;
        loop {
            if let Ok(dir) = fs::read_dir("/sys/class/hidraw") {
                for h in dir.flatten() {
                    let node = Path::new("/dev").join(h.file_name());
                    if !under(&h.path().join("device"), device) || held.nodes.contains(&node) {
                        continue;
                    }
                    // An interface that turns out not to belong to a key or wallet is switched off
                    // again.
                    let descriptor =
                        fs::read(h.path().join("device/report_descriptor")).unwrap_or_default();
                    if !keys_own(&descriptor) {
                        let off = fs::canonicalize(h.path().join("device"))
                            .ok()
                            .and_then(|hid| hid.parent().map(Path::to_path_buf))
                            .is_some_and(|interface| {
                                fs::write(interface.join("authorized"), "0").is_ok()
                            });
                        eprintln!(
                            "sealedoff-agent: device: a part that is no key's or wallet's; switched off: {off}"
                        );
                        refused += 1;
                        continue;
                    }
                    // The question is asked while the file still belongs to root. Afterwards a
                    // browser that waits for a key would talk to it at the same time.
                    if let Some(yes) = answers(&node, &h.path()) {
                        answered = Some(yes);
                    }
                    if own(&node, uid, gid, 0o600) {
                        held.nodes.push(node);
                    }
                }
            }
            if !held.nodes.is_empty() || refused > 0 || Instant::now() >= until {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // The file of the device itself.
        let hid = held.nodes.len();
        if let (Some(bus), Some(dev)) = (
            number(&device.join("busnum")),
            number(&device.join("devnum")),
        ) {
            let node = PathBuf::from(format!("/dev/bus/usb/{bus:03}/{dev:03}"));
            if own(&node, uid, gid, 0o600) {
                held.nodes.push(node);
            }
        }
        // Browsers find a key with the library libudev, and see no key at all without it. So the
        // log says whether the image has it.
        let finder = ["/usr/lib/libudev.so.1", "/lib/libudev.so.1"]
            .iter()
            .any(|p| Path::new(p).exists());
        eprintln!(
            "sealedoff-agent: device: a key or wallet; {hid} HID nodes and {} in all given to the user; libudev: {finder}; a security key answered: {}",
            held.nodes.len(),
            match answered {
                Some(true) => "yes",
                Some(false) => "NO",
                None => "none asked",
            }
        );
        (!held.nodes.is_empty(), answered != Some(false))
    }

    /// Returns an empty folder in the home for the drive, and makes it if needed.
    ///
    /// It is [`DRIVE_FOLDER`], or that name with a number when the user has something in a folder
    /// of that name. This is called with the user's rights, so that a new folder belongs to the
    /// user.
    fn drive_folder(home: &Path) -> Option<PathBuf> {
        for n in 1..=9 {
            let name = if n == 1 {
                DRIVE_FOLDER.to_string()
            } else {
                format!("{DRIVE_FOLDER} {n}")
            };
            let p = home.join(name);
            // A link, or anything else that is no folder, was put there by somebody and is passed
            // over.
            if fs::symlink_metadata(&p).is_ok_and(|m| !m.is_dir()) {
                continue;
            }
            let empty = fs::read_dir(&p).map(|mut d| d.next().is_none());
            match empty {
                Ok(true) => return Some(p),
                Ok(false) => continue,
                Err(_) => {
                    fs::DirBuilder::new().mode(0o700).create(&p).ok()?;
                    return Some(p);
                }
            }
        }
        None
    }

    /// Mounts `source` on the folder `target`, as the filesystem `fs_type` with the options `data`.
    /// Returns whether that worked.
    fn mount_at(source: &Path, target: &Path, fs_type: &str, data: &str) -> bool {
        let (Ok(s), Ok(t), Ok(f), Ok(d)) = (
            CString::new(source.as_os_str().as_bytes()),
            CString::new(target.as_os_str().as_bytes()),
            CString::new(fs_type),
            CString::new(data),
        ) else {
            return false;
        };
        let data = if data.is_empty() {
            std::ptr::null()
        } else {
            d.as_ptr() as *const libc::c_void
        };
        // A program on a drive never gets more rights than the user who runs it, and a device file
        // on it does not work.
        let flags = libc::MS_NOSUID | libc::MS_NODEV;
        // The folder is in the user's home, where a link could take its place at any moment. So it
        // is opened first, as a real folder and not through a link, and the drive is mounted on
        // what was opened.
        // SAFETY: `t` ends in a NUL and lives through the call.
        let fd = unsafe {
            libc::open(
                t.as_ptr(),
                libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return false;
        }
        let Ok(opened) = CString::new(format!("/proc/self/fd/{fd}")) else {
            return false;
        };
        // SAFETY: each string ends in a NUL and lives through the call, and `data` may be null.
        let ok = unsafe { libc::mount(s.as_ptr(), opened.as_ptr(), f.as_ptr(), flags, data) == 0 };
        // SAFETY: `fd` was opened above, and nothing else uses it.
        unsafe { libc::close(fd) };
        ok
    }

    /// Mounts a drive at a folder in the home, for the Space's user. Returns whether a disk
    /// appeared, and whether it could be mounted.
    fn open_drive(device: &Path, held: &mut Held) -> (bool, bool) {
        // Wait for the kernel to make a disk of the device.
        let until = Instant::now() + Duration::from_secs(10);
        let disk = loop {
            let found = fs::read_dir("/sys/block").ok().and_then(|dir| {
                dir.flatten()
                    .find(|b| {
                        b.file_name().to_string_lossy().starts_with("sd")
                            && under(&b.path().join("device"), device)
                    })
                    .map(|b| b.file_name().to_string_lossy().into_owned())
            });
            match found {
                // The kernel knows the disk's size only a moment after the disk appears.
                Some(d) if number(Path::new(&format!("/sys/block/{d}/size"))) > Some(0) => {
                    break Some(d)
                }
                _ if Instant::now() >= until => break None,
                _ => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        let Some(disk) = disk else {
            return (false, false);
        };
        // List its partitions in order, and last the whole disk, for a drive without a partition
        // table.
        std::thread::sleep(Duration::from_millis(300));
        let mut parts: Vec<String> = fs::read_dir(format!("/sys/block/{disk}"))
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with(&disk) && n.len() > disk.len())
                    .collect()
            })
            .unwrap_or_default();
        parts.sort();
        parts.push(disk);
        let folder = crate::user::as_user(|| drive_folder(Path::new(crate::user::HOME)));
        let Some(folder) = folder.ok().flatten() else {
            return (true, false);
        };
        // Mount the first partition that holds a filesystem we know.
        for part in &parts {
            let node = Path::new("/dev").join(part);
            for (fs_type, data) in FILESYSTEMS {
                if mount_at(&node, &folder, fs_type, data) {
                    held.mount = Some(folder);
                    return (true, true);
                }
            }
        }
        let _ = fs::remove_dir(&folder);
        (true, false)
    }

    /// Takes over a device that the Mac has just put on the controller. `drive` is the kind the Mac
    /// named.
    ///
    /// Returns whether the Space's user has it, and whether it can be used: a drive could be read,
    /// or a security key answered.
    pub fn arrived(drive: bool) -> (bool, bool) {
        // Clear up after a device that was unplugged without notice.
        leaving();
        let Some(device) = device(Duration::from_secs(5)) else {
            eprintln!("sealedoff-agent: device: nothing appeared in the socket");
            return (false, false);
        };
        if !gate_closed() {
            eprintln!("sealedoff-agent: device: a socket switches parts on by itself; not used");
            return (false, false);
        }
        let on = switch_on(&device, drive);
        eprintln!(
            "sealedoff-agent: device: {} in the socket; {on} of its parts switched on ({})",
            device.display(),
            if drive { "a drive" } else { "a key or wallet" }
        );
        if on == 0 {
            return (false, false);
        }
        let mut held = Held::default();
        let got = if drive {
            open_drive(&device, &mut held)
        } else {
            give_nodes(&device, &mut held)
        };
        if drive {
            // The log gets the number of entries at the drive's top, never their names.
            let entries = held
                .mount
                .as_ref()
                .and_then(|m| fs::read_dir(m).ok())
                .map(|d| d.count());
            eprintln!(
                "sealedoff-agent: device: a drive; found: {}, opened: {} at {:?}; entries at its top: {entries:?}",
                got.0, got.1, held.mount
            );
        }
        *locked(&HELD) = Some(held);
        got
    }

    /// Gives the device back before it goes: writes out and unmounts a drive, and takes the device
    /// files from the user. Returns false when a program was still using the drive.
    pub fn leaving() -> bool {
        let Some(held) = locked(&HELD).take() else {
            return true;
        };
        let mut clean = true;
        if let Some(folder) = held.mount {
            crate::sys::sync();
            if let Ok(c) = CString::new(folder.as_os_str().as_bytes()) {
                // SAFETY: the path ends in a NUL.
                if unsafe { libc::umount2(c.as_ptr(), 0) } != 0 {
                    // A program still has a file open on the drive. The drive is unmounted all the
                    // same, and what is written is synced.
                    clean = false;
                    // SAFETY: `c` is the path from above, which ends in a NUL.
                    unsafe { libc::umount2(c.as_ptr(), libc::MNT_DETACH) };
                    crate::sys::sync();
                }
            }
            let _ = fs::remove_dir(&folder);
        }
        for node in held.nodes {
            let _ = own(&node, 0, 0, 0o600);
        }
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_gets_its_storage_part_and_nothing_else() {
        assert!(switched_on(true, (0x08, 0x06, 0x50)));
        assert!(switched_on(true, (0x08, 0x06, 0x62)));
        // A device that calls itself a drive may also carry a keyboard, a network card or a maker's
        // own interface.
        for other in [
            (0x03, 1, 1),
            (0x02, 6, 0),
            (0x0a, 0, 0),
            (0xff, 0, 0),
            (0xe0, 1, 1),
        ] {
            assert!(!switched_on(true, other), "{other:?}");
        }
    }

    #[test]
    fn a_key_gets_what_a_key_has_and_never_storage_a_network_or_a_typing_keyboard() {
        // A YubiKey has a keyboard for one-time passwords, a FIDO interface and a smart card.
        assert!(!switched_on(false, (0x03, 1, 1)));
        assert!(switched_on(false, (0x03, 0, 0)));
        assert!(switched_on(false, (0x0b, 0, 0)));
        // A wallet's own interface, and its update mode.
        assert!(switched_on(false, (0xff, 0, 0)));
        assert!(switched_on(false, (0xfe, 1, 2)));
        for other in [
            (0x08, 6, 0x50),
            (0x02, 6, 0),
            (0x0a, 0, 0),
            (0xe0, 1, 1),
            (0x03, 1, 2),
            (0x09, 0, 0),
        ] {
            assert!(!switched_on(false, other), "{other:?}");
        }
    }

    #[test]
    fn only_a_device_on_the_socket_is_taken_for_one() {
        for name in ["1-1", "2-1", "1-1.3", "12-4.1.2"] {
            assert!(is_device_name(name), "{name}");
        }
        for name in ["usb1", "1-0:1.0", "2-1:1.0", "", "-1", "1-", "a-1", "1-x"] {
            assert!(!is_device_name(name), "{name}");
        }
    }

    #[test]
    fn a_security_key_is_known_by_its_own_description_and_asked_what_a_browser_asks() {
        // The start of a YubiKey's FIDO report descriptor, and of its keyboard's.
        assert!(is_fido(&[0x06, 0xd0, 0xf1, 0x09, 0x01, 0xa1, 0x01]));
        assert!(!is_fido(&[0x05, 0x01, 0x09, 0x06, 0xa1, 0x01]));
        assert!(!is_fido(&[]));
        let nonce = [9, 8, 7, 6, 5, 4, 3, 2];
        let hello = fido_hello(nonce);
        // The CTAP specification's CTAPHID_INIT: broadcast channel, command 0x86, 8 bytes.
        assert_eq!(
            hello[..16],
            [0, 0xff, 0xff, 0xff, 0xff, 0x86, 0, 8, 9, 8, 7, 6, 5, 4, 3, 2]
        );
        assert!(hello[16..].iter().all(|b| *b == 0));
        // What a real YubiKey 5 with firmware 5.7.4 answered: a channel, and that it speaks CTAP2.
        let hex = |h: &str| -> Vec<u8> {
            let mut v: Vec<u8> = (0..h.len() / 2)
                .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
                .collect();
            v.resize(64, 0);
            v
        };
        let answer = hex("ffffffff86001109080706050403020494686b0205070405");
        let channel = [0x04, 0x94, 0x68, 0x6b];
        assert_eq!(fido_channel(&answer, nonce), Some((channel, true)));
        assert_eq!(fido_channel(&answer, [1; 8]), None);
        assert_eq!(fido_channel(&answer[..20], nonce), None);
        // An older key says that it has no CTAP2, and is asked nothing more.
        let mut older = answer.clone();
        older[23] = 0x01;
        assert_eq!(fido_channel(&older, nonce), Some((channel, false)));
        // authenticatorGetInfo: command 0x90, one byte, 0x04.
        let q = fido_question(channel);
        assert_eq!(q[..9], [0, 0x04, 0x94, 0x68, 0x6b, 0x90, 0, 1, 0x04]);
        assert!(q[9..].iter().all(|b| *b == 0));
        // The same key's real answer to the question had 0x177 bytes: this packet and six more.
        let first = hex("0494686b90017700b10184665532465f56326846");
        assert_eq!(fido_said(&first, channel), FidoSaid::Answer { more: 6 });
        // The same key, kept busy by something that never ended, refused everything.
        let busy = hex("0494686bbf000106");
        assert_eq!(fido_said(&busy, channel), FidoSaid::Refused);
        // Just plugged in, the key first reported that it was working on the answer.
        assert_eq!(
            fido_said(&hex("0494686bbb000101"), channel),
            FidoSaid::Working
        );
        // A status that is not zero, a packet of another channel, and one that is too short.
        assert_eq!(
            fido_said(&hex("0494686b90000101"), channel),
            FidoSaid::Refused
        );
        assert_eq!(fido_said(&first, [1, 2, 3, 4]), FidoSaid::Other);
        assert_eq!(fido_said(&first[..6], channel), FidoSaid::Other);
        // An answer that fits one packet has no more.
        assert_eq!(
            fido_said(&hex("0494686b90003900"), channel),
            FidoSaid::Answer { more: 0 }
        );
        assert_eq!(
            fido_said(&hex("0494686b90003a00"), channel),
            FidoSaid::Answer { more: 1 }
        );
    }

    #[test]
    fn only_a_keys_or_wallets_own_part_stays_on() {
        // How a YubiKey's FIDO interface begins, with its reports, and a wallet's interface on a
        // maker's page.
        assert!(keys_own(&[
            0x06, 0xd0, 0xf1, 0x09, 0x01, 0xa1, 0x01, 0x09, 0x20, 0x15, 0x00, 0x26, 0xff, 0x00,
            0x75, 0x08, 0x95, 0x40, 0x81, 0x02, 0x09, 0x21, 0x95, 0x40, 0x91, 0x02, 0xc0
        ]));
        assert!(keys_own(&[0x06, 0xa0, 0xff, 0x09, 0x01, 0xa1, 0x01, 0xc0]));
        // The keyboard and mouse examples of the USB HID specification begin like this, and so do a
        // keypad, a pointer, a joystick, and volume and media keys.
        for usage in [0x06, 0x02, 0x07, 0x01, 0x04] {
            assert!(!keys_own(&[0x05, 0x01, 0x09, usage, 0xa1, 0x01, 0xc0]));
        }
        assert!(!keys_own(&[0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0xc0]));
        // An empty descriptor, a page without a collection, an item cut short and a long item.
        for d in [&[][..], &[0x06, 0xd0, 0xf1], &[0x06, 0xd0], &[0xfe, 0, 0]] {
            assert!(!keys_own(d), "{d:x?}");
        }
    }

    /// Each of these descriptors would hide a keyboard from a reader that is less exact than the
    /// kernel.
    #[test]
    fn a_keyboard_is_found_however_it_is_described() {
        // The keyboard comes after a collection that belongs to a key.
        assert!(!keys_own(&[
            0x06, 0xd0, 0xf1, 0x09, 0x01, 0xa1, 0x01, 0xc0, 0x05, 0x01, 0x09, 0x06, 0xa1, 0x01,
            0xc0
        ]));
        // The keyboard is inside a key's collection, once as a physical one and once as an
        // application.
        for kind in [0x00, 0x01] {
            assert!(!keys_own(&[
                0x06, 0xd0, 0xf1, 0x09, 0x01, 0xa1, 0x01, 0x05, 0x01, 0x09, 0x06, 0xa1, kind, 0xc0,
                0xc0
            ]));
        }
        // The usage brings its own page (generic desktop, keyboard) while a maker's page is
        // current, also as the first of a range.
        for item in [0x0b, 0x1b] {
            assert!(!keys_own(&[
                0x06, 0xa0, 0xff, item, 0x06, 0x00, 0x01, 0x00, 0xa1, 0x01, 0xc0
            ]));
        }
        // The keyboard is the first of two usages, which is the one that counts.
        assert!(!keys_own(&[
            0x06, 0xa0, 0xff, 0x0b, 0x06, 0x00, 0x01, 0x00, 0x09, 0x01, 0xa1, 0x01, 0xc0
        ]));
        // The desktop page is pushed, a maker's page is named, and the desktop page is popped
        // again.
        assert!(!keys_own(&[
            0x05, 0x01, 0xa4, 0x06, 0xa0, 0xff, 0xb4, 0x09, 0x06, 0xa1, 0x01, 0xc0
        ]));
        // A pop without a push, and more pushes than the kernel's stack holds.
        assert!(!keys_own(&[
            0x06, 0xa0, 0xff, 0xb4, 0x09, 0x01, 0xa1, 0x01, 0xc0
        ]));
        assert!(!keys_own(&[
            0x06, 0xa0, 0xff, 0xa4, 0xa4, 0xa4, 0xa4, 0xa4, 0x09, 0x01, 0xa1, 0x01, 0xc0
        ]));
    }

    #[test]
    fn no_driver_for_what_never_crosses() {
        for m in MODULES {
            for never in [
                "net", "cdc", "rndis", "r815", "asix", "wifi", "bt", "snd", "uvc", "video",
                "usbkbd", "usbmouse",
            ] {
                assert!(!m.contains(never), "{m}");
            }
        }
    }
}
