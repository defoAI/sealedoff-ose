// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Locks, breaks and asks the Spaces' virtual machines, for the journeys.
//!
//! Where it fits:
//! - The commands are called by the journeys about a Space's life, the internet and throwaways
//!   (the Mac app's journeys).
//! - What happens when the Mac really locks begins in `../engine/lock_guard.rs`, which is off
//!   during a test.

use crate::shell::Shared;
use sealedoff_command::command;

/// Closes the Spaces that ask before they open, as happens when the Mac locks, and returns their
/// ids. One that forgets is paused instead. Every other Space keeps running.
#[command]
pub async fn test_mac_lock(app: Shared<'_>) -> Result<Vec<String>, String> {
    let again = app.settings_now().touch_id_after_lock;
    let d = app.desktop.clone();
    // On a thread of its own, as when the Mac really locks, because the windows are closed on the
    // main thread.
    crate::shell::spawn_blocking(move || d.close_asking(again).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

/// Locks the Mac's Spaces while the VM process of Space `id` hangs and its disks' sockets are gone.
///
/// This proves that a Space closes even if its VM process answers nothing. Returns the ids of the
/// closed Spaces, how many milliseconds it took, and whether the process is gone.
#[command]
pub async fn test_lock_with_a_dead_vm(
    app: Shared<'_>,
    id: String,
) -> Result<(Vec<String>, u64, bool), String> {
    use sealedoff_engine::monitor::Kind;
    let vms = app.monitor.snapshot();
    let pid = vms
        .iter()
        .find(|v| v.kind == Kind::Space && v.subject == id)
        .and_then(|v| v.pid)
        .ok_or("no such VM")? as i32;
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || {
        // Only sockets that this app itself has open are looked at, and of those only the ones for
        // this Space's disks.
        let out = std::process::Command::new("/usr/sbin/lsof")
            .args(["-a", "-U", "-F", "n", "-p", &std::process::id().to_string()])
            .output()
            .map_err(|e| e.to_string())?;
        let names = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut gone = 0;
        for n in names.lines().filter_map(|l| l.strip_prefix('n')) {
            if n.ends_with(".nbd") && n.contains(&id) && std::fs::remove_file(n).is_ok() {
                gone += 1;
            }
        }
        if gone == 0 {
            return Err(format!("no disk socket of {id} in: {names}"));
        }
        // SAFETY: this only sends a signal, to the VM process that this app started and has not
        // waited for.
        if unsafe { libc::kill(pid, libc::SIGSTOP) } != 0 {
            return Err("the VM process could not be stopped".into());
        }
        // The process hangs now. Closing the Spaces is timed.
        let at = std::time::Instant::now();
        let closed = d.close_asking(false).map_err(|e| e.to_string());
        let ms = at.elapsed().as_millis() as u64;
        // SAFETY: signal 0 only asks whether the process exists; nothing is sent.
        let dead = unsafe { libc::kill(pid, 0) } != 0;
        if !dead {
            // SAFETY: this only sends a signal, to the process that was stopped above and still
            // exists.
            unsafe { libc::kill(pid, libc::SIGCONT) };
        }
        Ok((closed?, ms, dead))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Asks Space `id`'s agent to try the network from inside, and returns whether it got an answer and
/// what that was.
///
/// `kind` is `resolve` to look the name up, or anything else to fetch it over HTTP. The checks that
/// a Space makes before its traffic is let through are not part of this.
#[command]
pub async fn test_probe(
    app: Shared<'_>,
    id: String,
    kind: String,
    name: String,
) -> Result<(bool, String), String> {
    use sealedoff_protocol::{GuestMsg, HostMsg, Probe};
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || {
        let ch = d
            .engine
            .lock()
            .unwrap()
            .connect(&id, 1024)
            .map_err(|e| e.to_string())?;
        let mut s = sealedoff_engine::session::Session::open(ch, 11).map_err(|e| e.to_string())?;
        let probe = match kind.as_str() {
            "resolve" => Probe::Resolve { name },
            _ => Probe::Http { name, secs: 20 },
        };
        s.send(&HostMsg::NetProbe { probe })
            .map_err(|e| e.to_string())?;
        // Other messages may come before the answer.
        loop {
            if let GuestMsg::Probed { ok, detail } = s.recv().map_err(|e| e.to_string())? {
                return Ok((ok, detail));
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Kills Space `id`'s VM process, as a crash would, and returns its process number. The app has to
/// notice by itself.
#[command]
pub fn test_kill_vm(app: Shared<'_>, id: String) -> Result<u32, String> {
    let pid = app
        .desktop
        .engine
        .lock()
        .unwrap()
        .monitor()
        .snapshot()
        .into_iter()
        .find(|w| w.subject == id && w.kind == sealedoff_engine::monitor::Kind::Space)
        .and_then(|w| w.pid)
        .ok_or_else(|| format!("{id} has no VM process"))?;
    // SAFETY: this only sends a signal, to a VM process that this app started.
    if unsafe { libc::kill(pid as i32, libc::SIGKILL) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(pid)
}
