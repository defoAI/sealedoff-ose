// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes and runs one Space's VM on Virtualization.framework.
//!
//! A VM may be used only on its own dispatch queue. For a Linux guest that is a serial queue made
//! for it. For a macOS guest it is the main queue, because its window needs that. Every call in
//! this file therefore sends a block to the queue and waits for the answer. A call that ends with a
//! completion handler is waited for only a limited time.
//!
//! The spec has passed [`VmSpec::validate`], and nothing the guest does is trusted. The process
//! holds no key, and is in its sandbox (`sandbox.rs`) before a VM is made.
//!
//! How it works:
//! 1. [`AppleHypervisor::create`](Hypervisor::create) opens the console log, builds the
//!    configuration from the spec, a function for each device, and makes the VM.
//! 2. [`AppleVm`] is that VM. Its methods start, stop and pause it, open channels to the guest, and
//!    give it a USB device.
//! 3. For a macOS guest, `create` also makes the machine's identity, and `start` runs the install
//!    if the spec asks for one.
//!
//! Where it fits:
//! - Used by `bin/sealedoff-vmm.rs`, which takes the engine's orders, and by the developer's CLI in
//!   its own process.
//! - What the Rust bindings lack, and what is AppKit, is Objective-C: `mac.m` (a macOS guest),
//!   `shm.m` (the display memory) and `usb.m` (devices). `ffi.h` declares those functions. The
//!   sound card is in `sound.rs`.

use std::ffi::{c_char, c_void};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchObject, DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::AllocAnyThread;
use objc2_foundation::{NSArray, NSData, NSError, NSFileHandle, NSString, NSURL};
use objc2_virtualization::*;
use sealedoff_hypervisor::*;

/// How many seconds a disk request may take before the VM's NBD client drops the connection and
/// makes a new one. The framework's own default is short, and writing out the gigabytes of a
/// template build can take longer. The client then reconnected, and the guest waited for ever for
/// the answer to the old request. A long time does no harm, because the server is the engine on the
/// same Mac: if it ends, the socket closes at once.
const DISK_TIMEOUT: f64 = 600.0;

/// How long the framework has to start, stop or pause a VM, or to attach a device. Each takes about
/// a second.
const CALL_WITHIN: Duration = Duration::from_secs(30);
/// How long a channel to the guest is tried for. The agent listens only once the guest has booted.
const CONNECT_WITHIN: Duration = Duration::from_secs(10);
/// How long the framework has to answer one try, whether or not the guest listens.
const TRY_WITHIN: Duration = Duration::from_secs(5);
/// The virtio device id of the display memory. The guest finds it as PCI device 0x1af4:(0x1040 +
/// this id).
const SHM_DEVICE_ID: u16 = 60;

/// An object of the framework that is handed to the VM's queue, or back from it.
struct OnQueue<T: Crosses>(Retained<T>);

/// The classes that may be handed over with [`OnQueue`], and no others.
trait Crosses: objc2::Message {}
impl Crosses for VZVirtualMachineConfiguration {}
impl Crosses for VZVirtualMachine {}

// SAFETY: reference counts are atomic, so any thread may retain, hand over or release an object. A
// configuration is built and validated by one thread, which hands it over and keeps no other
// reference. A VM's methods are called only on its queue, one block at a time.
unsafe impl<T: Crosses> Send for OnQueue<T> {}

/// The Mac's [`Hypervisor`]: makes VMs on Virtualization.framework.
pub struct AppleHypervisor {
    /// The folder for the console logs (`<space>.console.log`).
    pub log_dir: PathBuf,
}

impl Hypervisor for AppleHypervisor {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            // Apple's limit, which the framework enforces: it refuses a third.
            mac_guests: Some(2),
        }
    }

    /// Asks Apple's catalog, over the network, for the newest macOS this Mac can run in a VM.
    fn mac_restore_image(&self) -> Result<RestoreImage, PlatformError> {
        let (mut url, mut build, mut version, mut err) = (
            [0 as c_char; 2048],
            [0 as c_char; 64],
            [0 as c_char; 64],
            [0 as c_char; 512],
        );
        // SAFETY: each of the four buffers is passed with its own length, and is written only
        // before the call returns.
        let rc = unsafe {
            so_mac_latest(
                url.as_mut_ptr(),
                url.len(),
                build.as_mut_ptr(),
                build.len(),
                version.as_mut_ptr(),
                version.len(),
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if rc != 0 {
            return Err(PlatformError::Backend(text(&err)));
        }
        Ok(RestoreImage {
            url: text(&url),
            build: text(&build),
            version: text(&version),
        })
    }

    /// Makes the VM that `spec` describes. It does not start it.
    ///
    /// Fails if the spec breaks a rule, if the framework refuses the configuration, or if a macOS
    /// guest is asked for on the main thread, which its own main queue would then wait for.
    fn create(&self, spec: &VmSpec) -> Result<Box<dyn Vm>, PlatformError> {
        spec.validate()?;
        // The console log. If the folder can't be made, opening the log below reports it.
        let _ = std::fs::create_dir_all(&self.log_dir);
        // The sandbox allows only the log's real path (VM-1). Through a symbolic link the log could
        // not be opened.
        let dir = std::fs::canonicalize(&self.log_dir).unwrap_or_else(|_| self.log_dir.clone());
        let console = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(crate::sandbox::console(&dir, &spec.space))
            .and_then(|log| {
                // The VM writes into a pipe, and only the newest part of it is kept on the Mac's
                // disk.
                sealedoff_hypervisor::caplog::pipe_into(
                    log,
                    sealedoff_hypervisor::caplog::CONSOLE_CAP,
                )
            })
            .map_err(|e| PlatformError::Backend(format!("console log: {e}")))?;
        // A macOS guest also needs its identity. For an install it is made now, and the restore
        // image may ask for more processors and memory than the spec does.
        let mut mac = None;
        let (mut cpus, mut memory) = (spec.cpus, spec.memory_mb * 1024 * 1024);
        if let Some(m) = &spec.mac {
            if on_main_thread() {
                return Err(PlatformError::Backend(
                    "a Mac runs in a VMM process of its own (--backend apple-vmm)".into(),
                ));
            }
            let identity = match &m.identity {
                Some(i) => i.clone(),
                None => {
                    let ipsw = m.install_from.as_ref().expect("validated: an install");
                    let (i, min_cpus, min_memory) = make_identity(ipsw, &m.aux_storage)?;
                    cpus = cpus.max(min_cpus);
                    memory = memory.max(min_memory);
                    i
                }
            };
            mac = Some(MacState {
                identity,
                install_from: m.install_from.clone(),
                installing: std::sync::Mutex::new(None),
            });
        }
        // A Linux VM keeps the identity it was made with, because its saved memory can be restored
        // only on the same machine. A Mac guest has an identity of its own.
        let machine = match (&spec.mac, &spec.machine) {
            (Some(_), _) => None,
            (None, Some(m)) => Some(m.clone()),
            // SAFETY: a new object, whose bytes are copied.
            (None, None) => Some(unsafe {
                VZGenericMachineIdentifier::new()
                    .dataRepresentation()
                    .to_vec()
            }),
        };
        // The configuration, with a device for each one in the spec.
        // SAFETY: the memory in `PendingDisplay` was mapped by `process::serve_with`, which unmaps
        // it only if making this VM fails.
        let Built {
            config,
            shm,
            link,
            sound,
        } = unsafe {
            configuration(
                spec,
                &console,
                mac.as_ref().map(|m| &m.identity),
                machine.as_deref(),
                cpus,
                memory,
            )?
        };
        // SAFETY: a complete configuration that nothing else refers to.
        unsafe { config.validateWithError() }
            .map_err(|e| PlatformError::Backend(e.localizedDescription().to_string()))?;
        // The VM is made on the queue that it will be used on.
        let queue = if mac.is_some() {
            DispatchQueue::main().retain()
        } else {
            DispatchQueue::new(&format!("sealedoff.vm.{}", spec.space), None)
        };
        let q = queue.clone();
        let cfg = OnQueue(config);
        let vm = on_queue(&queue, move || {
            let cfg = cfg;
            // SAFETY: this runs on the queue that the VM is told to use, with a configuration that
            // was just validated.
            OnQueue(unsafe {
                VZVirtualMachine::initWithConfiguration_queue(VZVirtualMachine::alloc(), &cfg.0, &q)
            })
        });
        let usb = spec
            .devices
            .contains(&Device::Usb)
            // SAFETY: the call takes nothing, and the handle belongs to this VM, which releases it.
            .then(|| Arc::new(UsbSocket(unsafe { so_usb_new() })));
        Ok(Box::new(AppleVm {
            queue,
            vm,
            shm,
            link,
            sound,
            mac,
            usb,
            machine,
            restored: Default::default(),
            _console: console,
        }))
    }
}

/// Returns the C string in `b`, up to its NUL or the end of the buffer.
fn text(b: &[c_char]) -> String {
    let bytes = b.iter().map(|c| *c as u8).take_while(|c| *c != 0);
    String::from_utf8_lossy(&bytes.collect::<Vec<_>>()).into_owned()
}

/// Returns the path `p` as a C string.
fn cpath(p: &std::path::Path) -> Result<std::ffi::CString, PlatformError> {
    std::ffi::CString::new(p.to_string_lossy().as_bytes())
        .map_err(|_| PlatformError::Backend("a path with a NUL in it".into()))
}

/// Makes the identity of a new Mac for an install from `ipsw`, and its NVRAM file at `aux`. Also
/// returns the least number of processors and the least memory, in bytes, that this macOS needs.
fn make_identity(
    ipsw: &std::path::Path,
    aux: &std::path::Path,
) -> Result<(MacIdentity, u32, u64), PlatformError> {
    let (ipsw, aux) = (cpath(ipsw)?, cpath(aux)?);
    let (mut hw, mut hw_len, mut mid, mut mid_len) =
        (std::ptr::null_mut(), 0usize, std::ptr::null_mut(), 0usize);
    let (mut min_cpus, mut min_memory) = (0u32, 0u64);
    let mut err = [0 as c_char; 512];
    // SAFETY: both paths end in a NUL, `err` is passed with its own length, and each result has a
    // place of its own. The results are written only when the call returns 0.
    let rc = unsafe {
        so_mac_identity(
            ipsw.as_ptr(),
            aux.as_ptr(),
            &mut hw,
            &mut hw_len,
            &mut mid,
            &mut mid_len,
            &mut min_cpus,
            &mut min_memory,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    if rc != 0 {
        return Err(PlatformError::Backend(text(&err)));
    }
    let take = |p: *mut u8, n: usize| {
        // SAFETY: `so_mac_identity` returned 0, so `p` is a block of `n` bytes that it made.
        let v = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
        // SAFETY: the block was made with `malloc` there, has been copied, and is not used again.
        unsafe { so_mac_free(p as *mut c_void) };
        v
    };
    Ok((
        MacIdentity {
            hardware_model: take(hw, hw_len),
            machine_id: take(mid, mid_len),
        },
        min_cpus,
        min_memory,
    ))
}

/// What this process keeps of a macOS guest besides its VM.
struct MacState {
    identity: MacIdentity,
    /// The restore image to install from. `None` for a Mac that boots.
    install_from: Option<PathBuf>,
    /// The install in progress (a handle from `mac.m`), once it has been started.
    installing: std::sync::Mutex<Option<usize>>,
}

impl Drop for MacState {
    fn drop(&mut self) {
        if let Some(h) = self.installing.lock().unwrap().take() {
            // SAFETY: the handle is from `so_mac_install`, and was just taken out of the only place
            // that has it.
            unsafe { so_mac_install_release(h as *mut c_void) };
        }
    }
}

/// The display memory as a device of the VM: the Linux guest draws its windows in it, and the Mac
/// reads them there.
struct SharedRegion {
    /// The device (a handle from `shm.m`).
    handle: *mut c_void,
    /// The memory itself, `bytes` long.
    memory: *mut c_void,
    bytes: usize,
    /// Whether this process mapped the memory itself and must unmap it. Memory that came from the
    /// engine is not.
    owned: bool,
}

impl Drop for SharedRegion {
    fn drop(&mut self) {
        // SAFETY: no VM can reach the memory. Either none was made or it has stopped, since
        // `AppleVm` does not drop this value if stopping failed. The handle is from `so_shm_attach`
        // and is released once, and `owned` memory was mapped here with the length `bytes`.
        unsafe {
            // The device goes first, then the memory behind it.
            so_shm_release(self.handle);
            if self.owned {
                libc::munmap(self.memory, self.bytes);
            }
        }
    }
}

/// How long the framework has to map the display memory into a running VM.
const MAPPED_WITHIN: Duration = Duration::from_secs(10);

impl SharedRegion {
    /// Maps the memory into the running VM, and waits until that is done. A guest without it would
    /// run and show nothing.
    fn map(&self) -> Result<(), PlatformError> {
        let failed = |why: &str| PlatformError::Backend(format!("display memory: {why}"));
        // SAFETY: the handle is from `so_shm_attach`, and is released only when this value is
        // dropped.
        unsafe { so_shm_map(self.handle) };
        let until = Instant::now() + MAPPED_WITHIN;
        let mut err = [0 as c_char; 256];
        loop {
            // SAFETY: as above, and `err` is passed with its own length.
            match unsafe { so_shm_state(self.handle, err.as_mut_ptr(), err.len()) } {
                1 => return Ok(()),
                0 if Instant::now() >= until => return Err(failed("not mapped in time")),
                0 => std::thread::sleep(Duration::from_millis(2)),
                _ => return Err(failed(&text(&err))),
            }
        }
    }
}

/// The size of the network link's buffers, in bytes: what a guest sends or receives before the
/// broker gets its turn.
const NETWORK_BUFFER: libc::c_int = 4 << 20;

/// Returns the two ends of a datagram socket with a buffer of `room` bytes each way. A message
/// arrives whole or not at all. No process that this one starts inherits either end.
pub(crate) fn datagram_pair(room: libc::c_int) -> std::io::Result<(OwnedFd, OwnedFd)> {
    let (a, b) = std::os::unix::net::UnixDatagram::pair()?;
    let ends = (OwnedFd::from(a), OwnedFd::from(b));
    for end in [&ends.0, &ends.1] {
        for opt in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
            // A failure is ignored: with a smaller buffer messages are only dropped sooner, which
            // the network and the sound card both tolerate.
            // SAFETY: `end` is an open descriptor, and the `int` is passed with its size.
            unsafe {
                libc::setsockopt(
                    end.as_raw_fd(),
                    libc::SOL_SOCKET,
                    opt,
                    (&raw const room).cast(),
                    std::mem::size_of_val(&room) as libc::socklen_t,
                )
            };
        }
    }
    Ok(ends)
}

/// The VM's configuration, and what this process keeps of the devices in it.
struct Built {
    config: Retained<VZVirtualMachineConfiguration>,
    shm: Option<SharedRegion>,
    /// The engine's end of the network device.
    link: Option<OwnedFd>,
    sound: Option<crate::sound::CardHandle>,
}

/// Builds the configuration of the VM: its processors, memory and platform, and each device in
/// `spec`. `mac` is the identity of a macOS guest. `memory` is in bytes.
///
/// # Safety
///
/// As for [`display`], which this calls for a VM with display memory.
unsafe fn configuration(
    spec: &VmSpec,
    console: &File,
    mac: Option<&MacIdentity>,
    machine: Option<&[u8]>,
    cpus: u32,
    memory: u64,
) -> Result<Built, PlatformError> {
    // SAFETY: the call takes nothing.
    let config = unsafe { VZVirtualMachineConfiguration::new() };
    // SAFETY: the calls take only numbers, which the framework checks when the configuration is
    // validated.
    unsafe {
        config.setCPUCount(cpus as usize);
        config.setMemorySize(memory);
    }
    // The platform: what the guest boots from.
    match (mac, &spec.mac) {
        (Some(identity), Some(guest)) => mac_platform(&config, spec, identity, guest)?,
        _ => linux_platform(&config, spec, machine)?,
    }
    let mut built = Built {
        config,
        shm: None,
        link: None,
        sound: None,
    };
    let config = &built.config;
    // The devices. Disks are collected first, because the framework takes them as one list.
    let mut disks: Vec<Retained<VZStorageDeviceConfiguration>> = Vec::new();
    for device in &spec.devices {
        match device {
            Device::Console => console_port(config, console),
            Device::Entropy => {
                // SAFETY: a new device of the kind this list is for. The configuration retains it.
                unsafe {
                    config.setEntropyDevices(&NSArray::from_retained_slice(&[
                        Retained::into_super(VZVirtioEntropyDeviceConfiguration::new()),
                    ]))
                }
            }
            Device::Vsock => {
                // SAFETY: as above.
                unsafe {
                    config.setSocketDevices(&NSArray::from_retained_slice(&[Retained::into_super(
                        VZVirtioSocketDeviceConfiguration::new(),
                    )]))
                }
            }
            Device::Balloon => {
                // SAFETY: as above.
                unsafe {
                    config.setMemoryBalloonDevices(&NSArray::from_retained_slice(&[
                        Retained::into_super(
                            VZVirtioTraditionalMemoryBalloonDeviceConfiguration::new(),
                        ),
                    ]))
                }
            }
            Device::Disk { nbd } => disks.push(disk(nbd)?),
            Device::BrokerNet => built.link = Some(network(config, machine)?),
            // SAFETY: the caller promises about the memory what `display` requires.
            Device::SharedMemory { bytes } => built.shm = Some(unsafe { display(config, *bytes)? }),
            // A Linux Space has SealedOff's own sound card, a Mac has Apple's.
            Device::Audio if spec.mac.is_none() => {
                // SAFETY: a live configuration, to which the call adds one device.
                built.sound = Some(unsafe {
                    crate::sound::CardHandle::attach(Retained::as_ptr(config) as *mut c_void)
                });
            }
            Device::Audio => apples_sound(config),
            // A Linux Space's keys and clicks travel over the control protocol. A Mac's keyboard,
            // trackpad and screen are Apple's devices, which `so_mac_configure` adds.
            Device::Input | Device::Display => {}
            // The USB controller is empty until the user gives the Space a device.
            // SAFETY: a live configuration, to which the call adds one controller.
            Device::Usb => unsafe { so_usb_configure(Retained::as_ptr(config) as *mut c_void) },
        }
    }
    // SAFETY: the disks were just made, and the configuration retains them.
    unsafe { config.setStorageDevices(&NSArray::from_retained_slice(&disks)) };
    Ok(built)
}

/// Makes `config` a Mac: its platform and boot loader, and its screen and keyboard if `spec` has
/// them.
fn mac_platform(
    config: &VZVirtualMachineConfiguration,
    spec: &VmSpec,
    identity: &MacIdentity,
    guest: &MacGuest,
) -> Result<(), PlatformError> {
    let aux = cpath(&guest.aux_storage)?;
    let mut err = [0 as c_char; 512];
    // SAFETY: a live configuration. The identity's two parts and `err` are each passed with their
    // own length, and the path ends in a NUL. All of it is copied.
    let rc = unsafe {
        so_mac_configure(
            config as *const VZVirtualMachineConfiguration as *mut c_void,
            identity.hardware_model.as_ptr(),
            identity.hardware_model.len(),
            identity.machine_id.as_ptr(),
            identity.machine_id.len(),
            aux.as_ptr(),
            spec.devices.contains(&Device::Display) as i32,
            spec.devices.contains(&Device::Input) as i32,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    (rc == 0)
        .then_some(())
        .ok_or_else(|| PlatformError::Backend(text(&err)))
}

/// Makes `config` a Linux VM, which boots from the kernel and the initramfs in `spec`. `machine` is
/// the VM's identity.
fn linux_platform(
    config: &VZVirtualMachineConfiguration,
    spec: &VmSpec,
    machine: Option<&[u8]>,
) -> Result<(), PlatformError> {
    // SAFETY: new objects, each retained by the object it is set on. The framework reads the files
    // when the VM starts, and reports one that is missing.
    unsafe {
        let boot = VZLinuxBootLoader::initWithKernelURL(
            VZLinuxBootLoader::alloc(),
            &file_url(&spec.kernel),
        );
        boot.setInitialRamdiskURL(Some(&file_url(&spec.initramfs)));
        boot.setCommandLine(&NSString::from_str("console=hvc0 quiet"));
        config.setBootLoader(Some(&boot));
        let platform = VZGenericPlatformConfiguration::new();
        if let Some(m) = machine {
            let id = VZGenericMachineIdentifier::initWithDataRepresentation(
                VZGenericMachineIdentifier::alloc(),
                &NSData::with_bytes(m),
            )
            .ok_or_else(|| PlatformError::Backend("not a machine of ours".into()))?;
            platform.setMachineIdentifier(&id);
        }
        config.setPlatform(&platform);
    }
    Ok(())
}

/// Adds the guest's console, which is written to `log`. Nothing is ever sent to it.
fn console_port(config: &VZVirtualMachineConfiguration, log: &File) {
    // SAFETY: the file handle does not own the descriptor. `AppleVm` keeps the file open as long as
    // the VM exists.
    unsafe {
        let handle = NSFileHandle::initWithFileDescriptor(NSFileHandle::alloc(), log.as_raw_fd());
        let attachment =
            VZFileHandleSerialPortAttachment::initWithFileHandleForReading_fileHandleForWriting(
                VZFileHandleSerialPortAttachment::alloc(),
                None,
                Some(&handle),
            );
        let port = VZVirtioConsoleDeviceSerialPortConfiguration::new();
        port.setAttachment(Some(&attachment));
        config.setSerialPorts(&NSArray::from_retained_slice(&[Retained::into_super(port)]));
    }
}

/// Returns the disk that the engine serves at the NBD URI `nbd`.
fn disk(nbd: &str) -> Result<Retained<VZStorageDeviceConfiguration>, PlatformError> {
    let url = NSURL::URLWithString(&NSString::from_str(nbd))
        // The message leaves the URI out, because whoever knows the secret name in it can read the
        // disk.
        .ok_or_else(|| PlatformError::Backend("bad NBD URL".into()))?;
    // SAFETY: a new attachment from a URL. The framework checks the URL and returns an error for a
    // bad one.
    let attachment = unsafe {
        VZNetworkBlockDeviceStorageDeviceAttachment::initWithURL_timeout_forcedReadOnly_synchronizationMode_error(
            VZNetworkBlockDeviceStorageDeviceAttachment::alloc(),
            &url,
            DISK_TIMEOUT,
            false,
            VZDiskSynchronizationMode::Full,
        )
    }
    .map_err(|e| PlatformError::Backend(format!("disk: {}", e.localizedDescription())))?;
    // SAFETY: a new device, which retains the attachment just made.
    let block = unsafe {
        VZVirtioBlockDeviceConfiguration::initWithAttachment(
            VZVirtioBlockDeviceConfiguration::alloc(),
            &attachment,
        )
    };
    Ok(Retained::into_super(block))
}

/// Adds the network device and returns the engine's end of it. The device is one end of a socket
/// pair, with one Ethernet frame in each message. The other end is for the engine's network broker,
/// so the guest has no path to the Mac's network (NW-2). The device's address is made from
/// `machine`, so that it stays the same after a pause.
fn network(
    config: &VZVirtualMachineConfiguration,
    machine: Option<&[u8]>,
) -> Result<OwnedFd, PlatformError> {
    let (theirs, ours) = datagram_pair(NETWORK_BUFFER)
        .map_err(|e| PlatformError::Backend(format!("network socket pair: {e}")))?;
    // SAFETY: the file handle takes over the descriptor and closes it once. The others are new
    // objects, each retained by the object it is set on.
    unsafe {
        let vm_end = NSFileHandle::initWithFileDescriptor_closeOnDealloc(
            NSFileHandle::alloc(),
            theirs.into_raw_fd(),
            true,
        );
        let attachment = VZFileHandleNetworkDeviceAttachment::initWithFileHandle(
            VZFileHandleNetworkDeviceAttachment::alloc(),
            &vm_end,
        );
        let net = VZVirtioNetworkDeviceConfiguration::new();
        net.setAttachment(Some(&attachment));
        // A Space that is resumed must have the same network card, so its address is made from the VM's
        // identity.
        if let Some(m) = machine {
            let address = VZMACAddress::initWithString(
                VZMACAddress::alloc(),
                &NSString::from_str(&card_address(m)),
            )
            .ok_or_else(|| PlatformError::Backend("a network card's address".into()))?;
            net.setMACAddress(&address);
        }
        config.setNetworkDevices(&NSArray::from_retained_slice(&[Retained::into_super(net)]));
    }
    Ok(ours)
}

/// Adds the display memory as a device of `bytes` bytes.
///
/// In a VM process the engine has made the memory, so that the window host can map it too. Without
/// an engine's memory this function maps its own. If the engine's memory is too small the call
/// fails, because no window would show what is drawn in any other.
///
/// # Safety
///
/// Memory that waits in [`PendingDisplay`](sealedoff_hypervisor::process::PendingDisplay) must stay
/// mapped for its whole length as long as a VM made from `config` lives, since the framework maps
/// it into the guest.
unsafe fn display(
    config: &VZVirtualMachineConfiguration,
    bytes: u64,
) -> Result<SharedRegion, PlatformError> {
    let len = bytes as usize;
    let engine = sealedoff_hypervisor::process::PendingDisplay::take();
    if engine.is_some_and(|(_, l)| l < len) {
        return Err(PlatformError::Backend(
            "the engine's display memory is too small".into(),
        ));
    }
    let owned = engine.is_none();
    let memory = match engine {
        Some((p, _)) => p as *mut c_void,
        // SAFETY: a new mapping at an address the system chooses, so it covers nothing that is in
        // use.
        None => unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_ANON | libc::MAP_PRIVATE,
                -1,
                0,
            )
        },
    };
    if memory == libc::MAP_FAILED {
        return Err(PlatformError::Backend("display memory".into()));
    }
    let mut err = [0 as c_char; 256];
    // SAFETY: a live configuration; memory of at least `bytes` bytes, which the caller keeps or the
    // `SharedRegion` below keeps; and `err` with its own length.
    let handle = unsafe {
        so_shm_attach(
            config as *const VZVirtualMachineConfiguration as *mut c_void,
            memory,
            bytes,
            SHM_DEVICE_ID,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    if handle.is_null() {
        if owned {
            // SAFETY: mapped above with this length, and no device was made that uses it.
            unsafe { libc::munmap(memory, len) };
        }
        return Err(PlatformError::Backend(format!(
            "display device: {}",
            text(&err)
        )));
    }
    Ok(SharedRegion {
        handle,
        memory,
        bytes: len,
        owned,
    })
}

/// Adds Apple's sound card, for sound out only. Only a macOS guest has it.
fn apples_sound(config: &VZVirtualMachineConfiguration) {
    // SAFETY: new objects, each retained by the object it is set on.
    unsafe {
        let stream = VZVirtioSoundDeviceOutputStreamConfiguration::new();
        stream.setSink(Some(&VZHostAudioOutputStreamSink::new()));
        let sound = VZVirtioSoundDeviceConfiguration::new();
        sound.setStreams(&NSArray::from_retained_slice(&[Retained::into_super(
            stream,
        )]));
        config.setAudioDevices(&NSArray::from_retained_slice(&[Retained::into_super(
            sound,
        )]));
    }
}

/// One VM and what this process keeps for it. Dropping it stops the VM.
struct AppleVm {
    /// The only queue on which `vm` is used.
    queue: DispatchRetained<DispatchQueue>,
    vm: OnQueue<VZVirtualMachine>,
    shm: Option<SharedRegion>,
    /// The engine's end of the network device, until it is taken.
    link: Option<OwnedFd>,
    /// The sound card of a Linux Space, if its spec has one.
    sound: Option<crate::sound::CardHandle>,
    /// Set for a macOS guest.
    mac: Option<MacState>,
    /// The USB controller, if the spec has one.
    usb: Option<Arc<UsbSocket>>,
    /// The VM's identity, or `None` for a Mac guest, which has one of its own.
    machine: Option<Vec<u8>>,
    /// Whether the VM was restored from a file and does not run yet. Its display memory still has
    /// to be mapped then.
    restored: Arc<AtomicBool>,
    /// The pipe that the console is written to. The framework uses its descriptor without owning
    /// it, so it must stay open as long as the VM.
    _console: File,
}

/// The USB controller of one VM (a handle from `usb.m`). It is shared with the blocks sent to the
/// VM's queue, because such a block may run after the caller has stopped waiting for it.
struct UsbSocket(*mut c_void);

// SAFETY: the handle is a retained object whose properties are atomic, so any thread may use it.
unsafe impl Send for UsbSocket {}
// SAFETY: as above.
unsafe impl Sync for UsbSocket {}

impl Drop for UsbSocket {
    fn drop(&mut self) {
        // SAFETY: the handle is from `so_usb_new`, and is released only here.
        unsafe { so_usb_release(self.0) };
    }
}

// SAFETY: one thread has it at a time. The VM and its devices are used on their queue, whichever
// thread asks. The raw handles belong to this value alone, and what they point at is atomic or
// stays on a queue.
unsafe impl Send for AppleVm {}

impl AppleVm {
    /// Runs `f` on the VM's queue and waits until the framework calls its completion handler.
    /// `what` names the action in an error. Fails when the framework reports an error, or does not
    /// answer within [`CALL_WITHIN`].
    fn call(
        &self,
        what: &str,
        f: impl FnOnce(&VZVirtualMachine, &block2::DynBlock<dyn Fn(*mut NSError)>) + Send + 'static,
    ) -> Result<(), PlatformError> {
        ask(&self.queue, &self.vm, what, CALL_WITHIN, f)
    }
}

/// Runs `f` on the VM's queue and waits until the framework has called its completion handler, for
/// `most` at the longest.
fn ask(
    queue: &DispatchQueue,
    vm: &OnQueue<VZVirtualMachine>,
    what: &str,
    most: Duration,
    f: impl FnOnce(&VZVirtualMachine, &block2::DynBlock<dyn Fn(*mut NSError)>) + Send + 'static,
) -> Result<(), PlatformError> {
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let vm = OnQueue(vm.0.clone());
    queue.exec_async(move || {
        let vm = vm;
        let done = RcBlock::new(move |err: *mut NSError| {
            // SAFETY: the error belongs to the framework, and lives as long as this block runs.
            let _ = tx.send(unsafe { why(err) }.map_or(Ok(()), Err));
        });
        f(&vm.0, &done);
    });
    match rx.recv_timeout(most) {
        Ok(r) => r.map_err(|e| PlatformError::Backend(format!("{what}: {e}"))),
        Err(_) => Err(PlatformError::Backend(format!("{what}: timed out"))),
    }
}

/// How long saving or restoring a VM's memory may take. Whoever can't wait that long ends the VM's
/// process.
const MEMORY_WITHIN: Duration = Duration::from_secs(10 * 60);
/// How long a VM may take to stop while its memory is being saved or restored.
const END_WITHIN: Duration = Duration::from_secs(5);

/// Saves a VM's memory to a file and restores it.
struct AppleFreezer {
    /// The VM's own queue.
    queue: DispatchRetained<DispatchQueue>,
    /// The VM, used only on that queue.
    vm: OnQueue<VZVirtualMachine>,
    /// Set after a restore, for `resume`.
    restored: Arc<AtomicBool>,
}

// SAFETY: the VM is only ever used on its queue (`ask`), and the other fields may be used from any
// thread.
unsafe impl Send for AppleFreezer {}
// SAFETY: the same reason holds for sharing it.
unsafe impl Sync for AppleFreezer {}

impl Freezer for AppleFreezer {
    fn save(&self, file: &std::path::Path) -> Result<(), PlatformError> {
        let file = file.to_path_buf();
        // SAFETY: the VM is used on its own queue, where this runs.
        let f = move |vm: &VZVirtualMachine, done: &block2::DynBlock<dyn Fn(*mut NSError)>| unsafe {
            vm.saveMachineStateToURL_completionHandler(&file_url(&file), done)
        };
        ask(&self.queue, &self.vm, "save", MEMORY_WITHIN, f)
    }
    fn restore(&self, file: &std::path::Path) -> Result<(), PlatformError> {
        let file = file.to_path_buf();
        // SAFETY: the VM is used on its own queue, where this runs.
        let f = move |vm: &VZVirtualMachine, done: &block2::DynBlock<dyn Fn(*mut NSError)>| unsafe {
            vm.restoreMachineStateFromURL_completionHandler(&file_url(&file), done)
        };
        ask(&self.queue, &self.vm, "restore", MEMORY_WITHIN, f)?;
        self.restored.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn end(&self) {
        // SAFETY: the VM is used on its own queue, where this runs.
        let f = |vm: &VZVirtualMachine, done: &block2::DynBlock<dyn Fn(*mut NSError)>| unsafe {
            vm.stopWithCompletionHandler(done)
        };
        // If it does not stop, the caller ends its process.
        let _ = ask(&self.queue, &self.vm, "stop", END_WITHIN, f);
    }
}

/// Returns the address of the network card, made from the VM's identity `machine` with the hash
/// FNV-1a. It is marked as a locally chosen address.
fn card_address(machine: &[u8]) -> String {
    let hash = machine.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    let b = hash.to_be_bytes();
    let first = b[0] & 0xfc | 0x02;
    format!(
        "{first:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        b[1], b[2], b[3], b[4], b[5]
    )
}

/// Returns `p` as a file URL.
fn file_url(p: &std::path::Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))
}

impl Vm for AppleVm {
    /// Starts the VM and maps its display memory. For a Mac that is to be installed it starts the
    /// install instead, and returns without waiting for it.
    fn start(&mut self) -> Result<(), PlatformError> {
        // An install: Apple's installer starts the VM itself, and stops it at the end.
        if let Some(m) = &self.mac {
            if let Some(ipsw) = &m.install_from {
                let ipsw = cpath(ipsw)?;
                let vm = OnQueue(self.vm.0.clone());
                let handle = on_queue(&self.queue, move || {
                    let vm = vm;
                    // SAFETY: this runs on the VM's queue, as the call requires. The path ends in a
                    // NUL and is copied.
                    unsafe {
                        so_mac_install(Retained::as_ptr(&vm.0) as *mut c_void, ipsw.as_ptr())
                            as usize
                    }
                });
                *m.installing.lock().unwrap() = Some(handle);
                return Ok(());
            }
        }
        // SAFETY: the VM is used on its own queue, where this block runs.
        self.call("start", |vm, done| unsafe {
            vm.startWithCompletionHandler(done)
        })?;
        // The memory can be mapped only into a VM that is running.
        match &self.shm {
            Some(shm) => shm.map(),
            None => Ok(()),
        }
    }

    fn stop(&mut self) -> Result<(), PlatformError> {
        if matches!(self.state(), VmState::Stopped) {
            return Ok(());
        }
        // The USB controller ends with the VM, so the device in it is forgotten.
        if let Some(usb) = &self.usb {
            // SAFETY: the handle is this VM's own, and what the call changes is atomic.
            unsafe { so_usb_forget(usb.0) };
        }
        // SAFETY: the VM is used on its own queue, where this block runs.
        self.call("stop", |vm, done| unsafe {
            vm.stopWithCompletionHandler(done)
        })
    }

    fn pause(&mut self) -> Result<(), PlatformError> {
        // SAFETY: the VM is used on its own queue, where this block runs.
        self.call("pause", |vm, done| unsafe {
            vm.pauseWithCompletionHandler(done)
        })
    }

    fn resume(&mut self) -> Result<(), PlatformError> {
        // SAFETY: the VM is used on its own queue, where this block runs.
        self.call("resume", |vm, done| unsafe {
            vm.resumeWithCompletionHandler(done)
        })?;
        match &self.shm {
            // The display memory can be mapped only into a VM that runs, so after a restore it is
            // mapped here.
            Some(shm) if self.restored.swap(false, Ordering::SeqCst) => shm.map(),
            _ => Ok(()),
        }
    }

    fn machine(&self) -> Option<Vec<u8>> {
        self.machine.clone()
    }

    fn freezer(&self) -> Option<Arc<dyn Freezer>> {
        self.mac.is_none().then(|| {
            Arc::new(AppleFreezer {
                queue: self.queue.clone(),
                vm: OnQueue(self.vm.0.clone()),
                restored: self.restored.clone(),
            }) as Arc<dyn Freezer>
        })
    }

    fn state(&self) -> VmState {
        let vm = OnQueue(self.vm.0.clone());
        let s = on_queue(&self.queue, move || {
            let vm = vm;
            // SAFETY: the VM is used on its own queue, where this block runs.
            unsafe { vm.0.state() }
        });
        match s {
            VZVirtualMachineState::Running => VmState::Running,
            VZVirtualMachineState::Starting | VZVirtualMachineState::Restoring => VmState::Starting,
            VZVirtualMachineState::Paused | VZVirtualMachineState::Pausing => VmState::Paused,
            VZVirtualMachineState::Error => VmState::Failed,
            _ => VmState::Stopped,
        }
    }

    fn take_network_link(&mut self) -> Option<OwnedFd> {
        self.link.take()
    }

    fn sound_link(&mut self, which: SoundLink) -> Option<OwnedFd> {
        self.sound.as_ref()?.link(which)
    }

    /// Gives the running VM a USB device. `token` is the device as bytes, which the app got from
    /// macOS.
    fn take_device(&mut self, token: &[u8]) -> Result<(), PlatformError> {
        let Some(usb) = &self.usb else {
            return Err(PlatformError::Backend(
                "this Space has no socket for a device".into(),
            ));
        };
        if !matches!(self.state(), VmState::Running) {
            return Err(PlatformError::Backend("the Space is not running".into()));
        }
        let (usb, token) = (usb.clone(), token.to_vec());
        // SAFETY: the VM is used on its own queue, where this block runs. The block holds the USB
        // controller, and the token is copied.
        self.call("device", move |vm, done| unsafe {
            so_usb_take(
                vm as *const VZVirtualMachine as *mut c_void,
                usb.0,
                token.as_ptr(),
                token.len(),
                done,
            )
        })
    }

    /// Takes the USB device out of the VM. Succeeds if there is none.
    fn let_go(&mut self) -> Result<(), PlatformError> {
        let Some(usb) = &self.usb else { return Ok(()) };
        let usb = usb.clone();
        // SAFETY: the VM is used on its own queue, where this block runs. The block holds the USB
        // controller.
        self.call("device", move |vm, done| unsafe {
            so_usb_let_go(vm as *const VZVirtualMachine as *mut c_void, usb.0, done)
        })
    }

    fn holds_device(&self) -> bool {
        // A VM that has ended by itself holds no device, even if nothing reported that.
        self.state() == VmState::Running
            && self
                .usb
                .as_ref()
                // SAFETY: the handle is this VM's own, and what the call reads is atomic.
                .is_some_and(|usb| unsafe { so_usb_holds(usb.0) } == 1)
    }

    fn mac_identity(&self) -> Option<MacIdentity> {
        self.mac.as_ref().map(|m| m.identity.clone())
    }

    /// Returns how far the install has got. Fails if no install was started, or with Apple's reason
    /// if it failed.
    fn install_progress(&self) -> Result<InstallProgress, PlatformError> {
        let handle = self
            .mac
            .as_ref()
            .and_then(|m| *m.installing.lock().unwrap())
            .ok_or_else(|| PlatformError::Backend("not installing".into()))?;
        let (mut done, mut err) = (0i32, [0 as c_char; 512]);
        // SAFETY: the handle is released only with this VM, `done` has room for one number, and
        // `err` is passed with its own length.
        let fraction = unsafe {
            so_mac_install_progress(
                handle as *mut c_void,
                &mut done,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if fraction < 0.0 {
            return Err(PlatformError::Backend(text(&err)));
        }
        Ok(InstallProgress {
            fraction,
            done: done != 0,
        })
    }

    /// Asks macOS to shut down by itself, as the power button does. A Linux VM is stopped at once
    /// instead.
    fn request_stop(&mut self) -> Result<(), PlatformError> {
        if self.mac.is_none() {
            return self.stop();
        }
        let vm = OnQueue(self.vm.0.clone());
        let r = on_queue(&self.queue, move || {
            let vm = vm;
            let mut err = [0 as c_char; 512];
            // SAFETY: the VM is used on its own queue, where this block runs. `err` is passed with
            // its own length.
            let rc = unsafe {
                so_mac_request_stop(
                    Retained::as_ptr(&vm.0) as *mut c_void,
                    err.as_mut_ptr(),
                    err.len(),
                )
            };
            (rc == 0).then_some(()).ok_or_else(|| text(&err))
        });
        r.map_err(PlatformError::Backend)
    }

    /// Shows the window of a running macOS guest with the Space's name, symbol and colour, or
    /// changes them. A Linux VM has no window here.
    fn show(&mut self, look: &WindowLook) -> Result<(), PlatformError> {
        if self.mac.is_none() {
            return Err(PlatformError::Backend("no window of its own".into()));
        }
        if self.state() != VmState::Running {
            return Err(PlatformError::State(self.state()));
        }
        let c = |s: &str| {
            std::ffi::CString::new(s.replace('\0', ""))
                .map_err(|_| PlatformError::Backend("bad text".into()))
        };
        let shade = |c: [u8; 3]| c.map(|x| x as f64 / 255.0);
        let (name, symbol, note) = (c(&look.name)?, c(&look.symbol)?, c(&look.note)?);
        // SAFETY: the strings end in a NUL and each colour is three numbers, all copied before the
        // call returns. The block that shows the window, on the main queue, retains the VM.
        unsafe {
            // The colours are passed as numbers from 0 to 1.
            so_mac_show(
                Retained::as_ptr(&self.vm.0) as *mut c_void,
                name.as_ptr(),
                symbol.as_ptr(),
                shade(look.light).as_ptr(),
                shade(look.dark).as_ptr(),
                look.forgets as i32,
                note.as_ptr(),
                look.front as i32,
            )
        };
        Ok(())
    }

    fn connect(&mut self, port: u32) -> Result<Box<dyn Channel>, PlatformError> {
        Ok(Box::new(File::from(self.connect_fd(port)?)))
    }

    /// Opens a channel to the guest's vsock `port`. It tries again until [`CONNECT_WITHIN`] has
    /// passed, because the agent listens only once the guest has booted.
    fn connect_fd(&mut self, port: u32) -> Result<OwnedFd, PlatformError> {
        let deadline = Instant::now() + CONNECT_WITHIN;
        loop {
            let (tx, rx) = mpsc::channel::<Result<OwnedFd, String>>();
            let vm = OnQueue(self.vm.0.clone());
            self.queue.exec_async(move || {
                let vm = vm;
                // SAFETY: the VM is used on its own queue, where this block runs.
                let device = unsafe { vm.0.socketDevices() }
                    .firstObject()
                    .and_then(|d| d.downcast::<VZVirtioSocketDevice>().ok());
                let Some(device) = device else {
                    let _ = tx.send(Err("no vsock device".into()));
                    return;
                };
                let done = RcBlock::new(
                    move |conn: *mut VZVirtioSocketConnection, err: *mut NSError| {
                        // If nobody waits any more, the channel is dropped here, and its descriptor
                        // closes with it.
                        let _ = tx.send(if conn.is_null() {
                            // SAFETY: the error belongs to the framework, and lives as long as this
                            // block runs.
                            Err(unsafe { why(err) }
                                .unwrap_or_else(|| "no connection, and no reason given".into()))
                        } else {
                            // SAFETY: the connection is not null, and is open as long as this block
                            // runs.
                            copy_of(unsafe { (*conn).fileDescriptor() }).map_err(|e| e.to_string())
                        });
                    },
                );
                // SAFETY: the device is used on its VM's queue, where this block runs.
                unsafe { device.connectToPort_completionHandler(port, &done) };
            });
            match rx.recv_timeout(TRY_WITHIN) {
                Ok(Ok(fd)) => return Ok(fd),
                Ok(Err(e)) if Instant::now() > deadline => return Err(PlatformError::Backend(e)),
                Ok(Err(_)) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => return Err(PlatformError::Backend("vsock connect timed out".into())),
            }
        }
    }
}

/// Returns a copy of the descriptor `fd`, which no process started from here inherits. The
/// framework closes its own descriptor when it releases the connection.
fn copy_of(fd: std::os::fd::RawFd) -> std::io::Result<OwnedFd> {
    // SAFETY: the call takes only numbers, and returns an error for a closed descriptor.
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if copy < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the copy was just made, and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

impl Drop for AppleVm {
    fn drop(&mut self) {
        // A VM that did not stop may still use the display memory. The framework ends it some time
        // after the last reference has gone, but does not say when, so the memory is never
        // unmapped.
        if self.stop().is_err() {
            std::mem::forget(self.shm.take());
        }
    }
}

/// Returns the framework's description of `err`, or `None` if there was no error.
///
/// # Safety
///
/// `err` must be null or point to a live error.
unsafe fn why(err: *mut NSError) -> Option<String> {
    // SAFETY: the caller promises that `err` is null or live.
    unsafe { err.as_ref() }.map(|e| e.localizedDescription().to_string())
}

/// Returns whether this is the process's main thread.
fn on_main_thread() -> bool {
    // SAFETY: the call takes nothing, and only asks which thread this is.
    unsafe { libc::pthread_main_np() == 1 }
}

/// Runs `f` on `queue`, waits for it, and returns its result. It must not be called from that
/// queue.
fn on_queue<R: Send>(queue: &DispatchQueue, f: impl FnOnce() -> R + Send) -> R {
    let mut out = None;
    queue.exec_sync(|| out = Some(f()));
    out.expect("queue ran the block")
}

/// Runs AppKit on the main thread until the process ends. Only the process of a macOS guest does
/// this.
pub fn run_app() -> ! {
    assert!(on_main_thread());
    // SAFETY: the call takes nothing, and this is the main thread, as AppKit requires.
    unsafe { so_mac_app_run() };
    std::process::exit(0)
}

/// Connects AppKit to the window server. It must be called on the main thread, before the sandbox
/// is entered.
pub fn init_app() {
    assert!(on_main_thread());
    // SAFETY: the call takes nothing, and this is the main thread, as AppKit requires.
    unsafe { so_mac_app_init() }
}

// The same declarations as in `ffi.h`. What each function does is written above its definition in
// the `.m` files.
extern "C" {
    fn so_mac_latest(
        url: *mut c_char,
        url_len: usize,
        build: *mut c_char,
        build_len: usize,
        version: *mut c_char,
        version_len: usize,
        err: *mut c_char,
        err_len: usize,
    ) -> i32;
    fn so_mac_identity(
        ipsw: *const c_char,
        aux: *const c_char,
        hw: *mut *mut u8,
        hw_len: *mut usize,
        mid: *mut *mut u8,
        mid_len: *mut usize,
        min_cpus: *mut u32,
        min_memory: *mut u64,
        err: *mut c_char,
        err_len: usize,
    ) -> i32;
    fn so_mac_free(p: *mut c_void);
    fn so_mac_configure(
        config: *mut c_void,
        hw: *const u8,
        hw_len: usize,
        mid: *const u8,
        mid_len: usize,
        aux: *const c_char,
        display: i32,
        input: i32,
        err: *mut c_char,
        err_len: usize,
    ) -> i32;
    fn so_mac_install(vm: *mut c_void, ipsw: *const c_char) -> *mut c_void;
    fn so_mac_install_progress(
        handle: *mut c_void,
        done: *mut i32,
        err: *mut c_char,
        err_len: usize,
    ) -> f64;
    fn so_mac_install_release(handle: *mut c_void);
    fn so_mac_request_stop(vm: *mut c_void, err: *mut c_char, err_len: usize) -> i32;
    fn so_mac_show(
        vm: *mut c_void,
        space: *const c_char,
        symbol: *const c_char,
        light: *const f64,
        dark: *const f64,
        forgets: i32,
        note: *const c_char,
        front: i32,
    );
    fn so_mac_app_run();
    fn so_mac_app_init();

    fn so_usb_configure(config: *mut c_void);
    fn so_usb_new() -> *mut c_void;
    fn so_usb_release(handle: *mut c_void);
    fn so_usb_forget(handle: *mut c_void);
    fn so_usb_holds(handle: *mut c_void) -> i32;
    fn so_usb_take(
        vm: *mut c_void,
        handle: *mut c_void,
        token: *const u8,
        len: usize,
        done: &block2::DynBlock<dyn Fn(*mut NSError)>,
    );
    fn so_usb_let_go(
        vm: *mut c_void,
        handle: *mut c_void,
        done: &block2::DynBlock<dyn Fn(*mut NSError)>,
    );

    fn so_shm_attach(
        configuration: *mut c_void,
        memory: *mut c_void,
        size: u64,
        device_id: u16,
        err: *mut c_char,
        err_len: usize,
    ) -> *mut c_void;
    fn so_shm_map(handle: *mut c_void);
    fn so_shm_state(handle: *mut c_void, err: *mut c_char, err_len: usize) -> i32;
    fn so_shm_release(handle: *mut c_void);
}
