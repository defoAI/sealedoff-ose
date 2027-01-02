// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Boots the VM: loads the drivers, switches to the root disk, mounts the home and starts the
//! compositor.
//!
//! The agent is the VM's first process (PID 1), so it does what an init system does elsewhere. It
//! is started twice. The first time it runs from the initramfs, a small filesystem in memory that
//! only finds the disk. It then replaces itself with the agent on that disk, which carries on; the
//! variable `SEALEDOFF_ROOT` tells the two apart.
//!
//! How it works:
//! 1. From the initramfs: the kernel modules are loaded, compressed memory is turned on, and
//!    [`switch_root`] starts the agent again from the root disk.
//! 2. From the disk: the folders in memory are mounted, then the Space's own disk as its home
//!    ([`open_home`]), and the network is brought up.
//! 3. [`start_compositor`] starts the program that draws the Space's windows, and waits until it is
//!    ready.
//!
//! Where it fits:
//! - Called by `agent.rs` before it listens for the Mac.
//! - `user.rs` makes the account the apps run as, `memory.rs` limits what they use, and `usb.rs`
//!   loads the drivers for USB devices.

use crate::children::Start;
use crate::elsewhere::AGENT;
use crate::files;
use crate::sys::PATH;
use crate::user::HOME;
use sealedoff_protocol::guest::OLD_HOME;
use std::ffi::CString;
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::process::Command;

/// The kernel modules to load from the initramfs, in this order: vsock, the disk, ext4 for the root
/// filesystem, the network, a VPN's tunnels, and sound. A module that is missing from the image, or
/// has no device in this VM, is skipped.
const MODULES: &[&str] = &[
    "vsock.ko",
    "vmw_vsock_virtio_transport_common.ko",
    "vmw_vsock_virtio_transport.ko",
    "virtio_blk.ko",
    "crc16.ko",
    "mbcache.ko",
    "jbd2.ko",
    "ext4.ko",
    "af_packet.ko",
    "failover.ko",
    "net_failover.ko",
    "virtio_net.ko",
    // The tunnels of a VPN appliance: WireGuard, and `tun` for OpenVPN.
    "libchacha.ko",
    "libpoly1305.ko",
    "libchacha20poly1305.ko",
    "libcurve25519.ko",
    "udp_tunnel.ko",
    "ip6_udp_tunnel.ko",
    "wireguard.ko",
    "tun.ko",
    "snd.ko",
    "snd-timer.ko",
    "snd-pcm.ko",
    "virtio_snd.ko",
];

/// Where the compositor may be: on the root disk of a Space, or in the initramfs of the minimal
/// test image.
const COMPOSITOR: &[&str] = &["/usr/libexec/sealedoff/compositor", "/compositor"];

/// Where the compositor finds its keymaps. Its own copy comes first, because the shared folder
/// belongs to a package that goes when the last app needing it is removed, and without keymaps no
/// window opens in the Space.
const KEYMAPS: &[&str] = &["/usr/libexec/sealedoff/xkb", "/usr/share/X11/xkb"];

/// Prepares the VM for its programs, in one of the two stages.
///
/// Does nothing when the agent is not PID 1, as when somebody starts it by hand.
pub(crate) fn boot() {
    if std::process::id() != 1 {
        return;
    }
    if std::env::var_os("SEALEDOFF_ROOT").is_none() {
        from_initramfs();
    } else {
        from_disk();
    }
}

/// The first stage: loads the drivers and switches to the root disk. Returns only when there is no
/// disk, or the switch failed.
fn from_initramfs() {
    for (src, target, fs_type) in [
        ("proc", "/proc", "proc"),
        ("sysfs", "/sys", "sysfs"),
        ("devtmpfs", "/dev", "devtmpfs"),
    ] {
        mount(src, target, fs_type, 0, "");
    }
    for m in MODULES {
        // A module that is not in this image, or whose device this VM does not have, is skipped.
        let _ = load_module(&format!("/modules/{m}"), params(m));
    }
    // Compressed memory is turned on before anything needs it.
    crate::memory::compress(|m| load_module(m, ""));
    // A Space that may have USB devices has a virtual USB controller. Its drivers are loaded now,
    // but no device is switched on until the Mac says which one the user handed over.
    crate::usb::load(|m| load_module(m, ""));
    // Nothing in this VM may have the kernel look for a module by itself.
    // An empty text would write nothing at all.
    let _ = fs::write("/proc/sys/kernel/modprobe", "\n");
    // A Space's root filesystem is on /dev/vda: the image it shares with others, under a layer of
    // its own that is encrypted and served by the engine. The minimal test image has no disk, and
    // stays here.
    if fs::metadata("/dev/vda").is_ok() {
        switch_root();
    }
}

/// The second stage: mounts what programs expect, opens the home and brings the network up. Powers
/// the VM off when the home cannot be opened.
fn from_disk() {
    keep_modules();
    // These folders are in memory. Anyone in this VM may write to them, as /tmp is everywhere; the
    // sticky bit keeps one user from deleting another's files. That holds for /run too, because
    // apps look there for the Space's display (`XDG_RUNTIME_DIR`) and put sockets of their own
    // beside it. The agent's own sockets are in a folder that belongs to root.
    for (src, target, fs_type) in [
        ("tmpfs", "/run", "tmpfs"),
        ("tmpfs", "/tmp", "tmpfs"),
        ("tmpfs", "/dev/shm", "tmpfs"),
    ] {
        mount(src, target, fs_type, 0, "mode=1777");
    }
    mount("devpts", "/dev/pts", "devpts", 0, "");
    mount("cgroup2", "/sys/fs/cgroup", "cgroup2", 0, "");
    if crate::user::has_home() && !open_home() {
        // With an empty folder in place of the home, whatever the user did would be lost when the
        // Space stops. So the VM powers off instead: the Mac says that the Space did not start, and
        // its disk is unchanged.
        return crate::sys::power_off();
    }
    // The network is the broker on the Mac or in an appliance, which answers DHCP in milliseconds.
    // This is done before the agent listens, because an app installed right after the start needs
    // to resolve names. A Space without internet has no network device, and `udhcpc` gives up after
    // 10 tries.
    let _ = Command::new("/bin/sh")
        .args(["-c", "ip link set lo up; ip link set eth0 up; udhcpc -i eth0 -q -f -n -t 10 -T 1 >/dev/null 2>&1"])
        .env("PATH", PATH)
        .run();
}

/// Mounts the Space's own disk as its home, and prepares it for the user. Returns false when the
/// disk cannot be mounted; nothing else is done then.
///
/// The home is all that is kept of a Space: the root disk under it is thrown away at every start.
pub(crate) fn open_home() -> bool {
    let flags = libc::MS_NODEV | libc::MS_NOSUID;
    if mount("/dev/vdb", HOME, "ext4", flags, "") != 0 {
        eprintln!(
            "sealedoff-agent: cannot mount the Space's disk: {}",
            std::io::Error::last_os_error()
        );
        return false;
    }
    let home = std::path::Path::new(HOME);
    // Its disk may have become larger since the last start.
    if let Err(e) = crate::disk::grow(home, std::path::Path::new("/sys/class/block/vdb/size")) {
        eprintln!("sealedoff-agent: the home did not grow: {e}");
    }
    // The Space's apps run as an ordinary user, and this is that user's home.
    crate::user::add_account();
    crate::memory::make_group();
    crate::user::take_home(home);
    // The home was at another path once, which apps of that time wrote into their files.
    if !crate::user::keep_old_path(
        std::path::Path::new(OLD_HOME),
        home,
        std::path::Path::new("/"),
    ) {
        eprintln!("sealedoff-agent: {OLD_HOME} does not lead to the home");
    }
    // The entry "In a throwaway", for files and links.
    crate::opener::install_throwaway_entry();
    // Delete what a crash left of files that were being received.
    files::clean_leftovers(home);
    true
}

/// Switches from the initramfs to the root disk, and starts the agent again from there.
///
/// /dev/vda becomes `/`, with /dev, /proc and /sys moved into it, and `execve` replaces this
/// process. Returns only when a step failed; the agent then carries on from the initramfs.
fn switch_root() {
    let _ = fs::create_dir_all("/newroot");
    if mount("/dev/vda", "/newroot", "ext4", 0, "") != 0 {
        eprintln!(
            "sealedoff-agent: cannot mount /dev/vda: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    for d in ["/dev", "/proc", "/sys"] {
        let target = format!("/newroot{d}");
        let _ = fs::create_dir_all(&target);
        mount(d, &target, "", libc::MS_MOVE, "");
    }
    // The first filesystem can't be reached by a path from here on. The folder with the modules for
    // services stays open instead, and the agent on the disk gets it.
    let kept = File::open("/modules/services").map(|f| {
        // SAFETY: `f` is open, and the call takes numbers only.
        unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETFD, 0) };
        std::os::fd::IntoRawFd::into_raw_fd(f)
    });
    let agent = CString::new(AGENT).unwrap();
    // SAFETY: every string ends in a NUL and lives until `execve`, and the two lists given to
    // `execve` end in a null pointer.
    unsafe {
        if libc::chdir(c"/newroot".as_ptr()) != 0
            || libc::mount(
                c".".as_ptr(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_MOVE,
                std::ptr::null(),
            ) != 0
            || libc::chroot(c".".as_ptr()) != 0
            || libc::chdir(c"/".as_ptr()) != 0
        {
            eprintln!(
                "sealedoff-agent: switch_root failed: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
        let env = [
            CString::new("SEALEDOFF_ROOT=1").unwrap(),
            CString::new(format!("PATH={PATH}")).unwrap(),
            CString::new(format!("{KEPT}={}", kept.unwrap_or(-1))).unwrap(),
        ];
        let envp: Vec<*const libc::c_char> = env
            .iter()
            .map(|c| c.as_ptr())
            .chain(std::iter::once(std::ptr::null()))
            .collect();
        let argv = [agent.as_ptr(), std::ptr::null()];
        libc::execve(agent.as_ptr(), argv.as_ptr(), envp.as_ptr());
    }
    eprintln!(
        "sealedoff-agent: exec {AGENT} failed: {}",
        std::io::Error::last_os_error()
    );
}

/// Starts the compositor and returns when it is ready for apps. Does nothing in an image without
/// one, such as an appliance's.
///
/// The compositor runs as root, as the agent does; `main.rs` says why.
pub(crate) fn start_compositor() {
    let Some(path) = COMPOSITOR.iter().find(|p| fs::metadata(p).is_ok()) else {
        return;
    };
    let _ = fs::create_dir_all("/run");
    match Command::new(path)
        .env("XDG_RUNTIME_DIR", "/run")
        .env(
            "XKB_CONFIG_ROOT",
            KEYMAPS
                .iter()
                .find(|p| fs::metadata(format!("{p}/rules/evdev")).is_ok())
                .unwrap_or(&KEYMAPS[1]),
        )
        .stdout(std::process::Stdio::piped())
        .start()
    {
        // An app that starts before the compositor listens finds no display. So wait for the line
        // the compositor prints once its keymap is built.
        Ok(mut c) => {
            crate::memory::spare_from_closing(c.id());
            if let Some(out) = c.stdout.take() {
                use std::io::BufRead;
                let ready = std::io::BufReader::new(out)
                    .lines()
                    .take(16)
                    .any(|l| l.map(|l| l == "COMPOSITOR READY").unwrap_or(false));
                if !ready {
                    eprintln!("sealedoff-agent: the compositor never said it was ready");
                }
            }
            // The apps run as the Space's user, so the display's socket has to belong to that user.
            if crate::user::has_home() {
                for f in ["/run/wayland-0", "/run/wayland-0.lock"] {
                    crate::user::give(std::path::Path::new(f));
                }
            }
            std::thread::spawn(move || {
                let status = c.wait();
                eprintln!("sealedoff-agent: compositor exited: {status:?}");
            });
        }
        Err(e) => eprintln!("sealedoff-agent: compositor did not start: {e}"),
    }
}

/// The variable that names the open folder with the modules for services.
const KEPT: &str = "SEALEDOFF_MODULES";
/// The open folder with the modules for services, once the agent runs from the disk.
static MODULES_KEPT: std::sync::OnceLock<File> = std::sync::OnceLock::new();

/// Takes over the folder with the modules for services, so that no program the agent starts has it.
fn keep_modules() {
    use std::os::fd::FromRawFd;
    let fd = std::env::var(KEPT).ok().and_then(|n| n.parse::<i32>().ok());
    if let Some(fd) = fd.filter(|fd| *fd > 2) {
        // SAFETY: the agent opened this descriptor for itself before it started again, and nothing
        // else in this process uses it.
        let folder = unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            File::from_raw_fd(fd)
        };
        let _ = MODULES_KEPT.set(folder);
    }
}

/// Loads the module `name` from the folder that was kept.
pub(crate) fn load_kept_module(name: &str) -> std::io::Result<()> {
    let folder = MODULES_KEPT
        .get()
        .ok_or_else(|| std::io::Error::other("no modules were kept"))?;
    load_module(
        &format!("/proc/self/fd/{}/{name}.ko", folder.as_raw_fd()),
        "",
    )
}

/// Returns the parameters for a kernel module.
///
/// The sound card gets short periods, so that a short sound is played whole and stays in step with
/// the picture, and few enough of them that those of every stream fit in the card's queue together.
fn params(module: &str) -> &'static str {
    match module {
        "virtio_snd.ko" => "pcm_period_ms_max=20 pcm_periods_min=3 pcm_periods_max=8",
        _ => "",
    }
}

/// Loads the kernel module at `path` with `params`. A module that is loaded already counts as
/// success.
fn load_module(path: &str, params: &str) -> std::io::Result<()> {
    let file = File::open(path)?;
    let params = CString::new(params).unwrap_or_default();
    // SAFETY: `file` is open for the whole call, and `params` ends in a NUL.
    let rc = unsafe { libc::syscall(libc::SYS_finit_module, file.as_raw_fd(), params.as_ptr(), 0) };
    if rc < 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EEXIST) {
            return Err(e);
        }
    }
    Ok(())
}

/// Mounts `source` on `target`, which is made if it is missing. An empty `fs_type` or `data` is
/// passed as null. Returns what `mount(2)` returns: 0 for success.
fn mount(source: &str, target: &str, fs_type: &str, flags: libc::c_ulong, data: &str) -> i32 {
    let _ = fs::create_dir_all(target);
    let (s, t, f, d) = (
        CString::new(source).unwrap(),
        CString::new(target).unwrap(),
        CString::new(fs_type).unwrap(),
        CString::new(data).unwrap(),
    );
    let fs_ptr = if fs_type.is_empty() {
        std::ptr::null()
    } else {
        f.as_ptr()
    };
    let data_ptr = if data.is_empty() {
        std::ptr::null()
    } else {
        d.as_ptr() as *const libc::c_void
    };
    // SAFETY: each string ends in a NUL and lives through the call, or is null where that is
    // allowed.
    unsafe { libc::mount(s.as_ptr(), t.as_ptr(), fs_ptr, flags, data_ptr) }
}
