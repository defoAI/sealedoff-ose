// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Serves an encrypted disk to the one VM process that may read it.
//!
//! The engine decrypts the disk and offers it as a network block device (NBD) on a Unix socket. The
//! VM process gets blocks and never the key. Any process of this user could open that socket, so a
//! connection alone proves nothing.
//!
//! How it works:
//! 1. `start` binds the socket, picks a secret export name that is new at each start, and waits for
//!    clients on a thread.
//! 2. The engine starts the VM and calls `admit` with the VM's process id. Only that process is
//!    served, as the kernel identifies it, and only if it asks for the secret name, which it was
//!    given over its private control channel.
//! 3. If the VM connects again, the new connection replaces the old one.
//! 4. `stop` ends the connections and closes the disk; `finish` hands the disk back instead.
//! 5. When the Mac's disk is full, a Space's writes wait ([`Hold`]). A write that failed would make its
//!    home read-only, or hang the Space.
//!
//! Where it fits:
//! - `start.rs`, `macs.rs`, `appliances/chain.rs` and the template builder serve their disks with
//!   this.
//! - The encryption and the NBD protocol are in `crates/storage`. `monitor.rs` reads the counters.

#![deny(clippy::undocumented_unsafe_blocks)]

use sealedoff_storage::nbd::{serve_export, BlockDevice};
use sealedoff_storage::{Layered, StorageError};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// How many bytes the guest read from and wrote to one disk. They are counted on its NBD
/// connection, so they include the protocol's small headers.
#[derive(Debug, Default)]
pub struct DiskCounters {
    pub read: AtomicU64,
    pub written: AtomicU64,
}

/// An NBD connection that counts its bytes: those sent to the guest are its reads, and those
/// received from it are its writes.
struct Counted<'a, S> {
    inner: S,
    counters: &'a DiskCounters,
}

impl<S: Read> Read for Counted<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.counters.written.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl<S: Write> Write for Counted<'_, S> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.counters.read.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Which process may open a disk: none until the engine has started the VM and admits its process.
#[derive(Default)]
pub struct PeerGate {
    /// The id of the admitted process.
    admitted: Mutex<Option<u32>>,
    /// Wakes the connections that wait for [`Self::admit`].
    changed: std::sync::Condvar,
}

impl PeerGate {
    /// Admits process `pid`: the Space's VMM, or the engine itself for a VM that runs in this
    /// process.
    pub fn admit(&self, pid: u32) {
        *self.admitted.lock().unwrap() = Some(pid);
        self.changed.notify_all();
    }

    /// Returns whether `peer` may be served: it must be the admitted process. A connection may
    /// arrive just before the engine admits its VM, so this waits for that, up to [`ADMIT_WAIT`].
    fn allows(&self, peer: Option<u32>) -> bool {
        let Some(peer) = peer else { return false };
        let deadline = std::time::Instant::now() + ADMIT_WAIT;
        let mut admitted = self.admitted.lock().unwrap();
        loop {
            if let Some(pid) = *admitted {
                return pid == peer;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            admitted = self.changed.wait_timeout(admitted, left).unwrap().0;
        }
    }
}

/// How long a connection waits for the engine to admit the VM it is from.
const ADMIT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Returns the process at the other end of a Unix socket, as the kernel reports it.
pub fn peer_pid(s: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: the socket is open for the call; `pid` and `len` may be written, and `len` is the
        // size of `pid`, so the kernel writes no more than fits.
        let rc = unsafe {
            libc::getsockopt(
                s.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                &mut pid as *mut _ as *mut libc::c_void,
                &mut len,
            )
        };
        (rc == 0 && pid > 0).then_some(pid as u32)
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `ucred` is three numbers, for which zero is a valid value.
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: the socket is open for the call; `cred` and `len` may be written, and `len` is
        // the size of `cred`, so the kernel writes no more than fits.
        let rc = unsafe {
            libc::getsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut cred as *mut _ as *mut libc::c_void,
                &mut len,
            )
        };
        (rc == 0 && cred.pid > 0).then_some(cred.pid as u32)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = s;
        None
    }
}

/// Returns the process that opens a VM's disks: its VMM, or this process for a VM that runs in it.
pub fn vm_peer(vm: &dyn sealedoff_hypervisor::Vm) -> u32 {
    vm.pid().unwrap_or_else(std::process::id)
}

/// Makes a secret export name: 128 random bits in hexadecimal.
fn secret_name() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(crate::hex(&b))
}

/// What a home is laid out for, in sectors: it never gets larger than 64 GB.
pub const HOME_ROOM: u64 = (64 << 30) / sealedoff_storage::SECTOR as u64;

/// Returns how many sectors a home may have on a Mac with `free` bytes free. It takes room there only as
/// it fills up, so this says how far one Space can fill the Mac. A home that is larger already stays so.
pub fn home_sectors(free: Option<u64>) -> u64 {
    let gb: u64 = match free.unwrap_or(0) >> 30 {
        128.. => 64,
        64.. => 32,
        _ => 16,
    };
    (gb << 30) / sealedoff_storage::SECTOR as u64
}

/// Under so many free bytes on the Mac's disk, a Space's writes wait, and they go on once so many are
/// free. The Mac itself needs some room to work, and to delete something.
pub const FLOOR: u64 = 2 << 30;
const GOES_ON: u64 = 3 << 30;
/// What a Space that stops may still use of the room under [`FLOOR`], to write out what it has in
/// memory.
const LAST: u64 = 256 << 20;
/// The room is looked at again after so many written bytes, and at the latest after this time.
const LOOK_EVERY: u64 = 64 << 20;
const LOOK_AFTER: std::time::Duration = std::time::Duration::from_millis(250);
/// How often it is looked at while writes wait.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(200);

/// Makes a Space's writes wait while the Mac's disk is full. Its two disks share one.
pub struct Hold {
    /// The folder that the disks are in.
    dir: PathBuf,
    /// Says how many bytes are free there. Tests have their own.
    free: fn(&Path) -> Option<u64>,
    waiting: AtomicBool,
    stopping: AtomicBool,
}

impl Hold {
    /// Makes one for the disks in the folder `dir`. `free` says how many bytes are free there.
    pub fn new(dir: &Path, free: fn(&Path) -> Option<u64>) -> Arc<Self> {
        Arc::new(Hold {
            dir: dir.to_path_buf(),
            free,
            waiting: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
        })
    }

    /// Returns whether the Space waits for room now.
    pub fn waits(&self) -> bool {
        self.waiting.load(Ordering::SeqCst)
    }

    /// Says that the Space waits, or that it no longer does. For tests.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn pretend(&self, waits: bool) {
        self.waiting.store(waits, Ordering::SeqCst);
    }

    /// Lets the Space write out what it has in memory, because it is about to stop.
    pub fn stopping(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    /// Returns whether at least `need` bytes are free. If nobody can tell, they are.
    fn has(&self, need: u64) -> bool {
        (self.free)(&self.dir).is_none_or(|free| free >= need)
    }

    /// Returns how much must be free for a write to go through.
    fn floor(&self) -> u64 {
        match self.stopping.load(Ordering::SeqCst) {
            true => LAST,
            false => FLOOR,
        }
    }

    /// Waits until there is room again. Returns false if `ended` says that nobody waits for the write
    /// any more.
    fn wait(&self, ended: &AtomicBool) -> bool {
        self.waiting.store(true, Ordering::SeqCst);
        sealedoff_devlog::event!(Warn, "disk", "-", "the Mac's disk is full: writes wait");
        let room = loop {
            if ended.load(Ordering::SeqCst) {
                break false;
            }
            let need = match self.stopping.load(Ordering::SeqCst) {
                true => LAST,
                false => GOES_ON,
            };
            if self.has(need) {
                break true;
            }
            std::thread::sleep(LOOK_AGAIN);
        };
        self.waiting.store(false, Ordering::SeqCst);
        room
    }
}

/// A disk whose writes wait while the Mac is full.
struct Held<'a> {
    disk: &'a mut Layered<File, File>,
    hold: Option<&'a Hold>,
    /// Set when this connection was replaced or the server stops.
    ended: &'a AtomicBool,
    /// How many bytes were written since the room was last looked at, and when that was.
    unchecked: u64,
    checked: std::time::Instant,
}

impl Held<'_> {
    /// Runs `write`, which writes `bytes` bytes, when there is room for it. A write that finds the disk
    /// full all the same waits too, and is done again.
    fn with_room(
        &mut self,
        bytes: u64,
        write: impl Fn(&mut Layered<File, File>) -> Result<(), StorageError>,
    ) -> Result<(), StorageError> {
        let Some(hold) = self.hold else {
            return write(self.disk);
        };
        let gone = || StorageError::Io(std::io::Error::other("nobody waits for this write"));
        self.unchecked += bytes;
        if self.unchecked >= LOOK_EVERY || self.checked.elapsed() >= LOOK_AFTER {
            if !hold.has(hold.floor()) && !hold.wait(self.ended) {
                return Err(gone());
            }
            self.unchecked = 0;
            self.checked = std::time::Instant::now();
        }
        loop {
            match write(self.disk) {
                Err(StorageError::Io(e)) if e.kind() == std::io::ErrorKind::StorageFull => {
                    if !hold.wait(self.ended) {
                        return Err(gone());
                    }
                    // Whoever has just freed room may have freed too little.
                    std::thread::sleep(LOOK_AGAIN);
                }
                done => return done,
            }
        }
    }
}

impl BlockDevice for Held<'_> {
    fn sectors(&self) -> u64 {
        self.disk.sectors()
    }
    fn read_sector(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        self.disk.read_sector(n, out)
    }
    fn write_sector(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        self.with_room(data.len() as u64, |d| d.write_sector(n, data))
    }
    fn read_sectors(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        self.disk.read_sectors(n, out)
    }
    fn write_sectors(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        self.with_room(data.len() as u64, |d| d.write_sectors(n, data))
    }
    fn flush(&mut self) -> Result<(), StorageError> {
        self.with_room(0, |d| d.sync())
    }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), StorageError> {
        self.disk.discard(n, count)
    }
}

/// One disk served to one VM. Dropping it stops the server.
pub struct DiskServer {
    /// Where the socket is.
    path: PathBuf,
    /// The secret export name for this start.
    export: String,
    /// Which process may connect.
    pub gate: Arc<PeerGate>,
    pub counters: Arc<DiskCounters>,
    /// Set when the accept loop is to end.
    stop: Arc<AtomicBool>,
    /// One end of a socket pair. Shutting it down wakes the accept loop.
    wake: UnixStream,
    /// The accept loop's thread.
    thread: Option<JoinHandle<()>>,
    /// The disk itself, until the server stops or hands it back.
    disk: Option<Arc<Mutex<Layered<File, File>>>>,
}

/// How long stopping the server waits for a connection to release the disk.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Waits until a client connects (`true`) or the server is to stop (`false`).
fn wait_for_client(listener: &UnixListener, stop: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut fds = [listener.as_raw_fd(), stop.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // The result of `poll` is not needed: if it returns for no reason, the caller finds no client
    // and waits again.
    // SAFETY: `fds` is two initialised entries, not moved or freed during the call.
    unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
    fds[1].revents == 0
}

impl DiskServer {
    /// Serves `disk` on a new socket at `path`. If `owner` is given (the uid and gid of the Space's
    /// own account), the socket belongs to that account and only it may open the socket.
    pub fn start(
        path: &Path,
        disk: Layered<File, File>,
        owner: Option<(u32, u32)>,
    ) -> std::io::Result<Self> {
        Self::start_held(path, disk, owner, None)
    }

    /// Does the same for a disk whose writes wait while the Mac is full.
    pub fn start_held(
        path: &Path,
        mut disk: Layered<File, File>,
        owner: Option<(u32, u32)>,
        hold: Option<Arc<Hold>>,
    ) -> std::io::Result<Self> {
        // What the guest no longer needs goes back to the Mac.
        disk.gives_back_with(crate::host::punch_hole);
        // Bind the socket, readable by this user or the Space's account only.
        let _ = std::fs::remove_file(path);
        let export = secret_name()?;
        let gate = Arc::new(PeerGate::default());
        let listener = UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        let (wake, woken) = UnixStream::pair()?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        if let Some((uid, gid)) = owner {
            std::os::unix::fs::chown(path, Some(uid), Some(gid))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let disk = Arc::new(Mutex::new(disk));
        let kept = disk.clone();
        let counters = Arc::new(DiskCounters::default());
        let count = counters.clone();
        let (name, who) = (export.clone(), gate.clone());
        let shown = path.display().to_string();
        // Only one client is served at a time, but a new one does not wait behind the old one,
        // because the hypervisor reconnects when a request takes too long or after a pause. Each
        // connection is checked as soon as it arrives (the kernel can only identify a peer that is
        // still connected) and then served on its own thread. A newer connection from the admitted
        // VM replaces the present one, which is shut down so that it releases the disk.
        let thread = std::thread::spawn(move || {
            let mut serving: Option<(UnixStream, Arc<AtomicBool>)> = None;
            let mut threads: Vec<std::thread::JoinHandle<()>> = Vec::new();
            // The loop is woken through its own socket pair, not by connecting to the socket's
            // path, which any process of this user could delete.
            while wait_for_client(&listener, &woken) && !flag.load(Ordering::SeqCst) {
                let Ok((conn, _)) = listener.accept() else {
                    continue;
                };
                if conn.set_nonblocking(false).is_err() {
                    continue;
                }
                let peer = peer_pid(&conn);
                if !who.allows(peer) {
                    crate::error::say(format_args!("refused a connection to {shown} from process {peer:?}: not this Space's VM"));
                    continue;
                }
                let Ok(handle) = conn.try_clone() else {
                    continue;
                };
                // The old connection ends at its next request; the new one waits for the disk's
                // lock until then.
                let ended = Arc::new(AtomicBool::new(false));
                if let Some((old, over)) = serving.replace((handle, ended.clone())) {
                    over.store(true, Ordering::SeqCst);
                    sealedoff_devlog::event!(Warn, "disk", "-", "{shown}: its VM connected again");
                    let _ = old.shutdown(std::net::Shutdown::Both);
                }
                threads.retain(|t| !t.is_finished());
                let (disk, name, count) = (disk.clone(), name.clone(), count.clone());
                let hold = hold.clone();
                let t = std::thread::spawn(move || {
                    let mut disk = disk.lock().unwrap();
                    let mut conn = Counted {
                        inner: conn,
                        counters: &count,
                    };
                    let mut held = Held {
                        disk: &mut disk,
                        hold: hold.as_deref(),
                        ended: &ended,
                        unchecked: 0,
                        checked: std::time::Instant::now(),
                    };
                    let _ = serve_export(&mut conn, &mut held, &name);
                });
                threads.push(t);
            }
            if let Some((old, over)) = serving {
                over.store(true, Ordering::SeqCst);
                let _ = old.shutdown(std::net::Shutdown::Both);
            }
            // The disk is handed back only once no connection holds it.
            for t in threads {
                let _ = t.join();
            }
        });
        Ok(Self {
            path: path.to_path_buf(),
            export,
            gate,
            counters,
            stop,
            wake,
            thread: Some(thread),
            disk: Some(kept),
        })
    }

    /// Returns the disk's address for its VM: the socket and this start's secret export name.
    pub fn url(&self) -> String {
        format!("nbd+unix:///{}?socket={}", self.export, self.path.display())
    }

    /// Lets process `pid`, the VM's, open this disk.
    pub fn admit(&self, pid: u32) {
        self.gate.admit(pid);
    }

    /// Stops serving and closes the disk.
    pub fn stop(&mut self) {
        self.shutdown();
        self.disk = None;
    }

    /// Stops serving and hands the disk back, for a template build that turns it into a new
    /// version. Returns `None` if a connection still holds the disk.
    pub fn finish(mut self) -> Option<Layered<File, File>> {
        self.shutdown();
        Arc::try_unwrap(self.disk.take()?).ok()?.into_inner().ok()
    }

    /// Wakes the accept loop, waits for it to end, and removes the socket's file.
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.wake.shutdown(std::net::Shutdown::Both);
        if let Some(t) = self.thread.take() {
            // The connections are shut down already, so this takes only a moment. The wait is
            // limited, because the caller may hold a lock that others wait for.
            let until = std::time::Instant::now() + STOP_WAIT;
            while !t.is_finished() && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            if t.is_finished() {
                let _ = t.join();
            } else {
                let shown = self.path.display();
                sealedoff_devlog::event!(Warn, "disk", "-", "{shown}: still busy as it closed");
            }
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for DiskServer {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_storage::{BaseImage, VolumeKey, SECTOR};
    use sha2::{Digest, Sha256};

    /// Makes a small disk of zeros, on files in `dir`.
    fn empty_disk(dir: &Path) -> Layered<File, File> {
        let bytes = vec![0u8; 40 * SECTOR];
        std::fs::write(dir.join("base"), &bytes).unwrap();
        let hash: [u8; 32] = Sha256::digest(&bytes).into();
        let base = BaseImage::open(File::open(dir.join("base")).unwrap(), &hash).unwrap();
        let top = tempfile::tempfile_in(dir).unwrap();
        Layered::create(base, top, &VolumeKey::generate().unwrap()).unwrap()
    }

    /// Returns the first bytes a client gets: the NBD greeting, or `None` if it was refused.
    fn greeting(path: &Path) -> Option<[u8; 8]> {
        let mut c = UnixStream::connect(path).ok()?;
        c.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .ok()?;
        let mut hello = [0u8; 8];
        c.read_exact(&mut hello).ok()?;
        Some(hello)
    }

    /// How much the made-up Mac of a test has free.
    static FREE: AtomicU64 = AtomicU64::new(0);
    fn made_up(_: &Path) -> Option<u64> {
        Some(FREE.load(Ordering::SeqCst))
    }

    /// A client of the test's own: one write of a sector, and its answer.
    fn write(c: &mut UnixStream, n: u64, byte: u8) {
        let mut out = 0x2560_9513u32.to_be_bytes().to_vec();
        out.extend([0, 0, 0, 1]);
        out.extend([n as u8; 8]);
        out.extend((n * SECTOR as u64).to_be_bytes());
        out.extend((SECTOR as u32).to_be_bytes());
        out.extend(vec![byte; SECTOR]);
        c.write_all(&out).unwrap();
    }
    fn answer(c: &mut UnixStream, ms: u64) -> Option<u32> {
        c.set_read_timeout(Some(std::time::Duration::from_millis(ms)))
            .unwrap();
        let mut b = [0u8; 16];
        c.read_exact(&mut b).ok()?;
        Some(u32::from_be_bytes(b[4..8].try_into().unwrap()))
    }
    /// Connects and opens the disk by its name, in the older and shorter way.
    fn connect(server: &DiskServer, sock: &Path) -> UnixStream {
        let mut c = UnixStream::connect(sock).unwrap();
        c.read_exact(&mut [0u8; 18]).unwrap();
        let mut out = 3u32.to_be_bytes().to_vec();
        out.extend(b"IHAVEOPT");
        out.extend(1u32.to_be_bytes());
        out.extend((server.export.len() as u32).to_be_bytes());
        out.extend(server.export.as_bytes());
        c.write_all(&out).unwrap();
        c.read_exact(&mut [0u8; 10]).unwrap();
        c
    }

    /// While the Mac is full a write gets no answer, and never an error. It goes on once there is room,
    /// also when the VM has connected again meanwhile, and a Space that stops may write a last bit.
    #[test]
    fn writes_wait_while_the_mac_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        FREE.store(FLOOR - 1, Ordering::SeqCst);
        let hold = Hold::new(dir.path(), made_up);
        let held = Some(hold.clone());
        let server = DiskServer::start_held(&sock, empty_disk(dir.path()), None, held).unwrap();
        server.admit(std::process::id());
        let mut c = connect(&server, &sock);
        std::thread::sleep(LOOK_AFTER);
        write(&mut c, 1, 7);
        assert_eq!(answer(&mut c, 600), None);
        assert!(hold.waits());
        // A little more room is not enough yet, so that it doesn't start and stop all the time.
        FREE.store(FLOOR + 1, Ordering::SeqCst);
        assert_eq!(answer(&mut c, 600), None);
        // The VM gives up on the connection and comes back.
        let mut again = connect(&server, &sock);
        std::thread::sleep(LOOK_AFTER);
        FREE.store(FLOOR - 1, Ordering::SeqCst);
        write(&mut again, 2, 8);
        assert_eq!(answer(&mut again, 600), None);
        FREE.store(GOES_ON, Ordering::SeqCst);
        assert_eq!(answer(&mut again, 3000), Some(0));
        assert!(!hold.waits());
        // The Space is asked to stop while it waits.
        std::thread::sleep(LOOK_AFTER);
        FREE.store(LAST, Ordering::SeqCst);
        write(&mut again, 3, 9);
        assert_eq!(answer(&mut again, 600), None);
        hold.stopping();
        assert_eq!(answer(&mut again, 3000), Some(0));
        // And a server that stops while something waits ends in time.
        std::thread::sleep(LOOK_AFTER);
        FREE.store(0, Ordering::SeqCst);
        write(&mut again, 4, 9);
        assert_eq!(answer(&mut again, 300), None);
        let t0 = std::time::Instant::now();
        let mut disk = server.finish().expect("the disk comes back");
        assert!(t0.elapsed() < STOP_WAIT);
        let mut b = vec![0; SECTOR];
        for (n, want) in [(1, 0), (2, 8), (3, 9), (4, 0)] {
            disk.read_sector(n, &mut b).unwrap();
            assert!(b.iter().all(|x| *x == want), "sector {n}");
        }
    }

    /// Stopping must not hang when something else has deleted the socket's file, whether or not the
    /// VM is still connected.
    #[test]
    fn stopping_needs_no_socket_file() {
        for connected in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let disk = empty_disk(dir.path());
            let sock = dir.path().join("d.sock");
            let server = DiskServer::start(&sock, disk, None).unwrap();
            server.admit(std::process::id());
            let client = connected.then(|| {
                let mut c = UnixStream::connect(&sock).unwrap();
                c.read_exact(&mut [0u8; 8]).unwrap();
                c
            });
            std::fs::remove_file(&sock).unwrap();
            let t0 = std::time::Instant::now();
            assert!(server.finish().is_some(), "the disk comes back");
            assert!(t0.elapsed() < std::time::Duration::from_secs(2));
            drop(client);
        }
    }

    /// A new connection is served at once and does not queue behind the one it replaces: the VM's
    /// disk client gives up on a slow connection and connects again, and must then get the disk.
    #[test]
    fn a_reconnect_replaces_a_stuck_connection() {
        let dir = tempfile::tempdir().unwrap();
        let disk = empty_disk(dir.path());
        let sock = dir.path().join("d.sock");
        let server = DiskServer::start(&sock, disk, None).unwrap();
        server.admit(std::process::id());
        // The first connection gets its greeting, then says nothing more (a stuck client).
        let mut stuck = UnixStream::connect(&sock).unwrap();
        stuck
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut hello = [0u8; 8];
        stuck.read_exact(&mut hello).unwrap();
        assert_eq!(&hello, b"NBDMAGIC");
        // The new connection gets its greeting, and the stuck one is closed.
        assert_eq!(
            &greeting(&sock).expect("the reconnect is served"),
            b"NBDMAGIC"
        );
        let mut rest = Vec::new();
        assert!(
            stuck.read_to_end(&mut rest).is_ok(),
            "the replaced connection is closed, not left waiting"
        );
        assert!(
            server.finish().is_some(),
            "the disk comes back once no one holds it"
        );
    }

    /// A process that is not the Space's VM gets nothing of its disk, even though it can open the
    /// socket; and the disk's name is secret and new at every start. (`crates/storage/tests/nbd.rs`
    /// tests that a wrong name gets no disk.)
    #[test]
    fn only_the_admitted_process_is_answered_and_the_name_is_new_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let disk = empty_disk(dir.path());
        let sock = dir.path().join("d.sock");
        let mut server = DiskServer::start(&sock, disk, None).unwrap();
        let url = server.url();
        assert!(
            !url.contains("///space?"),
            "the name is secret, not fixed: {url}"
        );

        // Another process was admitted, so this one is refused.
        server.admit(std::process::id() + 1_000_000);
        assert_eq!(greeting(&sock), None, "refused before any byte of the disk");

        // This process is admitted, so it gets the greeting.
        server.admit(std::process::id());
        assert_eq!(&greeting(&sock).unwrap(), b"NBDMAGIC");
        let export = url.split("///").nth(1).unwrap().split('?').next().unwrap();
        assert_eq!(export.len(), 32);
        assert_ne!(
            DiskServer::start(&dir.path().join("e.sock"), empty_disk(dir.path()), None)
                .unwrap()
                .url()
                .split("///")
                .nth(1),
            url.split("///").nth(1),
            "a new name every start"
        );
        server.stop();
    }

    #[test]
    fn a_connection_counts_what_the_guest_reads_and_writes() {
        let c = DiskCounters::default();
        let mut s = Counted {
            inner: std::io::Cursor::new(vec![7u8; 100]),
            counters: &c,
        };
        let mut buf = [0u8; 40];
        s.read_exact(&mut buf).unwrap();
        s.write_all(&[1u8; 25]).unwrap();
        // Bytes from the guest are its writes; bytes to it are its reads.
        assert_eq!(c.written.load(Ordering::Relaxed), 40);
        assert_eq!(c.read.load(Ordering::Relaxed), 25);
    }
}
