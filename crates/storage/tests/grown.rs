// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks a disk that has grown past its base: nothing that was there is lost or moved, whenever the
//! Mac loses power.
//!
//! Where it fits:
//! - Tests [`Layered::grow`] in `src/layered.rs`. `layered.rs` beside this file tests a disk of the
//!   size of its base.

use sealedoff_storage::*;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

/// The size of the test's base image, and of the disk once it has grown.
const BASE: u64 = 40;
const GROWN: u64 = 40 + 33_000;

/// A base in which no sector is zeros, so that one read from the wrong place is noticed.
fn base() -> BaseImage<Cursor<Vec<u8>>> {
    let bytes: Vec<u8> = (0..BASE as usize * SECTOR)
        .map(|i| (i / SECTOR) as u8 + 1)
        .collect();
    let hash: [u8; 32] = Sha256::digest(&bytes).into();
    BaseImage::open(Cursor::new(bytes), &hash).unwrap()
}

/// What was done to a device.
#[derive(Clone)]
enum Did {
    Wrote(u64, Vec<u8>),
    Synced,
}

/// A device in memory that remembers what was done to it, in order.
#[derive(Clone, Default)]
struct Device {
    file: Arc<Mutex<Cursor<Vec<u8>>>>,
    log: Arc<Mutex<Vec<Did>>>,
}

impl Read for Device {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.lock().unwrap().read(buf)
    }
}
impl Seek for Device {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.file.lock().unwrap().seek(to)
    }
}
impl Write for Device {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut f = self.file.lock().unwrap();
        self.log
            .lock()
            .unwrap()
            .push(Did::Wrote(f.position(), buf.to_vec()));
        f.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Durable for Device {
    fn make_durable(&mut self) -> std::io::Result<()> {
        self.log.lock().unwrap().push(Did::Synced);
        Ok(())
    }
}

type Disk<T> = Layered<Cursor<Vec<u8>>, T>;

fn sector<T: Read + Write + Seek>(disk: &mut Disk<T>, n: u64) -> Vec<u8> {
    let mut buf = vec![0u8; SECTOR];
    disk.read_sector(n, &mut buf).unwrap();
    buf
}

/// Makes a disk in which sectors 3 and 39, the base's last, were written.
fn used(key: &VolumeKey) -> Vec<u8> {
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), key).unwrap();
    for n in [3, BASE - 1] {
        disk.write_sector(n, &[0xA0 + n as u8; SECTOR]).unwrap();
    }
    disk.into_parts().1.into_inner()
}

/// Checks that a disk has what [`used`] wrote, and the base everywhere else.
fn same_as_before<T: Read + Write + Seek>(disk: &mut Disk<T>, when: &str) {
    for n in 0..BASE {
        let want = match n {
            3 | 39 => 0xA0 + n as u8,
            _ => n as u8 + 1,
        };
        assert!(
            sector(disk, n).iter().all(|b| *b == want),
            "{when}: sector {n}"
        );
    }
}

#[test]
fn a_disk_grows_and_what_was_there_does_not_move() {
    let key = VolumeKey::generate().unwrap();
    let before = used(&key);
    let mut disk = Layered::open(base(), Cursor::new(before.clone()), &key).unwrap();
    assert!(disk.grow(GROWN, GROWN).unwrap());
    assert_eq!(disk.sectors(), GROWN);
    same_as_before(&mut disk, "grown");
    for n in [BASE, GROWN - 1] {
        assert!(
            sector(&mut disk, n).iter().all(|b| *b == 0),
            "new and empty: {n}"
        );
    }
    assert!(
        !disk.grow(GROWN, GROWN).unwrap() && !disk.grow(BASE, GROWN).unwrap(),
        "once"
    );
    let after = disk.into_parts().1.into_inner();
    // Everything behind the header is byte for byte where it was.
    assert_eq!(before[SECTOR..], after[SECTOR..before.len()]);
    let mut disk = Layered::open(base(), Cursor::new(after), &key).unwrap();
    assert_eq!(disk.sectors(), GROWN);
    same_as_before(&mut disk, "opened again");
}

/// Calls `each` with every file that a loss of power can leave behind, when `log` was being done to a file
/// that held `before`. What was synced is there. Of what was written since, all, nothing, or any one write
/// may have reached the disk, also torn in the middle. Returns how many files there were.
fn after_a_power_cut(before: &[u8], log: &[Did], mut each: impl FnMut(Vec<u8>, &str)) -> usize {
    let mut tried = 0;
    for cut in 0..=log.len() {
        let synced = log[..cut].iter().rposition(|d| matches!(d, Did::Synced));
        let safe = synced.map_or(0, |i| i + 1);
        let loose: Vec<usize> = (safe..cut).collect();
        // Which of the writes since the last sync arrived, and whether the last of them is torn.
        let mut cases = vec![
            (loose.clone(), false),
            (Vec::new(), false),
            (loose.clone(), true),
        ];
        cases.extend(loose.iter().map(|i| (vec![*i], false)));
        for (arrived, torn) in cases {
            let mut file = before.to_vec();
            for (i, did) in log[..cut].iter().enumerate() {
                let Did::Wrote(at, bytes) = did else { continue };
                if i >= safe && !arrived.contains(&i) {
                    continue;
                }
                let len = match torn && arrived.last() == Some(&i) {
                    true => bytes.len() / 2,
                    false => bytes.len(),
                };
                let end = *at as usize + len;
                if file.len() < end {
                    file.resize(end, 0);
                }
                file[*at as usize..end].copy_from_slice(&bytes[..len]);
            }
            each(
                file,
                &format!("cut {cut}, arrived {arrived:?}, torn {torn}"),
            );
            tried += 1;
        }
    }
    tried
}

/// Grows the disk in `before`, and returns what was done to its file, in order.
fn log_of_growing<B: Read + Seek>(
    base: BaseImage<B>,
    before: &[u8],
    key: &VolumeKey,
    to: u64,
) -> Vec<Did> {
    let device = Device::default();
    *device.file.lock().unwrap() = Cursor::new(before.to_vec());
    let mut disk = Layered::open(base, device.clone(), key).unwrap();
    disk.grow(to, to).unwrap();
    let log = device.log.lock().unwrap().clone();
    log
}

/// The disk always opens with what was in it, and can grow.
#[test]
fn growing_can_be_stopped_at_any_point() {
    let key = VolumeKey::generate().unwrap();
    let before = used(&key);
    let log = log_of_growing(base(), &before, &key, GROWN);
    let syncs = log.iter().filter(|d| matches!(d, Did::Synced)).count();
    assert_eq!(syncs, 2, "before the header, and after it");
    let tried = after_a_power_cut(&before, &log, |file, when| {
        let mut disk = Layered::open(base(), Cursor::new(file), &key)
            .unwrap_or_else(|e| panic!("{when}: {e}"));
        same_as_before(&mut disk, when);
        disk.grow(GROWN, GROWN).unwrap();
        assert_eq!(disk.sectors(), GROWN, "{when}");
        same_as_before(&mut disk, when);
        assert!(sector(&mut disk, GROWN - 1).iter().all(|b| *b == 0));
    });
    assert!(tried > 20, "{tried}");
}

/// The same with a real file system full of files on the disk. Its own checker finds no fault after any
/// stop, nor when the disk and then the file system have grown afterwards, and every file is the same.
///
/// `E2FS` is the folder of e2fsprogs. Run by `scripts/home-test.sh`.
#[test]
#[ignore = "needs e2fsprogs"]
fn a_real_file_system_survives_a_stop_at_any_point() {
    use std::path::Path;
    use std::process::Command;
    let tools = std::env::var("E2FS").expect("E2FS is the folder of e2fsprogs");
    let run = |tool: &str, args: &[&str], when: &str| {
        let out = Command::new(Path::new(&tools).join(tool))
            .args(args)
            .env("E2FSPROGS_FAKE_TIME", "1767225600")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        let more = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{when}: {tool}: {said}{more}");
    };
    const MB: u64 = (1 << 20) / SECTOR as u64;
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
    // The files: many small ones in folders, and one large.
    let files = dir.path().join("files");
    for n in 0..300u32 {
        let folder = files.join(format!("{}", n % 17));
        std::fs::create_dir_all(&folder).unwrap();
        let bytes: Vec<u8> = (0..n * 37).map(|i| ((i * (n + 7)) >> 3) as u8).collect();
        std::fs::write(folder.join(format!("{n}")), bytes).unwrap();
    }
    let large: Vec<u8> = (0..6_000_000u32).map(|i| ((i * 31) >> 5) as u8).collect();
    std::fs::write(files.join("large"), large).unwrap();
    std::fs::create_dir(dir.path().join("none")).unwrap();
    let make = |from: &str, to: &str| {
        let seed = "hash_seed=69386c65-0000-4000-8000-000000000004";
        let id = "69386c65-0000-4000-8000-000000000003";
        let (from, to) = (at(from), at(to));
        let args = [
            "-q", "-t", "ext4", "-U", id, "-E", seed, "-d", &from, &to, "32M",
        ];
        run("mke2fs", &args, "at the start");
        std::fs::read(to).unwrap()
    };
    // The base is an empty home. The disk over it has the one with the files.
    let (empty, full) = (make("none", "empty.img"), make("files", "full.img"));
    let hash: [u8; 32] = Sha256::digest(&empty).into();
    let base = || BaseImage::open(Cursor::new(&empty[..]), &hash).unwrap();
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    for (n, (new, old)) in full.chunks(SECTOR).zip(empty.chunks(SECTOR)).enumerate() {
        if new != old {
            disk.write_sector(n as u64, new).unwrap();
        }
    }
    disk.sync().unwrap();
    let before = disk.into_parts().1.into_inner();
    let log = log_of_growing(base(), &before, &key, 96 * MB);
    let image = at("now.img");
    let tried = after_a_power_cut(&before, &log, |file, when| {
        let mut disk = Layered::open(base(), Cursor::new(file), &key)
            .unwrap_or_else(|e| panic!("{when}: {e}"));
        for grown in [false, true] {
            if grown {
                disk.grow(96 * MB, 96 * MB).unwrap();
                assert_eq!(disk.sectors(), 96 * MB, "{when}");
            }
            let mut all = vec![0; disk.sectors() as usize * SECTOR];
            disk.read_sectors(0, &mut all).unwrap();
            std::fs::write(&image, all).unwrap();
            run("e2fsck", &["-fn", &image], when);
        }
        run("resize2fs", &[&image], when);
        run("e2fsck", &["-fn", &image], when);
        let _ = std::fs::remove_dir_all(at("back"));
        std::fs::create_dir(at("back")).unwrap();
        run(
            "debugfs",
            &["-R", &format!("rdump / {}", at("back")), &image],
            when,
        );
        std::fs::remove_dir_all(at("back") + "/lost+found").unwrap();
        let same = Command::new("diff")
            .args(["-r", files.to_str().unwrap(), &at("back")])
            .output()
            .unwrap();
        assert!(same.status.success(), "{when}: the files are not the same");
    });
    println!("stopped in {tried} ways");
    assert!(tried > 20, "{tried}");
}

/// Random reads and writes of any length, many across the seam, against a plain array. After each few
/// the disk is closed and opened again.
#[test]
fn a_grown_disk_is_like_an_array() {
    let key = VolumeKey::generate().unwrap();
    // Small enough for an array, with a bitmap of its own past the base.
    const ALL: u64 = BASE + 300;
    let mut plain: Vec<u8> = (0..ALL as usize * SECTOR)
        .map(|i| match i / SECTOR {
            n if n < BASE as usize => n as u8 + 1,
            _ => 0,
        })
        .collect();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    disk.grow(ALL, ALL).unwrap();
    // A generator with a fixed start, so that a failure can be repeated.
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move |most: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % most
    };
    for round in 0..3000 {
        let n = match next(3) {
            0 => BASE - 1 - next(8),
            _ => next(ALL),
        };
        let count = 1 + next((ALL - n).min(20));
        let range = n as usize * SECTOR..(n + count) as usize * SECTOR;
        if next(2) == 0 {
            // Each sector is zeros or a number, so that runs of zeros begin and end anywhere.
            for s in plain[range.clone()].chunks_mut(SECTOR) {
                s.fill(if next(2) == 0 { 0 } else { next(255) as u8 });
            }
            disk.write_sectors(n, &plain[range]).unwrap();
        } else {
            let mut got = vec![0xFF; range.len()];
            disk.read_sectors(n, &mut got).unwrap();
            assert!(got == plain[range], "round {round}: {count} from {n}");
        }
        if round % 100 == 99 {
            let file = disk.into_parts().1;
            disk = Layered::open(base(), file, &key).unwrap();
        }
    }
    let mut all = vec![0; plain.len()];
    disk.read_sectors(0, &mut all).unwrap();
    assert!(all == plain);
    assert!(disk.read_sectors(ALL - 1, &mut [0; 2 * SECTOR]).is_err());
}

/// Zeros past the base take no room, unless something was there. Over the base they are written, since
/// the base has something else.
#[test]
fn zeros_past_the_base_are_not_stored() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    disk.grow(GROWN, GROWN).unwrap();
    disk.write_sectors(BASE - 1, &vec![0; 500 * SECTOR])
        .unwrap();
    assert_eq!(disk.written_sectors(), 1, "only the base's last sector");
    assert!(sector(&mut disk, BASE - 1).iter().all(|b| *b == 0));
    disk.write_sector(BASE + 9, &[7; SECTOR]).unwrap();
    disk.write_sectors(BASE, &vec![0; 20 * SECTOR]).unwrap();
    assert!(
        sector(&mut disk, BASE + 9).iter().all(|b| *b == 0),
        "written over"
    );
}

/// A home that has grown is copied whole into one as large, with the digest of the same data; and one
/// of the old size into a larger one, but never into a smaller.
#[test]
fn a_copy_takes_what_lies_past_the_base() {
    let (one, two) = (
        VolumeKey::generate().unwrap(),
        VolumeKey::generate().unwrap(),
    );
    let new = |key: &VolumeKey, size| {
        let mut d = Layered::create(base(), Cursor::new(Vec::new()), key).unwrap();
        d.grow(size, size).unwrap();
        d
    };
    let mut from = new(&one, GROWN);
    for n in [0, BASE - 1, BASE, BASE + 32_900, GROWN - 1] {
        from.write_sector(n, &[n as u8 | 1; SECTOR]).unwrap();
    }
    let mut to = new(&two, GROWN);
    let digest = from.copy_written(&mut to, |_| true).unwrap().unwrap();
    for n in [0, BASE - 1, BASE, BASE + 32_900, GROWN - 1] {
        assert_eq!(sector(&mut from, n), sector(&mut to, n), "{n}");
    }
    let again = to.copy_written(&mut new(&one, GROWN), |_| true).unwrap();
    assert_eq!(again, Some(digest));
    assert!(from.copy_written(&mut new(&two, BASE), |_| true).is_err());
    let mut old = Layered::open(base(), Cursor::new(used(&one)), &one).unwrap();
    let mut large = new(&two, GROWN);
    old.copy_written(&mut large, |_| true).unwrap().unwrap();
    same_as_before(&mut large, "an old one in a larger one");
}

/// A sector past the base that had data and was then overwritten with zeros is a written one, in the copy as in
/// the disk it was copied from. So a copy of the copy has the same digest.
#[test]
fn a_copy_keeps_zeros_that_were_written() {
    let key = VolumeKey::generate().unwrap();
    let new = || {
        let mut d = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
        d.grow(GROWN, GROWN).unwrap();
        d
    };
    let mut from = new();
    for n in BASE + 5..BASE + 10 {
        from.write_sector(n, &[7; SECTOR]).unwrap();
    }
    from.write_sector(BASE + 7, &[0; SECTOR]).unwrap();
    // Zeros where nothing was written take no room still.
    from.write_sector(BASE + 20, &[0; SECTOR]).unwrap();
    assert_eq!(from.written_sectors(), 5);
    let (mut to, mut third) = (new(), new());
    let digest = from.copy_written(&mut to, |_| true).unwrap().unwrap();
    assert_eq!(to.written_sectors(), 5);
    assert_eq!(to.copy_written(&mut third, |_| true).unwrap(), Some(digest));
    assert_eq!(sector(&mut third, BASE + 7), [0; SECTOR]);
    assert_eq!(sector(&mut third, BASE + 8), [7; SECTOR]);
}

/// Nothing protects the header. Whatever it says of the size, the disk is refused or is right, and no
/// more memory is taken than a disk of 1 TiB needs.
#[test]
fn a_header_with_another_size_is_refused() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    assert!(disk.grow(BASE + 1, (1 << 40) / SECTOR as u64 + 1).is_err());
    disk.grow(BASE + 100, BASE + 100).unwrap();
    let good = disk.into_parts().1.into_inner();
    let open = |file: Vec<u8>| Layered::open(base(), Cursor::new(file), &key).map(|d| d.sectors());
    assert_eq!(open(good.clone()).unwrap(), BASE + 100);
    for size in [0, 1, BASE, BASE + 101, 1 << 28, 1 << 40, u64::MAX] {
        let mut file = good.clone();
        file[56..64].copy_from_slice(&size.to_le_bytes());
        assert!(open(file).is_err(), "{size}");
    }
    // Called an old one, it is too long for that.
    let mut file = good.clone();
    file[8] = 1;
    assert!(open(file).is_err());
    let mut file = good;
    file[8] = 3;
    assert!(matches!(open(file), Err(StorageError::Format(3))));
}

/// How large the disk is rises step by step in the room that was laid out once, and never falls.
#[test]
fn a_disk_grows_again_in_the_room_it_has() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::open(base(), Cursor::new(used(&key)), &key).unwrap();
    assert!(disk.grow(BASE + 50, GROWN).unwrap());
    disk.write_sector(BASE + 49, &[9; SECTOR]).unwrap();
    assert!(disk.write_sector(BASE + 50, &[9; SECTOR]).is_err());
    let len = disk.into_parts().1.into_inner();
    let mut disk = Layered::open(base(), Cursor::new(len.clone()), &key).unwrap();
    assert_eq!(disk.sectors(), BASE + 50);
    assert!(!disk.grow(BASE + 20, GROWN).unwrap(), "never smaller");
    assert!(
        disk.grow(GROWN * 2, GROWN * 2).unwrap(),
        "as far as there is room"
    );
    assert_eq!(disk.sectors(), GROWN);
    assert!(sector(&mut disk, BASE + 49).iter().all(|b| *b == 9));
    let after = disk.into_parts().1.into_inner();
    assert_eq!(len.len(), after.len());
    assert_eq!(len[SECTOR..], after[SECTOR..], "only the header changed");
    let mut disk = Layered::open(base(), Cursor::new(after), &key).unwrap();
    same_as_before(&mut disk, "grown twice");
}

/// What is given back reads as if it had never been written, on both sides of the seam. Its neighbours
/// stay, and the right part of the file is given back.
#[test]
fn what_is_given_back_is_as_it_was_before() {
    static GIVEN: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    disk.grow(GROWN, GROWN).unwrap();
    disk.write_sectors(BASE - 5, &vec![0xEE; 10 * SECTOR])
        .unwrap();
    disk.gives_back_with(|_, at, len| GIVEN.lock().unwrap().push((at, len)));
    disk.discard(BASE - 3, 6).unwrap();
    for n in BASE - 5..BASE + 5 {
        let want = match n {
            n if (BASE - 3..BASE).contains(&n) => n as u8 + 1,
            n if (BASE..BASE + 3).contains(&n) => 0,
            _ => 0xEE,
        };
        assert!(
            sector(&mut disk, n).iter().all(|b| *b == want),
            "sector {n}"
        );
    }
    let s = SECTOR as u64;
    // Behind the header and the first bitmap; and behind the first part and the second bitmap.
    let past = 2 + BASE + (GROWN - BASE).div_ceil(s * 8);
    let want = [((2 + BASE - 3) * s, 3 * s), (past * s, 3 * s)];
    assert_eq!(*GIVEN.lock().unwrap(), want);
    disk.discard(0, GROWN).unwrap();
    assert_eq!(disk.written_sectors(), 0);
    assert!(disk.discard(GROWN - 1, 2).is_err());
    let mut disk = Layered::open(base(), disk.into_parts().1, &key).unwrap();
    assert!(
        sector(&mut disk, BASE + 4).iter().all(|b| *b == 0),
        "also once opened again"
    );
}

/// On a real disk, a home of 8 GB that grows to 64 GB takes hardly any room. This is tried at the real
/// size, because macOS leaves the gap empty in smaller files whatever is done.
#[test]
fn growing_takes_no_room_on_the_mac() {
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    const GB: u64 = (1 << 30) / SECTOR as u64;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("home");
    let key = VolumeKey::generate().unwrap();
    let file = std::fs::File::create_new(&path).unwrap();
    let base = || BaseImage::<std::fs::File>::zeros(8 * GB);
    let mut disk = Layered::create(base(), file, &key).unwrap();
    for i in 0..60 {
        disk.write_sectors(i * 9000, &[7; 2 * SECTOR]).unwrap();
    }
    disk.sync().unwrap();
    drop(disk);
    // If the gap is filled after all, this ends before the disk is full.
    let done = Arc::new(AtomicBool::new(false));
    let (at, over) = (path.clone(), done.clone());
    let watch = std::thread::spawn(move || {
        while !over.load(Ordering::SeqCst) {
            if std::fs::metadata(&at).is_ok_and(|m| m.blocks() * 512 > 1 << 30) {
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&at);
                eprintln!("the gap in the file is being filled");
                std::process::abort();
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut disk = Layered::open(base(), file, &key).unwrap();
    disk.grow(32 * GB, 64 * GB).unwrap();
    done.store(true, Ordering::SeqCst);
    watch.join().unwrap();
    let took = std::fs::metadata(&path).unwrap().blocks() * 512;
    assert!(took < 16 << 20, "{took} bytes");
}
