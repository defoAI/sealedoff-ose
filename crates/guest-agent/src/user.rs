// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes the ordinary user of a Space, and lets the agent work with that user's rights.
//!
//! A Space's apps run as `user` (uid 1000) and never as root. The home, which is the only disk that
//! is kept, belongs to that user. The account is added to the root filesystem at every start,
//! because that disk is thrown away each time; so no template has to contain it.
//!
//! How it works:
//! 1. When a Space starts, [`add_account`] writes the account and [`take_home`] gives it the home.
//! 2. [`run_as_user`] makes a program start as the user, and [`end_apps`] ends the user's programs
//!    when the Space stops.
//! 3. [`as_user`] does a piece of the agent's own work with the user's rights, so that a path an
//!    app named leads nowhere the app could not go itself.
//!
//! Where it fits:
//! - `init.rs` calls the first part, and `launch.rs` and `sound.rs` start programs with the second.
//!   [`as_user`] is called wherever the agent touches the home; `main.rs` lists the exceptions.
//! - The functions that edit `/etc/passwd`, `/etc/group` and `/etc/shadow` work on text, so they
//!   are tested on any computer. `user_tests.rs` tries the rest in a real VM.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

/// The user's name.
pub const NAME: &str = "user";
/// The user's id.
pub const UID: u32 = 1000;
/// The id of the user's own group.
pub const GID: u32 = 1000;
pub use sealedoff_protocol::guest::HOME;
/// The other groups the user is in, for the sound and video devices.
const EXTRA_GROUPS: &[&str] = &["audio", "video"];

/// Returns whether this VM has a home, which is a second disk beside the system's.
///
/// A Space has one, and so has an appliance, which keeps Tor's entry guards there; a builder has
/// none. An appliance is started just as a Space is, with the account, the home and the watch on
/// memory, although no app will use them, because one way to start is easier to get right than two.
pub fn has_home() -> bool {
    fs::metadata("/dev/vdb").is_ok()
}

/// Returns the text of `/etc/passwd` with the user in it. It is unchanged when the user is there
/// already.
pub fn passwd_with_user(passwd: &str) -> String {
    if passwd.lines().any(|l| l.split(':').next() == Some(NAME)) {
        return passwd.to_string();
    }
    let mut out = passwd.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("{NAME}:x:{UID}:{GID}:{NAME}:{HOME}:/bin/sh\n"));
    out
}

/// Returns the text of `/etc/shadow` with a locked password for the user, so that nobody can log in
/// as it.
pub fn shadow_with_user(shadow: &str) -> String {
    if shadow.lines().any(|l| l.split(':').next() == Some(NAME)) {
        return shadow.to_string();
    }
    let mut out = shadow.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("{NAME}:!::0:::::\n"));
    out
}

/// Returns the text of `/etc/group` with the user's own group, and with the user in the groups of
/// [`EXTRA_GROUPS`].
pub fn group_with_user(group: &str) -> String {
    let mut lines: Vec<String> = group.lines().map(str::to_string).collect();
    for l in lines.iter_mut() {
        let mut f: Vec<String> = l.split(':').map(str::to_string).collect();
        if f.len() == 4 && EXTRA_GROUPS.contains(&f[0].as_str()) {
            let mut members: Vec<&str> = f[3].split(',').filter(|m| !m.is_empty()).collect();
            if !members.contains(&NAME) {
                members.push(NAME);
                f[3] = members.join(",");
                *l = f.join(":");
            }
        }
    }
    if !lines.iter().any(|l| l.split(':').next() == Some(NAME)) {
        lines.push(format!("{NAME}:x:{GID}:{NAME}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Returns the id of the group called `name`. `None` when the image has no such group.
fn group_id(group: &str, name: &str) -> Option<u32> {
    let line = group.lines().find(|l| l.split(':').next() == Some(name))?;
    line.split(':').nth(2)?.parse().ok()
}

/// Returns the group ids that the user's processes get: the user's own, and those of
/// [`EXTRA_GROUPS`] that exist.
pub fn group_ids(group: &str) -> Vec<u32> {
    let mut ids = vec![GID];
    for l in group.lines() {
        let f: Vec<&str> = l.split(':').collect();
        if f.len() == 4 && EXTRA_GROUPS.contains(&f[0]) {
            if let Ok(id) = f[2].parse() {
                ids.push(id);
            }
        }
    }
    ids
}

/// Adds the account to this start's root filesystem, and gives it the sound devices.
pub fn add_account() {
    let edit = |path: &str, f: fn(&str) -> String| {
        let before = fs::read_to_string(path).unwrap_or_default();
        let after = f(&before);
        if after != before {
            if let Err(e) = fs::write(path, after) {
                eprintln!("sealedoff-agent: cannot add the user to {path}: {e}");
            }
        }
    };
    edit("/etc/passwd", passwd_with_user);
    edit("/etc/group", group_with_user);
    edit("/etc/shadow", shadow_with_user);
    let groups = fs::read_to_string("/etc/group").unwrap_or_default();
    crate::sound::set_up(group_id(&groups, "audio"));
}

/// Gives the home to the user, and closes it to everyone else.
///
/// A home that belongs to root is given over whole. That is a new one, or one from the time when
/// apps ran as root.
pub fn take_home(home: &Path) {
    let Ok(m) = fs::symlink_metadata(home) else {
        return;
    };
    if m.uid() != UID {
        give_tree(home);
    }
    let _ = fs::set_permissions(home, fs::Permissions::from_mode(0o700));
}

/// Makes `old`, where the home was before, a link to `home`. Apps of Spaces made then have written
/// the old path into their files, and each of those paths still has to lead to the same file.
///
/// A folder at `old` is the system's own, on the disk that is thrown away at every start, and the
/// home used to cover it. It is deleted, but only if it is on the disk of `system`: a disk mounted
/// there could be somebody's files. Returns whether `old` leads to `home` afterwards.
pub fn keep_old_path(old: &Path, home: &Path, system: &Path) -> bool {
    match fs::symlink_metadata(old) {
        Ok(m) if m.file_type().is_symlink() => {
            return fs::read_link(old).is_ok_and(|to| to == home)
        }
        Ok(m) if m.is_dir() => {
            if !fs::symlink_metadata(system).is_ok_and(|s| s.dev() == m.dev()) {
                return false;
            }
            let _ = fs::remove_dir_all(old);
        }
        Ok(_) => {
            let _ = fs::remove_file(old);
        }
        Err(_) => {}
    }
    std::os::unix::fs::symlink(home, old).is_ok()
}

/// Gives one path to the user. Of a link, the link itself is given, not what it points at.
pub fn give(path: &Path) {
    let _ = std::os::unix::fs::lchown(path, Some(UID), Some(GID));
}

/// Gives a path and everything under it to the user. Links are not followed, and other filesystems
/// are not entered.
pub fn give_tree(path: &Path) {
    let Ok(top) = fs::symlink_metadata(path) else {
        return;
    };
    let dev = top.dev();
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        give(&p);
        let Ok(m) = fs::symlink_metadata(&p) else {
            continue;
        };
        if m.is_dir() && m.dev() == dev {
            if let Ok(dir) = fs::read_dir(&p) {
                stack.extend(dir.flatten().map(|e| e.path()));
            }
        }
    }
}

/// Runs `work` on this thread with the user's rights and no others, then takes the agent's rights
/// back.
///
/// Whatever the agent does with a path that an app named goes through here, and so does nearly
/// everything it does in the home (`main.rs` lists the exceptions). The kernel then judges each
/// step as if the user took it, so a link that is swapped in at any moment leads nowhere the user
/// could not go already.
///
/// `work` cannot see `/proc`. Through `/proc/self/fd` the kernel lets any thread of the agent reach
/// the files the agent has open, even in folders that are closed to the user.
///
/// Only this thread changes, and meanwhile the user can neither signal nor trace the agent. Fails
/// when the rights could not be taken, and `work` was not run then. A call inside `work` always
/// fails.
#[cfg(target_os = "linux")]
pub fn as_user<T>(work: impl FnOnce() -> T) -> std::io::Result<T> {
    // A builder has no such user, and no app that could name a path.
    if !has_home() {
        return Ok(work());
    }
    let _rights = rights::Users::take().inspect_err(|e| {
        eprintln!("sealedoff-agent: cannot take the user's rights: {e}");
    })?;
    Ok(work())
}

/// Taking the user's rights on one thread, and giving them back.
#[cfg(target_os = "linux")]
mod rights {
    use super::{group_ids, GID, UID};
    use std::fs::File;
    use std::io::{Error, Result};
    use std::os::fd::AsRawFd;
    use std::sync::LazyLock;

    /// The user's groups, read once.
    static GROUPS: LazyLock<Vec<libc::gid_t>> =
        LazyLock::new(|| group_ids(&std::fs::read_to_string("/etc/group").unwrap_or_default()));

    /// The kernel's `_LINUX_CAPABILITY_VERSION_3`, which uses two sets of 32 bits.
    const VERSION: u32 = 0x2008_0522;

    /// The kernel's `__user_cap_header_struct`. A `pid` of 0 is the calling thread.
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }

    /// The kernel's `__user_cap_data_struct`: 32 bits of each set of capabilities.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Caps {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }

    /// Two views of the mounted filesystems: the agent's own, and the same without `/proc`. A drive
    /// that is mounted later appears in both.
    struct Views {
        agents: File,
        without_proc: File,
    }

    /// The two views, made when they are first needed. If that fails, no work is done with the
    /// user's rights.
    static VIEWS: LazyLock<Result<Views>> = LazyLock::new(|| {
        // A thread of its own makes the second view, because the thread that does so moves into it.
        // The thread ends afterwards.
        std::thread::spawn(|| {
            let mine = || File::open("/proc/thread-self/ns/mnt");
            let agents = mine()?;
            share_mounts(libc::MS_SHARED)?;
            // SAFETY: the call takes a number and changes this thread only.
            check(unsafe { libc::unshare(libc::CLONE_NEWNS) }.into())?;
            share_mounts(libc::MS_SLAVE)?;
            let without_proc = mine()?;
            // SAFETY: the path is a constant string that ends in a NUL.
            check(unsafe { libc::umount2(c"/proc".as_ptr(), libc::MNT_DETACH) }.into())?;
            if std::path::Path::new("/proc/self").exists() {
                return Err(Error::other("/proc is still there"));
            }
            Ok(Views {
                agents,
                without_proc,
            })
        })
        .join()
        .unwrap_or_else(|_| Err(Error::other("the thread that makes the view ended")))
    });

    /// Sets in which direction later mounts pass between copies of this thread's view.
    fn share_mounts(way: libc::c_ulong) -> Result<()> {
        // SAFETY: both strings end in a NUL, and null is allowed where these flags make the kernel
        // read nothing.
        check(
            unsafe {
                libc::mount(
                    c"none".as_ptr(),
                    c"/".as_ptr(),
                    std::ptr::null(),
                    libc::MS_REC | way,
                    std::ptr::null(),
                )
            }
            .into(),
        )
    }

    /// Makes this thread see the view `mounts` from now on.
    fn look_at(mounts: &File) -> Result<()> {
        // SAFETY: `mounts` is an open file of a mount namespace, and the flag is a number.
        check(unsafe { libc::setns(mounts.as_raw_fd(), libc::CLONE_NEWNS) }.into())
    }

    /// Turns the result of a system call into its error when it is negative.
    fn check(rc: libc::c_long) -> Result<()> {
        if rc < 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    /// Returns the calling thread's capabilities.
    fn caps() -> Result<[Caps; 2]> {
        let head = Header {
            version: VERSION,
            pid: 0,
        };
        let mut caps = [Caps::default(); 2];
        // SAFETY: version 3 reads one header and writes two sets, which is what is passed.
        check(unsafe { libc::syscall(libc::SYS_capget, &head, caps.as_mut_ptr()) })?;
        Ok(caps)
    }

    /// Sets the calling thread's capabilities.
    fn set_caps(caps: &[Caps; 2]) -> Result<()> {
        let head = Header {
            version: VERSION,
            pid: 0,
        };
        // SAFETY: version 3 reads one header and two sets, which is what is passed.
        check(unsafe { libc::syscall(libc::SYS_capset, &head, caps.as_ptr()) })
    }

    /// Sets this thread's supplementary groups. The system call is made directly, because the C
    /// library's `setgroups` changes every thread of the process.
    fn set_groups(groups: &[libc::gid_t]) -> Result<()> {
        // SAFETY: the kernel reads as many ids as the slice is long.
        check(unsafe { libc::syscall(libc::SYS_setgroups, groups.len(), groups.as_ptr()) })
    }

    /// Returns this thread's supplementary groups.
    fn groups() -> Result<Vec<libc::gid_t>> {
        // SAFETY: a count of zero only asks how many there are, and nothing is written.
        let n = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        check(n.into())?;
        let mut ids = vec![0; n as usize];
        // SAFETY: `ids` has room for the `n` ids asked for.
        let n = unsafe { libc::getgroups(n, ids.as_mut_ptr()) };
        check(n.into())?;
        ids.truncate(n as usize);
        Ok(ids)
    }

    /// Sets the user and group that this thread's access to files is judged by.
    ///
    /// The calls report no failure, so each is made a second time, which returns the id that is in
    /// force.
    fn set_files_ids(uid: libc::uid_t, gid: libc::gid_t) -> Result<()> {
        // SAFETY: the calls take and return plain numbers.
        let (u, g) = unsafe {
            libc::setfsgid(gid);
            libc::setfsuid(uid);
            (libc::setfsuid(uid), libc::setfsgid(gid))
        };
        if (u as u32, g as u32) != (uid, gid) {
            return Err(Error::from_raw_os_error(libc::EPERM));
        }
        Ok(())
    }

    /// Returns whether this thread's access to files is judged as root's.
    fn is_roots() -> bool {
        // SAFETY: the call takes a number. An id that does not exist changes nothing, and the call
        // returns the one in force.
        unsafe { libc::setfsuid(libc::uid_t::MAX) == 0 }
    }

    /// The user's rights on this thread. Dropping it gives the thread the agent's rights back.
    pub struct Users {
        views: &'static Views,
        /// The capabilities to give back.
        caps: [Caps; 2],
        /// The groups to give back.
        groups: Vec<libc::gid_t>,
    }

    impl Users {
        /// Gives this thread the user's rights, until the result is dropped.
        pub fn take() -> Result<Self> {
            // This thread already works with the user's rights. When the inner work ended, the
            // outer work would go on with the agent's.
            if !is_roots() {
                return Err(Error::from_raw_os_error(libc::EPERM));
            }
            let views = VIEWS.as_ref().map_err(|e| Error::other(e.to_string()))?;
            // A thread that shares its working folder with others cannot change its view alone, so
            // it gets its own first.
            // SAFETY: the call takes a number and changes this thread only.
            check(unsafe { libc::unshare(libc::CLONE_FS) }.into())?;
            // This is made before anything else changes. If a later step fails, dropping it undoes
            // the steps before.
            let before = Users {
                views,
                caps: caps()?,
                groups: groups()?,
            };
            look_at(&views.without_proc)?;
            set_groups(&GROUPS)?;
            set_files_ids(UID, GID)?;
            // The ids have already dropped the capabilities that open other people's files. The
            // rest are dropped too, because the kernel shows some things only to a tracer or an
            // administrator.
            let mut none = before.caps;
            none.iter_mut().for_each(|c| c.effective = 0);
            set_caps(&none)?;
            Ok(before)
        }
    }

    impl Drop for Users {
        fn drop(&mut self) {
            let back = set_caps(&self.caps)
                .and_then(|()| set_files_ids(0, 0))
                .and_then(|()| set_groups(&self.groups))
                .and_then(|()| look_at(&self.views.agents));
            if let Err(e) = back {
                // The order above makes sure that the thread keeps fewer rights than it had, never
                // more.
                eprintln!("sealedoff-agent: cannot take the agent's rights back: {e}");
            }
        }
    }
}

/// Makes `cmd` run as the user. The process changes its groups, its group and its user before the
/// program starts, and neither it nor anything it starts can gain rights again: a program with
/// setuid, which an app may bring, runs as the user too.
pub fn run_as_user(cmd: &mut Command) {
    run_in_group(cmd, Path::new(crate::memory::JOIN), false);
}

/// Does the same as [`run_as_user`], in the cgroup whose file `join` is. With `may_gain` it can
/// gain rights from a program that has them, which only Docker needs, for two helpers of its own.
pub fn run_in_group(cmd: &mut Command, join: &Path, may_gain: bool) {
    let join = std::ffi::CString::new(join.as_os_str().as_encoded_bytes()).unwrap_or_default();
    let groups: Vec<libc::gid_t> = group_ids(&fs::read_to_string("/etc/group").unwrap_or_default());
    cmd.env("USER", NAME).env("LOGNAME", NAME).env("HOME", HOME);
    #[cfg(not(target_os = "linux"))]
    let _ = may_gain;
    // SAFETY: between fork and exec only async-signal-safe calls are made, on numbers, on constant
    // strings, and on a list and a string made before. Nothing is allocated and no lock is taken.
    unsafe {
        cmd.pre_exec(move || {
            // The agent is never closed for lack of memory, but the programs it starts can be. They
            // join the group that is held to the Space's size, while the process still has the
            // right to.
            say_zero(c"/proc/self/oom_score_adj");
            say_zero(&join);
            if libc::setgroups(groups.len() as _, groups.as_ptr()) != 0
                || libc::setgid(GID) != 0
                || libc::setuid(UID) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            if !may_gain && libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Has `cmd` stay root, in the cgroup whose file `join` is. Only a Space's start-up script is
/// started so. Like every program the agent starts, it can be closed for lack of memory and counts
/// in the Space's size; unlike the others it keeps root's rights, and files it makes can be read by
/// the Space's user unless it says otherwise.
pub fn run_as_root(cmd: &mut Command, join: &Path) {
    let join = std::ffi::CString::new(join.as_os_str().as_encoded_bytes()).unwrap_or_default();
    // SAFETY: between fork and exec only async-signal-safe calls are made, on numbers, on a
    // constant string and on a string made before. Nothing is allocated and no lock is taken.
    unsafe {
        cmd.pre_exec(move || {
            say_zero(c"/proc/self/oom_score_adj");
            say_zero(&join);
            libc::umask(0o022);
            Ok(())
        });
    }
}

/// Writes "0" to `file`, and ignores a failure. It allocates nothing, because it runs between fork
/// and exec.
fn say_zero(file: &std::ffi::CStr) {
    // SAFETY: `file` ends in a NUL, one byte of a constant string is written, and only this
    // function uses the descriptor.
    unsafe {
        let fd = libc::open(file.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd >= 0 {
            libc::write(fd, c"0".as_ptr().cast(), 1);
            libc::close(fd);
        }
    }
}

/// Returns whether `status`, the text of `/proc/<pid>/status`, is that of a living process of the
/// user's.
fn is_the_users(status: &str) -> bool {
    let field = |k: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|v| v.split_whitespace().next())
    };
    field("Uid:") == Some(&UID.to_string()) && !matches!(field("State:"), Some("Z" | "X"))
}

/// Returns the ids of the user's living processes.
pub fn users_processes() -> Vec<libc::pid_t> {
    let Ok(dir) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|p: &libc::pid_t| {
            fs::read_to_string(format!("/proc/{p}/status")).is_ok_and(|s| is_the_users(&s))
        })
        .collect()
}

/// Returns the ids of the user's living processes that belong to no service.
fn apps() -> Vec<libc::pid_t> {
    let services = crate::memory::services();
    let mut all = users_processes();
    all.retain(|p| !services.contains(p));
    all
}

/// Asks every app to end, and waits until they have. A service is no app: `services.rs` ends those in
/// their own way.
///
/// They first get TERM, as from a desktop, and then HUP, as from a terminal that closes, because a
/// shell ignores TERM. This takes five seconds at most, whatever an app does.
pub fn end_apps() {
    for (signal, tenths) in [(libc::SIGTERM, 40), (libc::SIGHUP, 10)] {
        for p in apps() {
            crate::sys::signal(p, signal);
        }
        for _ in 0..tenths {
            if apps().is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str =
        "root:x:0:0:root:/root:/bin/sh\nnobody:x:65534:65534:nobody:/:/sbin/nologin\n";
    const GROUP: &str = "root:x:0:root\naudio:x:18:\nvideo:x:27:root\nusers:x:100:games\n";

    #[test]
    fn only_the_users_living_processes_are_ended() {
        let s = |uid: &str, state: &str| {
            format!("Name:\tx\nState:\t{state} (x)\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n")
        };
        assert!(is_the_users(&s("1000", "S")));
        assert!(!is_the_users(&s("0", "S")), "never the system's");
        assert!(!is_the_users(&s("1000", "Z")), "ended already");
        assert!(!is_the_users(""));
    }

    /// The system's own folder at the old path becomes a link to the home, once. A folder on
    /// another disk is never deleted.
    #[test]
    fn the_old_path_leads_to_the_home() {
        let top = std::env::temp_dir().join(format!("sealedoff-old-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&top);
        let (old, home) = (top.join("root"), top.join("home/user"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(old.join("sub")).unwrap();
        fs::write(old.join(".profile"), "the system's").unwrap();
        // `/dev` is on another disk than the temporary folder, as a mounted home would be.
        assert!(!keep_old_path(&old, &home, Path::new("/dev")));
        assert!(old.join(".profile").is_file());
        assert!(keep_old_path(&old, &home, &top));
        assert!(
            keep_old_path(&old, &home, &top),
            "a second time changes nothing"
        );
        assert_eq!(fs::read_link(&old).unwrap(), home);
        fs::write(home.join("a.txt"), "kept").unwrap();
        assert_eq!(fs::read_to_string(old.join("a.txt")).unwrap(), "kept");
        // A link to another place is left alone, and is said not to lead home.
        fs::remove_file(&old).unwrap();
        std::os::unix::fs::symlink(&top, &old).unwrap();
        assert!(!keep_old_path(&old, &home, &top));
        fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn the_account_is_added_once() {
        let once = passwd_with_user(PASSWD);
        assert!(once.ends_with("user:x:1000:1000:user:/home/user:/bin/sh\n"));
        assert_eq!(passwd_with_user(&once), once);
        assert!(passwd_with_user("root:x:0:0::/root:/bin/sh").contains("/bin/sh\nuser:"));
        let shadow = shadow_with_user("root:*::0:::::\n");
        assert!(shadow.ends_with("user:!::0:::::\n"));
        assert_eq!(shadow_with_user(&shadow), shadow);
    }

    #[test]
    fn the_user_gets_its_group_and_the_sound_and_video_groups() {
        let g = group_with_user(GROUP);
        assert!(g.contains("audio:x:18:user\n"));
        assert!(g.contains("video:x:27:root,user\n"));
        assert!(g.contains("users:x:100:games\n"), "other groups untouched");
        assert!(g.ends_with("user:x:1000:user\n"));
        assert_eq!(group_with_user(&g), g);
        assert_eq!(group_ids(&g), vec![1000, 18, 27]);
        assert_eq!(group_ids(""), vec![1000]);
        // The group is found wherever it stands, and `None` is returned when it is missing.
        assert_eq!(group_id(&g, "audio"), Some(18));
        assert_eq!(group_id("video:x:27:\naudio:x:18:\n", "audio"), Some(18));
        assert_eq!(group_id("video:x:27:\n", "audio"), None);
    }

    #[test]
    fn a_name_that_only_starts_like_the_user_is_another_account() {
        let p = "users:x:1001:1001::/home/users:/bin/sh\n";
        assert!(passwd_with_user(p).contains("\nuser:x:1000"));
    }
}
