// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps a Space's VPN file, which holds the VPN's private key.
//!
//! The file is never in `spaces.json`. It is sealed with AES-256-GCM under a key derived from the
//! Space's stored key, in `keys/<id>.vpn`, and opened only while the Space is open. The record
//! keeps only what the screen shows ([`VpnInfo`]).
//!
//! How it works:
//! 1. [`SpaceManager::set_vpn`] checks the user's file, seals it and puts its servers on the
//!    record.
//! 2. When the Space starts, [`SpaceManager::vpn_setup`] opens the file and its VPN appliance gets
//!    it.
//! 3. A Space that forgets runs under a new key each time, which does not open the file. So the
//!    file is opened with the stored key at its start and held in memory until the Space ends. A
//!    throwaway is lent Incognito's file in the same way.
//!
//! Where it fits:
//! - The app sets and removes the file on a Space's page. `start.rs` opens it, `throwaways.rs`
//!   lends and keeps it, and the appliances are in `appliances/`.
//! - What a VPN file may contain is checked in the crate `sealedoff_protocol`.

use crate::appliances::ApplianceKind;
use crate::{write_private, EngineError, SpaceManager};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use sealedoff_protocol::vpn::{check_ovpn, parse_wg};
use sealedoff_protocol::{VpnKind, VpnSetup};
use sealedoff_storage::VolumeKey;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use zeroize::Zeroizing;

/// What a Space's record says about its VPN file. Nothing in it is secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VpnInfo {
    /// `wireguard` or `openvpn`.
    pub kind: String,
    /// Its servers as they are written in the file (`host:port`, with `/tcp` for OpenVPN over TCP).
    pub servers: Vec<String>,
    /// Whether the VPN asks for a name and a password, which are sealed with the file.
    pub login: bool,
}

/// The kinds of VPN, as they are written in the sealed file and in the record.
const WIREGUARD: &str = "wireguard";
const OPENVPN: &str = "openvpn";

/// Returns what is bound into every sealed file, so that a file can't be moved to another Space.
fn context(id: &str) -> Vec<u8> {
    format!("sealedoff vpn file v1 {id}").into_bytes()
}

/// Returns the key under which a Space's VPN file is sealed. A plain hash is enough to derive it:
/// the Space's key is 64 random bytes of a fixed length, and neither key is ever shown to anyone.
fn seal_key(space: &VolumeKey) -> Aes256Gcm {
    use sha2::{Digest, Sha512};
    let mut h = Sha512::new();
    h.update(b"sealedoff vpn file key v1\0");
    h.update(space.expose());
    let k = Zeroizing::new(<[u8; 64]>::from(h.finalize()));
    Aes256Gcm::new_from_slice(&k[..32]).expect("32 bytes")
}

/// Seals a VPN file under a key derived from the Space's own, bound to the Space's id. Returns the
/// bytes to write: a random nonce, then the encrypted file.
pub(crate) fn seal(space: &VolumeKey, id: &str, setup: &VpnSetup) -> Result<Vec<u8>, EngineError> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| std::io::Error::other(e.to_string()))?;
    let plain = Zeroizing::new(serde_json::to_vec(&(
        match setup.kind {
            VpnKind::WireGuard => WIREGUARD,
            VpnKind::OpenVpn => OPENVPN,
        },
        &setup.config,
        &setup.username,
        &setup.password,
    ))?);
    let ct = seal_key(space)
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &plain,
                aad: &context(id),
            },
        )
        .map_err(|_| EngineError::SealedVpn("could not be sealed"))?;
    let mut out = nonce.to_vec();
    out.extend(ct);
    Ok(out)
}

/// Opens what [`seal`] returned. Fails if a byte was changed, or if the file is another Space's.
pub(crate) fn open(space: &VolumeKey, id: &str, sealed: &[u8]) -> Result<VpnSetup, EngineError> {
    // The nonce and the cipher's tag are the least there can be.
    if sealed.len() < 12 + 16 {
        return Err(EngineError::SealedVpn("is damaged"));
    }
    // Decrypt it; this fails for another key, another Space's id or a changed byte.
    let plain = seal_key(space).decrypt(
        Nonce::from_slice(&sealed[..12]),
        Payload {
            msg: &sealed[12..],
            aad: &context(id),
        },
    );
    let plain = Zeroizing::new(
        plain.map_err(|_| EngineError::SealedVpn("does not open with this Space's key"))?,
    );
    let (kind, config, username, password): (String, String, String, String) =
        serde_json::from_slice(&plain)?;
    // A kind that only a later version knows is refused.
    let kind = match kind.as_str() {
        WIREGUARD => VpnKind::WireGuard,
        OPENVPN => VpnKind::OpenVpn,
        _ => {
            return Err(EngineError::SealedVpn(
                "is of a kind this version does not know",
            ))
        }
    };
    Ok(VpnSetup {
        kind,
        config,
        username,
        password,
    })
}

/// Why a file is refused that needs a login, when none was given.
const NEEDS_LOGIN: &str = "this VPN asks for a name and password";
/// Why a Space's VPN can't start when it has no file.
const NO_FILE: &str = "no VPN file: choose one on the Space's Protection page";

/// Returns the words/en.js key for the reason `why` a VPN file is refused ([`EngineError::Vpn`]).
pub fn refusal(why: &str) -> &'static str {
    use sealedoff_protocol::vpn::{OTHER_FILES, RUNS_COMMANDS};
    match why {
        RUNS_COMMANDS => "error.vpn.commands",
        OTHER_FILES => "error.vpn.otherFiles",
        NEEDS_LOGIN => "error.vpn.login",
        NO_FILE | crate::appliances::CHOOSE_VPN => "error.vpn.choose",
        crate::appliances::VPN_LAST => "error.vpn.last",
        _ => "error.vpn.unusable",
    }
}

/// Checks a VPN file as the appliance will, and returns what the record shows of it.
pub fn describe(setup: &VpnSetup) -> Result<VpnInfo, EngineError> {
    if !setup.ok() {
        return Err(EngineError::Vpn("the file is too large or not text".into()));
    }
    // Each kind has a check of its own, the same that the appliance makes.
    let bad = |e: String| EngineError::Vpn(e);
    match setup.kind {
        VpnKind::WireGuard => {
            let f = parse_wg(&setup.config).map_err(bad)?;
            Ok(VpnInfo {
                kind: WIREGUARD.into(),
                servers: f.peers.iter().filter_map(|p| p.endpoint.clone()).collect(),
                login: false,
            })
        }
        VpnKind::OpenVpn => {
            // The check also refuses files that would run commands.
            let (remotes, login) = check_ovpn(&setup.config).map_err(bad)?;
            // A file that asks for a login is no use without one.
            if login && (setup.username.is_empty() || setup.password.is_empty()) {
                return Err(EngineError::Vpn(NEEDS_LOGIN.into()));
            }
            Ok(VpnInfo {
                kind: OPENVPN.into(),
                servers: remotes
                    .into_iter()
                    .map(|(h, p, t)| {
                        if t == "tcp" {
                            format!("{h}:{p}/tcp")
                        } else {
                            format!("{h}:{p}")
                        }
                    })
                    .collect(),
                login,
            })
        }
    }
}

impl SpaceManager {
    /// Returns the path of Space `id`'s sealed VPN file.
    pub(crate) fn vpn_path(&self, id: &str) -> PathBuf {
        self.dir().join("keys").join(format!("{id}.vpn"))
    }

    /// Returns the Space's stored key, from its running VM or by asking the key store, which shows
    /// `why` with the Touch ID prompt. A Space that forgets does not run with its stored key, so it
    /// always asks.
    fn space_key(&self, id: &str, why: &str) -> Result<VolumeKey, EngineError> {
        if let (Some(k), false) = (self.running_key(id), self.record(id)?.disposable) {
            return Ok(k);
        }
        let raw = self.keys_unwrap(id, why)?;
        VolumeKey::from_slice(&raw).ok_or(EngineError::KeyDamaged)
    }

    /// Gives Space `id` a VPN file: checks it, seals it under the Space's key and puts its servers
    /// on the record. This asks for Touch ID when the Space is closed or forgets. If the Space is
    /// running through its VPN, the VPN is started again with the new file.
    pub fn set_vpn(&mut self, id: &str, setup: VpnSetup) -> Result<VpnInfo, EngineError> {
        let record = self.record(id)?.clone();
        if record.throwaway {
            return Err(EngineError::Throwaway(record.name));
        }
        let info = describe(&setup)?;
        let key = self.space_key(id, &crate::touch("touch.vpn", &record.name))?;
        // The new file stays beside the old one until the record is saved.
        let new = self.write_new_vpn(id, &key, &setup)?;
        let r = self.spaces_mut().get_mut(id).expect("checked above");
        r.vpn = Some(info.clone());
        if let Err(e) = self.save_change(id, record) {
            crate::remove_said(&new);
            return Err(e);
        }
        fs::rename(&new, self.vpn_path(id))?;
        // Bring the new file to the running Space.
        let record = self.record(id)?;
        let (forgets, goes_through) = (record.disposable, record.internet.clone());
        if forgets && self.running.contains_key(id) {
            self.vpn_in_memory.insert(id.to_string(), setup);
        }
        if goes_through.appliances().contains(&ApplianceKind::Vpn) {
            self.restart_chain(id);
        }
        Ok(info)
    }

    /// Deletes Space `id`'s VPN file. If the Space goes through its VPN, it has no internet until
    /// the user chooses another way; it never falls back to the normal internet.
    pub fn remove_vpn(&mut self, id: &str) -> Result<(), EngineError> {
        self.record(id)?;
        // If the file can't be deleted it stays on the record, because it holds the VPN's private
        // key.
        match fs::remove_file(self.vpn_path(id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let r = self.spaces_mut().get_mut(id).expect("checked above");
        r.vpn = None;
        self.vpn_in_memory.remove(id);
        // The file is gone, even if the record can't be saved.
        let saved = self.save();
        self.restart_chain(id);
        saved
    }

    /// Writes Space `id`'s new VPN file, sealed under `key`, beside the one it has, and returns its
    /// path.
    pub(crate) fn write_new_vpn(
        &self,
        id: &str,
        key: &VolumeKey,
        setup: &VpnSetup,
    ) -> Result<PathBuf, EngineError> {
        let new = self.vpn_path(id).with_extension("vpn-new");
        write_private(&new, &seal(key, id, setup)?)?;
        Ok(new)
    }

    /// Returns the VPN file of running Space `id`, whose key is `key`. For a throwaway and for a
    /// Space that forgets it comes from memory.
    pub(crate) fn vpn_setup(&self, id: &str, key: &VolumeKey) -> Result<VpnSetup, EngineError> {
        match self.vpn_in_memory.get(id) {
            Some(s) => Ok(s.clone()),
            None => self.sealed_vpn(id, key),
        }
    }

    /// Returns the VPN file of Space `id` as it is on the disk, opened with `key`.
    fn sealed_vpn(&self, id: &str, key: &VolumeKey) -> Result<VpnSetup, EngineError> {
        let sealed = fs::read(self.vpn_path(id)).map_err(|_| EngineError::Vpn(NO_FILE.into()))?;
        open(key, id, &sealed)
    }

    /// Reads the VPN file of Space `id`, which forgets, at its start and holds it in memory for
    /// this run. `key` is the Space's stored key; the key it runs with does not open the file. If
    /// the file can't be read, that is printed, and nothing goes out through the VPN.
    pub(crate) fn hold_vpn(&mut self, id: &str, key: &VolumeKey) {
        self.vpn_in_memory.remove(id);
        if self.spaces.get(id).is_none_or(|r| r.vpn.is_none()) {
            return;
        }
        match self.sealed_vpn(id, key) {
            Ok(setup) => {
                self.vpn_in_memory.insert(id.to_string(), setup);
            }
            Err(e) => crate::error::say(format_args!(
                "{id}: its VPN file was not opened: {}",
                e.for_log()
            )),
        }
    }

    /// Returns the VPN file of Space `id`, which forgets, so that it can be sealed again under the
    /// key that the Space keeps from now on. If the Space is not running, this asks for Touch ID.
    /// Returns `None` if there is no file, or if the stored key does not open it, which makes it
    /// useless anyway.
    pub(crate) fn vpn_to_keep(&self, id: &str) -> Result<Option<VpnSetup>, EngineError> {
        let record = self.record(id)?;
        if record.vpn.is_none() {
            return Ok(None);
        }
        let opened = match self.running_key(id) {
            Some(key) => self.vpn_setup(id, &key),
            None => {
                let key = self.space_key(id, &crate::touch("touch.vpn", &record.name))?;
                self.sealed_vpn(id, &key)
            }
        };
        match opened {
            Ok(setup) => Ok(Some(setup)),
            Err(e) => {
                crate::error::say(format_args!(
                    "{id}: its VPN file was not opened: {}",
                    e.for_log()
                ));
                Ok(None)
            }
        }
    }

    /// Lends the VPN file of Space `from`, Incognito, to throwaway `to`, in memory only. If
    /// Incognito is open, the file is in memory already; if it is closed or paused behind a lock,
    /// this asks for Touch ID.
    pub(crate) fn lend_vpn(&mut self, from: &str, to: &str) -> Result<(), EngineError> {
        let held = self
            .vpn_in_memory
            .get(from)
            .filter(|_| !self.is_paused(from));
        let setup = match held {
            Some(setup) => setup.clone(),
            None => {
                let name = &self.record(from)?.name;
                let key = self.space_key(from, &crate::touch("touch.throwawayVpn", name))?;
                self.sealed_vpn(from, &key)?
            }
        };
        self.vpn_in_memory.insert(to.to_string(), setup);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks AES-256-GCM against the answers in the GCM specification (McGrew & Viega, "The
    /// Galois/Counter Mode of Operation", test cases 13 and 14: key and IV all zero), so that the
    /// sealing uses the same cipher as everyone else.
    #[test]
    fn aes_256_gcm_gives_the_specification_s_answers() {
        let c = Aes256Gcm::new_from_slice(&[0u8; 32]).unwrap();
        let n = Nonce::from_slice(&[0u8; 12]);
        use crate::hex;
        assert_eq!(
            hex(&c.encrypt(n, &[][..]).unwrap()),
            "530f8afbc74536b9a963b4f1c4cb738b"
        );
        assert_eq!(
            hex(&c.encrypt(n, &[0u8; 16][..]).unwrap()),
            "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
        );
    }

    fn setup() -> VpnSetup {
        VpnSetup {
            kind: VpnKind::OpenVpn,
            config: "client\nremote vpn.example.com 1194\nauth-user-pass\n".into(),
            username: "me".into(),
            password: "secret".into(),
        }
    }

    /// Another key, another Space's id and one changed byte are all refused, and nothing in the
    /// file can be read.
    #[test]
    fn a_sealed_file_opens_only_with_its_space_s_key_and_id() {
        let k = VolumeKey::from_bytes(&[7u8; 64]);
        let sealed = seal(&k, "work", &setup()).unwrap();
        let text = String::from_utf8_lossy(&sealed);
        assert!(
            !text.contains("secret") && !text.contains("vpn.example.com"),
            "nothing readable"
        );
        assert_eq!(open(&k, "work", &sealed).unwrap(), setup());
        assert!(
            open(&VolumeKey::from_bytes(&[8u8; 64]), "work", &sealed).is_err(),
            "another key"
        );
        assert!(open(&k, "personal", &sealed).is_err(), "another Space");
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(open(&k, "work", &tampered).is_err());
        assert_ne!(
            seal(&k, "work", &setup()).unwrap(),
            sealed,
            "a new nonce every time"
        );
    }

    use crate::devkeys::DevKeyStore;
    use crate::kinds::Kind;
    use crate::testkit::{can_write, manager, open as engine};
    use crate::throwaways::Ended;
    use std::sync::atomic::Ordering;

    /// Returns what running Space `id` would give its VPN appliance.
    fn handed_on(m: &SpaceManager, id: &str) -> Result<VpnSetup, EngineError> {
        m.vpn_setup(id, &m.running_key(id).expect("it runs"))
    }

    /// A Space that forgets has a new key for every run, but keeps its VPN file through all of
    /// them.
    #[test]
    fn a_space_that_forgets_has_its_vpn_file_in_every_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let id = m.create(Kind::Incognito, None).unwrap().id;
        // The file is chosen while the Space is closed.
        m.set_vpn(&id, setup()).unwrap();
        for _ in 0..2 {
            m.start(&id).unwrap();
            assert_eq!(handed_on(&m, &id).unwrap(), setup());
            m.restart(&id).unwrap();
            assert_eq!(handed_on(&m, &id).unwrap(), setup(), "started again");
            m.forget(&id, Ended::Forgotten).unwrap();
            assert!(m.vpn_in_memory.is_empty(), "held for its run alone");
        }
        // The file is chosen while the Space is open.
        let mut other = setup();
        other.password = "another".into();
        m.start(&id).unwrap();
        m.set_vpn(&id, other.clone()).unwrap();
        assert_eq!(handed_on(&m, &id).unwrap(), other);
        // A throwaway is lent the file, whether the Space is open or not.
        let t = m.new_throwaway().unwrap().id;
        assert!(!m.vpn_in_memory.contains_key(&t), "it does not go that way");
        m.lend_vpn(&id, &t).unwrap();
        assert_eq!(m.vpn_in_memory[&t], other);
        m.forget(&t, Ended::Forgotten).unwrap();
        m.forget(&id, Ended::Forgotten).unwrap();
        m.start(&id).unwrap();
        assert_eq!(handed_on(&m, &id).unwrap(), other);
        m.remove_vpn(&id).unwrap();
        assert!(handed_on(&m, &id).is_err() && m.vpn_in_memory.is_empty());
    }

    /// The VPN file is kept when forgetting is turned off, with the Space open or closed, and when
    /// it is turned on again while the Space is open. A change that failed loses nothing.
    #[test]
    fn a_vpn_file_outlives_forgetting_turned_off_and_on() {
        for open in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let keys = DevKeyStore::open(dir.path()).unwrap();
            let refuse = keys.refuse.clone();
            let vms = sealedoff_hypervisor::fake::FakeHypervisor::default();
            let mut m = engine(dir.path(), Box::new(vms), Box::new(keys));
            let id = m.create(Kind::Incognito, None).unwrap().id;
            m.set_vpn(&id, setup()).unwrap();
            // Open, the Space has its key; closed, turning forgetting off needs the user's Touch
            // ID.
            if open {
                m.start(&id).unwrap();
            } else {
                refuse.store(true, Ordering::SeqCst);
                assert!(
                    m.set_forgets(&id, false).is_err(),
                    "nobody proved it is them"
                );
                refuse.store(false, Ordering::SeqCst);
                assert!(m.space(&id).unwrap().disposable);
            }
            // A change that can't be saved leaves the file as it was.
            can_write(dir.path(), "spaces.json", false);
            assert!(m.set_forgets(&id, false).is_err());
            can_write(dir.path(), "spaces.json", true);
            assert!(!m.vpn_path(&id).with_extension("vpn-new").exists());
            if open {
                assert_eq!(handed_on(&m, &id).unwrap(), setup());
                m.forget(&id, Ended::Forgotten).unwrap();
            }
            m.start(&id).unwrap();
            assert_eq!(handed_on(&m, &id).unwrap(), setup(), "as it was");
            if !open {
                m.forget(&id, Ended::Forgotten).unwrap();
            }
            // Now forgetting is turned off, and the file is there in this run and in the next.
            m.set_forgets(&id, false).unwrap();
            assert!(m.vpn_in_memory.is_empty());
            if open {
                assert_eq!(handed_on(&m, &id).unwrap(), setup());
                m.lock(&id).unwrap();
            }
            m.start(&id).unwrap();
            assert_eq!(handed_on(&m, &id).unwrap(), setup(), "open: {open}");
            // Forgetting is turned on again while the Space runs, with the key it was kept under.
            m.set_forgets(&id, true).unwrap();
            m.restart(&id).unwrap();
            assert_eq!(handed_on(&m, &id).unwrap(), setup());
            m.forget(&id, Ended::Forgotten).unwrap();
            m.start(&id).unwrap();
            assert_eq!(handed_on(&m, &id).unwrap(), setup());
        }
    }

    /// A Space that forgets and is paused behind a lock lends its VPN file only after Touch ID.
    #[test]
    fn a_paused_space_s_vpn_file_is_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let keys = DevKeyStore::open(dir.path()).unwrap();
        let (refuse, prompts) = (keys.refuse.clone(), keys.prompts.clone());
        let vms = sealedoff_hypervisor::fake::FakeHypervisor::default();
        let mut m = engine(dir.path(), Box::new(vms), Box::new(keys));
        let id = m.create(Kind::Incognito, None).unwrap().id;
        m.set_vpn(&id, setup()).unwrap();
        m.start(&id).unwrap();
        let asked = prompts.lock().unwrap().len();
        m.lend_vpn(&id, "throwaway_1").unwrap();
        assert_eq!(prompts.lock().unwrap().len(), asked, "it is open");
        m.lock(&id).unwrap();
        assert!(m.is_paused(&id));
        refuse.store(true, Ordering::SeqCst);
        assert!(m.lend_vpn(&id, "throwaway_2").is_err());
        refuse.store(false, Ordering::SeqCst);
        m.lend_vpn(&id, "throwaway_2").unwrap();
        assert_eq!(m.vpn_in_memory["throwaway_2"], setup());
    }

    /// A kind that only a later version knows is not taken for one of these.
    #[test]
    fn a_kind_nobody_knows_is_refused() {
        let k = VolumeKey::from_bytes(&[7u8; 64]);
        let plain = serde_json::to_vec(&("ipsec", "config", "", "")).unwrap();
        let nonce = [3u8; 12];
        let msg = Payload {
            msg: &plain,
            aad: &context("work"),
        };
        let sealed = seal_key(&k)
            .encrypt(Nonce::from_slice(&nonce), msg)
            .unwrap();
        let file = [&nonce[..], &sealed].concat();
        assert!(matches!(
            open(&k, "work", &file),
            Err(EngineError::SealedVpn(_))
        ));
    }

    #[test]
    fn the_record_keeps_the_servers_never_the_secrets() {
        let info = describe(&setup()).unwrap();
        assert_eq!(
            info,
            VpnInfo {
                kind: "openvpn".into(),
                servers: vec!["vpn.example.com:1194".into()],
                login: true
            }
        );
        let mut no_login = setup();
        no_login.password.clear();
        assert!(describe(&no_login)
            .unwrap_err()
            .to_string()
            .contains("name and password"));
        let mut runs = setup();
        runs.config += "up /bin/sh\n";
        assert!(describe(&runs).is_err());
    }
}
