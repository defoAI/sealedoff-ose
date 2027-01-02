// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines the one protocol between a Space and the Mac: its frames, its messages and their limits
//! (VM-3).
//!
//! A Space is a Linux virtual machine. The Mac talks to two of SealedOff's programs in it over
//! vsock, a socket between a virtual machine and its host: the agent, which runs the Space, and the
//! compositor, which draws its windows. An appliance and a builder have an agent too. In the names
//! here the *guest* is the program inside the virtual machine, and the *host* is the Mac.
//!
//! The Mac does not trust what a guest says. A frame that is too long is refused as soon as its
//! length is read, every message is checked before anybody sees it, and how often a guest may send
//! is limited. A window's title is text that the Mac may show inside its own frame; the name and
//! the colour of a Space always come from the Mac.
//!
//! How it works:
//! 1. The sender checks its message ([`Validate`]) and makes a frame of it ([`encode`]): the length
//!    of the whole frame (4 bytes), the version (2 bytes), and the message in postcard's encoding.
//!    Both numbers are little-endian.
//! 2. The receiver puts what it reads into a [`Decoder`], which gives back whole messages that have
//!    passed the same check. After an error it gives back nothing more.
//! 3. The Mac asks a [`RateLimiter`] about what a guest sends, and drops what is over the limit.
//!    Pieces of files, which come only because the Mac asked for them, are not counted.
//!
//! The pixels of a window are not sent. They are in memory that the Mac and the compositor share,
//! and a message says only which part of it changed.
//!
//! The files:
//! - `messages/`: every message ([`GuestMsg`], [`HostMsg`]), what it holds, and what it may hold.
//! - `limits.rs`: how many messages a second a guest may send.
//! - `names.rs`: file names and shown text, in every script.
//! - `keymap.rs`: the Mac's keyboard layout, and the keymap a Space makes of it.
//! - `evdev.rs`: Linux's numbers for keys and pointer buttons.
//! - `languages.rs`: the languages a Space's apps can be in.
//! - `vpn.rs`: reads and checks WireGuard and OpenVPN files.
//! - `guest.rs`: paths and answers that several programs inside a Space share.
//!
//! Where it fits:
//! - On the Mac, `crates/engine/src/session.rs` talks to the agent, and `crates/desktop-macos` to
//!   the compositor (`events.rs`) and to the agent about files that leave a Space (`elsewhere.rs`).
//! - In a Space, `crates/guest-agent/src/agent.rs` and `crates/guest-compositor` are the other end.

#![forbid(unsafe_code)]

pub mod evdev;
pub mod guest;
pub mod keymap;
pub mod languages;
mod limits;
mod messages;
mod names;
pub mod vpn;

pub use limits::{RateLimiter, RateLimits};
pub use messages::{
    ability_ok, app_id_ok, composed_ok, file_name_ok, folders_first, host_name_ok,
    kit_fetch_name_ok, kit_path_ok, package_ok, package_spec_ok, project_entry_ok, project_link_ok,
    project_name_ok, project_ok, project_path_ok, read_rules, repo_tag_ok, rules_for_firewall,
    send_path_ok, services_ok, sneaky, startup_mode_ok, startup_path_ok, tool_command_ok, url_ok,
    AppIcon, ApplianceRole, ApplianceState, CatalogEntry, Circuit, Elsewhere, FetchForm, FieldKind,
    FlowInfo, GuestMsg, HostMsg, InstalledApp, KeyState, KitFetch, KitFile, NetRules,
    PackageChange, PinchPhase, Probe, ProjectEnd, Rect, Relay, SendEntry, SendMode, Service,
    ServiceInfo, ServiceState, Stage, StartupState, StartupWhat, TextField, ToolEntry, Translated,
    Validate, VpnKind, VpnSetup, ABILITY_PAUSE, ABILITY_PROJECT, ABILITY_SERVICES, ABILITY_STARTUP,
    ABILITY_STARTUP_PACKED, APPLIANCE_PORT, CATALOG_LANGUAGES, ICON_BYTES, ICON_SIDE, KIT_DIRS,
    KIT_FETCH_DIR, MAX_ABILITIES, MAX_APP_NAME, MAX_BATCH, MAX_CATALOG_BYTES, MAX_CIRCUITS,
    MAX_CLIPBOARD, MAX_CLIPBOARD_CHUNK, MAX_COMPOSED, MAX_DETAIL, MAX_FILE_CHUNK, MAX_FILE_NAME,
    MAX_FILE_TIME, MAX_FILTER_PAUSE, MAX_FLOWS_REPORTED, MAX_ICONS, MAX_IN_USE, MAX_KEYMAP_NAME,
    MAX_KIT_FETCH, MAX_KIT_FETCHES, MAX_KIT_FILE, MAX_KIT_FILES, MAX_MEMORY_MB, MAX_MIME_TYPES,
    MAX_PACKAGES, MAX_PROGRESS, MAX_PROJECT_BYTES, MAX_PROJECT_DEPTH, MAX_PROJECT_ENTRIES,
    MAX_PROJECT_PATH, MAX_PUT_FILE, MAX_RECTS, MAX_RELAYS, MAX_REPLACED, MAX_RULES_BYTES,
    MAX_RULE_NAMES, MAX_SEND_DEPTH, MAX_SEND_ENTRIES, MAX_SEND_FILE, MAX_SIDE, MAX_STARTUP_BYTES,
    MAX_STARTUP_FILES, MAX_STARTUP_OUTPUT, MAX_STARTUP_WITHIN, MAX_STOPPED_REPORTED, MAX_SUMMARY,
    MAX_TITLE, MAX_TOOL_COMMANDS, MAX_URL, MAX_VPN_CONFIG, MAX_WINDOW_ID, PROBE_PORTS, PROJECTS,
    SEND_RESERVE, STARTUP_CHECK, STARTUP_PACKED, STARTUP_RUN, TOR_NOT_STARTED,
};
pub use names::{
    cut, first_seen, numbered, one_spelling, plain_name, seen, shown, without_hidden, Landing,
    Siblings, INCOMING,
};

use serde::{de::DeserializeOwned, Serialize};

/// The version of the protocol that this build speaks. A frame of any other version is refused.
pub const VERSION: u16 = 1;

/// The host name under which a builder finds a package cache on the developer's Mac. It is for
/// development and tests only: a release app never answers it.
pub const DEV_MIRROR_NAME: &str = "mirror.sealedoff.test";
/// The largest frame that either side accepts, in bytes, with its header: 64 KiB.
pub const MAX_FRAME: usize = 64 * 1024;
/// The length of a frame's header in bytes: its length (4) and the version (2).
const HEADER: usize = 6;

/// The reasons for which a frame or a message is refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("frame of {0} bytes is over the {MAX_FRAME}-byte limit")]
    TooLarge(usize),
    #[error("frame shorter than its header")]
    Truncated,
    #[error("protocol version {0}, this build speaks {VERSION}")]
    Version(u16),
    #[error("payload does not decode: {0}")]
    Decode(String),
    #[error("message does not encode: {0}")]
    Encode(String),
    #[error("nothing is read after an earlier error")]
    Poisoned,
    #[error("message fails validation: {0}")]
    Invalid(&'static str),
    #[error("payload of {0} bytes left unread")]
    TrailingBytes(usize),
}

/// Checks `msg` and returns it as one complete frame.
///
/// Fails if the message breaks one of its limits, or if its frame would be longer than
/// [`MAX_FRAME`].
pub fn encode<M: Serialize + Validate>(msg: &M) -> Result<Vec<u8>, ProtocolError> {
    msg.validate().map_err(ProtocolError::Invalid)?;
    let payload = postcard::to_allocvec(msg).map_err(|e| ProtocolError::Encode(e.to_string()))?;
    let len = HEADER + payload.len();
    if len > MAX_FRAME {
        return Err(ProtocolError::TooLarge(len));
    }
    let mut frame = Vec::with_capacity(len);
    frame.extend_from_slice(&(len as u32).to_le_bytes());
    frame.extend_from_slice(&VERSION.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Turns the bytes that arrive on a connection into messages of type `M`.
///
/// After each [`Decoder::push`], call [`Decoder::next_msg`] until it returns `None`. The decoder
/// then holds less than one frame. Bad input gives an error and never a panic, and a length over
/// the limit is an error as soon as it is read.
///
/// After an error nobody can tell where the next frame begins. So the decoder takes no more bytes
/// and answers with [`ProtocolError::Poisoned`]: the connection is of no more use.
pub struct Decoder<M> {
    /// The bytes that have arrived and are not part of a returned message yet.
    buf: Vec<u8>,
    /// Whether there was an error, after which nothing more is read.
    poisoned: bool,
    /// Ties the decoder to its type of message, of which it holds none.
    _m: std::marker::PhantomData<M>,
}

impl<M: DeserializeOwned + Validate> Default for Decoder<M> {
    fn default() -> Self {
        Self {
            buf: Vec::new(),
            poisoned: false,
            _m: std::marker::PhantomData,
        }
    }
}

impl<M: DeserializeOwned + Validate> Decoder<M> {
    /// Makes a decoder for a connection from which nothing has been read yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes that were read from the connection. After an error they are thrown away.
    pub fn push(&mut self, bytes: &[u8]) {
        if !self.poisoned {
            self.buf.extend_from_slice(bytes);
        }
    }

    /// Returns the next complete message, or `Ok(None)` when more bytes are needed.
    ///
    /// An error is final: every later call returns [`ProtocolError::Poisoned`].
    pub fn next_msg(&mut self) -> Result<Option<M>, ProtocolError> {
        if self.poisoned {
            return Err(ProtocolError::Poisoned);
        }
        let r = self.try_next();
        if r.is_err() {
            self.poisoned = true;
            self.buf.clear();
        }
        r
    }

    /// Takes one frame off the front of the buffer and returns its message, as
    /// [`Decoder::next_msg`] does. On an error the buffer is left as it was.
    fn try_next(&mut self) -> Result<Option<M>, ProtocolError> {
        // The length comes first, and is refused before the rest of the frame has arrived.
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes(self.buf[..4].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Err(ProtocolError::TooLarge(len));
        }
        if len < HEADER {
            return Err(ProtocolError::Truncated);
        }
        if self.buf.len() < len {
            return Ok(None);
        }
        // The whole frame is here: its version, then exactly one message, which must be within its
        // limits.
        let version = u16::from_le_bytes(self.buf[4..6].try_into().unwrap());
        if version != VERSION {
            return Err(ProtocolError::Version(version));
        }
        let (msg, rest) = postcard::take_from_bytes::<M>(&self.buf[HEADER..len])
            .map_err(|e| ProtocolError::Decode(e.to_string()))?;
        if !rest.is_empty() {
            return Err(ProtocolError::TrailingBytes(rest.len()));
        }
        msg.validate().map_err(ProtocolError::Invalid)?;
        self.buf.drain(..len);
        Ok(Some(msg))
    }
}
