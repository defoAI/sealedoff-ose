// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests getting back into a state folder on another Mac, with the master password or the recovery
//! key.
//!
//! The keys in the folder were wrapped by the other Mac's Secure Enclave, which this one can't use.
//! Until the user proves themselves, nothing in the folder may be used or changed; afterwards every
//! key is wrapped again for this Mac. The development key store can pretend that the folder was
//! moved to another Mac.
//!
//! Where it fits:
//! - The code is in `src/getback.rs`, `src/keyring.rs` and `src/load.rs`; the app's screen for it
//!   is in the first run.

mod common;

use common::*;
use sealedoff_engine::appliances::Internet;
use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::getback::{ClaimState, Standing};
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::opening::Period;
use sealedoff_engine::terms::{Shown, Terms};
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_hypervisor::{KeyStore, PlatformError};
use sealedoff_keyring::{Keyring, RecoveryKey};
use std::path::Path;
use std::sync::atomic::Ordering;

const PASS: &str = "correct horse battery";

/// Opens the folder as the app does, which asks for Touch ID later.
fn open_later(dir: &Path) -> SpaceManager {
    let keys = Box::new(DevKeyStore::open(dir).unwrap());
    let vm = Box::new(FakeHypervisor::default());
    SpaceManager::open_asking_later(dir, base(dir), vm, keys).unwrap()
}

fn terms() -> Terms {
    Terms::new("2026-12-22", "2026-12-22", "the terms", "the notice").unwrap()
}

fn with_terms(mut m: SpaceManager) -> SpaceManager {
    m.set_terms(terms());
    m
}

fn agree(m: &mut SpaceManager) {
    let t = terms();
    let shown = Shown {
        version: t.version,
        terms_sha256: t.terms_sha256,
        privacy_sha256: t.privacy_sha256,
    };
    m.agree_to_terms(&shown, "1 (test)", "en").unwrap();
}

/// Returns every file on which the folder's safety rests, to compare them before and after.
fn records(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all = Vec::new();
    for sub in ["", "keys", "templates"] {
        let Ok(list) = std::fs::read_dir(dir.join(sub)) else {
            continue;
        };
        for e in list.flatten().filter(|e| e.path().is_file()) {
            let name = format!("{sub}/{}", e.file_name().to_string_lossy());
            all.push((name, std::fs::read(e.path()).unwrap()));
        }
    }
    all.sort();
    all
}

/// Makes four Spaces (Work, Money, Incognito, and Diary with its own password), then moves the
/// folder to another Mac. Returns the recovery key.
fn moved(dir: &Path) -> RecoveryKey {
    let mut m = manager(dir);
    let key = m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Money, None).unwrap();
    m.create(Kind::Incognito, None).unwrap();
    m.create(Kind::Other, Some("Diary")).unwrap();
    m.start("work").unwrap();
    m.lock("work").unwrap();
    m.start("diary").unwrap();
    m.set_own_password("diary", "a sentence only I know", None, Period::Week)
        .unwrap();
    m.lock("diary").unwrap();
    drop(m);
    DevKeyStore::move_to_another_mac(dir).unwrap();
    key
}

fn get_in(m: &mut SpaceManager, typed: &str) -> Result<bool, EngineError> {
    let (proof, by_key) = m.keyring_to_open()?.open_with_typed(typed)?;
    m.get_back_in(&proof).map(|()| by_key)
}

/// Goes the whole way twice, once with the master password and once with the recovery key.
#[test]
fn on_another_mac_the_password_or_the_recovery_key_opens_every_space_again() {
    for by_key in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let key = moved(dir.path());
        let mut m = manager(dir.path());
        assert_eq!(m.recovery().standing, Standing::Away);
        let typed = if by_key {
            key.display()
        } else {
            PASS.to_string().into()
        };
        assert_eq!(get_in(&mut m, &typed).unwrap(), by_key);
        assert_eq!(m.recovery().standing, Standing::Open);
        assert!(m.take_distrusted().is_empty(), "said by its screen");

        // This Mac's Touch ID opens them from now on, also after a restart.
        m.start("work").unwrap();
        m.lock("work").unwrap();
        drop(m);
        let mut m = manager(dir.path());
        assert!(m.has_keyring() && m.take_distrusted().is_empty());
        m.start("work").unwrap();
        m.start("money").unwrap();
        m.start("incognito").unwrap();
        // The master password and the recovery key still work, and only its own password opens the
        // last Space.
        m.lock("work").unwrap();
        m.start_with_master_password("work", PASS).unwrap();
        m.lock("work").unwrap();
        m.start_with_recovery("work", &key).unwrap();
        assert!(matches!(
            m.start("diary"),
            Err(EngineError::NeedsOwnPassword { .. })
        ));
        assert!(m.start_with_master_password("diary", PASS).is_err());
        m.start_with_own("diary", "a sentence only I know").unwrap();
        assert!(m
            .audit()
            .entries
            .iter()
            .any(|e| e.entry.key == "feed.keys.backIn"));
    }
}

/// Before the user has proved themselves, no Space is shown, nothing can be made, and not a byte of
/// the folder changes.
#[test]
fn until_then_nothing_in_the_folder_is_used_or_changed() {
    let dir = tempfile::tempdir().unwrap();
    moved(dir.path());
    let before = records(dir.path());
    let mut m = manager(dir.path());
    assert_eq!(m.spaces().count(), 0);
    assert!(matches!(
        m.create(Kind::Work, Some("New")),
        Err(EngineError::Away)
    ));
    assert!(matches!(
        m.set_up_keyring_with("another password here", fast_kdf()),
        Err(EngineError::Away)
    ));
    assert!(m
        .replace_keyring_with("another password here", "r", fast_kdf())
        .is_err());
    // Wrong ones are refused, and nothing on the disk changes, however often they are tried.
    for wrong in ["not the password at all", "AAAA-BBBB"] {
        assert!(get_in(&mut m, wrong).is_err());
    }
    // Somebody else's keyring does not open the folder either.
    let other = Keyring::setup("somebody else's one", fast_kdf()).unwrap();
    let theirs = other.0.open_with_recovery(&other.1).unwrap();
    assert!(m.get_back_in(&theirs).is_err());
    drop(m);
    assert_eq!(records(dir.path()), before);
}

/// Back on the Mac it came from, the folder opens as before, because nothing in it was changed.
#[test]
fn looked_at_on_another_mac_it_still_opens_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
    m.create(Kind::Work, None).unwrap();
    drop(m);
    let pad = std::fs::read(dir.path().join("dev-keystore.pad")).unwrap();
    DevKeyStore::move_to_another_mac(dir.path()).unwrap();
    drop(manager(dir.path()));
    std::fs::write(dir.path().join("dev-keystore.pad"), pad).unwrap();
    let mut m = manager(dir.path());
    assert!(m.has_keyring() && m.take_distrusted().is_empty());
    m.start("work").unwrap();
}

/// A development key store that fails at a chosen moment, as if SealedOff had quit there.
struct CutShort {
    /// The real development key store.
    inner: DevKeyStore,
    /// How many keys may still be wrapped before it fails.
    wraps: std::sync::atomic::AtomicUsize,
    /// While set, the user cancels Touch ID when the records' key is asked for.
    cancel_key: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl KeyStore for CutShort {
    fn made_elsewhere(&self) -> bool {
        self.inner.made_elsewhere()
    }
    fn start_here(&self) -> Result<(), PlatformError> {
        self.inner.start_here()
    }
    fn integrity_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformError> {
        if self.cancel_key.load(Ordering::SeqCst) && !self.inner.made_elsewhere() {
            return Err(PlatformError::Cancelled);
        }
        self.inner.integrity_key()
    }
    fn wrap(&self, key: &[u8]) -> Result<Vec<u8>, PlatformError> {
        if self.wraps.fetch_sub(1, Ordering::SeqCst) == 0 {
            return Err(PlatformError::Backend("cut short".into()));
        }
        self.inner.wrap(key)
    }
    fn unwrap(
        &self,
        wrapped: &[u8],
        reason: &str,
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, PlatformError> {
        self.inner.unwrap(wrapped, reason)
    }
}

/// Getting back in fails after no key or one key was wrapped again. The next time it is asked for
/// anew, and then it succeeds.
#[test]
fn cut_short_at_any_point_it_is_asked_for_again_and_finishes() {
    for wraps in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        moved(dir.path());
        let keys = CutShort {
            inner: DevKeyStore::open(dir.path()).unwrap(),
            wraps: wraps.into(),
            cancel_key: Default::default(),
        };
        let mut m = manager_with(dir.path(), FakeHypervisor::default(), keys);
        assert!(get_in(&mut m, PASS).is_err());
        drop(m);
        let mut m = manager(dir.path());
        assert_eq!(m.recovery().standing, Standing::Away, "after {wraps} wraps");
        assert!(matches!(
            m.replace_keyring_with("another password here", "r", fast_kdf()),
            Err(EngineError::Away)
        ));
        get_in(&mut m, PASS).unwrap();
        for id in ["work", "money"] {
            m.start(id).unwrap();
        }
        let money = m.claims().into_iter().find(|c| c.id == "money").unwrap();
        assert_eq!(money.state, ClaimState::Check, "what it was is still known");
    }
}

/// If the user cancels Touch ID while getting back in, nothing has changed, and a second try
/// succeeds.
#[test]
fn touch_id_said_no_to_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    moved(dir.path());
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let keys = CutShort {
        inner: DevKeyStore::open(dir.path()).unwrap(),
        wraps: 100.into(),
        cancel_key: cancel.clone(),
    };
    let mut m = manager_with(dir.path(), FakeHypervisor::default(), keys);
    assert!(matches!(
        get_in(&mut m, PASS),
        Err(EngineError::Platform(PlatformError::Cancelled))
    ));
    assert_eq!(m.recovery().standing, Standing::Away);
    cancel.store(false, Ordering::SeqCst);
    get_in(&mut m, PASS).unwrap();
    m.start("work").unwrap();
}

/// The records' seals can't be checked on another Mac, so every Space comes back at its safest. The
/// user then puts back the settings of each.
#[test]
fn spaces_come_back_at_their_safest_and_are_put_back_one_by_one() {
    let dir = tempfile::tempdir().unwrap();
    moved(dir.path());
    let mut m = manager(dir.path());
    get_in(&mut m, PASS).unwrap();
    let state = |m: &SpaceManager, id: &str| {
        m.claims()
            .into_iter()
            .find(|c| c.id == id)
            .map(|c| (c.state, c.online))
    };
    for r in m.spaces() {
        assert_eq!(r.settings().network, sealedoff_policy::Network::None);
    }
    assert_eq!(state(&m, "work"), Some((ClaimState::Check, true)));
    assert_eq!(state(&m, "diary").unwrap().0, ClaimState::OwnPassword);
    // Only the Space that the user asked for gets its settings back, and it still asks for Touch
    // ID.
    m.restore_claim("work").unwrap();
    let work = m.space("work").unwrap();
    assert_eq!(work.internet, Internet::Normal);
    assert_eq!(work.settings().network, sealedoff_policy::Network::Direct);
    assert_eq!(
        m.opens("work").unwrap(),
        sealedoff_policy::Unlock::TouchIdEveryOpen
    );
    assert_eq!(state(&m, "work"), None);
    assert!(m.restore_claim("work").is_err(), "once");
    assert_eq!(
        m.space("money").unwrap().internet,
        Internet::Off,
        "only the one asked for"
    );
    // The list is still there after a restart, until the user is done with it.
    drop(m);
    let mut m = manager(dir.path());
    assert!(state(&m, "money").is_some());
    // A Space that was changed by hand in between is no longer on the list.
    let path = dir.path().join("moved.json");
    let good = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"{\"spaces\":{}}").unwrap();
    assert!(m.claims().is_empty());
    std::fs::write(&path, good).unwrap();
    // The user is done with the list.
    m.forget_claims().unwrap();
    assert!(m.claims().is_empty() && !path.exists());
}

#[test]
fn a_space_the_keyring_never_covered_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
    m.create(Kind::Money, None).unwrap();
    drop(m);
    DevKeyStore::move_to_another_mac(dir.path()).unwrap();
    let mut m = manager(dir.path());
    get_in(&mut m, PASS).unwrap();
    let work = m.claims().into_iter().find(|c| c.id == "work").unwrap();
    assert_eq!(work.state, ClaimState::Closed);
    m.start("money").unwrap();
}

#[test]
fn with_no_keyring_it_says_so_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    drop(m);
    DevKeyStore::move_to_another_mac(dir.path()).unwrap();
    let before = records(dir.path());
    let m = manager(dir.path());
    assert_eq!(m.recovery().standing, Standing::AwayNoKeyring);
    assert!(m.keyring_to_open().is_err());
    drop(m);
    assert_eq!(records(dir.path()), before);
}

/// On the same Mac the keyring was changed while SealedOff was not running. A keyring that somebody
/// else made never wraps a key, and the user's own comes back with the user's password.
#[test]
fn a_keyring_that_changed_wraps_nothing_until_its_owner_opens_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
    m.create(Kind::Work, None).unwrap();
    drop(m);
    let path = dir.path().join("keyring.json");
    let mine = std::fs::read(&path).unwrap();
    let (theirs, _) = Keyring::setup("the attacker's password", fast_kdf()).unwrap();
    theirs.save(dir.path()).unwrap();
    let mut m = manager(dir.path());
    assert_eq!(m.recovery().standing, Standing::Held);
    assert!(get_in(&mut m, PASS).is_err());
    m.create(Kind::Money, None).unwrap();
    assert!(!dir.path().join("keys/money.fallback").exists());
    // Setting up a master password in the ordinary way does not write over it.
    assert!(matches!(
        m.set_up_keyring_with("another password here", fast_kdf()),
        Err(EngineError::KeyringHeld)
    ));
    drop(m);
    // The user's keyring is back, but its seal does not hold, because its bytes are other ones. The
    // user's password makes it count again.
    let mut mine: serde_json::Value = serde_json::from_slice(&mine).unwrap();
    mine["kept"] = "before".into();
    std::fs::write(&path, serde_json::to_vec(&mine).unwrap()).unwrap();
    let mut m = manager(dir.path());
    assert_eq!(m.recovery().standing, Standing::Held);
    get_in(&mut m, PASS).unwrap();
    assert_eq!(m.recovery().standing, Standing::Open);
    m.start_with_master_password("work", PASS).unwrap();
}

#[test]
fn a_new_master_password_leaves_the_recovery_key_working() {
    let dir = tempfile::tempdir().unwrap();
    let key = moved(dir.path());
    let mut m = manager(dir.path());
    let (proof, _) = m
        .keyring_to_open()
        .unwrap()
        .open_with_typed(&key.display())
        .unwrap();
    m.get_back_in(&proof).unwrap();
    assert!(m.change_password(&proof, "too short").is_err());
    m.change_password(&proof, "a new one to remember").unwrap();
    drop(m);
    let mut m = manager(dir.path());
    let ring = m.keyring_to_open().unwrap();
    assert!(ring.open_with_passphrase(PASS).is_err());
    m.start_with_master_password("work", "a new one to remember")
        .unwrap();
    m.lock("work").unwrap();
    m.start_with_recovery("work", &key).unwrap();
}

/// A new master password and a new recovery key can be made with Touch ID alone, and the old ones
/// stop working.
#[test]
fn a_forgotten_password_is_replaced_where_touch_id_still_opens_the_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let old = m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Money, None).unwrap();
    drop(m);
    let keys = DevKeyStore::open(dir.path()).unwrap();
    let prompts = keys.prompts.clone();
    let mut m = manager_with(dir.path(), FakeHypervisor::default(), keys);
    m.start("work").unwrap();
    m.lock("work").unwrap();
    let asked = prompts.lock().unwrap().len();
    let new = m
        .replace_keyring_with("a new one to remember", "set a new one", fast_kdf())
        .unwrap();
    // One prompt covers them all, and it is shown even though a session was open.
    assert_eq!(prompts.lock().unwrap().len(), asked + 1);
    assert!(m.recovery().later, "the new recovery key is not kept yet");
    assert!(m.without_fallback().is_empty());
    // Only the new ones open the Spaces.
    for id in ["work", "money"] {
        assert!(m.start_with_master_password(id, PASS).is_err());
        m.start_with_master_password(id, "a new one to remember")
            .unwrap();
        m.lock(id).unwrap();
        assert!(m.start_with_recovery(id, &old).is_err());
        m.start_with_recovery(id, &new).unwrap();
    }
}

/// Nobody confirmed the new keyring, so no wrap, no record and no way in changes.
#[test]
fn a_new_keyring_nobody_confirmed_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let keys = DevKeyStore::open(dir.path()).unwrap();
    let refuse = keys.refuse.clone();
    let mut m = manager_with(dir.path(), FakeHypervisor::default(), keys);
    m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
    m.create(Kind::Work, None).unwrap();
    let before = records(dir.path());
    refuse.store(true, Ordering::SeqCst);
    assert!(matches!(
        m.replace_keyring_with("a new one to remember", "set a new one", fast_kdf()),
        Err(EngineError::Platform(PlatformError::Cancelled))
    ));
    assert_eq!(records(dir.path()), before);
    m.start_with_master_password("work", PASS).unwrap();
}

#[test]
fn the_terms_come_first_and_are_recorded_once_this_mac_can_seal() {
    let dir = tempfile::tempdir().unwrap();
    moved(dir.path());
    let mut m = manager(dir.path());
    m.set_terms(terms());
    assert!(matches!(
        get_in(&mut m, PASS),
        Err(EngineError::TermsRequired)
    ));
    agree(&mut m);
    assert!(matches!(m.create(Kind::Work, None), Err(EngineError::Away)));
    get_in(&mut m, PASS).unwrap();
    m.start("work").unwrap();
    drop(m);
    let mut m = manager(dir.path());
    m.set_terms(terms());
    m.start("work").unwrap();
}

#[test]
fn a_first_run_left_half_way_on_another_mac_starts_afresh() {
    let dir = tempfile::tempdir().unwrap();
    manager(dir.path())
        .set_up_keyring_with(PASS, fast_kdf())
        .unwrap();
    DevKeyStore::move_to_another_mac(dir.path()).unwrap();
    let mut m = manager(dir.path());
    assert_eq!(m.recovery().standing, Standing::Open);
    m.set_up_keyring_with("another password here", fast_kdf())
        .unwrap();
    m.create(Kind::Work, None).unwrap();
}

// From here on, the user cancels Touch ID while SealedOff opens.

/// Without Touch ID at the start the records can't be checked, so SealedOff shows and changes
/// nothing until the user agrees.
#[test]
fn a_cancelled_prompt_at_start_changes_nothing_and_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
    m.create(Kind::Work, None).unwrap();
    let was = m.space("work").unwrap().settings();
    assert_ne!(was.network, sealedoff_policy::Network::None);
    drop(m);
    // The user cancels the prompt.
    DevKeyStore::refuse(dir.path(), true).unwrap();
    let before = records(dir.path());

    let mut m = manager(dir.path());
    assert_eq!(m.recovery().standing, Standing::NotAsked);
    assert!(m.take_distrusted().is_empty(), "unread is not untrusted");
    assert_eq!(m.spaces().count(), 0);
    // Meanwhile nothing is made, started or written, whatever is asked for.
    assert!(m.create(Kind::Personal, None).is_err());
    assert!(m
        .set_up_keyring_with("another password here", fast_kdf())
        .is_err());
    assert!(m.start("work").is_err());
    assert!(m.first_run().is_err());
    assert!(m.forget_claims().is_err());
    let _ = m.drop_unused_keyring();
    let _ = m.set_audit_keep(7);
    assert!(matches!(
        m.ask(),
        Err(EngineError::Platform(PlatformError::Cancelled))
    ));
    drop(m);
    assert_eq!(records(dir.path()), before, "not a byte changed");

    let mut m = manager(dir.path());
    // Asked again, the user agrees, and everything is as it was.
    DevKeyStore::refuse(dir.path(), false).unwrap();
    m.ask().unwrap();
    assert_eq!(m.recovery().standing, Standing::Open);
    assert!(m.has_keyring());
    assert_eq!(m.space("work").unwrap().settings(), was);
    m.start("work").unwrap();
}

/// A new state folder asks for Touch ID only when the first run comes to it. Terms agreed to before
/// that are recorded then.
#[test]
fn a_new_folder_asks_when_the_first_run_does_and_keeps_what_was_agreed() {
    let dir = tempfile::tempdir().unwrap();
    DevKeyStore::refuse(dir.path(), true).unwrap();
    let mut m = with_terms(open_later(dir.path()));
    assert_eq!(
        m.recovery().standing,
        Standing::Open,
        "the first run, not a refusal"
    );
    assert!(m.terms_standing().needed());
    agree(&mut m);
    assert!(!m.terms_standing().needed());
    assert!(m.create(Kind::Work, None).is_err(), "not before the key");
    assert!(m.ask().is_err());
    assert!(
        !m.terms_standing().needed(),
        "asked again, not agreed again"
    );
    assert!(!dir.path().join("state.root").exists());
    DevKeyStore::refuse(dir.path(), false).unwrap();
    m.ask().unwrap();
    m.create(Kind::Work, None).unwrap();
    drop(m);
    // Everything is sealed from the start, so all of it is trusted at the next start, which asks at
    // once.
    let mut m = with_terms(open_later(dir.path()));
    assert!(m.take_distrusted().is_empty());
    assert!(!m.terms_standing().needed());
    assert!(m.space("work").is_some());
}

/// Every file of the folder with its bytes, but for the development key store's own.
fn every_file(dir: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut all = std::collections::BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(f) = folders.pop() {
        for e in std::fs::read_dir(f).unwrap().flatten() {
            let p = e.path();
            match p.is_dir() {
                true => folders.push(p),
                // A Space's disk and its snapshots are as large as they may grow, and nearly all of that
                // is empty. They are no records.
                false if p.extension().is_some_and(|e| e == "top") => {}
                false => {
                    let bytes = std::fs::read(&p).unwrap_or_default();
                    all.insert(p, bytes);
                }
            }
        }
    }
    all
}

/// The records of another computer are encrypted. If the key for them is gone or is not theirs,
/// getting back in fails before anything is changed, and succeeds once the right one is back.
#[test]
fn without_the_records_key_nothing_is_changed() {
    let dir = tempfile::tempdir().unwrap();
    moved(dir.path());
    let path = dir.path().join("records.key");
    let right = std::fs::read(&path).unwrap();
    // Gone, damaged, and one wrapped to a stranger's keyring.
    let (stranger, _) =
        sealedoff_keyring::Keyring::setup("a stranger's password", fast_kdf()).unwrap();
    let theirs = stranger
        .wrap(b"\0records\0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .unwrap();
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let theirs = format!("{{\"{}\":[\"{}\"]}}", hex(stranger.public()), hex(&theirs)).into_bytes();
    for wrong in [None, Some(right[..right.len() - 1].to_vec()), Some(theirs)] {
        match &wrong {
            None => std::fs::remove_file(&path).unwrap(),
            Some(b) => std::fs::write(&path, b).unwrap(),
        }
        let mut m = manager(dir.path());
        let before = every_file(dir.path());
        assert!(get_in(&mut m, PASS).is_err());
        let after = every_file(dir.path());
        for (p, b) in before
            .iter()
            .filter(|(p, _)| p.extension().is_some_and(|e| e != "log"))
        {
            assert!(after.get(p) == Some(b), "{} was changed", p.display());
        }
        drop(m);
        assert_eq!(manager(dir.path()).recovery().standing, Standing::Away);
    }
    std::fs::write(&path, right).unwrap();
    let mut m = manager(dir.path());
    get_in(&mut m, PASS).unwrap();
    m.start("work").unwrap();
    drop(m);
    // On this computer the records are encrypted again, and can move on from here.
    for f in ["spaces.json", "moved.json"] {
        let stored = std::fs::read(dir.path().join(f)).unwrap();
        assert!(!stored.windows(4).any(|w| w == b"work"), "{f}");
    }
    DevKeyStore::move_to_another_mac(dir.path()).unwrap();
    let mut m = manager(dir.path());
    get_in(&mut m, PASS).unwrap();
    m.start("work").unwrap();
}

/// Stops the engine from writing file `rel`, as a full disk would, until the result is dropped.
struct Blocked(std::path::PathBuf);
fn blocked(dir: &Path, rel: &str) -> Blocked {
    let at = dir.join(format!("{rel}.new.tmp"));
    std::fs::create_dir(&at).unwrap();
    Blocked(at)
}
impl Drop for Blocked {
    fn drop(&mut self) {
        std::fs::remove_dir(&self.0).unwrap();
    }
}

/// A forgotten master password is replaced while one of the two files can't be written. Whichever it
/// is, one of the two passwords opens everything on another computer afterwards.
#[test]
fn a_keyring_replaced_halfway_locks_nobody_out() {
    const NEW: &str = "another password here";
    for file in ["records.key", "keyring.json"] {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
        m.create(Kind::Work, None).unwrap();
        let block = blocked(dir.path(), file);
        assert!(
            m.replace_keyring_with(NEW, "r", fast_kdf()).is_err(),
            "{file}"
        );
        drop(block);
        // A Space made in the same session is opened by the same password as the others.
        m.create(Kind::Money, None).unwrap();
        assert!(
            m.without_fallback().is_empty(),
            "{file}: each says that it is covered"
        );
        drop(m);
        DevKeyStore::move_to_another_mac(dir.path()).unwrap();
        let mut m = manager(dir.path());
        assert!(get_in(&mut m, NEW).is_err(), "{file}: it was never set");
        get_in(&mut m, PASS).unwrap();
        for id in ["work", "money"] {
            m.start(id).unwrap();
        }
    }
}

/// One damaged record costs what is in it. The move goes on, and every Space is there.
#[test]
fn a_damaged_record_does_not_stop_the_move() {
    for rel in [
        "audit.json",
        "templates/templates.json",
        "spaces.copy.json",
        "spaces.json",
    ] {
        let dir = tempfile::tempdir().unwrap();
        moved(dir.path());
        let path = dir.path().join(rel);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[10] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        let mut m = manager(dir.path());
        get_in(&mut m, PASS).unwrap_or_else(|e| panic!("{rel}: {e}"));
        for id in ["work", "money"] {
            m.start(id).unwrap_or_else(|e| panic!("{rel}: {id}: {e}"));
        }
    }
}

/// After a move nothing can be read that could not be read before, also if it was cut short.
#[test]
fn no_record_is_left_readable_by_a_move() {
    for wraps in [0, 1, 100] {
        let dir = tempfile::tempdir().unwrap();
        moved(dir.path());
        let readable = |when: &str| {
            for (p, b) in every_file(dir.path()) {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                let is_open = ["keyring.json", "records.key", "state.root"].contains(&name.as_str())
                    // Its secret is encrypted inside.
                    || name.ends_with(".own");
                // Encrypted bytes may begin with a bracket by chance, but are no text.
                let plain = std::str::from_utf8(&b).is_ok_and(|t| t.starts_with(['{', '[']));
                assert!(
                    is_open || !plain || p.starts_with(dir.path().join("base")),
                    "{when}: {}",
                    p.display()
                );
            }
        };
        readable("before");
        let keys = CutShort {
            inner: DevKeyStore::open(dir.path()).unwrap(),
            wraps: wraps.into(),
            cancel_key: Default::default(),
        };
        let mut m = manager_with(dir.path(), FakeHypervisor::default(), keys);
        let done = get_in(&mut m, PASS);
        assert_eq!(done.is_ok(), wraps == 100);
        drop(m);
        readable("cut short");
        let mut m = manager(dir.path());
        if done.is_err() {
            get_in(&mut m, PASS).unwrap();
        }
        readable("after");
        m.start("work").unwrap();
    }
}

/// The engine stops right after the new keyring was saved and before the new wraps are in place. The new
/// password opens every Space, here and on another computer.
#[test]
fn a_keyring_replaced_and_cut_short_opens_with_the_new_password() {
    const NEW: &str = "another password here";
    for restart_here in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_up_keyring_with(PASS, fast_kdf()).unwrap();
        for kind in [Kind::Work, Kind::Money] {
            m.create(kind, None).unwrap();
        }
        // A folder in the way of the old wrap keeps the new one from taking its place.
        let wrap = dir.path().join("keys/work.fallback");
        let old = std::fs::read(&wrap).unwrap();
        std::fs::remove_file(&wrap).unwrap();
        std::fs::create_dir(&wrap).unwrap();
        std::fs::write(wrap.join("x"), b"").unwrap();
        m.replace_keyring_with(NEW, "r", fast_kdf()).unwrap();
        drop(m);
        std::fs::remove_dir_all(&wrap).unwrap();
        std::fs::write(&wrap, old).unwrap();
        if restart_here {
            drop(manager(dir.path()));
        }
        DevKeyStore::move_to_another_mac(dir.path()).unwrap();
        let mut m = manager(dir.path());
        assert!(get_in(&mut m, PASS).is_err(), "the old one is gone");
        get_in(&mut m, NEW).unwrap();
        for id in ["work", "money"] {
            m.start(id).unwrap();
        }
        let left = std::fs::read_dir(dir.path().join("keys"))
            .unwrap()
            .flatten();
        let waiting = |n: std::ffi::OsString| n.to_string_lossy().contains(".fallback.");
        assert!(!left.map(|e| e.file_name()).any(waiting));
    }
}

/// A move is cut short on the second computer, and the folder then goes to a third one. The password
/// opens every Space there.
#[test]
fn a_move_cut_short_goes_on_on_a_third_computer() {
    for wraps in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        moved(dir.path());
        let keys = CutShort {
            inner: DevKeyStore::open(dir.path()).unwrap(),
            wraps: wraps.into(),
            cancel_key: Default::default(),
        };
        let mut m = manager_with(dir.path(), FakeHypervisor::default(), keys);
        assert!(get_in(&mut m, PASS).is_err(), "{wraps}");
        drop(m);
        DevKeyStore::move_to_another_mac(dir.path()).unwrap();
        let mut m = manager(dir.path());
        get_in(&mut m, PASS).unwrap_or_else(|e| panic!("after {wraps} wraps: {e}"));
        for id in ["work", "money"] {
            m.start(id).unwrap();
        }
        let money = m.claims().into_iter().find(|c| c.id == "money").unwrap();
        assert_eq!(money.state, ClaimState::Check, "what it was is still known");
    }
}

/// After a finished move, the next one remembers the Spaces as they are then.
#[test]
fn a_second_move_shows_the_spaces_of_the_second_computer() {
    let dir = tempfile::tempdir().unwrap();
    moved(dir.path());
    let mut m = manager(dir.path());
    get_in(&mut m, PASS).unwrap();
    m.create(Kind::Personal, None).unwrap();
    drop(m);
    DevKeyStore::move_to_another_mac(dir.path()).unwrap();
    let mut m = manager(dir.path());
    get_in(&mut m, PASS).unwrap();
    assert!(m.claims().iter().any(|c| c.id == "personal"));
}
