// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines the traits through which the portable engine reaches the platform (requirement PL-1),
//! and what a VM may have.
//!
//! The engine and the other shared crates call no platform API. They ask through these traits, and
//! each platform has a crate that implements them. There is a backend for the Mac; one for Linux is
//! planned. The feature `fake` adds a backend in memory, for tests and the developer's CLI.
//!
//! The main parts:
//! - [`Hypervisor`] and [`Vm`]: making a VM and running it (`crates/hv-apple`). [`VmSpec`] says
//!   what to boot, and [`VmSpec::validate`] refuses every device that VM-2 does not allow.
//! - [`KeyStore`]: keys that only the computer's hardware can use (`crates/keys-apple`).
//! - [`DeviceHost`]: USB devices plugged into the computer (`crates/platform-macos`).
//! - [`SoundHost`] and [`ListenHost`]: playing a Space's sound (`crates/sound-macos`), and
//!   listening to the microphone for it (`crates/listen-macos`).
//!
//! The files beside this one:
//! - `process/`: runs each VM in a process of its own, and controls that process.
//! - `caplog.rs`: a guest's console log with a limited size.
//! - `usage.rs`: how much CPU time and memory a process uses.
//! - `fake.rs`: the backend for tests.
//!
//! Where it fits:
//! - The engine (`crates/engine`) uses the traits. The app and the CLI choose the implementations
//!   when they start it.

pub mod caplog;
#[cfg(feature = "fake")]
pub mod fake;
pub mod process;
pub mod usage;
pub use usage::{process_usage, NewWorker, ProcessUsage};

use sealedoff_policy::{Network, Settings};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use zeroize::Zeroizing;

/// The reason why the platform did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("{0} is not allowed for this Space (VM-2)")]
    DeviceNotAllowed(&'static str),
    #[error("the VM is {0:?}")]
    State(VmState),
    #[error("locked: authenticate first")]
    Locked,
    /// The user cancelled the Touch ID prompt, and nothing changed.
    #[error("cancelled")]
    Cancelled,
    /// Touch ID has failed too often, and the Mac wants its password first.
    #[error("Touch ID is locked out")]
    BiometryLockout,
    /// The key of a Touch ID period no longer opens anything: a fingerprint was added or removed,
    /// or the key was deleted.
    #[error("this Touch ID key no longer opens")]
    KeyGone,
    #[error("{0}")]
    Backend(String),
}

/// The only devices a VM can have (VM-2): no legacy hardware, no shared folder and no GPU
/// passthrough. The one USB controller is only for a Space whose owner allows devices.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Device {
    Console,
    Entropy,
    Vsock,
    Balloon,
    /// The Space's disk, which the engine decrypts and serves over NBD, so that the VM's process
    /// holds no key (VM-1). `nbd` is an NBD URI, e.g. `nbd+unix:///space?socket=/…/work.nbd`.
    /// Whoever knows the export's name in it can read the disk, so `Debug` leaves the URI out.
    Disk {
        nbd: String,
    },
    /// A network device connected to the engine's broker, never bridged to the local network
    /// (NW-2).
    BrokerNet,
    /// The region of shared memory that the guest's display is drawn in.
    SharedMemory {
        bytes: u64,
    },
    /// Keyboard and pointer, for Spaces that show windows.
    Input,
    /// The sound card. Every Space has one except an airgapped one; whether anything is heard is
    /// decided on the computer, not by whether the device is there. A Mac guest's card is Apple's,
    /// for sound out only, and is there only while the Space's settings allow sound.
    Audio,
    /// The screen of a Mac Space: Apple's Mac graphics device, shown in one window that the VMM
    /// frames. Only in the spec of a Mac guest; a Linux Space's windows use `SharedMemory`.
    Display,
    /// The USB controller for a device that the Space's owner hands over (DV-2). It has nothing in
    /// it until [`Vm::take_device`]. Only in the spec of a Space whose settings allow devices, and
    /// never in a Mac guest's.
    Usb,
}

impl Device {
    /// Returns the device's name for error messages and debug output.
    fn name(&self) -> &'static str {
        match self {
            Device::Console => "console",
            Device::Entropy => "entropy",
            Device::Vsock => "vsock",
            Device::Balloon => "balloon",
            Device::Disk { .. } => "disk",
            Device::BrokerNet => "network",
            Device::SharedMemory { .. } => "shared memory",
            Device::Input => "input",
            Device::Audio => "audio",
            Device::Display => "display",
            Device::Usb => "a device socket",
        }
    }
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Device::SharedMemory { bytes } => write!(f, "{} ({bytes} bytes)", self.name()),
            _ => f.write_str(self.name()),
        }
    }
}

/// The least memory a VM may be asked for, whatever its guest is.
const MIN_MEMORY_MB: u64 = 128;

/// What to boot for one Space.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmSpec {
    /// The id of the Space, or the name of another VM (an appliance, a builder), for the VM's files
    /// and the log.
    pub space: String,
    /// The Space's own settings: [`Self::validate`] refuses a device they don't allow (VM-2).
    pub settings: Settings,
    pub cpus: u32,
    pub memory_mb: u64,
    /// The absolute paths of the files a Linux guest boots from.
    pub kernel: PathBuf,
    pub initramfs: PathBuf,
    pub devices: Vec<Device>,
    /// Set for a Mac Space: macOS boots from its disk with Apple's boot loader, and the kernel and
    /// initramfs are empty and unused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<MacGuest>,
    /// The VM's identity, as the backend made it ([`Vm::machine`]); nothing else reads it. With
    /// `None` the VM gets a new one. A VM that is restored must have the one it had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<Vec<u8>>,
    /// The one folder that the VM's process may save its memory to and restore it from
    /// ([`Freezer`]), as an absolute path. The folder exists only while that is done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_dir: Option<PathBuf>,
}

/// What makes a VM a Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacGuest {
    /// The absolute path of its NVRAM, a file that Apple's framework reads and writes.
    pub aux_storage: PathBuf,
    /// Apple's hardware model and the machine's own identifier; `None` until the install makes
    /// them.
    pub identity: Option<MacIdentity>,
    /// The absolute path of a restore image to install macOS from; `None` boots the Mac.
    pub install_from: Option<PathBuf>,
}

/// A Mac guest's identity as Apple's framework writes it: opaque bytes, kept in the Space's sealed
/// record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacIdentity {
    pub hardware_model: Vec<u8>,
    pub machine_id: Vec<u8>,
}

/// The newest macOS this Mac can run in a VM, as Apple's catalog names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreImage {
    /// Where the restore image can be downloaded.
    pub url: String,
    /// Apple's build number, e.g. `26C62`.
    pub build: String,
    /// The version, e.g. `27.3`.
    pub version: String,
}

/// How far a Mac guest's install has got.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InstallProgress {
    /// From 0.0 to 1.0.
    pub fraction: f64,
    /// Whether the install has finished.
    pub done: bool,
}

/// How the host draws the window of a Mac Space: the Space's name, its symbol (an SF Symbol name),
/// its colour in a light and a dark shade, and whether it forgets (AP-2). The host draws this frame
/// around the guest's pixels, where the guest can't reach it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowLook {
    pub name: String,
    pub symbol: String,
    /// The colour in light mode and in dark mode, as red, green and blue.
    pub light: [u8; 3],
    pub dark: [u8; 3],
    pub forgets: bool,
    /// One line beside the tag, e.g. that nothing crosses in or out yet. The app supplies it from
    /// its own strings: the engine and the backends write no sentences of their own.
    pub note: String,
    /// Whether to bring the window to the front (the Space was opened), or only to give it the new
    /// look (it was renamed).
    pub front: bool,
}

impl VmSpec {
    /// Refuses a spec that breaks VM-2. It is called before a backend uses the spec.
    pub fn validate(&self) -> Result<(), PlatformError> {
        for d in &self.devices {
            match d {
                Device::Audio
                    if self.settings.no_card || (self.mac.is_some() && !self.settings.sound) =>
                {
                    return Err(PlatformError::DeviceNotAllowed("audio"))
                }
                Device::BrokerNet if self.settings.network == Network::None => {
                    return Err(PlatformError::DeviceNotAllowed("network"))
                }
                // DV-2: no USB controller unless the Space's own record allows devices. A Mac guest
                // has none, since none of SealedOff's programs run inside it to say what it was
                // handed.
                Device::Usb if !self.settings.devices.any() || self.mac.is_some() => {
                    return Err(PlatformError::DeviceNotAllowed("a device socket"))
                }
                _ => {}
            }
        }
        // A Mac guest has Apple's display, never the shared-memory one, and boots from a disk. A
        // Linux guest never has the Mac display.
        match &self.mac {
            Some(mac) => {
                if self
                    .devices
                    .iter()
                    .any(|d| matches!(d, Device::SharedMemory { .. }))
                {
                    return Err(PlatformError::DeviceNotAllowed("shared memory"));
                }
                if !self
                    .devices
                    .iter()
                    .any(|d| matches!(d, Device::Disk { .. }))
                {
                    return Err(PlatformError::Backend("a Mac boots from its disk".into()));
                }
                let absolute = |p: &PathBuf| p.is_absolute();
                if !absolute(&mac.aux_storage) || !mac.install_from.as_ref().is_none_or(absolute) {
                    return Err(PlatformError::Backend(
                        "a Mac's files must be absolute paths".into(),
                    ));
                }
                if mac.identity.is_none() && mac.install_from.is_none() {
                    return Err(PlatformError::Backend(
                        "a Mac without an identity can only be installed".into(),
                    ));
                }
            }
            None => {
                if self.devices.contains(&Device::Display) {
                    return Err(PlatformError::DeviceNotAllowed("display"));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        for d in &self.devices {
            if !matches!(d, Device::Disk { .. }) && !seen.insert(d.name()) {
                return Err(PlatformError::DeviceNotAllowed(
                    "a second device of one kind",
                ));
            }
        }
        if self.pause_dir.as_ref().is_some_and(|p| !p.is_absolute()) {
            return Err(PlatformError::Backend(
                "the pause folder must be an absolute path".into(),
            ));
        }
        if self.cpus == 0 || self.memory_mb < MIN_MEMORY_MB {
            return Err(PlatformError::Backend(format!(
                "a VM needs at least 1 CPU and {MIN_MEMORY_MB} MB"
            )));
        }
        Ok(())
    }
}

/// What a VM is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VmState {
    Stopped,
    Starting,
    Running,
    Paused,
    Failed,
}

/// Runs the VMs of Spaces: one VM for each Space, each in a sandboxed process of its own (VM-1).
pub trait Hypervisor: Send + Sync {
    /// Returns what this backend can do on this machine.
    fn capabilities(&self) -> Capabilities;
    /// Makes the VM that `spec` describes, without starting it. Fails if the spec breaks VM-2.
    fn create(&self, spec: &VmSpec) -> Result<Box<dyn Vm>, PlatformError>;
    /// Asks Apple's catalog, over the network, for the newest macOS this computer can run in a VM.
    fn mac_restore_image(&self) -> Result<RestoreImage, PlatformError> {
        Err(PlatformError::Backend(
            "this backend runs no Mac guests".into(),
        ))
    }
}

/// What a backend can do on this machine.
#[derive(Debug, Clone, Default)]
pub struct Capabilities {
    /// How many Mac guests may run at once (2, by Apple's licence and framework); `None` when the
    /// backend runs no Mac guests.
    pub mac_guests: Option<u32>,
}

/// Asks a VM whether it still has its device ([`Vm::device_watch`]).
pub type DeviceWatch = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// The links of a Space's sound card. Each is a datagram socket that is used in one direction, so
/// that a process that holds one can do no more than that link is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundLink {
    /// The samples the Space's apps play, for the process that plays them on the computer.
    Played,
    /// The samples the Space's apps record, from the process that listens to the microphone. The
    /// link exists only from the moment the user allows listening until that ends. When it is
    /// closed, or replaced by a new one, the apps record silence at once.
    Heard,
    /// One byte whenever the Space's use of sound changes: [`SOUND_PLAYING`], [`SOUND_LISTENING`].
    /// This is the Space's own claim, so it may lead to a question to the user but never gives a
    /// right.
    State,
}

/// The bit that is set while an app in the Space has a stream playing.
pub const SOUND_PLAYING: u8 = 1;
/// The bit that is set while an app in the Space uses its microphone, which hears silence until the
/// owner allows it.
pub const SOUND_LISTENING: u8 = 2;

/// Plays the sound of Spaces on this computer, each in a process of its own.
pub trait SoundHost: Send + Sync {
    /// Plays the samples that arrive on `link` until the [`Player`] is dropped.
    fn play(
        &self,
        link: std::os::fd::OwnedFd,
        loud: Loudness,
    ) -> Result<Box<dyn Player>, PlatformError>;
}

/// Whether one Space is heard, and how loud (`volume` is 0 to 100).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loudness {
    /// Whether it is heard at all.
    pub on: bool,
    /// From 0 to 100, as on a volume slider.
    pub volume: u8,
    /// The only output the Space may be heard on, by a number the host gives it; 0 means any. When
    /// the computer changes to another output, the Space is silent until it is told otherwise, so
    /// that nothing meant for headphones is heard on speakers.
    pub output: u64,
}

/// One Space that is being played. Dropping it makes the Space silent.
pub trait Player: Send {
    /// Changes the loudness at once, without a click, and never waits.
    fn set(&mut self, loud: Loudness);
    /// Returns whether it is still playing: false once its process has ended.
    fn alive(&mut self) -> bool;
}

/// What a listener reports about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ear {
    /// The microphone is open.
    Open,
    /// The Mac does not let SealedOff use the microphone: its user has not allowed it.
    Refused,
    /// The microphone went away.
    Gone,
    Failed,
}

/// Opens a microphone for one Space at a time, in a process of its own.
pub trait ListenHost: Send + Sync {
    /// Sends the microphone's samples into `link` until the listener ends. `microphone` is the
    /// host's id of one; `None` uses the computer's default. Returns at once, and calls `say` with
    /// what became of it.
    fn listen(
        &self,
        link: std::os::fd::OwnedFd,
        microphone: Option<&str>,
        say: std::sync::Arc<dyn Fn(Ear) + Send + Sync>,
    ) -> Result<Box<dyn Listener>, PlatformError>;
    /// Ends every listener now, without waiting for the code that started it, so that *Stop* works
    /// while the engine is busy.
    fn end_all(&self);
}

/// The process that listens to the microphone. Dropping this ends it.
pub trait Listener: Send {
    /// Lets go of the microphone now, and never waits.
    fn end(&mut self);
    /// Returns whether the process is known to have ended, which means that the microphone is
    /// closed.
    fn gone(&mut self) -> bool;
}

/// One VM, from when it is made until it ends. Dropping it stops the VM.
///
/// A backend implements [`start`](Self::start), [`stop`](Self::stop), [`pause`](Self::pause),
/// [`resume`](Self::resume), [`state`](Self::state) and [`connect`](Self::connect). Every other
/// method is for something that only some guests or backends have (a link, a window, an install, a
/// device). A backend that does not implement it answers that there is none.
pub trait Vm: Send {
    /// Starts the VM, which must be stopped.
    fn start(&mut self) -> Result<(), PlatformError>;
    /// Stops the VM at once, without asking the guest.
    fn stop(&mut self) -> Result<(), PlatformError>;
    /// Halts the VM's processors. Its memory stays as it is.
    fn pause(&mut self) -> Result<(), PlatformError>;
    /// Lets a paused VM run on.
    fn resume(&mut self) -> Result<(), PlatformError>;
    /// Returns what the VM is doing. A VM that ended by itself is [`VmState::Failed`].
    fn state(&self) -> VmState;
    /// Opens a byte stream to the guest's vsock `port` (the control protocol uses port 1024).
    fn connect(&mut self, port: u32) -> Result<Box<dyn Channel>, PlatformError>;
    /// Returns the engine's end of the guest's network device, for the network broker: a datagram
    /// socket that carries one Ethernet frame in each datagram. It can be taken once.
    fn take_network_link(&mut self) -> Option<std::os::fd::OwnedFd> {
        None
    }
    /// Makes one of the links of the VM's sound card and returns it. The link of this kind that was
    /// made before stops carrying anything. `None` when the VM has no sound card of SealedOff's.
    fn sound_link(&mut self, which: SoundLink) -> Option<std::os::fd::OwnedFd> {
        let _ = which;
        None
    }
    /// Returns the display's shared memory as mapped in the engine, where the window host reads the
    /// frames.
    fn display(&self) -> Option<&process::DisplayMemory> {
        None
    }
    /// Returns the process the VM runs in, when it has its own (VM-1). That process's CPU time and
    /// memory are counted as the VM's.
    fn pid(&self) -> Option<u32> {
        None
    }
    /// Returns something that opens channels to the guest from another thread while the engine
    /// keeps the VM, for the network checks. `None` for a backend that can't do that.
    fn connector(&self) -> Option<std::sync::Arc<dyn VsockConnect>> {
        None
    }
    /// Returns the VM's identity, to give back in [`VmSpec::machine`] when the VM is restored.
    /// `None` for a backend that can't save a VM's memory.
    fn machine(&self) -> Option<Vec<u8>> {
        None
    }
    /// Returns what saves the VM's memory to a file and restores it. It is used from another thread,
    /// without the engine's lock, because it takes seconds. `None` for a backend that can't.
    fn freezer(&self) -> Option<std::sync::Arc<dyn Freezer>> {
        None
    }
    /// Returns a Mac guest's identity, once the VM exists. An install makes a new one.
    fn mac_identity(&self) -> Option<MacIdentity> {
        None
    }
    /// Returns how far a Mac guest's install has got, or an error once it has failed.
    fn install_progress(&self) -> Result<InstallProgress, PlatformError> {
        Err(PlatformError::Backend("not installing".into()))
    }
    /// Asks the guest to shut down by itself, as a Mac does cleanly. This may take a while or never
    /// happen, so the caller waits for a limited time and then stops the VM.
    fn request_stop(&mut self) -> Result<(), PlatformError> {
        self.stop()
    }
    /// Gives the VM the device that the user handed over. `token` is what the platform's
    /// [`DeviceHost`] made of the device, and is opaque here. Only a running VM with
    /// [`Device::Usb`] can take one, and only one at a time.
    fn take_device(&mut self, _token: &[u8]) -> Result<(), PlatformError> {
        Err(PlatformError::Backend(
            "this backend hands no devices to a VM".into(),
        ))
    }
    /// Takes the device out of the VM again. It then belongs to the app, and not yet to the
    /// computer, until [`DeviceHost::release`] gives it back. Does nothing if the VM has no device.
    fn let_go(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }
    /// Returns whether the VM still has the device it took: false once the device was unplugged or
    /// let go.
    fn holds_device(&self) -> bool {
        false
    }
    /// Returns a function that answers [`Self::holds_device`] on another thread while the engine
    /// keeps the VM.
    ///
    /// The question is asked every second, and nothing that waits for a VM's process may run under
    /// the engine's lock. `None` for a backend that answers without waiting.
    fn device_watch(&self) -> Option<DeviceWatch> {
        None
    }
    /// Shows a Mac guest's screen in its one window, which the host frames and tags (AP-2). If it
    /// is shown already, this gives it the new look and, if the look says so, brings it to the
    /// front.
    fn show(&mut self, look: &WindowLook) -> Result<(), PlatformError> {
        let _ = look;
        Err(PlatformError::Backend(
            "this VM has no window of its own".into(),
        ))
    }
    /// Opens the same channel as [`Self::connect`], as a file descriptor that can be passed to
    /// another process (VM-1).
    fn connect_fd(&mut self, port: u32) -> Result<std::os::fd::OwnedFd, PlatformError> {
        let _ = port;
        Err(PlatformError::Backend(
            "this backend cannot hand out channels".into(),
        ))
    }
}

/// Saves a VM's memory to a file and restores it. The file holds the memory as it is, so its path
/// has to be inside an encrypted volume.
pub trait Freezer: Send + Sync {
    /// Saves the memory of a paused VM to `file`, which must not exist yet. The VM stays paused.
    fn save(&self, file: &std::path::Path) -> Result<(), PlatformError>;
    /// Restores the memory from `file` into a new VM that was made in the same way. This takes the
    /// place of [`Vm::start`]. The VM is paused afterwards, and [`Vm::resume`] lets it run.
    fn restore(&self, file: &std::path::Path) -> Result<(), PlatformError>;
    /// Ends the VM at once, whatever it is doing. A save or a restore that is under way fails.
    fn end(&self);
}

/// Makes and opens encrypted volumes with the platform's own disk encryption, so that a VM's memory
/// is never written plain.
///
/// `at` is an empty folder that only this user can enter. The secret must not be passed on where
/// another program could see it, such as in an argument or a file.
pub trait SealedVolumes: Send + Sync {
    /// Makes a new volume in `file`, with room for `bytes`, and opens it at `at`.
    fn create(
        &self,
        file: &std::path::Path,
        bytes: u64,
        secret: &str,
        at: &std::path::Path,
    ) -> Result<(), PlatformError>;
    /// Opens the volume in `file` at `at`.
    fn open(
        &self,
        file: &std::path::Path,
        secret: &str,
        at: &std::path::Path,
    ) -> Result<(), PlatformError>;
    /// Writes everything out and closes the volume, even if another program still uses it. It is no
    /// error if no volume is open there.
    fn close(&self, at: &std::path::Path) -> Result<(), PlatformError>;
    /// Returns whether this computer is locked. macOS saves a VM's memory then, but refuses to
    /// restore it.
    fn locked(&self) -> bool {
        false
    }
}

/// Opens a byte stream to a guest's vsock `port`, from any thread.
pub trait VsockConnect: Send + Sync {
    /// Opens the stream and returns it as a file descriptor.
    fn connect_fd(&self, port: u32) -> Result<std::os::fd::OwnedFd, PlatformError>;
}

/// A bidirectional byte stream to a guest.
pub trait Channel: std::io::Read + std::io::Write + Send {}
impl<T: std::io::Read + std::io::Write + Send> Channel for T {}

pub use sealedoff_policy::devices::UsbIdentity;

/// A device plugged into the computer, as the device describes itself, before anything is taken.
/// Since the device can lie, this may lead to a refusal but never gives a right (DV-10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugged {
    /// Which of the computer's ports it is in: the same device plugged in elsewhere has another
    /// number. It is only ever compared.
    pub at: u64,
    pub identity: sealedoff_policy::devices::UsbIdentity,
    /// The device's own text about itself, cut to a length; shown as plain text and never trusted.
    pub maker: String,
    pub name: String,
    pub serial: String,
    /// A drive's size in bytes, if the computer has read it.
    pub bytes: Option<u64>,
    /// Whether the computer is using it right now, e.g. a drive that is open in the Finder.
    pub open_here: bool,
}

/// The answer when the computer is asked for a device ([`DeviceHost::claim`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The computer gave the device. This is what to pass to [`Vm::take_device`].
    Token(Vec<u8>),
    /// The device has not been handed over yet: the user must do that in the computer's own menu
    /// (DV-8). Ask again later, and the answer changes once they have.
    Waiting,
}

/// The computer's part in handing a device to a Space (on a Mac, Apple's Accessory Access
/// framework). The platform's code implements it (PL-1).
pub trait DeviceHost: Send + Sync {
    /// Returns whether this copy of the app may take devices at all. That needs a permission from
    /// the platform, which a build signed without it does not have.
    fn can_take(&self) -> bool {
        false
    }
    /// Lists everything that is plugged in, without taking anything.
    fn plugged(&self) -> Vec<Plugged> {
        Vec::new()
    }
    /// Closes a drive that the computer has open, as the computer's own *Eject* would. Waits at
    /// most `wait` and never forces it (DV-5). `Ok(false)` means the computer would not let go.
    fn close_here(
        &self,
        _device: &Plugged,
        _wait: std::time::Duration,
    ) -> Result<bool, PlatformError> {
        Ok(true)
    }
    /// Starts listening for this device, and says whether the computer has given it yet. From the
    /// first call until the last device is released with [`DeviceHost::release`], the computer can
    /// use none of the devices that were ever handed to this app (DV-6).
    fn claim(&self, _device: &Plugged) -> Result<Claim, PlatformError> {
        Err(PlatformError::Backend(
            "this copy of SealedOff can't take devices".into(),
        ))
    }
    /// Stops listening for this device. The computer has its devices back once the app listens for
    /// none.
    fn release(&self, _device: &Plugged) {}
    /// Lists the devices that the computer can't use although no Space has them: they were handed
    /// to this app before, and are plugged in while another device is in use.
    fn held_idle(&self) -> Vec<Plugged> {
        Vec::new()
    }
}

/// A host without devices, for platforms that have no [`DeviceHost`] of their own and tests that
/// need none.
pub struct NoDevices;
impl DeviceHost for NoDevices {}

/// A short text that is kept outside the state folder, where no other program of the user can change
/// it. The engine keeps there how new its records are, to notice when older ones are put back.
pub trait Outside: Send + Sync {
    /// Returns the text, or `None` if there is none yet.
    fn read(&self) -> Result<Option<String>, PlatformError>;
    /// Replaces the text.
    fn write(&self, text: &str) -> Result<(), PlatformError>;
}

/// Encrypts Space keys with a hardware key (the Secure Enclave, a TPM). Decrypting needs the user.
///
/// A wrapped key does not say which Space it is for. The engine puts the Space's id in front of the
/// key before it calls [`wrap`](Self::wrap), and checks it after unwrapping (`bind_key`), so that a
/// wrapped key put in the place of another Space's opens nothing. A caller that leaves this out has
/// no such protection.
pub trait KeyStore: Send + Sync {
    /// Wraps `key`, which should start with its Space's id (see above). Asks the user nothing.
    fn wrap(&self, key: &[u8]) -> Result<Vec<u8>, PlatformError>;
    /// Unwraps a key, for which the user must authenticate. `reason` is the plain sentence shown in
    /// the Touch ID or Windows Hello prompt. The returned key is wiped from memory when it is
    /// dropped.
    fn unwrap(&self, wrapped: &[u8], reason: &str) -> Result<Zeroizing<Vec<u8>>, PlatformError>;

    /// Returns the key that seals the engine's own records (which template images and base images
    /// are trusted), so that they can't be rewritten while the Mac is off.
    ///
    /// Only the hardware can compute it, and only with the user there, as for a Space key. For one
    /// state folder it is always the same key.
    fn integrity_key(&self) -> Result<Zeroizing<[u8; 32]>, PlatformError> {
        Err(PlatformError::Backend(
            "this key store has no integrity key".into(),
        ))
    }

    /// Returns the place outside the state folder for this folder's text, if there is one.
    fn outside(&self) -> Option<std::sync::Arc<dyn Outside>> {
        None
    }

    /// Unwraps like [`KeyStore::unwrap`], for Spaces that open *with SealedOff*: one
    /// authentication, at the first call after [`KeyStore::end_session`], serves every call until
    /// the session ends.
    fn unwrap_in_session(
        &self,
        wrapped: &[u8],
        reason: &str,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        self.unwrap(wrapped, reason)
    }

    /// Ends the session, once every Space is locked: the next Space that opens *with SealedOff*
    /// asks again.
    fn end_session(&self) {}

    /// Returns whether the key kept here was made by another computer's chip, because the state
    /// folder was brought here or this computer was repaired. Nothing opens with such a key, and no
    /// record can be checked, until [`KeyStore::start_here`].
    fn made_elsewhere(&self) -> bool {
        false
    }

    /// Puts such a key aside, without deleting it, and makes one that belongs to this computer.
    fn start_here(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Returns what holds the keys, for the page *Advanced › Engine & keys*: `secure-enclave`
    /// (hardware, with Touch ID), `development` (a key in a file on disk) or `software`.
    fn label(&self) -> &'static str {
        "software"
    }

    /// Returns whether this computer has a fingerprint sensor with a finger enrolled. Touch ID
    /// periods are only offered then.
    fn biometry(&self) -> bool {
        false
    }

    /// Makes a key for one Touch ID period. Only the fingerprints enrolled now open it, never the
    /// computer's password. Returns the key's handle, which the caller keeps.
    fn new_period_key(&self) -> Result<Vec<u8>, PlatformError> {
        Err(PlatformError::Backend(
            "this key store has no Touch ID periods".into(),
        ))
    }

    /// Wraps `key` with the period key whose handle is `period`.
    fn period_wrap(&self, period: &[u8], key: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let _ = (period, key);
        Err(PlatformError::Backend(
            "this key store has no Touch ID periods".into(),
        ))
    }

    /// Unwraps a key with the period key. This asks for Touch ID, with `reason` in the prompt.
    /// Returns [`PlatformError::KeyGone`] when the enrolled fingerprints have changed.
    fn period_unwrap(
        &self,
        period: &[u8],
        wrapped: &[u8],
        reason: &str,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        let _ = (period, wrapped, reason);
        Err(PlatformError::KeyGone)
    }
}
