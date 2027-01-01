// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A backend in memory, whose VMs only change state and echo bytes on any port.
//!
//! It lets the engine's tests run without a real VM. A test sees what the engine asked for in the
//! public fields of [`FakeHypervisor`], and makes a VM misbehave by putting its Space's name in one
//! of them.
//!
//! Where it fits:
//! - Used by the tests of this crate and of the engine, by the developer's CLI, and by
//!   `bin/fake-vmm.rs`. It is built only with the feature `fake`.
//! - The real backend is `crates/hv-apple`.

use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// The backend itself. Its fields record what was asked of it, and say which VMs misbehave.
#[derive(Default)]
pub struct FakeHypervisor {
    /// The Spaces a VM was made for, in order.
    pub created: Arc<Mutex<Vec<String>>>,
    /// Spaces whose VM can't stop or pause (a VMM that is stuck), to test what locking does then.
    pub stuck: Arc<Mutex<Vec<String>>>,
    /// Spaces whose VM never comes back from stop (a hung VMM).
    pub hang: Arc<Mutex<Vec<String>>>,
    /// Every spec a VM was asked for with, so that a test can look at its devices.
    pub specs: Arc<Mutex<Vec<VmSpec>>>,
    /// Spaces whose macOS install fails part way.
    pub install_fails: Arc<Mutex<Vec<String>>>,
    /// Spaces whose Mac guest ignores a request to shut down, so that the engine must stop it.
    pub ignores_shutdown: Arc<Mutex<Vec<String>>>,
    /// Every Mac window shown, as the Space's name and the look it was shown with.
    pub shown: Arc<Mutex<Vec<(String, WindowLook)>>>,
    /// Spaces whose running VM has ended by itself (a crash): it reports `Failed`.
    pub ended: Arc<Mutex<Vec<String>>>,
    /// The token of the device each Space's VM has, by Space. A test that removes an entry has
    /// unplugged that device.
    pub devices: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    /// The far end of each Space's sound links, by Space and link: a test plays, sends samples and
    /// receives them through these.
    pub sounds: Sounds,
    /// Spaces whose VM does not find the device it is handed.
    pub loses_devices: Arc<Mutex<Vec<String>>>,
    /// Spaces whose memory is never done being saved or restored, until their VM is ended.
    pub slow_memory: Arc<Mutex<Vec<String>>>,
    /// Spaces whose memory can't be restored, as may happen after an update of the computer's
    /// system.
    pub refuses_memory: Arc<Mutex<Vec<String>>>,
    /// Whether a VM with a network device has a link to it, and an agent that never answers, so
    /// that appliances can be started. Nothing is ever sent on the link.
    pub links: Arc<Mutex<bool>>,
}

/// The far ends of sound links, by the Space's name and the link.
pub type Sounds =
    Arc<Mutex<std::collections::HashMap<(String, SoundLink), std::os::unix::net::UnixDatagram>>>;

/// The hardware model of every fake Mac: the same bytes each time, so that tests can recognise
/// them.
pub const FAKE_HARDWARE_MODEL: &[u8] = b"fake hardware model";

impl Hypervisor for FakeHypervisor {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            mac_guests: Some(2),
        }
    }

    fn mac_restore_image(&self) -> Result<RestoreImage, PlatformError> {
        Ok(RestoreImage {
            url: "file:///dev/null".into(),
            build: "FAKE27".into(),
            version: "27.0".into(),
        })
    }

    /// Records the spec and makes a stopped VM. A Mac that has no identity yet gets a new one.
    fn create(&self, spec: &VmSpec) -> Result<Box<dyn Vm>, PlatformError> {
        spec.validate()?;
        // Record what was asked for.
        self.created.lock().unwrap().push(spec.space.clone());
        self.specs.lock().unwrap().push(spec.clone());
        let display = crate::process::PendingDisplay::take();
        // A Mac guest keeps the identity it has, or gets one made from its Space's name.
        let mac = spec.mac.as_ref().map(|m| FakeMac {
            identity: m.identity.clone().unwrap_or_else(|| MacIdentity {
                hardware_model: FAKE_HARDWARE_MODEL.to_vec(),
                machine_id: format!("machine of {}", spec.space).into_bytes(),
            }),
            installing: m.install_from.is_some(),
            fraction: 0.0,
            fails: self.install_fails.lock().unwrap().contains(&spec.space),
            ignores_shutdown: self.ignores_shutdown.clone(),
            shown: self.shown.clone(),
        });
        if let Some(m) = &spec.mac {
            // Apple's framework writes the Mac's NVRAM file when it makes an identity, and so does
            // this.
            if m.install_from.is_some() {
                let _ = std::fs::write(&m.aux_storage, b"fake nvram");
            }
        }
        Ok(Box::new(FakeVm {
            space: spec.space.clone(),
            stuck: self.stuck.clone(),
            hang: self.hang.clone(),
            ended: self.ended.clone(),
            socket: spec.devices.contains(&Device::Usb),
            devices: self.devices.clone(),
            loses_devices: self.loses_devices.clone(),
            sounds: self.sounds.clone(),
            card: spec.mac.is_none() && spec.devices.contains(&Device::Audio),
            state: Now(Arc::new(Mutex::new(VmState::Stopped))),
            machine: spec.machine.clone().unwrap_or_else(|| {
                format!("machine {}", self.created.lock().unwrap().len()).into()
            }),
            make: (spec.cpus, spec.memory_mb, spec.devices.len()),
            slow_memory: self.slow_memory.clone(),
            refuses_memory: self.refuses_memory.clone(),
            links: *self.links.lock().unwrap() && spec.devices.contains(&Device::BrokerNet),
            silent: *self.links.lock().unwrap(),
            far_end: None,
            display: display.map(|(p, l)| (p as usize, l)),
            mac: mac.map(Mutex::new),
        }))
    }
}

/// One VM of the fake backend. It shares the backend's lists, so that a test can change how it
/// behaves while it runs.
pub struct FakeVm {
    space: String,
    stuck: Arc<Mutex<Vec<String>>>,
    hang: Arc<Mutex<Vec<String>>>,
    ended: Arc<Mutex<Vec<String>>>,
    /// Whether the VM was made with [`Device::Usb`].
    socket: bool,
    devices: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    loses_devices: Arc<Mutex<Vec<String>>>,
    sounds: Sounds,
    /// Whether it has a network link, and the VM's end of it once the engine took the other.
    links: bool,
    /// Whether something that never reaches its agent is given to those who ask.
    silent: bool,
    far_end: Option<std::os::unix::net::UnixDatagram>,
    /// Whether the VM was made with [`Device::Audio`].
    card: bool,
    state: Now,
    /// The VM's identity, as a real backend would make it.
    machine: Vec<u8>,
    /// The number of processors, the memory and the number of devices. A VM that is restored must
    /// have the same.
    make: (u32, u64, usize),
    /// The Spaces whose memory takes a while to save, shared with the hypervisor.
    slow_memory: Arc<Mutex<Vec<String>>>,
    /// The Spaces whose memory can't be saved or restored, shared with the hypervisor.
    refuses_memory: Arc<Mutex<Vec<String>>>,
    /// The address and length of the display memory the engine handed over (in a VMM process). On
    /// start the fake guest writes a marker into it, as a compositor would draw a frame.
    display: Option<(usize, usize)>,
    mac: Option<Mutex<FakeMac>>,
}

/// What a fake VM keeps when it is a Mac.
struct FakeMac {
    /// The identity it was given, or a made-up one.
    identity: MacIdentity,
    /// It was started to install macOS: while it runs it is installing, and it stops by itself when
    /// done.
    installing: bool,
    /// How far the install has got, from 0 to 1.
    fraction: f64,
    /// Whether the install fails part way.
    fails: bool,
    ignores_shutdown: Arc<Mutex<Vec<String>>>,
    shown: Arc<Mutex<Vec<(String, WindowLook)>>>,
}

/// What the fake guest writes at the start of the display memory.
pub const FAKE_FRAME_MARKER: &[u8] = b"SealedOff frame";

/// A VM's state, shared with its [`Freezer`].
#[derive(Clone)]
struct Now(Arc<Mutex<VmState>>);

impl Now {
    /// Returns the state.
    fn get(&self) -> VmState {
        *self.0.lock().unwrap()
    }
    /// Changes the state.
    fn set(&self, s: VmState) {
        *self.0.lock().unwrap() = s;
    }
}

/// Saves the memory of a fake VM: a file with a text that says which VM it is.
struct FakeFreezer {
    /// The VM's Space.
    space: String,
    /// The VM's state.
    state: Now,
    /// The text that stands for the memory.
    is: String,
    /// The hypervisor's `slow_memory`.
    slow: Arc<Mutex<Vec<String>>>,
    /// The hypervisor's `refuses_memory`.
    refuses: Arc<Mutex<Vec<String>>>,
}

impl FakeFreezer {
    /// Waits while the test says that this Space's memory is slow. Returns false once the VM was
    /// ended.
    fn ready(&self) -> bool {
        while self.slow.lock().unwrap().contains(&self.space) && self.state.get() != VmState::Failed
        {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        self.state.get() != VmState::Failed
    }
}

impl Freezer for FakeFreezer {
    fn save(&self, file: &std::path::Path) -> Result<(), PlatformError> {
        if self.state.get() != VmState::Paused {
            return Err(PlatformError::State(self.state.get()));
        }
        if !self.ready() {
            return Err(PlatformError::Backend("ended".into()));
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(file)
            .and_then(|mut f| std::io::Write::write_all(&mut f, self.is.as_bytes()))
            .map_err(|e| PlatformError::Backend(e.to_string()))
    }
    fn restore(&self, file: &std::path::Path) -> Result<(), PlatformError> {
        let was = std::fs::read(file).map_err(|e| PlatformError::Backend(e.to_string()))?;
        if was != self.is.as_bytes() || self.refuses.lock().unwrap().contains(&self.space) {
            return Err(PlatformError::Backend("not this machine's memory".into()));
        }
        if !self.ready() {
            return Err(PlatformError::Backend("ended".into()));
        }
        self.state.set(VmState::Paused);
        Ok(())
    }
    fn end(&self) {
        self.state.set(VmState::Failed);
    }
}

impl FakeVm {
    /// Fails if the test says that this VM is stuck.
    fn wedged(&self) -> Result<(), PlatformError> {
        if self.stuck.lock().unwrap().contains(&self.space) {
            return Err(PlatformError::Backend(format!("{} is stuck", self.space)));
        }
        Ok(())
    }
}

/// What reaches the agent of a VM that has none.
struct Silent;

impl VsockConnect for Silent {
    fn connect_fd(&self, _: u32) -> Result<std::os::fd::OwnedFd, PlatformError> {
        Err(PlatformError::Backend("no agent".into()))
    }
}

impl Vm for FakeVm {
    fn connector(&self) -> Option<Arc<dyn VsockConnect>> {
        self.silent
            .then(|| Arc::new(Silent) as Arc<dyn VsockConnect>)
    }
    fn take_network_link(&mut self) -> Option<std::os::fd::OwnedFd> {
        if !std::mem::take(&mut self.links) {
            return None;
        }
        let (ours, theirs) = std::os::unix::net::UnixDatagram::pair().ok()?;
        self.far_end = Some(theirs);
        Some(ours.into())
    }
    fn sound_link(&mut self, which: SoundLink) -> Option<std::os::fd::OwnedFd> {
        if !self.card {
            return None;
        }
        let (ours, theirs) = std::os::unix::net::UnixDatagram::pair().ok()?;
        self.sounds
            .lock()
            .unwrap()
            .insert((self.space.clone(), which), ours);
        Some(theirs.into())
    }
    fn start(&mut self) -> Result<(), PlatformError> {
        match self.state.get() {
            VmState::Stopped => {
                self.state.set(VmState::Running);
                if let Some((ptr, len)) = self.display {
                    let n = FAKE_FRAME_MARKER.len().min(len);
                    // SAFETY: `ptr` is the engine's display memory, mapped for `len` bytes for as
                    // long as this process lives, and `n` is no more than that.
                    unsafe {
                        std::ptr::copy_nonoverlapping(FAKE_FRAME_MARKER.as_ptr(), ptr as *mut u8, n)
                    };
                }
                Ok(())
            }
            s => Err(PlatformError::State(s)),
        }
    }
    fn stop(&mut self) -> Result<(), PlatformError> {
        if self.hang.lock().unwrap().contains(&self.space) {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        self.wedged()?;
        // The process of a VM that ended by itself is gone and can't answer, as with a real VMM.
        let gone = self.state.get() == VmState::Running
            && self.ended.lock().unwrap().contains(&self.space);
        self.state.set(VmState::Stopped);
        // A stopped VM has no device: in the real framework its USB controller is gone too.
        self.devices.lock().unwrap().remove(&self.space);
        if gone {
            return Err(PlatformError::Backend(format!("{} has ended", self.space)));
        }
        Ok(())
    }
    fn pause(&mut self) -> Result<(), PlatformError> {
        self.wedged()?;
        // The process of a real VM that ended is no longer there to answer.
        if self.ended.lock().unwrap().contains(&self.space) {
            return Err(PlatformError::Backend(format!("{} has ended", self.space)));
        }
        match self.state.get() {
            VmState::Running => {
                self.state.set(VmState::Paused);
                Ok(())
            }
            s => Err(PlatformError::State(s)),
        }
    }
    fn resume(&mut self) -> Result<(), PlatformError> {
        match self.state.get() {
            VmState::Paused => {
                self.state.set(VmState::Running);
                Ok(())
            }
            s => Err(PlatformError::State(s)),
        }
    }
    fn state(&self) -> VmState {
        // An install that has finished or failed has stopped its VM.
        match &self.mac {
            Some(m) => {
                let m = m.lock().unwrap();
                if m.installing && (m.fraction >= 1.0 || m.fails && m.fraction > 0.0) {
                    VmState::Stopped
                } else {
                    self.state.get()
                }
            }
            None if self.state.get() == VmState::Running
                && self.ended.lock().unwrap().contains(&self.space) =>
            {
                VmState::Failed
            }
            None => self.state.get(),
        }
    }
    fn machine(&self) -> Option<Vec<u8>> {
        Some(self.machine.clone())
    }
    fn freezer(&self) -> Option<Arc<dyn Freezer>> {
        self.mac.is_none().then(|| {
            Arc::new(FakeFreezer {
                space: self.space.clone(),
                state: self.state.clone(),
                is: format!("{:?} {:?}", self.machine, self.make),
                slow: self.slow_memory.clone(),
                refuses: self.refuses_memory.clone(),
            }) as Arc<dyn Freezer>
        })
    }
    fn mac_identity(&self) -> Option<MacIdentity> {
        self.mac
            .as_ref()
            .map(|m| m.lock().unwrap().identity.clone())
    }
    /// Reports the install, and moves it on by half with each call.
    fn install_progress(&self) -> Result<InstallProgress, PlatformError> {
        let Some(m) = &self.mac else {
            return Err(PlatformError::Backend("not a Mac".into()));
        };
        let mut m = m.lock().unwrap();
        if !m.installing || self.state.get() == VmState::Stopped && m.fraction == 0.0 {
            return Err(PlatformError::Backend("not installing".into()));
        }
        if m.fails && m.fraction > 0.0 {
            return Err(PlatformError::Backend("the install failed".into()));
        }
        m.fraction = (m.fraction + 0.5).min(1.0);
        Ok(InstallProgress {
            fraction: m.fraction,
            done: m.fraction >= 1.0,
        })
    }
    fn request_stop(&mut self) -> Result<(), PlatformError> {
        let Some(m) = &self.mac else {
            return self.stop();
        };
        if !m
            .lock()
            .unwrap()
            .ignores_shutdown
            .lock()
            .unwrap()
            .contains(&self.space)
        {
            self.state.set(VmState::Stopped);
        }
        Ok(())
    }
    /// Gives the VM a device. Like the real framework, it wants a running VM with a USB controller,
    /// and gives a device to one VM only.
    fn take_device(&mut self, token: &[u8]) -> Result<(), PlatformError> {
        if !self.socket {
            return Err(PlatformError::Backend(format!(
                "{} has no socket for a device",
                self.space
            )));
        }
        if self.state.get() != VmState::Running {
            return Err(PlatformError::Backend(format!(
                "{} is not running",
                self.space
            )));
        }
        if self.loses_devices.lock().unwrap().contains(&self.space) {
            return Err(PlatformError::Backend(format!(
                "{} did not find the device",
                self.space
            )));
        }
        let mut devices = self.devices.lock().unwrap();
        if devices.contains_key(&self.space) {
            return Err(PlatformError::Backend(format!(
                "{} has a device already",
                self.space
            )));
        }
        // One device goes to one Space (DV-1): the real framework also refuses a device that
        // another VM has.
        if devices.values().any(|t| t == token) {
            return Err(PlatformError::Backend("another VM has this device".into()));
        }
        devices.insert(self.space.clone(), token.to_vec());
        Ok(())
    }
    fn let_go(&mut self) -> Result<(), PlatformError> {
        self.wedged()?;
        self.devices.lock().unwrap().remove(&self.space);
        Ok(())
    }
    fn holds_device(&self) -> bool {
        self.state.get() == VmState::Running
            && self.devices.lock().unwrap().contains_key(&self.space)
    }
    fn show(&mut self, look: &WindowLook) -> Result<(), PlatformError> {
        let Some(m) = &self.mac else {
            return Err(PlatformError::Backend("no window of its own".into()));
        };
        if self.state.get() != VmState::Running {
            return Err(PlatformError::State(self.state.get()));
        }
        let m = m.lock().unwrap();
        m.shown
            .lock()
            .unwrap()
            .push((self.space.clone(), look.clone()));
        Ok(())
    }
    fn connect_fd(&mut self, _port: u32) -> Result<std::os::fd::OwnedFd, PlatformError> {
        if self.state.get() != VmState::Running {
            return Err(PlatformError::State(self.state.get()));
        }
        // The other end of the socket pair is a guest that echoes what it gets.
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()
            .map_err(|e| PlatformError::Backend(e.to_string()))?;
        std::thread::spawn(move || {
            let mut s = theirs;
            let mut r = s.try_clone().unwrap();
            let _ = std::io::copy(&mut r, &mut s);
        });
        Ok(ours.into())
    }

    fn connect(&mut self, _port: u32) -> Result<Box<dyn Channel>, PlatformError> {
        if self.state.get() != VmState::Running {
            return Err(PlatformError::State(self.state.get()));
        }
        Ok(Box::new(Echo::default()))
    }
}

/// A channel that gives back what was written to it.
#[derive(Default)]
pub struct Echo(VecDeque<u8>);

impl std::io::Read for Echo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.0.len());
        for b in buf.iter_mut().take(n) {
            *b = self.0.pop_front().unwrap();
        }
        Ok(n)
    }
}

impl std::io::Write for Echo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.extend(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
