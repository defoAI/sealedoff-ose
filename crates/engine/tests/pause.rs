// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests pausing a Space to the disk and resuming it, with a fake hypervisor and fake volumes.
//!
//! It covers that a pause is used once, that a stop wins in every state a Space can be in, and that
//! what can't come back starts fresh with its files kept.
//!
//! Where it fits: tests `crates/engine/src/pause.rs`. The Mac's real encrypted volumes are tested
//! in `crates/platform-macos/src/volumes.rs`, and a real VM's memory by `pause-check` in
//! `crates/cli/src/pause.rs`.

use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::pause::{NoPause, Resumed, Turn};
use sealedoff_engine::terms::Terms;
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_hypervisor::{PlatformError, SealedVolumes, VmState};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Volumes as plain folders. While one is open its files are in the folder; closed, they are in one
/// file together with the secret. Nothing is encrypted here.
#[derive(Default, Clone)]
struct Folders {
    /// The open volumes: the folder, the file and the secret of each.
    open: Arc<Mutex<Vec<(PathBuf, PathBuf, String)>>>,
    /// Whether the disk is full, so that no volume can be made.
    full: Arc<Mutex<bool>>,
    /// Whether the Mac is locked.
    locked: Arc<Mutex<bool>>,
}

impl SealedVolumes for Folders {
    fn locked(&self) -> bool {
        *self.locked.lock().unwrap()
    }
    fn create(&self, file: &Path, _: u64, secret: &str, at: &Path) -> Result<(), PlatformError> {
        if *self.full.lock().unwrap() {
            return Err(PlatformError::Backend("no room".into()));
        }
        assert!(at.is_dir() && !file.exists());
        std::fs::write(file, b"").unwrap();
        let entry = (at.into(), file.into(), secret.into());
        self.open.lock().unwrap().push(entry);
        Ok(())
    }
    fn open(&self, file: &Path, secret: &str, at: &Path) -> Result<(), PlatformError> {
        let all: (String, Vec<(String, Vec<u8>)>) =
            serde_json::from_slice(&std::fs::read(file).unwrap())
                .map_err(|e| PlatformError::Backend(e.to_string()))?;
        if all.0 != secret {
            return Err(PlatformError::Backend("another secret".into()));
        }
        for (n, b) in all.1 {
            std::fs::write(at.join(n), b).unwrap();
        }
        let entry = (at.into(), file.into(), secret.into());
        self.open.lock().unwrap().push(entry);
        Ok(())
    }
    fn close(&self, at: &Path) -> Result<(), PlatformError> {
        let mut open = self.open.lock().unwrap();
        let Some(i) = open.iter().position(|o| o.0 == at) else {
            return Ok(());
        };
        let (_, file, secret) = open.remove(i);
        let files: Vec<(String, Vec<u8>)> = std::fs::read_dir(at)
            .unwrap()
            .flatten()
            .map(|e| {
                let b = std::fs::read(e.path()).unwrap();
                std::fs::remove_file(e.path()).unwrap();
                (e.file_name().to_string_lossy().into_owned(), b)
            })
            .collect();
        if file.exists() {
            std::fs::write(file, serde_json::to_vec(&(secret, files)).unwrap()).unwrap();
        }
        Ok(())
    }
}

/// An engine with the Space Work, and the switches of its fakes.
struct World {
    dir: tempfile::TempDir,
    volumes: Folders,
    /// The Spaces whose memory is never done being saved or restored.
    slow: Arc<Mutex<Vec<String>>>,
    /// The Spaces whose memory can't be restored.
    refuses: Arc<Mutex<Vec<String>>>,
    m: SpaceManager,
}

/// Opens an engine on the folder `dir`, with a small image made for the test.
fn open(dir: &Path, volumes: &Folders, hv: FakeHypervisor) -> SpaceManager {
    let image = |name: &str, bytes: Vec<u8>| -> (PathBuf, [u8; 32]) {
        let p = dir.join(name);
        if !p.exists() {
            std::fs::write(&p, &bytes).unwrap();
        }
        (p.clone(), Sha256::digest(std::fs::read(&p).unwrap()).into())
    };
    let (image, sha256) = {
        let i = image("base.img", vec![7u8; 64 * 4096]);
        (i.0, i.1)
    };
    let (private_image, private_sha256) = {
        let p = dir.join("private.img");
        if !p.exists() {
            std::fs::write(&p, vec![0u8; 32 * 4096]).unwrap();
        }
        let sha: [u8; 32] = Sha256::digest(std::fs::read(&p).unwrap()).into();
        (p, sha)
    };
    let mut m = SpaceManager::open(
        dir,
        BaseConfig {
            image,
            sha256,
            kernel: "Image".into(),
            initramfs: "initramfs.cpio".into(),
            private_image,
            private_sha256,
            trusted_image_key: None,
        },
        Box::new(hv),
        Box::new(DevKeyStore::open(dir).unwrap()),
    )
    .unwrap();
    m.set_pause_spare(0);
    m.set_sealed_volumes(Arc::new(volumes.clone()));
    m
}

/// Returns an engine that has the Space Work.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let volumes = Folders::default();
    let hv = FakeHypervisor::default();
    let (slow, refuses) = (hv.slow_memory.clone(), hv.refuses_memory.clone());
    let mut m = open(dir.path(), &volumes, hv);
    m.create(Kind::Work, None).unwrap();
    World {
        dir,
        volumes,
        slow,
        refuses,
        m,
    }
}

impl World {
    /// Returns the path of the file `name` in the folder of the disks.
    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join("volumes").join(name)
    }
    /// Ends SealedOff and starts it again on the same folder.
    fn again(&mut self) {
        let hv = FakeHypervisor::default();
        self.slow = hv.slow_memory.clone();
        self.refuses = hv.refuses_memory.clone();
        self.m = open(self.dir.path(), &self.volumes, hv);
    }
    /// Checks that Work is stopped and nothing of a pause is left.
    fn is_stopped(&self) {
        assert_eq!(self.m.state("work"), VmState::Stopped);
        assert!(self.m.paused("work").is_none() && self.m.turning("work").is_none());
        assert!(!self.file("work.pause.dmg").exists(), "the pause's file");
        assert!(!self.file("work.root").exists(), "the root");
        assert!(self.volumes.open.lock().unwrap().is_empty(), "a volume");
        assert!(self.file("work.top").exists(), "its home stays");
    }
}

/// A pause outlives a restart of SealedOff, brings the Space back as it was, and is used only once.
#[test]
fn a_space_comes_back_once_as_it_was_in_another_sealedoff() {
    let mut w = world();
    w.m.start("work").unwrap();
    let job = w.m.pause_begin("work", json!({"open": ["mail"]})).unwrap();
    assert_eq!(w.m.turning("work"), Some(Turn::Pausing));
    assert!(!w.m.is_running("work"));
    w.m.pause_end(job.run()).unwrap();
    assert!(w.m.paused("work").is_some() && w.m.turning("work").is_none());
    assert_eq!(w.m.state("work"), VmState::Stopped);
    assert!(w.file("work.pause.dmg").exists() && w.file("work.root").exists());
    assert!(w.volumes.open.lock().unwrap().is_empty());

    // SealedOff ends and starts again: the pause is still there, and the Space is resumed.
    w.again();
    assert!(w.m.paused("work").is_some(), "kept across a quit");
    w.m.resume_in_steps();
    w.m.start("work").unwrap();
    assert_eq!(w.m.turning("work"), Some(Turn::Resuming));
    let job = w.m.take_resume("work").unwrap();
    let back = w.m.resume_end(job.run()).unwrap();
    assert_eq!(back, Resumed::AsItWas(json!({"open": ["mail"]})));
    assert_eq!(w.m.state("work"), VmState::Running);
    // The pause is gone once the Space runs.
    assert!(w.m.paused("work").is_none() && !w.file("work.pause.dmg").exists());
    // The Space can be paused again from where it is now.
    w.m.pause("work").unwrap();
    w.m.lock("work").unwrap();
    w.is_stopped();
}

/// A copy of a pause that somebody kept is of no use once the Space has run again.
#[test]
fn an_old_pause_put_back_is_not_used() {
    let mut w = world();
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    let old = std::fs::read(w.file("work.pause.dmg")).unwrap();
    let record = std::fs::read(w.dir.path().join("paused.json")).unwrap();
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    // The old file under a newer record is refused: that record has another salt and another hash.
    std::fs::write(w.file("work.pause.dmg"), &old).unwrap();
    w.m.start("work").unwrap();
    assert!(
        w.m.take_fresh("work").is_some(),
        "started fresh, and says so"
    );
    w.m.lock("work").unwrap();
    // The old record put back with it does not help, because the sealed root does not vouch for it.
    std::fs::write(w.file("work.pause.dmg"), &old).unwrap();
    std::fs::write(w.dir.path().join("paused.json"), record).unwrap();
    w.again();
    assert!(w.m.paused("work").is_none());
    w.is_stopped();
}

/// A Space that can't be resumed starts fresh with its home, and what was open is still known.
#[test]
fn what_cannot_come_back_starts_fresh_with_its_home() {
    let mut w = world();
    w.m.start("work").unwrap();
    let job = w.m.pause_begin("work", json!(["mail"])).unwrap();
    w.m.pause_end(job.run()).unwrap();
    w.refuses.lock().unwrap().push("work".into());
    w.m.start("work").unwrap();
    assert_eq!(w.m.state("work"), VmState::Running);
    assert_eq!(w.m.take_fresh("work"), Some(json!(["mail"])));
    assert!(w.m.paused("work").is_none());

    // The same happens when the home was written to in the meantime: the memory no longer fits it.
    w.refuses.lock().unwrap().clear();
    w.m.pause("work").unwrap();
    let home = std::fs::OpenOptions::new()
        .append(true)
        .open(w.file("work.top"))
        .unwrap();
    let was = home.metadata().unwrap().modified().unwrap();
    home.set_modified(was - std::time::Duration::from_secs(9))
        .unwrap();
    w.m.start("work").unwrap();
    assert!(w.m.take_fresh("work").is_some());
    w.m.lock("work").unwrap();
    w.is_stopped();
}

/// A stop ends a pause under way without waiting for it.
#[test]
fn a_stop_wins_while_it_is_being_paused() {
    let mut w = world();
    w.m.start("work").unwrap();
    w.slow.lock().unwrap().push("work".into());
    let job = w.m.pause_begin("work", json!(null)).unwrap();
    let t = std::thread::spawn(move || job.run());
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(matches!(w.m.start("work"), Err(EngineError::Turning(_))));
    assert!(matches!(w.m.delete("work"), Err(EngineError::Turning(_))));
    let asked = std::time::Instant::now();
    w.m.lock("work").unwrap();
    assert!(asked.elapsed().as_millis() < 100, "never waits for it");
    w.m.pause_end(t.join().unwrap()).unwrap();
    w.is_stopped();
    w.slow.lock().unwrap().clear();
    w.m.start("work").unwrap();
}

/// A stop still wins after the memory was written, as long as the pause is not recorded.
#[test]
fn a_stop_wins_at_the_last_moment_of_a_pause() {
    let mut w = world();
    w.m.start("work").unwrap();
    let done = w.m.pause_begin("work", json!(null)).unwrap().run();
    w.m.lock("work").unwrap();
    w.m.pause_end(done).unwrap();
    w.is_stopped();
}

/// A stop ends a resume, while its memory is being restored and also right after.
#[test]
fn a_stop_wins_while_it_is_being_resumed() {
    for late in [false, true] {
        let mut w = world();
        w.m.start("work").unwrap();
        w.m.pause("work").unwrap();
        w.m.resume_in_steps();
        w.m.start("work").unwrap();
        let job = w.m.take_resume("work").unwrap();
        let done = if late {
            let done = job.run();
            w.m.lock("work").unwrap();
            done
        } else {
            w.slow.lock().unwrap().push("work".into());
            let t = std::thread::spawn(move || job.run());
            std::thread::sleep(std::time::Duration::from_millis(30));
            w.m.lock("work").unwrap();
            t.join().unwrap()
        };
        assert!(matches!(
            w.m.resume_end(done),
            Err(EngineError::StoppedMeanwhile(_))
        ));
        w.is_stopped();
    }
}

/// macOS restores a saved memory only while the Mac is unlocked, so on a locked Mac the pause is
/// kept.
#[test]
fn a_locked_mac_keeps_the_pause() {
    let mut w = world();
    w.m.start("work").unwrap();
    // A locked Mac can pause a Space but not resume it.
    *w.volumes.locked.lock().unwrap() = true;
    w.m.pause("work").unwrap();
    assert!(matches!(w.m.start("work"), Err(EngineError::MacLocked(_))));
    assert!(w.m.paused("work").is_some());
    // The Mac locks while the Space is being resumed.
    *w.volumes.locked.lock().unwrap() = false;
    w.m.resume_in_steps();
    w.m.start("work").unwrap();
    let job = w.m.take_resume("work").unwrap();
    w.refuses.lock().unwrap().push("work".into());
    *w.volumes.locked.lock().unwrap() = true;
    let done = job.run();
    assert!(matches!(
        w.m.resume_end(done),
        Err(EngineError::MacLocked(_))
    ));
    assert!(w.m.paused("work").is_some() && w.file("work.pause.dmg").exists());
    // Once the Mac is unlocked, the Space comes back as it was left.
    *w.volumes.locked.lock().unwrap() = false;
    w.refuses.lock().unwrap().clear();
    w.m.start("work").unwrap();
    let job = w.m.take_resume("work").unwrap();
    assert!(matches!(
        w.m.resume_end(job.run()).unwrap(),
        Resumed::AsItWas(_)
    ));
}

/// Stopping or deleting a paused Space starts no VM, and takes the pause with it.
#[test]
fn a_stop_of_a_paused_space_starts_nothing() {
    let mut w = world();
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    w.again();
    w.m.lock("work").unwrap();
    w.is_stopped();
    // Deleting a paused Space takes its pause with it.
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    w.m.delete("work").unwrap();
    assert!(!w.file("work.pause.dmg").exists() && !w.file("work.root").exists());
}

/// Without room on the disk the Space runs on, whether that is known before or only while writing.
#[test]
fn no_room_changes_nothing() {
    let mut w = world();
    w.m.start("work").unwrap();
    w.m.set_pause_spare(u64::MAX / 2);
    assert!(matches!(
        w.m.pause("work"),
        Err(EngineError::NoRoomToPause { .. })
    ));
    assert_eq!(w.m.state("work"), VmState::Running);
    // The disk is found to be full only when the volume is made.
    w.m.set_pause_spare(0);
    *w.volumes.full.lock().unwrap() = true;
    assert!(w.m.pause("work").is_err());
    assert_eq!(w.m.state("work"), VmState::Running);
    assert!(w.m.paused("work").is_none() && !w.file("work.pause.dmg").exists());
    *w.volumes.full.lock().unwrap() = false;
    w.m.pause("work").unwrap();
}

/// While the Mac is so full that a Space's writes wait, it is not paused: a write that waits would be
/// lost. This is so before the pause and while its memory is written, and the Space runs on.
#[test]
fn a_space_that_waits_for_room_is_not_paused() {
    let mut w = world();
    w.m.start("work").unwrap();
    let hold = w.m.hold_of("work").unwrap();
    hold.pretend(true);
    let refused = w.m.pause("work");
    assert!(matches!(refused, Err(EngineError::NoRoomToPause { .. })));
    assert_eq!(w.m.state("work"), VmState::Running);
    // The disk fills up only after the pause has begun.
    hold.pretend(false);
    let job = w.m.pause_begin("work", serde_json::Value::Null).unwrap();
    hold.pretend(true);
    let ended = w.m.pause_end(job.run());
    assert!(matches!(ended, Err(EngineError::NoRoomToPause { .. })));
    assert_eq!(w.m.state("work"), VmState::Running);
    assert!(w.m.paused("work").is_none() && !w.file("work.pause.dmg").exists());
    hold.pretend(false);
    w.m.pause("work").unwrap();
}

/// A pause leaves as much room as the next start needs, or the Space could not be resumed.
#[test]
fn a_pause_leaves_the_room_that_a_resume_needs() {
    let mut w = world();
    w.m.start("work").unwrap();
    w.m.set_pause_spare(sealedoff_engine::disk::FLOOR);
    w.m.set_free_room(|_| Some(sealedoff_engine::disk::FLOOR + 1));
    let refused = w.m.pause("work");
    assert!(matches!(refused, Err(EngineError::NoRoomToPause { .. })));
    assert_eq!(w.m.state("work"), VmState::Running);
    // On a Mac that filled up since, the pause is kept until there is room again.
    w.m.set_free_room(|_| None);
    w.m.pause("work").unwrap();
    w.m.set_free_room(|_| Some(0));
    let refused = w.m.start("work");
    assert!(matches!(refused, Err(EngineError::MacFull { .. })));
    assert!(w.m.paused("work").is_some());
    w.m.set_free_room(|_| None);
    w.m.start("work").unwrap();
    assert_eq!(w.m.state("work"), VmState::Running);
}

/// A Space comes back with the size of home it was paused with, because its memory knows that one. The
/// home grows when the Space starts fresh.
#[test]
fn a_home_grows_only_at_a_fresh_start() {
    let mut w = world();
    // The number of sectors is in the header of the home's file.
    let sectors = |w: &World| {
        let mut b = [0u8; 8];
        let f = std::fs::File::open(w.file("work.top")).unwrap();
        std::os::unix::fs::FileExt::read_exact_at(&f, &mut b, 56).unwrap();
        u64::from_le_bytes(b)
    };
    w.m.set_home_size(|_| 64);
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    assert_eq!(sectors(&w), 64);
    w.m.set_home_size(|_| 128);
    w.m.start("work").unwrap();
    assert!(w.m.take_fresh("work").is_none(), "it came back as it was");
    w.m.lock("work").unwrap();
    assert_eq!(sectors(&w), 64);
    w.m.start("work").unwrap();
    w.m.lock("work").unwrap();
    assert_eq!(sectors(&w), 128);
}

/// After a crash or a power cut, a pause that was not recorded is deleted, and one that was only
/// half resumed is still whole.
#[test]
fn what_a_crash_left_is_swept() {
    let mut w = world();
    w.m.start("work").unwrap();
    let done = w.m.pause_begin("work", json!(null)).unwrap().run();
    assert!(w.file("work.pause.dmg").exists());
    std::mem::forget(done);
    w.again();
    w.is_stopped();
    // SealedOff ends in the middle of a resume: the pause is still whole, and is used at the next start.
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    w.m.resume_in_steps();
    w.m.start("work").unwrap();
    let done = w.m.take_resume("work").unwrap().run();
    std::mem::forget(done);
    w.again();
    assert!(w.m.paused("work").is_some());
    w.m.start("work").unwrap();
    assert_eq!(w.m.state("work"), VmState::Running);
    assert!(w.m.take_fresh("work").is_none(), "as it was");
}

/// A Space that forgets and a Mac Space can't be paused.
#[test]
fn spaces_that_forget_and_macs_have_no_pause() {
    let mut w = world();
    let i = w.m.create(Kind::Incognito, None).unwrap().id;
    w.m.start(&i).unwrap();
    assert_eq!(w.m.no_pause(&i).unwrap(), Some(NoPause::Forgets));
    assert!(matches!(
        w.m.pause(&i),
        Err(EngineError::NoPause(NoPause::Forgets))
    ));
    assert_eq!(w.m.state(&i), VmState::Running);
    let mac = w.m.create(Kind::Mac, None).unwrap().id;
    assert_eq!(w.m.no_pause(&mac).unwrap(), Some(NoPause::Mac));
}

/// What would change the home of a paused Space is refused until the pause is gone.
#[test]
fn what_changes_its_home_waits_for_the_pause_to_go() {
    let mut w = world();
    w.m.start("work").unwrap();
    w.m.lock("work").unwrap();
    let snapshot = w.m.snapshots("work")[0].snapshot.name.clone();
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    for refused in [
        w.m.restore_snapshot("work", &snapshot).map(|_| ()),
        w.m.set_forgets("work", true).map(|_| ()),
    ] {
        assert!(matches!(refused, Err(EngineError::Paused(_))));
    }
    w.m.lock("work").unwrap();
    w.m.restore_snapshot("work", &snapshot).unwrap();
}

/// A paused Space is not started by SealedOff itself, also when it is set to keep running. A
/// setting that is changed while it is paused does not spoil the pause.
#[test]
fn a_paused_space_waits_for_its_owner() {
    let mut w = world();
    w.m.set_keep_running("work", true).unwrap();
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    assert!(w.m.kept_waiting().is_empty());
    w.m.set_protection("work", Protect::Internet(sealedoff_policy::Network::None))
        .unwrap();
    w.m.start("work").unwrap();
    assert!(w.m.take_fresh("work").is_none());
    assert_eq!(w.m.state("work"), VmState::Running);
}

/// A paused Space can be cloned, and its pause is as good afterwards as before. While it is being
/// paused, no clone is begun, and that pause goes on.
#[test]
fn a_clone_leaves_the_pause_alone() {
    let mut w = world();
    let new = ready::NewClone {
        name: "Twin".into(),
        color: None,
    };
    w.m.start("work").unwrap();
    let done = w.m.pause_begin("work", json!(null)).unwrap().run();
    let begun = w.m.restart_cloning("work", &new);
    assert!(matches!(begun.job, Err(EngineError::Turning(_))) && begun.back.is_ok());
    w.m.pause_end(done).unwrap();
    let job = w.m.prepare_clone("work", &ready::Files::Now, &new).unwrap();
    let ready::Made::Space(twin) = w.m.finish_copy(job.run()).unwrap() else {
        panic!("not a Space");
    };
    assert!(w.m.paused(&twin.id).is_none(), "only the first is paused");
    w.m.start(&twin.id).unwrap();
    assert!(w.m.paused("work").is_some() && !w.m.is_running("work"));
    w.m.resume_in_steps();
    w.m.start("work").unwrap();
    let job = w.m.take_resume("work").expect("it is resumed, not started");
    assert!(matches!(
        w.m.resume_end(job.run()).unwrap(),
        Resumed::AsItWas(_)
    ));
}

/// When the terms have changed, a paused Space waits for them as a stopped one does. Its pause stays
/// as it is, and it can be stopped without agreeing.
#[test]
fn a_paused_space_waits_for_the_terms() {
    let mut w = world();
    w.m.start("work").unwrap();
    w.m.pause("work").unwrap();
    let terms = Terms::new("2026-12-31", "2026-12-31", "the terms", "the notice").unwrap();
    w.m.set_terms(terms);
    assert!(matches!(w.m.start("work"), Err(EngineError::TermsRequired)));
    assert!(w.m.paused("work").is_some(), "nothing of it was used up");
    w.m.lock("work").unwrap();
    w.is_stopped();
}
