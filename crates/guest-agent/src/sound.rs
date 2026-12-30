// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Connects a Space's apps to its sound card.
//!
//! Most apps play through a small PulseAudio server that runs as the Space's own user and knows
//! this one card. Firefox needs such a server: over ALSA alone it is silent about half the time,
//! because its library reads a setting it never made (`alsa_get_max_channel_count` in cubeb). Apps
//! that know only ALSA use the card directly, each with a stream of its own, and the Mac mixes all
//! streams.
//!
//! How it works:
//! 1. [`set_up`] gives the sound devices to the group `audio`, and writes the settings that lead
//!    apps to the card and the server. They are written at every start, on a root disk that is
//!    thrown away.
//! 2. [`start`] runs the server, and starts it again if it ends.
//! 3. [`stop`] keeps it from being started again while the Space stops.
//!
//! Where it fits:
//! - `user.rs` calls [`set_up`] when it adds the account. `agent.rs` calls [`start`] and [`stop`].
//! - The card is SealedOff's own virtio device, and `crates/sound` is its side on the Mac.

use crate::children::Start;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// ALSA's settings: apps use the card directly. ALSA's own mixer, `dmix`, plays nothing with this
/// kernel, and is not needed because the Mac mixes.
const ASOUND: &str = r#"pcm.!default { type asym playback.pcm "plughw:0,0" capture.pcm "plughw:0,0" }
ctl.!default { type hw card 0 }
"#;

/// The sound server's program.
const SERVER: &str = "/usr/bin/pulseaudio";
/// The folder for the server's socket and state.
const DIR: &str = "/run/pulse";
/// The settings of the server's clients: its address, and that an app never starts a server of its
/// own.
const CLIENT: &str = "default-server = unix:/run/pulse/native\nautospawn = no\n";
/// The server's arguments.
///
/// No cookie is needed, because only the Space's user can reach the socket: its folder has mode
/// 0700. An idle server releases the card after a second, so that the Mac shows a Space as playing
/// only while it plays.
const ARGS: &[&str] = &[
    "-n",
    "--daemonize=no",
    "--exit-idle-time=-1",
    "--realtime=no",
    "--high-priority=no",
    "--use-pid-file=no",
    "--log-level=error",
    "-L",
    "module-alsa-sink device=hw:0,0 sink_name=mac format=s16le rate=48000 channels=2 tsched=0 fragments=4 fragment_size=1920",
    "-L",
    "module-suspend-on-idle timeout=1",
    "-L",
    "module-native-protocol-unix socket=/run/pulse/native auth-cookie-enabled=0",
];
/// How many times the server is started. After that the Space has no sound until its next start.
const STARTS: u32 = 5;

/// Set when the Space is stopping, so that the server is not started again.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Returns whether this VM has a sound card.
fn has_card() -> bool {
    fs::metadata("/dev/snd/pcmC0D0p").is_ok()
}

/// Makes the sound card usable for the Space's user.
///
/// The devices are given to the group `audio`, whose id is passed, because the kernel makes them
/// root's alone. The settings that lead apps to the card and the server are written too. Does
/// nothing without a sound card.
pub fn set_up(audio: Option<u32>) {
    let Ok(dir) = fs::read_dir("/dev/snd") else {
        return;
    };
    for e in dir.flatten() {
        if let Some(gid) = audio {
            let _ = std::os::unix::fs::lchown(e.path(), Some(0), Some(gid));
        }
        let _ = fs::set_permissions(e.path(), fs::Permissions::from_mode(0o660));
    }
    let write = |path: &str, text: &str| {
        if let Err(e) = fs::write(path, text) {
            eprintln!("sealedoff-agent: no sound setup: {e}");
        }
    };
    write("/etc/asound.conf", ASOUND);
    if fs::metadata(SERVER).is_ok() {
        let _ = fs::create_dir_all("/etc/pulse");
        write("/etc/pulse/client.conf", CLIENT);
    }
}

/// Starts the server and keeps it running.
///
/// Does nothing when the Space has no sound card, or its template has no server, as those built by
/// early versions do not.
pub fn start() {
    if !has_card() || fs::metadata(SERVER).is_err() {
        return;
    }
    let _ = fs::create_dir_all(DIR);
    let _ = fs::set_permissions(DIR, fs::Permissions::from_mode(0o700));
    crate::user::give(Path::new(DIR));
    std::thread::spawn(|| {
        for _ in 0..STARTS {
            let mut cmd = Command::new(SERVER);
            cmd.args(ARGS)
                .current_dir("/")
                .env("PULSE_RUNTIME_PATH", DIR)
                .env("PULSE_STATE_PATH", DIR)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            crate::user::run_as_user(&mut cmd);
            let status = cmd.run();
            if STOPPING.load(Ordering::SeqCst) {
                return;
            }
            eprintln!("sealedoff-agent: the sound server ended: {status:?}");
            std::thread::sleep(Duration::from_secs(1));
            if STOPPING.load(Ordering::SeqCst) {
                return;
            }
        }
    });
}

/// Keeps the server from being started again, because the Space is stopping.
pub fn stop() {
    STOPPING.store(true, Ordering::SeqCst);
}
