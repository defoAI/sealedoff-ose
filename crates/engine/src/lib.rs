// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The engine of SealedOff: everything the product decides, does and keeps, as one library.
//!
//! SealedOff runs apps in sealed areas called *Spaces*. Each Space is a Linux virtual machine of
//! its own with encrypted disks, or, as a *Mac Space*, a macOS one. The engine makes, starts, stops
//! and deletes Spaces, holds their keys while they are open, carries their network traffic, and
//! decides what may pass between two Spaces or between a Space and the Mac. The Mac app and the
//! developer's command line link this crate; there is no daemon and no server.
//!
//! # What a Space is made of
//!
//! - **A record ([`SpaceRecord`])**: its name, kind, settings and apps. It holds no secret, and is
//!   sealed so that a change made from outside is noticed.
//! - **A key**: 64 random bytes that encrypt its home. On disk the key exists only wrapped: for
//!   this Mac's Secure Enclave, for the master password and the recovery key, or for a password of
//!   the Space's own.
//! - **A root disk**: the system and the apps. It is the current version of the Space's *template*
//!   under a layer that is thrown away at every start.
//! - **A home disk**: the user's files, encrypted, and kept from one start to the next. A Space
//!   that *forgets* starts with an empty one each time.
//!
//! A Mac Space has a disk of its own instead of a template, and needs no agent; see [`macs`].
//!
//! How it works:
//! 1. [`SpaceManager::open`] reads the state folder. Records that decide trust are checked against
//!    their seals, and one that fails is put at its safest settings.
//! 2. Starting a Space checks its boot files, unwraps its key (which may ask for Touch ID or a
//!    password), serves its two disks to one VM process, and boots the VM. The VM process gets
//!    decrypted blocks and never the key.
//! 3. While the Space runs, a control session talks to the *agent*, SealedOff's program inside the
//!    VM. Everything the agent says is checked and never trusted. Every network frame passes
//!    through the engine, which applies the Space's rules.
//! 4. Locking the Space stops the VM and wipes the key, so that its home is unreadable until the
//!    user opens it again. A Space that forgets is paused by a lock instead and keeps its key,
//!    because stopping it would lose its files. A new Mac Space's key also waits in memory, without
//!    a VM, from its making until it is set up.
//! 5. What was decided or changed is noted in the sealed Audit log.
//!
//! Where it fits:
//! - [`SpaceManager`] is the one way in. Its state is in `manager.rs`; nearly every other module
//!   adds an `impl SpaceManager` for its own subject.
//! - Called by the Mac app (the app's commands), by `crates/desktop-macos` (windows, clipboard
//!   and devices on the Mac) and by `crates/cli` (the developer's command line).
//! - The engine reaches the platform through the traits of `crates/hypervisor`: `Hypervisor` and
//!   `Vm` for virtual machines, `KeyStore` for keys, `DeviceHost` for USB devices. Tests use a fake
//!   for each. `crates/hv-apple`, `crates/keys-apple` and `crates/platform-macos` implement them
//!   for the Mac.
//! - What a setting means is decided in `crates/policy`, disks are encrypted in `crates/storage`,
//!   connections are made in `crates/netbroker`, and the agent's language is `crates/protocol`.
//!
//! # The modules
//!
//! The manager and its state folder:
//! - `manager`: the state of the engine while it runs, and how it is opened.
//! - `load`: reads the state folder and writes its records back.
//! - `record`: the record of one Space.
//! - [`sealed`]: the seal over every record that decides trust.
//! - `error`: every reason why the engine refuses something.
//! - `host`: small services of the operating system: free space, accounts, private files.
//! - [`only_one`]: makes sure that one program at a time uses a state folder.
//! - [`accounts`]: the system account of each Space, when the engine runs as root.
//!
//! The life of a Space:
//! - `create`: makes a Space.
//! - `start` and `stop`: start, pause, lock and delete one.
//! - [`opening`]: how a Space is opened: with SealedOff, with Touch ID each time, or with its own
//!   password.
//! - [`session`]: the control session with the agent.
//! - [`disk`]: serves an encrypted disk to one VM process.
//! - [`snapshots`]: copies of a Space's home.
//! - [`keeprunning`]: Spaces that are started with SealedOff, and again when their VM ends by
//!   itself.
//! - [`size`]: how much memory and how many processors a VM gets.
//! - [`monitor`]: what each VM uses, once a second.
//!
//! Kinds of Space, and how a Space looks:
//! - [`kinds`]: what a new Space is for, and what it starts with.
//! - [`look`]: names, colours and symbols.
//! - [`throwaways`]: numbered Spaces for one job that leave no record.
//! - [`personas`]: Spaces for a side of the user online.
//! - [`macs`]: Mac Spaces.
//!
//! Keys and ways back in:
//! - `keybind`: how a Space's key is stored and tied to its Space.
//! - `keyring`: the master password and the recovery key.
//! - [`getback`]: opens a state folder that came from another Mac, and replaces a lost password.
//! - [`easy`]: finds passwords that are easy to guess.
//! - [`devkeys`]: a key store for tests and development that protects nothing.
//!
//! What a Space may do:
//! - `protection`: changes the settings of a Space.
//! - `apps`: which apps are turned on in a Space.
//! - `rules`: the *Always allow* rules.
//! - [`crossings`] and `clipboard`: copy and paste.
//! - [`files`], [`to_mac`] and [`pictures`]: files and copies on their way to the Mac or a Space.
//! - [`devices`]: USB devices handed to a Space.
//! - [`sound`] and [`microphone`]: what a Space plays and hears.
//! - [`language`]: what a Space's apps are told of the user's language and place.
//!
//! The way to the internet:
//! - [`net`]: the network link of every VM, and the gate that holds its traffic back.
//! - [`appliances`]: Pi-hole, Tor or a VPN in small VMs of their own.
//! - [`vpnfile`]: the configuration file of a VPN.
//! - [`netview`] and [`packets`]: show and record a Space's connections.
//!
//! What a Space starts from:
//! - `images`: checks boot files and disk images before they are used.
//! - [`templates`]: sets of apps, and how they are built.
//! - [`kits`]: ready sets of apps and tools.
//! - [`pins`]: the hash or key of everything that is downloaded.
//! - [`jobs`]: the line of builds and other long work.
//! - [`updates`]: when templates are updated.
//! - [`spacefile`]: a Space as one file, to save or to open.
//!
//! What is told and agreed:
//! - [`audit`]: the Audit log and the activity feed.
//! - [`report`]: the checks on the page *Engine & keys*.
//! - [`terms`]: nothing is used before the terms are agreed to.
//! - [`assistants`]: what an assistant program such as Claude Code may see and change.
//! - [`testkit`]: an engine for tests.
//!
//! # Locks
//!
//! The app keeps the manager in one mutex that every click takes, so nothing slow may run while
//! that mutex is held. A build, a copy or a hash is prepared under it, runs without it, and is
//! recorded under it again. Two things still wait under it for a VM to end by itself: stopping a
//! chain of appliances (up to 10 seconds, when a Space stops or changes its way to the internet)
//! and stopping a Mac Space (up to 45 seconds).
//!
//! The locks inside the engine are held for moments only, and all of them are taken with
//! `.lock().unwrap()`. A release build ends the whole program on a panic (`Cargo.toml`), so no
//! thread ever meets a poisoned lock there; in a test, a poisoned lock is a failure that must be
//! seen.

pub mod accounts;
pub mod appliances;
mod apps;
pub mod assistants;
pub mod audit;
pub mod capture;
mod clipboard;
mod create;
pub mod crossings;
pub mod devices;
#[cfg(any(test, feature = "dev-keys"))]
pub mod devkeys;
pub mod disk;
pub mod easy;
mod error;
pub mod files;
pub mod firewall;
pub mod getback;
mod host;
mod images;
pub mod jobs;
pub mod keeprunning;
mod keybind;
mod keyring;
pub mod kinds;
pub mod kits;
pub mod language;
mod load;
pub mod look;
pub mod macs;
mod manager;
pub mod microphone;
pub mod monitor;
pub mod net;
pub mod netview;
pub mod only_one;
pub mod opening;
pub mod packets;
pub mod pause;
pub mod personas;
pub mod pictures;
pub mod pins;
pub mod project;
mod protection;
mod record;
pub mod report;
mod rules;
pub mod sealed;
pub mod services;
pub mod session;
pub mod shut_in;
pub mod size;
pub mod snapshots;
pub mod sound;
pub mod spacefile;
mod start;
pub mod startup;
mod stop;
pub mod templates;
pub mod terms;
#[cfg(any(test, feature = "dev-keys"))]
#[doc(hidden)]
pub mod testkit;
pub mod throwaways;
pub mod to_mac;
pub mod updates;
pub mod vpnfile;

pub use apps::NextStart;
pub use create::{slug, SpaceChoices};
pub use error::EngineError;
pub use host::{free_bytes, home, raise_open_file_limit, run_dir};
pub use images::{CheckedImage, ImageCheck};
pub use manager::{BaseConfig, SpaceManager};
pub use protection::{Applied, Protect};
pub use record::SpaceRecord;
pub use stop::{FEED_CLOSED_WITH_MAC, FEED_PAUSED_WITH_MAC, FEED_STOPPED_EARLY};
pub use templates::data as ready;

pub(crate) use host::{
    bytes_on_disk, file_rw, hex, now, private_dir, punch_hole, remove, remove_said, sha256_of_hex,
    write_private, RunFiles, DAY,
};
pub(crate) use images::fingerprint;
pub(crate) use keybind::{bind_key, touch, unbind_key, Bound, Unlock};
pub(crate) use load::{set_aside, Shut, UNREADABLE_TEMPLATES};
pub(crate) use manager::Running;
pub(crate) use protection::reachable_names;
pub(crate) use sealedoff_policy::Endpoint;
