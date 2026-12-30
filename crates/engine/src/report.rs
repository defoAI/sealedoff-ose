// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes the report on Advanced › Engine & keys, which shows whether SealedOff's own protection
//! holds.
//!
//! The report says what holds the keys, whether every sealed record, the boot files, the folder of
//! the disk sockets and the Spaces' processes are as they should be, how each Space's key is
//! wrapped, and how much room SealedOff uses. No key material is in it. Making it changes one thing
//! at most: a record whose write was cut short is completed as it is read ([`crate::sealed`]).
//!
//! Where it fits:
//! - The app shows it (`crates/host/src/advanced.rs`). Every text is a [`Line`]: a key of
//!   words/en.js and the values that go in it, so that the screen can say it in the user's language.
//! - The records are checked by `sealed.rs`, the boot files by `images.rs`.

#![deny(clippy::undocumented_unsafe_blocks)]

use crate::{sealed, SpaceManager};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// One check, as the screen lists it.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// Which check: `keys`, `records`, `signed`, `sockets` or `processes`.
    pub id: &'static str,
    /// Whether everything is as it should be.
    pub ok: bool,
    /// The technical line under it (Advanced).
    pub detail: Line,
}

/// A line for the screen: its key in words/en.js, the values that go in it, and the number if it
/// counts something.
#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub key: &'static str,
    /// The number by which the screen picks singular or plural.
    pub count: Option<usize>,
    /// The values that go into the words, by the name they have in words/en.js.
    pub vars: BTreeMap<&'static str, String>,
}

impl Line {
    /// Returns a line that counts nothing.
    fn new<const N: usize>(key: &'static str, vars: [(&'static str, String); N]) -> Self {
        Line {
            key,
            count: None,
            vars: vars.into(),
        }
    }

    /// Returns the same line with the number that its words depend on.
    fn counted(self, n: usize) -> Self {
        Line {
            count: Some(n),
            ..self
        }
    }
}

/// One Space's key: how it is wrapped, and how the Space opens.
#[derive(Debug, Clone, Serialize)]
pub struct SpaceKey {
    pub id: String,
    pub name: String,
    /// Its colour and symbol, as the screen names them.
    pub color: &'static str,
    pub symbol: &'static str,
    /// The key is wrapped for the key store (Touch ID).
    pub key_store: bool,
    /// The key is wrapped for the master password and the recovery key.
    pub passphrase: bool,
    /// The Space has a password of its own.
    pub own: bool,
    /// The Space forgets: its files are under a new key at each start, which is never stored. The
    /// wraps are of the stored key, for which its Touch ID or the master password is asked.
    pub forgets: bool,
    /// How the Space opens: `withSealedOff`, `touchIdEveryOpen` or `ownPassword`.
    pub opens: sealedoff_policy::Unlock,
    /// A short name for its stored wrap (a hash of the wrapped file, never the key).
    pub short: Option<String>,
}

/// Bytes on disk for one part of the state folder.
#[derive(Debug, Clone, Serialize)]
pub struct Room {
    /// Which part: `spaces`, `templates`, `snapshots` or `records`.
    pub part: &'static str,
    /// How many bytes it takes.
    pub bytes: u64,
}

/// Everything that Advanced › Engine & keys shows.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// The checks, in the order the page lists them.
    pub checks: Vec<Check>,
    /// What holds the keys: `secure-enclave`, `development` or `software`.
    pub key_store: &'static str,
    /// Whether the master password and the recovery key are set up.
    pub keyring: bool,
    /// Whether the user has written down or saved the recovery key.
    pub recovery_kept: bool,
    /// Each Space's key, but for throwaways, which have none.
    pub keys: Vec<SpaceKey>,
    /// The boot files' signing key, as a fingerprint (hex of its SHA-256, first 16 bytes).
    pub signing_key: Option<String>,
    /// How the sealed records checked out.
    pub records: sealed::RootCheck,
    /// Where the state folder is.
    pub state_dir: String,
    /// How many Spaces run.
    pub running: usize,
    /// How much room each part of the state folder takes.
    pub room: Vec<Room>,
}

/// Returns how many bytes `path`, a file or a folder, takes on the disk. Symbolic links are not
/// followed.
pub fn bytes_under(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_dir() {
        fs::read_dir(path)
            .map(|rd| rd.flatten().map(|e| bytes_under(&e.path())).sum())
            .unwrap_or(0)
    } else if meta.is_file() {
        meta.blocks() * 512
    } else {
        0
    }
}

/// Checks that the folder with the disk sockets is open to this user alone (0700; 0711 as root),
/// and returns the line that says so.
pub fn socket_folder(dir: &Path) -> (bool, Line) {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid takes no argument, touches no memory of ours and can't fail.
    let uid = unsafe { libc::getuid() };
    match fs::symlink_metadata(dir) {
        Ok(m) => {
            let mode = m.mode() & 0o777;
            // As root, others may pass through the folder but not look into it.
            let private = if uid == 0 {
                mode & 0o066 == 0
            } else {
                mode & 0o077 == 0
            };
            (
                m.is_dir() && m.uid() == uid && private,
                // The line names the folder and its permissions, and says so if another user owns
                // it.
                Line::new(
                    if m.uid() == uid {
                        "adv.eng.t.sockets"
                    } else {
                        "adv.eng.t.socketsOther"
                    },
                    [
                        ("dir", dir.display().to_string()),
                        ("mode", format!("{mode:04o}")),
                    ],
                ),
            )
        }
        Err(e) => (
            false,
            Line::new(
                "adv.eng.t.said",
                [("said", format!("{}: {e}", dir.display()))],
            ),
        ),
    }
}

impl SpaceManager {
    /// Runs every check now and returns the report for Advanced › Engine & keys.
    pub fn engine_report(&self) -> Report {
        use sha2::{Digest, Sha256};
        // Do the keys sit in the Secure Enclave?
        let key_store = self.keys.label();
        let mut checks = Vec::new();
        checks.push(Check {
            id: "keys",
            ok: key_store == "secure-enclave",
            detail: match key_store {
                "secure-enclave" => Line::new("adv.eng.t.keys", []),
                other => Line::new("adv.eng.t.keysOther", [("store", other.to_string())]),
            },
        });
        // Does the seal of every record hold?
        let records = self.root.check();
        checks.push(Check {
            id: "records",
            ok: records.sealed && records.failing.is_empty(),
            detail: if records.failing.is_empty() {
                Line::new(
                    "adv.eng.t.records",
                    [("generation", records.generation.to_string())],
                )
                .counted(records.total)
            } else {
                let held = records.total.saturating_sub(records.failing.len());
                Line::new(
                    "adv.eng.t.recordsBad",
                    [
                        ("generation", records.generation.to_string()),
                        ("held", held.to_string()),
                        ("names", records.failing.join(" · ")),
                    ],
                )
                .counted(records.total)
            },
        });
        // Are the boot files signed, and is there a key to check them with?
        let signing_key = self
            .base
            .trusted_image_key
            .as_ref()
            .map(|k| crate::hex(&Sha256::digest(k.to_bytes())[..16]));
        let signed = match (&signing_key, self.verify_boot_files()) {
            (None, _) => Err(Line::new("adv.eng.t.noSigningKey", [])),
            (Some(_), Err(e)) => Err(Line::new("adv.eng.t.said", [("said", e.to_string())])),
            (Some(_), Ok(())) => Ok(()),
        };
        checks.push(Check {
            id: "signed",
            ok: signed.is_ok(),
            detail: match signed {
                Ok(()) => Line::new("adv.eng.t.signed", []),
                Err(e) => e,
            },
        });
        // Can only this user reach the disk sockets?
        let sockets = socket_folder(&self.run_dir);
        checks.push(Check {
            id: "sockets",
            ok: sockets.0,
            detail: sockets.1,
        });
        // Does each Space run in a process of its own, apart from this one?
        let pids: Vec<Option<u32>> = self.running.values().map(|r| r.vm.pid()).collect();
        let mine = std::process::id();
        let mut seen = std::collections::BTreeSet::new();
        let separate = pids
            .iter()
            .all(|p| p.is_some_and(|p| p != mine && seen.insert(p)));
        checks.push(Check {
            id: "processes",
            ok: separate,
            detail: if pids.is_empty() {
                Line::new("adv.eng.t.noProcesses", [])
            } else if separate {
                Line::new("adv.eng.t.processes", []).counted(pids.len())
            } else {
                Line::new("adv.eng.t.processesBad", []).counted(pids.len())
            },
        });

        // How each Space's key is wrapped.
        let keys = self
            .spaces
            .values()
            .filter(|r| !r.throwaway)
            .map(|r| {
                let wrapped = fs::read(self.key_path(&r.id)).ok();
                SpaceKey {
                    id: r.id.clone(),
                    name: r.name.clone(),
                    color: r.color.key(),
                    symbol: r.symbol.unwrap_or(r.kind.defaults().symbol).key(),
                    key_store: wrapped.is_some(),
                    passphrase: self.fallback_path(&r.id).exists(),
                    own: r.own.is_some(),
                    forgets: r.disposable,
                    opens: r.opens.unwrap_or(r.settings().unlock),
                    short: wrapped.map(|w| crate::hex(&Sha256::digest(&w)[..3])),
                }
            })
            .collect();

        // How much room everything takes. The part `records` is every sealed record that belongs to
        // no other part, the log, and their temporary files.
        let sealed = self.root.names();
        let records_bytes = sealed
            .iter()
            .map(String::as_str)
            .filter(|name| !name.contains('/'))
            .chain([crate::audit::LOG, "state.root", "logs", "keys"])
            .map(|p| bytes_under(&self.dir.join(p)))
            .sum::<u64>();
        // Each part is a folder of the state folder.
        let room = vec![
            Room {
                part: "spaces",
                bytes: bytes_under(&self.dir.join("volumes")),
            },
            Room {
                part: "templates",
                bytes: bytes_under(&self.dir.join("templates")),
            },
            Room {
                part: "snapshots",
                bytes: bytes_under(&self.dir.join("snapshots")),
            },
            Room {
                part: "records",
                bytes: records_bytes,
            },
        ];
        // Everything is known; put the page together.
        Report {
            checks,
            key_store,
            keyring: self.keyring.is_some(),
            recovery_kept: self.keyring.is_some() && !self.recovery().later,
            keys,
            signing_key,
            records,
            state_dir: self.dir.display().to_string(),
            running: self.running.len(),
            room,
        }
    }
}
