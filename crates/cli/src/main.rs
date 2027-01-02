// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs SealedOff's engine from a terminal, for developers: the tool `sealedoff-dev`.
//!
//! The app and this tool share the engine. Here a developer chooses by hand what the app fixes:
//! whether the VMs are real, where the keys are kept and which image boots. The tool also has
//! checks that need a real VM. It is never shipped.
//!
//! How it works:
//! 1. [`main`] reads the options, which may stand anywhere among the words, and keeps the rest as
//!    the command.
//! 2. [`open`] opens the state folder named by `--state`, with the backend, the keys and the image
//!    that the options name.
//!    The engine then waits for the terms to be agreed to, which `terms.rs` asks for.
//! 3. [`run`] calls the function of the command. Each run is an engine of its own, which ends with
//!    the command.
//!
//! The files, each with the commands of one subject:
//! - `spaces.rs`: a Space's life and settings, and personas.
//! - `templates.rs`: templates, apps and kits.
//! - `network.rs`: how a Space reaches the internet, and checks of it. `vpn.rs`: a VPN against a
//!   test server.
//! - `firewall.rs`: the firewall's rules, trying a connection, and capturing traffic.
//! - `file.rs`: Space files. `mac.rs`: Mac Spaces. `startup.rs`: a Space's start-up script.
//! - `show.rs`: one Space's windows. `desktop.rs`: several Spaces with pastes between them.
//! - `guest.rs`: checks of a Space's agent, compositor and memory. `sound.rs`: what a Space plays,
//!   measured.
//! - `terms.rs`: the terms, asked for before any other command.
//! - `help.rs`: the list of commands that `help` prints.
//!
//! Where it fits:
//! - `scripts/sealedoff-dev.sh` builds, signs and starts this tool. Only a signed one can start a
//!   real VM, because macOS asks for the virtualization entitlement.
//! - `docs/development.md` shows the commands in use, and `scripts/space-files-test.sh` is a test
//!   made of them.

#[cfg(target_os = "macos")]
mod desktop;
mod file;
mod firewall;
mod guest;
mod help;
mod mac;
mod network;
mod pause;
#[cfg(target_os = "macos")]
mod show;
#[cfg(target_os = "macos")]
mod sound;
mod spaces;
mod startup;
mod templates;
mod terms;
mod vpn;

use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::{BaseConfig, SpaceManager};
use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_hypervisor::Hypervisor;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Any error of a command. Its text is what the developer reads.
type Error = Box<dyn std::error::Error>;
/// What a command returns when it has only printed something.
type Done = Result<(), Error>;

/// Reads the command line, runs the command and turns its outcome into an exit code: 0 for success,
/// 2 when `--state` is missing, 1 for a failure. `file` has codes of its own ([`file::Ended`]).
fn main() -> ExitCode {
    // The options are taken out from wherever they stand; what is left is the command and its
    // words.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = Opts::default();
    let mut rest = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--state" => opts.state = it.next().map(PathBuf::from),
            "--backend" => opts.backend = it.next().unwrap_or_default(),
            "--kernel" => opts.kernel = it.next().map(PathBuf::from),
            "--initramfs" => opts.initramfs = it.next().map(PathBuf::from),
            "--keys" => opts.keys = it.next().unwrap_or_default(),
            "--vmm" => opts.vmm = it.next().map(PathBuf::from),
            "--image-key" => opts.image_key = it.next().map(PathBuf::from),
            "--base" => opts.base = it.next().map(PathBuf::from),
            "--old-home" => opts.old_home = true,
            "--free-from" => opts.free_from = it.next().map(PathBuf::from),
            _ => rest.push(a),
        }
    }
    if matches!(
        rest.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        print!("{}", help::text());
        return ExitCode::SUCCESS;
    }
    let Some(state) = opts.state.clone() else {
        eprint!("{}", help::text());
        return ExitCode::from(2);
    };
    // Some `file` commands need no Space, and are answered before the state folder is made.
    if rest.first().is_some_and(|c| c == "file") {
        if let Some(code) = file::early(&rest[1..]) {
            return ExitCode::from(code);
        }
    }
    // The development log goes to .cache/logs/cli.log, together with what the guests write to their
    // consoles.
    sealedoff_devlog::start("cli");
    sealedoff_devlog::follow_consoles(&state.join("logs"));
    let out = match run(&state, &opts, &rest) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let code = e.downcast_ref::<file::Ended>().map_or(1, |e| e.code);
            let says = e.to_string();
            // The text is empty when the outcome was already printed as JSON.
            if !says.is_empty() {
                eprintln!("SealedOff: {says}");
            }
            ExitCode::from(code)
        }
    };
    sealedoff_devlog::finish();
    out
}

/// The options, which choose the engine that the command runs on.
#[derive(Default)]
struct Opts {
    /// The state folder. Every command but `help` and parts of `file` needs one.
    state: Option<PathBuf>,
    /// Which VMs to use: see [`hypervisor`].
    backend: String,
    /// The Linux kernel that a VM boots.
    kernel: Option<PathBuf>,
    /// The initramfs that a VM boots.
    initramfs: Option<PathBuf>,
    /// Where the keys are kept: see [`keystore`].
    keys: String,
    /// Another program for the VM's process, such as a sandbox wrapper, instead of the
    /// `sealedoff-vmm` next to this one.
    vmm: Option<PathBuf>,
    /// The public key that images are checked with. With it, only an image that matches its signed
    /// manifest boots.
    image_key: Option<PathBuf>,
    /// The shared, read-only base image, which is a root filesystem. Without it, an empty stand-in
    /// is used.
    base: Option<PathBuf>,
    /// Leaves a home at the size it has, as an older version did.
    old_home: bool,
    /// A file with a number of bytes, which count as what the Mac has free. It is read each time.
    free_from: Option<PathBuf>,
}

/// The file of `--free-from`.
static FREE_FROM: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Returns the key store that `--keys` names.
///
/// - `dev`, the default: keys that are only disguised with XOR and protect nothing.
/// - `se`: the Secure Enclave, with Touch ID each time a key is unwrapped.
/// - `se-test`: the Secure Enclave without Touch ID, for automated runs.
fn keystore(opts: &Opts, state: &Path) -> Result<Box<dyn sealedoff_hypervisor::KeyStore>, Error> {
    match opts.keys.as_str() {
        "" | "dev" => Ok(Box::new(DevKeyStore::open(state)?)),
        #[cfg(target_os = "macos")]
        "se" => Ok(Box::new(sealedoff_keys_apple::SecureEnclaveKeyStore::open(
            state, true,
        )?)),
        #[cfg(target_os = "macos")]
        "se-test" => Ok(Box::new(sealedoff_keys_apple::SecureEnclaveKeyStore::open(
            state, false,
        )?)),
        other => Err(format!("keys {other:?}: dev, se or se-test").into()),
    }
}

/// Returns the VM backend that `--backend` names.
///
/// - `fake`, the default: no VM at all.
/// - `apple`: Apple's Virtualization.framework in this process.
/// - `apple-vmm`: the same, with a `sealedoff-vmm` process for each VM, as in the app.
fn hypervisor(opts: &Opts, state: &Path) -> Result<Box<dyn Hypervisor>, Error> {
    match opts.backend.as_str() {
        "" | "fake" => Ok(Box::new(FakeHypervisor::default())),
        #[cfg(target_os = "macos")]
        "apple" => Ok(Box::new(sealedoff_hv_apple::AppleHypervisor {
            log_dir: state.join("logs"),
        })),
        // Each Space's VM runs in a process of its own (VM-1), whose program is next to this one.
        #[cfg(target_os = "macos")]
        "apple-vmm" => Ok(Box::new(sealedoff_hypervisor::process::ProcessHypervisor {
            vmm: match &opts.vmm {
                Some(p) => p.clone(),
                None => std::env::current_exe()?.with_file_name("sealedoff-vmm"),
            },
            args: vec![state.join("logs").to_string_lossy().into_owned()],
            // When this tool runs as root, each VM process runs as the account of its Space, and
            // gets its console log handed to that account first.
            control_timeout: None,
            run_as: sealedoff_engine::accounts::running_as_root().then(|| {
                let logs = state.join("logs");
                let f: sealedoff_hypervisor::process::RunAs = Box::new(move |spec| {
                    // An appliance runs as the account of the Space it belongs to.
                    let acct = sealedoff_engine::accounts::lookup(
                        sealedoff_engine::accounts::space_of(&spec.space),
                    )?;
                    let log = logs.join(format!("{}.console.log", spec.space));
                    // A VM runs without its log too, so a failure here is ignored.
                    let _ = std::fs::create_dir_all(&logs);
                    let _ = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&log);
                    let _ = std::os::unix::fs::chown(&log, Some(acct.0), Some(acct.1));
                    Some(acct)
                });
                f
            }),
        })),
        other => Err(format!("backend {other:?}: fake, apple or apple-vmm").into()),
    }
}

/// Returns stand-ins for the base image and for the empty image that each Space's own disk starts
/// from: 8 MiB of zeros each, made in `dir` at the first use. They are enough for the fake backend.
fn base(dir: &Path) -> std::io::Result<BaseConfig> {
    std::fs::create_dir_all(dir)?;
    let stand_in = |name: &str| -> std::io::Result<(PathBuf, [u8; 32])> {
        let image = dir.join(name);
        if !image.exists() {
            std::fs::write(&image, vec![0u8; 8 << 20])?;
        }
        Ok((image.clone(), Sha256::digest(std::fs::read(&image)?).into()))
    };
    let (image, sha256) = stand_in("base.img")?;
    let (private_image, private_sha256) = stand_in("private.img")?;
    Ok(BaseConfig {
        image,
        sha256,
        kernel: dir.join("Image"),
        initramfs: dir.join("initramfs.cpio"),
        private_image,
        private_sha256,
        trusted_image_key: None,
    })
}

/// Returns the SHA-256 that the file `image` must have.
///
/// With `signed`, it comes from the `manifest.json` beside the image, whose signature the engine
/// checks. Otherwise, or if the manifest does not name the image, it is computed from the file
/// itself.
fn expected_sha(image: &Path, signed: bool) -> Result<[u8; 32], Error> {
    let named = image
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let from_manifest = image
        .parent()
        .and_then(|d| sealedoff_image::Manifest::load(&d.join("manifest.json")).ok())
        .and_then(|m| {
            m.files
                .iter()
                .find(|f| f.name == named)
                .map(|f| f.sha256.clone())
        });
    let mut sha = [0u8; 32];
    if let (Some(hex), true) = (from_manifest, signed) {
        for (i, b) in sha.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)?;
        }
    } else {
        let mut hasher = Sha256::new();
        std::io::copy(&mut std::fs::File::open(image)?, &mut hasher)?;
        sha = hasher.finalize().into();
    }
    Ok(sha)
}

/// Opens the engine on the state folder `state`, with the backend, the keys and the image that the
/// options name.
///
/// Fails if another SealedOff has the folder open, because two engines would overwrite each other's
/// records.
fn open(state: &Path, opts: &Opts) -> Result<SpaceManager, Error> {
    let mut base = base(state)?;
    if let Some(b) = &opts.base {
        base.image = std::fs::canonicalize(b)?;
        base.sha256 = expected_sha(&base.image, opts.image_key.is_some())?;
        // The empty image for each Space's own disk is next to the base.
        let private = base.image.with_file_name("private.img");
        if private.exists() {
            base.private_sha256 = expected_sha(&private, opts.image_key.is_some())?;
            base.private_image = private;
        }
    }
    // The paths are made absolute, because a VM process starts in `/`.
    if let Some(k) = &opts.kernel {
        base.kernel = std::fs::canonicalize(k)?;
    }
    if let Some(i) = &opts.initramfs {
        base.initramfs = std::fs::canonicalize(i)?;
    }
    if let Some(k) = &opts.image_key {
        base.trusted_image_key = Some(sealedoff_image::parse_public_key(
            &std::fs::read_to_string(k)?,
        )?);
    } else if !matches!(opts.backend.as_str(), "" | "fake") {
        // The app never boots unsigned files. This tool can, and says so each time.
        eprintln!(
            "SealedOff: no --image-key: real VMs boot files no signature checks (development only)"
        );
    }
    // `SEALEDOFF_MIRROR=<port>` makes the builder VMs fetch their packages through a cache on this
    // Mac (`scripts/dev-mirror.py`, which `scripts/sealedoff-dev.sh` starts).
    if let Some(port) = std::env::var("SEALEDOFF_MIRROR")
        .ok()
        .and_then(|p| p.parse().ok())
    {
        sealedoff_engine::templates::use_dev_mirror(port);
    }
    // Only one engine may have the folder open; one that is just ending gets a second to do so.
    std::fs::create_dir_all(state)?;
    if !sealedoff_engine::only_one::hold(state, std::time::Duration::from_secs(1))? {
        return Err("another SealedOff has this state open".into());
    }
    let mut m = SpaceManager::open(
        state,
        base,
        hypervisor(opts, state)?,
        keystore(opts, state)?,
    )?;
    // The program that carries a Space's network lies beside this one.
    m.set_net_host(std::sync::Arc::new(sealedoff_net_keeper::Program {
        path: std::env::current_exe()?.with_file_name("sealedoff-net"),
        memory: |pid| sealedoff_hypervisor::usage::process_usage(pid).map(|u| u.resident),
    }));
    m.set_terms(terms::own()?);
    if let Some(file) = opts.free_from.clone() {
        let _ = FREE_FROM.set(file);
        m.set_free_room(|_| {
            let text = std::fs::read_to_string(FREE_FROM.get()?).ok()?;
            text.trim().parse().ok()
        });
    }
    if opts.old_home {
        m.set_home_size(|_| 0);
    }
    // The Spaces follow the Mac's language, region and time zone, as in the app.
    #[cfg(target_os = "macos")]
    {
        let (tag, region, zone) = sealedoff_platform_macos::language::own();
        m.set_own_language(tag, &region, zone.as_deref());
        // Without this no Space can be paused.
        m.set_sealed_volumes(std::sync::Arc::new(
            sealedoff_platform_macos::volumes::DiskImages,
        ));
    }
    Ok(m)
}

/// The words of a command line without its options: the command, then what follows it.
#[derive(Clone, Copy)]
struct Args<'a>(&'a [String]);

impl<'a> Args<'a> {
    /// Returns the word at `i`. The command itself is word 0.
    fn word(self, i: usize) -> Option<&'a str> {
        self.0.get(i).map(String::as_str)
    }

    /// Returns the Space that the command is about, which is the word after the command.
    fn space(self) -> Result<&'a str, Error> {
        Ok(self.word(1).ok_or("which Space?")?)
    }

    /// Returns the words from `i` on, or none if there are fewer.
    fn rest(self, i: usize) -> &'a [String] {
        self.0.get(i..).unwrap_or_default()
    }
}

/// Opens the engine and runs the command that `args` begins with, once the terms are agreed to.
///
/// A test in `help.rs` reads this function's text and checks that `help` lists the same commands.
fn run(state: &Path, opts: &Opts, args: &[String]) -> Done {
    let mut m = open(state, opts)?;
    let args = Args(args);
    if args.word(0) != Some("terms") {
        terms::ask(&mut m)?;
    }
    // `desktop` shares the engine between threads, so it takes it whole; the others borrow it.
    #[cfg(target_os = "macos")]
    if args.word(0) == Some("desktop") {
        return desktop::run(m, args.rest(1));
    }
    let m = &mut m;
    match args.word(0) {
        Some("terms") => terms::terms(m, args),
        Some("create") => spaces::create(m, args),
        Some("list") => spaces::list(m),
        Some("size") => spaces::size(m, args),
        Some("language") => spaces::language(m, args),
        Some("memory-check") => guest::memory_check(m, args),
        Some("start") => Ok(m.start(args.space()?)?),
        Some("lock") => Ok(m.lock(args.space()?)?),
        Some("pause") => pause::pause(m, args),
        Some("pause-check") => pause::check(m, state, args),
        Some("lock-all") => Ok(m.lock_all()?),
        Some("delete") => Ok(m.delete(args.space()?)?),
        Some("look") => spaces::look(m, args),
        Some("ping") => guest::ping(m, args),
        #[cfg(target_os = "macos")]
        Some("guard") => guest::guard(m),
        Some("windows") => guest::windows(m, args),
        #[cfg(target_os = "macos")]
        Some("show") => show::show(m, args),
        Some("file") => file::run(m, state, opts.backend.starts_with("apple"), args.rest(1)),
        Some("mac") => mac::mac(m, Args(args.rest(1))),
        Some("template") => templates::template(m, Args(args.rest(1))),
        Some("devices") => spaces::devices(m, args),
        Some("sound") => spaces::sound(m, args),
        #[cfg(target_os = "macos")]
        Some("sound-check") => sound::check(m, args.space()?, args.word(2), args.word(3)),
        Some("project") => spaces::project(m, state, args),
        Some("room") => guest::room(m, args),
        Some("sites") => spaces::sites(m, args),
        Some("internet") => network::internet(m, args),
        Some("pihole-verify") => network::pihole_verify(m, args),
        Some("net") => network::net(m, args),
        Some("net-verify") => network::net_verify(m, args),
        Some("vpn-test") => vpn::vpn_test(m, args),
        Some("net-probe") => network::net_probe(m, args),
        Some("first-run") => spaces::first_run(m),
        Some("startup") => startup::startup(m, args),
        Some("firewall") => firewall::firewall(m, args),
        Some("firewall-verify") => firewall::verify(m, args),
        Some("try") => firewall::try_space(m, args),
        Some("capture") => firewall::capture(m, args),
        Some("block") => network::block(m, args),
        Some("unblock") => network::unblock(m, args),
        Some("connections") => network::connections(m, args),
        Some("space-template") => templates::space_template(m, args),
        Some("save-apps") => templates::save_apps(m, args),
        Some("apps") => templates::apps(m, args),
        Some("personas") => spaces::personas(m),
        Some("persona") => spaces::persona(m, args),
        Some("persona-sites") => spaces::persona_sites(m, args),
        Some("persona-site") => spaces::persona_site(m, args),
        Some("kits") => templates::kits(m),
        Some("kit" | "kit-remove") if !opts.backend.starts_with("apple") => Err(
            "a kit is built inside a real VM: give --backend apple-vmm (`help` has the flags)"
                .into(),
        ),
        Some("kit") => templates::kit(m, args),
        Some("kit-remove") => templates::kit_remove(m, args),
        Some("services") => guest::services(m, args),
        Some("tools") => templates::tools(m, args),
        Some("save-as-template") => templates::save_as_template(m, args),
        Some("start-from") => templates::start_from(m, args),
        Some("clone") => templates::clone(m, args),
        Some("without-asking") => spaces::without_asking(m, args),
        Some("go-back") => spaces::go_back(m, args),
        Some("app") => templates::app(m, args),
        Some("demo") => spaces::demo(m),
        Some(other) => Err(format!("no command {other}: `help` lists them").into()),
        None => Err("which command? `help` lists them".into()),
    }
}
