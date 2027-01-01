// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Serves the engine from inside a VM process: runs one VM as the requests on the control socket
//! say.
//!
//! How it works:
//! 1. The first request makes the VM. The display's memory arrives with it, and the process may
//!    enter its sandbox before the VM is made.
//! 2. Every further request is carried out on that VM and answered.
//! 3. When the engine closes the socket, the VM is stopped and the process ends.
//!
//! Where it fits:
//! - Called by `crates/hv-apple/src/bin/sealedoff-vmm.rs`, and by `../bin/fake-vmm.rs` in tests.
//! - The engine's side is in `mod.rs`, and the requests are in `control.rs`.

use super::control::*;
use super::display::{DisplayMemory, PendingDisplay};
use super::fds::{hand_over, recv_fd};
use super::CONTROL_FD;
use crate::*;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

/// Reads requests on fd 3 and answers them with a VM of `backend`. When the engine closes the
/// socket, stops the VM and returns.
///
/// # Safety
///
/// As [`serve_with`].
pub unsafe fn serve(backend: &dyn Hypervisor) -> std::io::Result<()> {
    // SAFETY: the caller promises what `serve_with` requires.
    unsafe { serve_with(backend, &|_| Ok(())) }
}

/// Does the same as [`serve`], but calls `before_create` with the Space's spec first. The Mac's VMM
/// enters its sandbox there, since the sandbox's profile is made from the spec's paths.
///
/// # Safety
///
/// Fd [`CONTROL_FD`] must be the control socket that [`private_command`](super::private_command)
/// starts a VMM with, and nothing else in the process may use it: this call closes it.
pub unsafe fn serve_with(
    backend: &dyn Hypervisor,
    before_create: &dyn Fn(&VmSpec) -> Result<(), String>,
) -> std::io::Result<()> {
    // SAFETY: the caller promises that this fd is the control socket and that nothing else uses it.
    let sock = unsafe { UnixStream::from_raw_fd(CONTROL_FD) };
    let mut vm: Option<Box<dyn Vm>> = None;
    while let Some(line) = read_line(&sock)? {
        let (reply, fd) = match serde_json::from_str::<Request>(&line) {
            Err(e) => (Reply::err(format!("bad request: {e}")), None),
            Ok(Request::Create { spec }) if vm.is_none() => {
                match create(&sock, backend, before_create, &spec)? {
                    Ok(v) => {
                        vm = Some(v);
                        (Reply::ok(), None)
                    }
                    Err(e) => (Reply::err(e), None),
                }
            }
            Ok(req) => match vm.as_mut() {
                None => (Reply::err("no VM yet"), None),
                Some(v) => answer(v.as_mut(), req),
            },
        };
        write_line(
            &sock,
            &Reply {
                fd: fd.is_some(),
                ..reply
            },
        )?;
        if let Some(fd) = fd {
            hand_over(&sock, fd)?;
        }
    }
    if let Some(mut v) = vm {
        // The engine has gone and this process ends now, so there is nobody to report an error to.
        let _ = v.stop();
    }
    Ok(())
}

/// Makes the VM. The outer error is one of the socket, and ends the VMM; the inner one is the
/// backend's, and is sent as an answer.
fn create(
    sock: &UnixStream,
    backend: &dyn Hypervisor,
    before_create: &dyn Fn(&VmSpec) -> Result<(), String>,
    spec: &VmSpec,
) -> std::io::Result<Result<Box<dyn Vm>, PlatformError>> {
    // The display memory arrives as an fd before the VM is created.
    let mut display = None;
    if let Some(bytes) = shared_memory_bytes(spec) {
        write_line(
            sock,
            &Reply {
                need_fd: true,
                ..Reply::ok()
            },
        )?;
        display = Some(DisplayMemory::map(recv_fd(sock)?, bytes as usize)?);
    }
    if let Err(e) = before_create(spec) {
        return Ok(Err(PlatformError::Backend(e)));
    }
    // Leave the memory where the backend looks for it, and make the VM.
    let _pending = display
        .as_ref()
        .map(|d| PendingDisplay::set(d.as_ptr(), d.len()));
    let made = backend.create(spec);
    if made.is_ok() {
        // The VM uses the mapping for as long as this process lives, so it is never unmapped.
        std::mem::forget(display);
    }
    Ok(made)
}

/// Calls `f` with what saves and restores `v`'s memory. The answer is an error if `v` has none.
fn freeze(v: &dyn Vm, f: impl FnOnce(&dyn Freezer) -> Result<(), PlatformError>) -> Reply {
    match v.freezer() {
        Some(z) => f(z.as_ref()).map_or_else(Reply::err, |()| Reply::ok()),
        None => Reply::err("this VM's memory can't be kept"),
    }
}

/// Carries out `req` on `vm`. Returns the answer and the file descriptor that goes with it, if any.
fn answer(vm: &mut dyn Vm, req: Request) -> (Reply, Option<OwnedFd>) {
    let done = |r: Result<(), PlatformError>| r.map_or_else(Reply::err, |()| Reply::ok());
    let reply = match req {
        // A process runs only one VM.
        Request::Create { .. } => Reply::err("there is a VM already"),
        Request::Start => done(vm.start()),
        Request::Stop => done(vm.stop()),
        Request::Pause => done(vm.pause()),
        Request::Resume => done(vm.resume()),
        Request::RequestStop => done(vm.request_stop()),
        Request::Show { look } => done(vm.show(&look)),
        Request::LetGo => done(vm.let_go()),
        Request::TakeDevice { token } => match from_hex(&token) {
            Some(t) if !t.is_empty() => done(vm.take_device(&t)),
            _ => Reply::err("not a device"),
        },
        Request::Connect { port } => match vm.connect_fd(port) {
            Ok(fd) => return (Reply::ok(), Some(fd)),
            Err(e) => Reply::err(e),
        },
        Request::TakeNetworkLink => return (Reply::ok(), vm.take_network_link()),
        Request::SoundLink { which } => return (Reply::ok(), vm.sound_link(which)),
        Request::State => Reply {
            state: Some(vm.state()),
            ..Reply::ok()
        },
        Request::HoldsDevice => Reply {
            holds: Some(vm.holds_device()),
            ..Reply::ok()
        },
        Request::Machine => Reply {
            machine: vm.machine().map(|m| to_hex(&m)),
            ..Reply::ok()
        },
        Request::Save { file } => freeze(vm, |f| f.save(&file)),
        Request::Restore { file } => freeze(vm, |f| f.restore(&file)),
        Request::MacIdentity => Reply {
            identity: vm.mac_identity(),
            ..Reply::ok()
        },
        Request::InstallProgress => match vm.install_progress() {
            Ok(p) => Reply {
                progress: Some(p),
                ..Reply::ok()
            },
            Err(e) => Reply::err(e),
        },
    };
    (reply, None)
}
