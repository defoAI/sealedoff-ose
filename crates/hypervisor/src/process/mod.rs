// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs each Space's VM in a `sealedoff-vmm` process of its own (VM-1), and controls that process.
//!
//! The VM process, or VMM, owns the VM, and the engine keeps the keys. The engine does not trust a
//! VMM, because that is where a guest that escapes its VM would run. So a line from it has a
//! greatest length and a deadline, a channel it hands over must be a socket, and a VMM that does
//! not answer is killed.
//!
//! In the app every VMM runs as the signed-in user. What keeps it from another Space's disk is its
//! sandbox, the disk's secret name and the check of who connects to the disk. Only an engine that
//! runs as root (the developer's CLI) starts each VMM as a user of its own.
//!
//! How it works:
//! 1. [`ProcessHypervisor`] starts a VMM with an empty environment and one end of a private socket
//!    pair, and sends it the [`VmSpec`].
//! 2. Each request is one line of JSON, and so is its answer. Lines are read byte by byte up to the
//!    newline, since a buffered reader could swallow the byte that carries a file descriptor.
//! 3. File descriptors cross the same socket: guest channels come back to the engine, and the
//!    display's memory goes to the VMM.
//! 4. When the engine closes the socket, the VMM stops its VM and exits.
//!
//! The files beside this one:
//! - `control.rs`: the requests and answers.
//! - `serve.rs`: the VMM's side, which every backend's `sealedoff-vmm` program uses.
//! - `display.rs`: the shared memory of a Space's display.
//! - `fds.rs`: sending and receiving file descriptors.
//!
//! Where it fits:
//! - The engine uses [`ProcessHypervisor`] as its [`Hypervisor`]; the VMM uses the real one, in
//!   `crates/hv-apple`.
//! - [`private_command`] also starts the players of `crates/sound-macos` and the window processes.

mod control;
mod display;
mod fds;
mod serve;

pub use control::{Reply, Request, MAX_TOKEN};
pub use display::{DisplayMemory, PendingDisplay};
pub use fds::{recv_fd, send_fd};
pub use serve::{serve, serve_with};

use crate::*;
use control::*;
use fds::take_over;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The file descriptor on which a VMM finds its control socket.
pub const CONTROL_FD: RawFd = 3;

/// The argument that starts a VMM for a Mac guest: its main thread then runs AppKit, for the Mac's
/// window, and another thread serves the control socket.
pub const MAC_ARG: &str = "--mac";

/// The argument that makes a VMM print, as JSON, the newest macOS this computer can run. The VMM
/// does this because the lookup needs the virtualization entitlement, which it has. No Space and no
/// guest is involved, and the process does not enter a sandbox.
pub const LATEST_MACOS_ARG: &str = "--latest-macos";

/// Chooses the (uid, gid) a Space's VMM runs as; `None` means the engine's own user.
pub type RunAs = Box<dyn Fn(&VmSpec) -> Option<(u32, u32)> + Send + Sync>;

/// A [`Hypervisor`] that starts the program `vmm` for each VM.
pub struct ProcessHypervisor {
    /// The path of the `sealedoff-vmm` program.
    pub vmm: std::path::PathBuf,
    /// Arguments that every VMM gets.
    pub args: Vec<String>,
    /// Chooses the user a VMM runs as, when the engine is root.
    pub run_as: Option<RunAs>,
    /// How long the engine waits for a VMM's answer. `None` means [`CONTROL_TIMEOUT`], and
    /// [`LOOKUP_WITHIN`] for the newest macOS. A VMM that does not answer in time is killed, so the
    /// engine never waits for one indefinitely.
    pub control_timeout: Option<std::time::Duration>,
}

/// How long the engine waits for a VMM's answer by default: much longer than a VM takes to start
/// (about a second). The requests made when the Mac locks have less: see [`longest`].
pub const CONTROL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How many seconds the Mac waits at most before it sleeps (`lockwatch.m`). Every Space that must
/// close by then has to be closed within this time.
#[cfg(test)]
const MAC_WAITS: u64 = 20;

/// Returns the longest time to wait for the answer to `req`.
///
/// When the Mac locks, the engine asks a VMM for its state and to stop, and may first have to wait
/// for a channel that is being connected. A VMM that does not answer must be found out and killed
/// before the Mac sleeps. A channel gets more than the 10 s for which the VMM itself tries.
fn longest(req: &Request) -> std::time::Duration {
    std::time::Duration::from_secs(match req {
        // When the Mac locks, a device is let go before anything else is tidied up (DV-7).
        Request::State | Request::Stop | Request::LetGo | Request::HoldsDevice => 10,
        Request::TakeDevice { .. } => 15,
        Request::Connect { .. } => 15,
        _ => return CONTROL_TIMEOUT,
    })
}

/// How long to wait for the newest macOS. This is longer than the VMM itself waits for Apple's
/// catalog (`so_mac_latest`), so that the VMM's own error arrives first.
const LOOKUP_WITHIN: std::time::Duration = std::time::Duration::from_secs(130);

/// The error of a request that timed out, after which the VMM is killed.
const NO_ANSWER: &str = "the VMM did not answer in time";

impl Hypervisor for ProcessHypervisor {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            // Apple's limit, which its framework enforces.
            mac_guests: cfg!(target_os = "macos").then_some(2),
        }
    }

    /// Starts a VMM that only looks up the newest macOS, and reads what it prints.
    fn mac_restore_image(&self) -> Result<RestoreImage, PlatformError> {
        let mut child = Command::new(&self.vmm)
            .arg(LATEST_MACOS_ARG)
            .env_clear()
            .current_dir("/")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("spawn vmm: {e}")))?;
        // What the process prints, a line of JSON or an error, fits in the pipe's buffer, so it
        // never blocks while nobody reads.
        let until = std::time::Instant::now() + self.control_timeout.unwrap_or(LOOKUP_WITHIN);
        while child.try_wait().map_err(backend)?.is_none() {
            if std::time::Instant::now() >= until {
                // The process may have ended by itself just now, which is no error.
                let _ = child.kill();
                child.wait().map_err(backend)?;
                return Err(PlatformError::Backend(NO_ANSWER.into()));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let out = child.wait_with_output().map_err(backend)?;
        if !out.status.success() {
            return Err(PlatformError::Backend(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        serde_json::from_slice(&out.stdout).map_err(backend)
    }

    /// Starts a VMM for `spec` and has it make the VM. On any failure the VMM is ended again.
    fn create(&self, spec: &VmSpec) -> Result<Box<dyn Vm>, PlatformError> {
        spec.validate()?;
        // The VMM runs in `/` with no environment, so every path it gets must be absolute. A Mac
        // guest has no kernel, and `validate` checks the paths of its own files.
        if spec.mac.is_none() && (!spec.kernel.is_absolute() || !spec.initramfs.is_absolute()) {
            return Err(PlatformError::Backend(
                "kernel and initramfs paths must be absolute".into(),
            ));
        }
        // The control socket, with a timeout in both directions.
        let (engine_end, vmm_end) = UnixStream::pair().map_err(backend)?;
        let wait = self.control_timeout.unwrap_or(CONTROL_TIMEOUT);
        engine_end.set_read_timeout(Some(wait)).map_err(backend)?;
        engine_end.set_write_timeout(Some(wait)).map_err(backend)?;
        let mut args = self.args.clone();
        if spec.mac.is_some() {
            args.push(MAC_ARG.into());
        }
        let mut cmd = private_command(&self.vmm, &args, vmm_end.as_raw_fd());
        if let Some((uid, gid)) = self.run_as.as_ref().and_then(|f| f(spec)) {
            cmd.uid(uid).gid(gid);
        }
        let closer = engine_end.try_clone().map_err(backend)?;
        // Made before the VMM is started: any failure after that must also end the VMM.
        let display = shared_memory_bytes(spec)
            .map(|bytes| DisplayMemory::create(bytes as usize))
            .transpose()
            .map_err(backend)?;
        // In a build with the log, catch what the VMM prints.
        let logged = sealedoff_devlog::enabled(sealedoff_devlog::Level::Warn);
        if logged {
            cmd.stderr(std::process::Stdio::piped());
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("spawn vmm: {e}")))?;
        // The child has its own copy. If this one stayed open, the engine would not notice when the
        // child ends.
        drop(vmm_end);
        // What the VMM itself prints goes into the development log under its Space's name.
        if let Some(e) = child.stderr.take() {
            sealedoff_devlog::process_output("vmm", &spec.space, e);
        }
        let vm = ProcessVm {
            control: Arc::new(Control {
                sock: Mutex::new(engine_end),
                closer,
                pid: child.id(),
                child: Mutex::new(child),
                // Whether the process was killed or has ended. No request is sent any more.
                dead: AtomicBool::new(false),
            }),
            display,
        };
        {
            // Have the VMM make the VM. If it asks for the display's memory, that is sent in
            // between.
            let sock = vm.control.sock.lock().unwrap();
            write_line(&sock, &Request::Create { spec: spec.clone() }).map_err(backend)?;
            let reply = said_ok(read_reply(&sock)?)?;
            if reply.need_fd {
                let fd = match vm.display.as_ref() {
                    Some(d) => d.fd.as_raw_fd(),
                    None => {
                        return Err(PlatformError::Backend(
                            "the VMM asked for a display it does not have".into(),
                        ))
                    }
                };
                send_fd(&sock, fd).map_err(backend)?;
                said_ok(read_reply(&sock)?)?;
            }
        }
        Ok(Box::new(vm))
    }
}

/// The highest file descriptor that [`private_command`] marks close-on-exec. This is far above
/// anything the engine opens (it raises its own limit to a few thousand), and it is a limit so that
/// a huge `RLIMIT_NOFILE` can't make every start slow.
const MAX_INHERITED_FD: libc::c_int = 1 << 16;

/// Prepares a command for one of SealedOff's own processes that serves one Space: a VMM, a player,
/// or an app's window process. `control` becomes its fd 3.
///
/// The process gets an empty environment, `/` as its directory, the control socket and **no other
/// descriptor of the engine's**. The engine holds every running Space's display memory, guest
/// channels, broker links and disk sockets. A descriptor without close-on-exec (from `shm_open`,
/// `recvmsg` or a framework) would reach the next Space's VMM, where a guest that escapes could use
/// it. So the child marks every descriptor above 3 close-on-exec before it runs the program.
pub fn private_command(program: &std::path::Path, args: &[String], control: RawFd) -> Command {
    let mut cmd = Command::new(program);
    // Nothing of the engine's environment (paths, tokens, proxies) reaches the VMM.
    cmd.args(args).env_clear().current_dir("/");
    // SAFETY: nothing here allocates or takes a lock between fork and exec. `fcntl` and `dup2` are
    // async-signal-safe; `getdtablesize`, which POSIX does not list, only asks the kernel for a
    // number; and an `io::Error` made from `errno` allocates nothing.
    unsafe {
        cmd.pre_exec(move || {
            if control == CONTROL_FD {
                // `dup2` onto the same number would keep the close-on-exec flag, so clear it
                // instead.
                if libc::fcntl(CONTROL_FD, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            } else if libc::dup2(control, CONTROL_FD) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Marked close-on-exec and not closed: the standard library's own pipe, which reports a
            // failed exec, must stay usable.
            let top = libc::getdtablesize().clamp(CONTROL_FD + 1, MAX_INHERITED_FD);
            for fd in CONTROL_FD + 1..top {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
    cmd
}

fn backend(e: impl std::fmt::Display) -> PlatformError {
    PlatformError::Backend(e.to_string())
}

/// A VM that runs in a VMM process, and the display memory it shares with the engine.
pub struct ProcessVm {
    control: Arc<Control>,
    /// The memory its windows are drawn in, if its guest shows any.
    display: Option<DisplayMemory>,
}

/// The engine's connection to one VMM process: its control socket and the process itself. If the
/// VMM does not answer in time, or sends something that is not an answer, the thread that notices
/// kills it, and every later request fails at once.
struct Control {
    /// Held for one request and its answer at a time, by any thread (see [`Vm::connector`]).
    sock: Mutex<UnixStream>,
    /// The same socket, so that it can be shut down without waiting for a request that is under
    /// way.
    closer: UnixStream,
    child: Mutex<Child>,
    pid: u32,
    dead: AtomicBool,
}

impl Control {
    /// Sends `req` and reads its answer, and the file descriptor that comes with it if there is
    /// one.
    fn call(
        &self,
        req: &Request,
        want_fd: bool,
    ) -> Result<(Reply, Option<OwnedFd>), PlatformError> {
        self.call_on(&self.sock.lock().unwrap(), req, want_fd)
    }

    /// Does the work of [`Self::call`] on the socket, which the caller has locked.
    fn call_on(
        &self,
        sock: &UnixStream,
        req: &Request,
        want_fd: bool,
    ) -> Result<(Reply, Option<OwnedFd>), PlatformError> {
        if self.dead.load(Ordering::SeqCst) {
            return Err(gone());
        }
        // No request may take longer than the socket's own timeout, which is put back after this
        // one.
        let usual = sock.read_timeout().ok().flatten();
        let wait = match req {
            Request::Save { .. } | Request::Restore { .. } => MEMORY_TIMEOUT,
            _ => usual.map_or(longest(req), |u| u.min(longest(req))),
        };
        let asked = std::time::Instant::now();
        let _ = sock.set_read_timeout(Some(wait));
        let answer = write_line(sock, req)
            .map_err(backend)
            .and_then(|()| read_reply(sock))
            .and_then(|r| {
                let fd = (want_fd && r.ok && r.fd).then(|| take_over(sock).map_err(backend));
                Ok((r, fd.transpose()?))
            });
        let _ = sock.set_read_timeout(usual);
        let slow = std::time::Duration::from_millis(100);
        sealedoff_devlog::took("vmm", "-", asked, slow, || {
            // Only the first word is logged: a request may carry a whole spec.
            let what = format!("{req:?}");
            let what = what.split([' ', '{']).next().unwrap_or_default();
            format!("pid {} answered {what}", self.pid)
        });
        // An answer that is late or wrong ends the VMM.
        match answer {
            Ok((r, fd)) => said_ok(r).map(|r| (r, fd)),
            Err(e) => {
                if !self.dead.load(Ordering::SeqCst) {
                    eprintln!("SealedOff: a VMM did not answer as it should ({e}): killed");
                }
                self.kill();
                Err(e)
            }
        }
    }

    /// Asks the VMM to stop its VM. Gives up after [`STOP_TURN`] if another request is still under
    /// way.
    fn stop(&self) -> Result<(), PlatformError> {
        let until = std::time::Instant::now() + STOP_TURN;
        loop {
            match self.sock.try_lock() {
                Ok(sock) => return self.call_on(&sock, &Request::Stop, false).map(|_| ()),
                Err(_) if std::time::Instant::now() >= until => {
                    return Err(PlatformError::Backend("busy with another request".into()))
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
    }

    /// Ends the VMM process now, whatever it is doing.
    fn kill(&self) {
        self.dead.store(true, Ordering::SeqCst);
        let _ = self.closer.shutdown(std::net::Shutdown::Both);
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// How long [`Control::stop`] waits for a request that is already under way.
const STOP_TURN: std::time::Duration = std::time::Duration::from_secs(5);

fn said_ok(r: Reply) -> Result<Reply, PlatformError> {
    if r.ok {
        Ok(r)
    } else {
        Err(PlatformError::Backend(r.error.unwrap_or_default()))
    }
}

fn gone() -> PlatformError {
    PlatformError::Backend("the VMM process is gone".into())
}

/// Reads one answer. Fails if none arrives in time, or if the VMM has exited.
fn read_reply(sock: &UnixStream) -> Result<Reply, PlatformError> {
    let line = read_line(sock)
        .map_err(|e| {
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) {
                PlatformError::Backend(NO_ANSWER.into())
            } else {
                backend(e)
            }
        })?
        .ok_or_else(|| PlatformError::Backend("the VMM process exited".into()))?;
    serde_json::from_str(&line).map_err(backend)
}

/// Saves and restores a VM's memory through its VMM process.
struct ProcessFreezer(Arc<Control>);

impl Freezer for ProcessFreezer {
    fn save(&self, file: &std::path::Path) -> Result<(), PlatformError> {
        let file = file.to_path_buf();
        self.0.call(&Request::Save { file }, false).map(|_| ())
    }
    fn restore(&self, file: &std::path::Path) -> Result<(), PlatformError> {
        let file = file.to_path_buf();
        self.0.call(&Request::Restore { file }, false).map(|_| ())
    }
    fn end(&self) {
        self.0.kill();
    }
}

/// Opens channels to a VM's guest from any thread, through its VMM process.
struct ProcessConnector(Arc<Control>);

impl VsockConnect for ProcessConnector {
    fn connect_fd(&self, port: u32) -> Result<OwnedFd, PlatformError> {
        match self.0.call(&Request::Connect { port }, true)? {
            (_, Some(fd)) => Ok(fd),
            (_, None) => Err(PlatformError::Backend("no channel came back".into())),
        }
    }
}

impl ProcessVm {
    fn request(&self, req: &Request) -> Result<Reply, PlatformError> {
        self.control.call(req, false).map(|(r, _)| r)
    }
}

impl Vm for ProcessVm {
    fn pid(&self) -> Option<u32> {
        Some(self.control.pid)
    }
    fn start(&mut self) -> Result<(), PlatformError> {
        self.request(&Request::Start).map(|_| ())
    }
    /// Always succeeds: a VMM that doesn't stop its VM is killed, so locking a Space never waits
    /// for it, and its disks and keys are gone either way.
    fn stop(&mut self) -> Result<(), PlatformError> {
        if let Err(e) = self.control.stop() {
            eprintln!("SealedOff: a VMM did not stop its VM ({e}): killed");
            self.control.kill();
        }
        Ok(())
    }
    fn pause(&mut self) -> Result<(), PlatformError> {
        self.request(&Request::Pause).map(|_| ())
    }
    fn resume(&mut self) -> Result<(), PlatformError> {
        self.request(&Request::Resume).map(|_| ())
    }
    fn state(&self) -> VmState {
        self.request(&Request::State)
            .ok()
            .and_then(|r| r.state)
            .unwrap_or(VmState::Failed)
    }
    fn connect(&mut self, port: u32) -> Result<Box<dyn Channel>, PlatformError> {
        Ok(Box::new(std::fs::File::from(self.connect_fd(port)?)))
    }
    fn connect_fd(&mut self, port: u32) -> Result<OwnedFd, PlatformError> {
        ProcessConnector(self.control.clone()).connect_fd(port)
    }
    fn connector(&self) -> Option<Arc<dyn VsockConnect>> {
        Some(Arc::new(ProcessConnector(self.control.clone())))
    }
    fn display(&self) -> Option<&DisplayMemory> {
        self.display.as_ref()
    }
    fn take_network_link(&mut self) -> Option<OwnedFd> {
        self.control.call(&Request::TakeNetworkLink, true).ok()?.1
    }
    fn sound_link(&mut self, which: crate::SoundLink) -> Option<OwnedFd> {
        self.control
            .call(&Request::SoundLink { which }, true)
            .ok()?
            .1
    }
    fn machine(&self) -> Option<Vec<u8>> {
        from_hex(&self.request(&Request::Machine).ok()?.machine?)
    }
    fn freezer(&self) -> Option<Arc<dyn Freezer>> {
        Some(Arc::new(ProcessFreezer(self.control.clone())))
    }
    fn mac_identity(&self) -> Option<MacIdentity> {
        self.request(&Request::MacIdentity).ok()?.identity
    }
    fn install_progress(&self) -> Result<InstallProgress, PlatformError> {
        self.request(&Request::InstallProgress)?
            .progress
            .ok_or_else(|| PlatformError::Backend("no progress came back".into()))
    }
    fn request_stop(&mut self) -> Result<(), PlatformError> {
        self.request(&Request::RequestStop).map(|_| ())
    }
    fn show(&mut self, look: &WindowLook) -> Result<(), PlatformError> {
        self.request(&Request::Show { look: look.clone() })
            .map(|_| ())
    }
    fn take_device(&mut self, token: &[u8]) -> Result<(), PlatformError> {
        if token.is_empty() || token.len() > MAX_TOKEN {
            return Err(PlatformError::Backend("not a device".into()));
        }
        self.request(&Request::TakeDevice {
            token: to_hex(token),
        })
        .map(|_| ())
    }
    fn let_go(&mut self) -> Result<(), PlatformError> {
        self.request(&Request::LetGo).map(|_| ())
    }
    fn holds_device(&self) -> bool {
        self.request(&Request::HoldsDevice)
            .ok()
            .and_then(|r| r.holds)
            .unwrap_or(false)
    }
    fn device_watch(&self) -> Option<crate::DeviceWatch> {
        let control = self.control.clone();
        Some(Arc::new(move || {
            control
                .call(&Request::HoldsDevice, false)
                .ok()
                .and_then(|(r, _)| r.holds)
                .unwrap_or(false)
        }))
    }
}

impl Drop for ProcessVm {
    fn drop(&mut self) {
        if self.control.dead.swap(true, Ordering::SeqCst) {
            return;
        }
        // Closing the control socket tells the VMM to stop its VM and exit.
        let _ = self.control.closer.shutdown(std::net::Shutdown::Both);
        // It has a few seconds to exit by itself and is then killed, so the engine never waits for
        // it indefinitely.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(Some(_)) = self.control.child.lock().unwrap().try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.control.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_macs_lock_asks_ends_before_the_mac_sleeps() {
        let lock = include_str!("../../../platform-macos/src/lockwatch.m");
        assert!(lock.contains(&format!("{MAC_WAITS} * NSEC_PER_SEC")));
        for req in [
            Request::State,
            Request::Stop,
            Request::Connect { port: 1024 },
        ] {
            assert!(longest(&req).as_secs() < MAC_WAITS, "{req:?}");
        }
        assert_eq!(longest(&Request::Start), CONTROL_TIMEOUT);
    }
}
