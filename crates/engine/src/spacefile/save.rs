// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Saves a Space as a Space file, with its files or without.
//!
//! The card is made from the Space's present settings, each as the nearest a Space file can ask
//! for. The Space packs its own files, in its own VM. The Mac keeps the packed files sealed on the
//! way and never looks into them.
//!
//! How it works:
//! 1. [`SpaceManager::file_card_of`] makes the card, or refuses a kind of Space that can't be
//!    saved.
//! 2. [`pack`] has the Space pack its home into a [`Spool`], an encrypted temporary file.
//! 3. [`write()`] writes card and files under a temporary name and renames the file into place.
//!
//! Where it fits:
//! - The app takes these steps itself (`crates/host/src/spacefile.rs`), with the engine's lock
//!   free while files are packed; the CLI and the tests call [`save()`].
//! - Adding a Space from such a file is in `spacefile.rs`.

use super::*;

/// What saving a Space as a Space file gave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    /// The size of the file in bytes, and below its SHA-256.
    pub size: u64,
    pub sha256: String,
    /// How many of the Space's websites and files could not go into the Space file.
    pub left_out: u32,
}

/// Returns what Space `r`'s card asks for: the nearest a card can say to how the Space is set.
/// `websites` are the names on its list that a card can hold.
fn asks_of(r: &SpaceRecord, websites: Vec<String>) -> card::Asks {
    let s = r.settings();
    // A card knows any website, a list, or nothing.
    let internet = match s.network {
        _ if r.internet == Internet::Off || r.airgapped() => card::Internet::None,
        Network::Direct => card::Internet::Any,
        Network::Allowlist => card::Internet::Listed,
        Network::None => card::Internet::None,
    };
    // A card names one connection, so of several appliances the VPN counts first, then Tor.
    let connection = match r.internet.appliances() {
        _ if internet == card::Internet::None => card::Connection::Normal,
        k if k.contains(&ApplianceKind::Vpn) => card::Connection::Vpn,
        k if k.contains(&ApplianceKind::Tor) => card::Connection::Tor,
        k if k.contains(&ApplianceKind::PiHole) => card::Connection::Pihole,
        _ => card::Connection::Normal,
    };
    // A Space file never asks for *Allow*, which only the user may choose, so it asks first
    // instead.
    let crossing = |v: Verdict| match v {
        Verdict::Block => card::Crossing::Block,
        Verdict::Ask | Verdict::Allow => card::Crossing::Ask,
    };
    card::Asks {
        internet,
        websites: match internet {
            card::Internet::Listed => websites,
            _ => Vec::new(),
        },
        connection,
        airgapped: r.airgapped(),
        copying_out: crossing(s.paste_out),
        files: crossing(s.files),
        erase_each_time: r.disposable,
        unlock: match r.opens.unwrap_or(s.unlock) {
            sealedoff_policy::Unlock::WithSealedOff => card::Unlock::TouchIdOnce,
            _ => card::Unlock::TouchIdEveryTime,
        },
    }
}

/// A Space's packed files on their way into a Space file. On the Mac's disk they are sealed under a
/// key that is only in memory and is gone when this is dropped.
pub struct Spool {
    /// The temporary file, and below the key it is sealed with.
    file: File,
    keys: Keys,
    /// What the card says of the packed files: their size, hash and number.
    part: Part,
    /// How many things could not be packed: a socket, a device, a name that is not text.
    pub left_out: u64,
}

/// What the spool is sealed as, so that its bytes can't be taken for anything else that is sealed.
const SPOOL: &[u8] = b"SealedOff Space file spool";

/// Has the Space behind `channel` (a VM started by [`SpaceManager::file_job`]) pack its home. This
/// is slow: it must never be called while the engine's lock is held.
pub fn pack(channel: Box<dyn sealedoff_hypervisor::Channel>) -> Result<Spool, Refusal> {
    let no = || Refusal::new(Code::NotSaved, Where::Files, "");
    let timed = sealedoff_devlog::span("spacefile", "-", || "pack a Space's files".into());
    let packed = (|| {
        // A new key and a new temporary file; what is written is hashed first, then encrypted.
        let keys = Keys::random().map_err(|_| no())?;
        let file = sealedoff_spacefile::source::spool().map_err(|_| no())?;
        let mut out = Hashing::new(Sealer::new(file, &keys, SPOOL));
        // The agent sends its home packed, until it has no more or it is over the limit.
        let mut session = crate::session::Session::open(channel, 1).map_err(|_| no())?;
        let (code, entries, bytes, left_out) = session
            .home_pack(&mut out, PartKind::Files.max_bytes())
            .map_err(|e| match e {
                EngineError::Io(e)
                    if matches!(e.raw_os_error(), Some(libc::ENOSPC) | Some(libc::EDQUOT)) =>
                {
                    Refusal::file(Code::NoRoomHere)
                }
                _ => no(),
            })?;
        // The agent gave up, and its code says which rule the files broke.
        if let Some(code) = code {
            return Err(Refusal::new(
                Code::parse(&code).unwrap_or(Code::NotSaved),
                Where::Files,
                "",
            ));
        }
        // All of it came. Its size and hash go into the card.
        let (sealer, size, sha256) = out.finish();
        let file = sealer.finish().map_err(|_| no())?;
        Ok(Spool {
            file,
            keys,
            part: Part {
                kind: PartKind::Files,
                size,
                sha256,
                entries,
                bytes,
            },
            left_out,
        })
    })();
    timed.end(
        packed
            .as_ref()
            .err()
            .map(|r: &Refusal| r.code.as_str())
            .as_ref(),
    );
    packed
}

/// Writes `card` as a Space file at `out`, where no file may be yet. It is written under a
/// temporary name beside `out` and then renamed, so nobody ever opens half a file. With `files`,
/// the Space's packed files go into it. With a password or files this is slow: it must never be
/// called while the engine's lock is held.
pub fn write(
    card: &Card,
    files: Option<Spool>,
    out: &Path,
    password: Option<&str>,
    strong: bool,
) -> Result<Saved, Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    let no = || Refusal::file(Code::NotSaved);
    let cost = if strong { Cost::Strong } else { Cost::Standard };
    let mut card = card.clone();
    let left_out = files.as_ref().map(|s| s.left_out).unwrap_or(0);
    if let Some(s) = &files {
        // A Space that erases its files each time has no files to save, and an empty pack can't be
        // a part.
        if card.asks.erase_each_time || s.part.entries == 0 {
            return Err(Refusal::new(Code::NotSaved, Where::Files, ""));
        }
        card.parts = vec![s.part.clone()];
    }
    if !card.check(false).is_empty() {
        return Err(no());
    }
    // Write under a temporary name that no other file has, readable by this user alone.
    let mut name = out.file_name().ok_or_else(no)?.to_os_string();
    name.push(".saving");
    let beside = out.with_file_name(name);
    let mut files = files;
    let written = (|| -> std::io::Result<(u64, String)> {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&beside)?;
        // Write the card and the files, sealed with the password if there is one.
        let hashed = container::write(
            Hashing::new(f),
            &card,
            None,
            |_| {
                use std::io::{Seek, SeekFrom};
                let mut s = files
                    .take()
                    .ok_or_else(|| std::io::Error::other("no parts"))?;
                s.file.seek(SeekFrom::Start(0))?;
                Ok(Box::new(Opener::new(s.file, &s.keys, SPOOL)) as Box<dyn std::io::Read>)
            },
            password.map(|p| (p, cost)),
        )?;
        let (f, size, sha256) = hashed.finish();
        f.sync_all()?;
        // This rename fails if a file has appeared at `out`, so it never replaces one.
        crate::files::rename_new(&beside, out)?;
        Ok((size, sha256))
    })();
    // On an error, the half-written file is deleted.
    match written {
        Ok((size, sha256)) => Ok(Saved {
            size,
            sha256,
            left_out: left_out.min(u32::MAX as u64) as u32,
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&beside);
            Err(match e.raw_os_error() {
                Some(libc::ENOSPC) | Some(libc::EDQUOT) => Refusal::file(Code::NoRoomHere),
                _ => no(),
            })
        }
    }
}

/// Saves Space `id` as a Space file at `out`, with its files or without. Like [`add`], this is for
/// a caller that has the engine to itself.
pub fn save(
    m: &mut SpaceManager,
    id: &str,
    with_files: bool,
    out: &Path,
    password: Option<&str>,
    strong: bool,
) -> Result<Saved, Refusal> {
    let (card, websites_left_out) = m.file_card_of(id)?;
    // Start the Space's VM only to pack its files, and end it however that went.
    let files = if with_files {
        let channel = m
            .file_job(id)
            .map_err(|_| Refusal::new(Code::NotSaved, Where::Files, ""))?;
        let packed = pack(channel);
        m.file_job_over(id);
        Some(packed?)
    } else {
        None
    };
    let mut saved = write(&card, files, out, password, strong)?;
    saved.left_out = saved.left_out.saturating_add(websites_left_out);
    // The file is saved, even if the line for the Audit log can't be written.
    if let Err(e) = m.file_saved(id) {
        crate::error::say(format_args!(
            "{id}: its saving is not in the Audit log: {}",
            e.for_log()
        ));
    }
    Ok(saved)
}

impl SpaceManager {
    /// Returns the stock template that `t` was made from, directly or through other templates.
    fn stock_under<'a>(
        &'a self,
        t: &'a crate::templates::Template,
    ) -> Option<&'a crate::templates::Template> {
        let from = |t: &&'a crate::templates::Template| self.template(t.from.as_deref()?).ok();
        std::iter::successors(Some(t), from)
            .take(MOST_TEMPLATES_BETWEEN + 1)
            .find(|t| t.stock)
    }

    /// Returns the card that Space `id` is saved with: its present settings, each as the nearest a
    /// Space file can ask for. The second value is how many of its websites were left out. The card
    /// never holds its files' names, its key, its VPN's file, a password, or what it may do without
    /// asking.
    pub fn file_card_of(&self, id: &str) -> Result<(Card, u32), Refusal> {
        let not = || Refusal::file(Code::NotSaved);
        let r = self.spaces.get(id).ok_or_else(not)?;
        // These kinds of Space can't be described by a card.
        if r.is_mac() || r.throwaway || r.setup || r.is_persona() || r.kind == Kind::Vault {
            return Err(not());
        }
        let template_id = r.template.as_deref().ok_or_else(not)?;
        let t = self.template(template_id).map_err(|_| not())?;
        // Its apps are given as the stock template it stands on, and what was added to that.
        let stock = self.stock_under(t).ok_or_else(not)?;
        if !card::TEMPLATES.contains(&stock.id.as_str()) || t.current.data.is_some() {
            return Err(not());
        }
        let packages: Vec<String> = t
            .recipe
            .iter()
            .filter(|p| !stock.recipe.contains(p) && card::package_ok(p))
            .cloned()
            .collect();
        if packages.len() > card::MAX_PACKAGES || r.kits.len() > card::MAX_KITS {
            return Err(not());
        }
        // Keep the websites that a card can name, as many as it can hold, and count the rest.
        let mut left_out = 0;
        let websites: Vec<String> = r
            .allowlist
            .iter()
            .filter(|n| {
                let ok = words::website(n);
                left_out += u32::from(!ok);
                ok
            })
            .take(card::MAX_WEBSITES)
            .cloned()
            .collect();
        left_out += r
            .allowlist
            .len()
            .saturating_sub(card::MAX_WEBSITES + left_out as usize) as u32;
        // A name that a card can't have is replaced.
        let name = if words::name(&r.name, card::MAX_NAME) {
            r.name.clone()
        } else {
            "Space".to_string()
        };
        let mut random = [0u8; 6];
        getrandom::fill(&mut random).map_err(|_| ended())?;
        // Put the card together. What the maker of a file could add by hand stays empty.
        let card = Card {
            format: card::FORMAT,
            contract: card::CONTRACT,
            // An id that no other Space file has: a Space saved twice gives two different Space
            // files.
            id: format!("saved.{}", crate::hex(&random)),
            version: "1.0.0".into(),
            name,
            about: None,
            color: Some(r.color.key().to_string()).filter(|c| card::COLORS.contains(&c.as_str())),
            symbol: r
                .symbol
                .map(|s| s.key().to_string())
                .filter(|s| card::SYMBOLS.contains(&s.as_str())),
            maker: None,
            base: card::BASE.into(),
            needs: card::FIRST_SEALEDOFF.into(),
            apps: card::Apps {
                template: stock.id.clone(),
                packages,
                kits: r.kits.clone(),
            },
            open: Vec::new(),
            programs: None,
            // What it may do.
            asks: asks_of(r, websites),
            questions: Vec::new(),
            start: r
                .project
                .clone()
                .filter(|p| card::project_ok(p))
                .map(|p| card::Start { github: Some(p) }),
            updates: None,
            lang: Default::default(),
            parts: Vec::new(),
        };
        // The card must pass the check that everybody who adds it will make.
        let broken = card.check(false);
        if let Some(first) = broken.into_iter().next() {
            sealedoff_devlog::event!(Warn, "spacefile", id, "not saved {}", first.code.as_str());
            return Err(not());
        }
        Ok((card, left_out))
    }

    /// Writes in the Audit log that a Space file was saved from Space `id`.
    pub fn file_saved(&self, id: &str) -> Result<(), EngineError> {
        self.note(
            "feed.spacefile.saved",
            Endpoint::Space(id.into()),
            Endpoint::Mac,
            None,
            None,
        )
    }
}
