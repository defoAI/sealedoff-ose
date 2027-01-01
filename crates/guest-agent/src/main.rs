// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! SealedOff's agent: the program that runs a Linux VM from the inside.
//!
//! The VM may be a Space, a builder that makes a template, or an appliance that stands between a
//! Space and the internet. In each of them the agent is the first process (PID 1) and runs as root.
//! It listens on a vsock port, and does what SealedOff's app on the Mac asks for in the messages of
//! `crates/protocol`.
//!
//! How it works:
//! - Started without arguments, the program is the agent itself ([`agent::main`]).
//! - Started with arguments, it is one of three commands for the Space's own apps, which hand their
//!   arguments to the running agent: `open <path or link>` for "In a throwaway", and for Files
//!   `send --copy|--move <paths…>` and `open-here <path>`.
//!
//! Where it fits:
//! - It is built into the image that every VM starts from (`scripts/build-space-image.sh`). On the
//!   Mac, `crates/engine` and `crates/desktop-macos` talk to it.
//! - `crates/guest-compositor` draws the Space's windows, and `crates/guest-files` is the app Files.
//!
//! # The files of this crate
//!
//! | File | What it does |
//! | --- | --- |
//! | `agent.rs` | Serves the connections to the Mac, and hands each message to the file that does it |
//! | `init.rs` | Boots the VM: drivers, disks, network, compositor |
//! | `user.rs` | The Space's ordinary user: the account, and doing things with its rights |
//! | `children.rs`, `watch.rs` | Starting programs and collecting them; stopping one that hangs |
//! | `launch.rs`, `apps.rs` | Starting apps; reading which apps there are |
//! | `memory.rs`, `sound.rs`, `usb.rs`, `language.rs` | Memory limits; sound; USB devices; language and time zone |
//! | `opener.rs`, `elsewhere.rs` | "In a throwaway", and files given to this Space; its rules |
//! | `sends.rs`, `files.rs` | Sending files to other Spaces; the work on the files |
//! | `services.rs` | Docker and PostgreSQL in the background, and their end when the Space closes |
//! | `startup.rs` | A Space's start-up script: run as root before the apps open, and its check |
//! | `home.rs` | The files of a Space file, unpacked into the home and packed from it |
//! | `packages.rs`, `catalog.rs`, `icons.rs`, `kits.rs`, `mirror.rs` | In a builder: packages, the list of apps, their icons, kits, and a developer's cache |
//! | `appliance.rs`, `torctl.rs`, `pihole.rs`, `vpn.rs` | In an appliance: the service and its broker; Tor, Pi-hole and VPNs |
//! | `probe.rs`, `exit.rs` | Checks of the network from inside a Space and from a gateway |
//! | `sys.rs`, `tar.rs` | Calls into the kernel; reading an archive |
//! | `checks.rs`, `vpn_server.rs` | Only with the feature `checks`: programs and a VPN server for the self-tests |
//!
//! # Which account runs what
//!
//! | Program | Account |
//! | --- | --- |
//! | The agent | root: it mounts disks, loads drivers, starts programs as other users and ends the VM. A path that an app named, or that lies in the home, it touches with the user's rights ([`user::as_user`]), except as described below |
//! | The compositor | root: it maps the display's memory, a file of the kernel's that only root may open. It reads what every app sends it |
//! | A Space's apps, Files, the sound server | `user` (uid 1000), and so the three commands above. None of them can gain rights by starting a program that has more |
//! | A Space's start-up script, and what it starts | root, if the Space's owner let it run ([`startup`]). It is the one program of a Space that is, and it can do in its Space what the agent can |
//! | Docker and PostgreSQL | `user` too. Docker's helpers may use the numbers 100000 to 165535 for the other accounts inside containers |
//! | In a builder: apk, curl, tar | root: they make the system |
//! | In an appliance: OpenVPN, Pi-hole's `pihole-FTL` | root: OpenVPN makes the tunnel and its routes, and neither shares the VM with an app |
//! | In an appliance: Tor | `tor`: it starts as root and changes to that account by itself |
//!
//! The agent does three things in the home as root. For each there is a reason why nothing an app
//! left in the home can turn it to another place:
//!
//! - Before any app runs, it gives the home to its user and deletes what a crash left of a send
//!   ([`user::take_home`], [`files::clean_leftovers`]). It changes only entries on the home's own
//!   disk, and of a link the link itself.
//! - It unpacks the files of a Space file into the home, and packs the home ([`home`]). That is done
//!   in a VM started for the job, and each folder on the way is opened without following a link.
//! - It mounts a drive on a folder of the home, which must be a real folder when it is opened, and
//!   removes that folder, empty, when the drive goes ([`usb`]).
//!
//! The boundary is the VM, not the account (docs/security-model.md). An app that takes over the
//! compositor is root in its own Space. It had that Space's files already, the system is thrown away
//! at the next start, and it has gained nothing outside the Space. Giving the compositor an account
//! of its own, once it has mapped the memory, would put one more step in the way; that is not done.

#[cfg(target_os = "linux")]
mod agent;
#[cfg(target_os = "linux")]
mod appliance;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod apps;
#[cfg(target_os = "linux")]
mod catalog;
#[cfg(all(target_os = "linux", feature = "checks"))]
mod checks;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod children;
#[cfg(target_os = "linux")]
mod disk;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod elsewhere;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod exit;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod files;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod home;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod icons;
#[cfg(target_os = "linux")]
mod init;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod kits;
#[cfg(target_os = "linux")]
mod language;
#[cfg(target_os = "linux")]
mod launch;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod memory;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod mirror;
#[cfg(target_os = "linux")]
mod opener;
#[cfg(target_os = "linux")]
mod packages;
#[cfg(target_os = "linux")]
mod pihole;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod probe;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod project;
#[cfg(target_os = "linux")]
mod sends;
#[cfg(target_os = "linux")]
mod services;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod sound;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod startup;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod sys;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod tar;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod torctl;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod usb;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod user;
#[cfg(all(test, target_os = "linux"))]
#[allow(
    clippy::disallowed_methods,
    reason = "its processes are the tests' own, and nothing collects them"
)]
mod user_tests;
#[cfg(target_os = "linux")]
mod vpn;
#[cfg(all(target_os = "linux", feature = "checks"))]
mod vpn_server;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod watch;

// The agent is PID 1, so a panic that ended it would end the VM, and with it whatever the apps had
// not saved. With unwinding, a panic ends only the thread it happens in (`sys::locked`, `home`),
// and rights taken from that thread for the user's sake are given back (`user::as_user`).
#[cfg(all(target_os = "linux", not(panic = "unwind")))]
compile_error!("build the guest's programs with --profile guest, not --release");

/// Runs one of the three commands when the first argument names it. Without one, this process is the
/// agent.
#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("open") => std::process::exit(opener::open_command(&args[1..])),
        Some("send") => std::process::exit(sends::send_command(&args[1..])),
        Some("open-here") => std::process::exit(sends::open_here_command(&args[1..])),
        _ => {}
    }
    agent::main();
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("sealedoff-guest-agent runs inside a Space (Linux)");
    std::process::exit(2);
}
