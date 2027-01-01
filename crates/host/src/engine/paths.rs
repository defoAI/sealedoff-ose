// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds everything the app has to trust, and opens the engine with it: its own programs, the Space
//! image and the key that image must be signed with, the state folder, and the store of the Spaces'
//! keys.
//!
//! In a release all of these are in the signed bundle or in the user's Library, and nothing in the
//! environment changes that. Only a build with debug assertions looks in the checkout and at
//! `SEALEDOFF_*`.
//!
//! How it works:
//! - [`shipped`] finds a file in the app's bundle, and [`env_path`] lets a development build name
//!   another.
//! - [`open_engine`] makes sure that no other copy of the app has the folder open, and hands the
//!   engine its image, its key store and its helper programs.
//!
//! Where it fits:
//! - `mod.rs` calls [`open_engine`] once, at start. `control/` uses [`ask_tool`] to recognise the
//!   assistants' tool.
//! - `lib.rs` lists the `SEALEDOFF_*` variables of a development build.

use super::settings::load_settings;
use sealedoff_engine::{BaseConfig, SpaceManager};
use std::path::{Path, PathBuf};

/// Returns the checkout this build came from. A journey saves a picture there, beside its logs.
#[cfg(feature = "ui-test")]
pub(crate) fn repo_dir() -> PathBuf {
    repo()
}

/// Returns the checkout this build was made in. It is compiled into development builds only,
/// because the path names the Mac the build was made on.
#[cfg(debug_assertions)]
fn repo() -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::canonicalize(&p).unwrap_or(p)
}

/// Returns the path in the environment variable `name` if this is a development build and it is
/// set, or else `default`.
///
/// A release build never reads the variable: the image, the key that checks it, the VM program and
/// the state folder decide what the app trusts, and `launchctl setenv` must not be able to choose
/// them.
pub(super) fn env_path(name: &str, default: impl FnOnce() -> PathBuf) -> PathBuf {
    chosen_path(std::env::var_os(name), cfg!(debug_assertions), default)
}

/// Returns `from_env` if this is a development build (`dev`) and it is set, or else `default`. It
/// is separate from [`env_path`] so that a test can check both kinds of build.
pub(super) fn chosen_path(
    from_env: Option<std::ffi::OsString>,
    development: bool,
    default: impl FnOnce() -> PathBuf,
) -> PathBuf {
    from_env
        .filter(|_| development)
        .map(PathBuf::from)
        .unwrap_or_else(default)
}

/// Returns the path of `sealedoff-ask`, the tool assistants connect with, as this app ships it.
pub(crate) fn ask_tool() -> Result<PathBuf, String> {
    let built = if cfg!(debug_assertions) {
        "target/debug/sealedoff-ask"
    } else {
        "target/release/sealedoff-ask"
    };
    shipped("sealedoff-ask", built)
}

/// Returns the path of a file shipped inside the signed app (`Contents/Resources/<name>`).
///
/// A development build falls back to `in_repo` in the checkout it was built from. A release build
/// never does: without its bundled file it fails, because a path elsewhere could be written to by
/// others.
pub(super) fn shipped(name: &str, in_repo: &str) -> Result<PathBuf, String> {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources").join(name)))
        .filter(|p| p.exists());
    if let Some(p) = bundled {
        return Ok(p);
    }
    #[cfg(debug_assertions)]
    return Ok(repo().join(in_repo));
    #[cfg(not(debug_assertions))]
    {
        let _ = in_repo;
        Err(format!("this app is missing {name}: install it again"))
    }
}

/// Returns the base image and boot files from the signed image folder.
///
/// The hash expected of the base is the one in the manifest. The engine checks the manifest's
/// signature before anything boots.
pub(super) fn base_config(
    image_dir: &Path,
    key: &Path,
) -> Result<BaseConfig, Box<dyn std::error::Error>> {
    let manifest = sealedoff_image::Manifest::load(&image_dir.join("manifest.json"))?;
    let sha = |name: &str| -> Result<[u8; 32], Box<dyn std::error::Error>> {
        let hex = manifest
            .files
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.sha256.clone())
            .ok_or_else(|| match cfg!(debug_assertions) {
                true => format!(
                    "the image's manifest lists no {name}: run scripts/build-space-image.sh"
                ),
                false => format!("this app is missing {name}: install it again"),
            })?;
        let mut sha256 = [0u8; 32];
        for (i, b) in sha256.iter_mut().enumerate() {
            *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2).ok_or("bad hash")?, 16)?;
        }
        Ok(sha256)
    };
    Ok(BaseConfig {
        image: image_dir.join("base.img"),
        sha256: sha("base.img")?,
        kernel: image_dir.join("Image"),
        initramfs: image_dir.join("initramfs.cpio"),
        private_image: image_dir.join("private.img"),
        private_sha256: sha("private.img")?,
        trusted_image_key: Some(sealedoff_image::parse_public_key(
            &std::fs::read_to_string(key)?,
        )?),
    })
}

/// Returns the engine's state folder, which `SEALEDOFF_STATE` can change in a development build.
pub fn state_dir() -> PathBuf {
    env_path("SEALEDOFF_STATE", || {
        sealedoff_engine::home()
            .join("Library/Application Support")
            .join(STATE_FOLDER)
    })
}

/// The state folder's name in `~/Library/Application Support`.
///
/// A development build has a folder of its own, so that the installed app never opens its Spaces.
/// The name is not `SealedOff`, because versions up to 0.4.0 used that. This version can't open
/// what they made, and would mark such a folder as untrusted. Left alone, it still opens in the
/// version that made it.
pub(super) const STATE_FOLDER: &str = if cfg!(debug_assertions) {
    "SealedOff Spaces-dev"
} else {
    "SealedOff Spaces"
};

/// Returns the public key that the boot files are checked with: the shipped one, or in a
/// development build the one that `SEALEDOFF_IMAGE_KEY` names.
pub(crate) fn image_key_path() -> Result<PathBuf, String> {
    match env_path("SEALEDOFF_IMAGE_KEY", PathBuf::new) {
        p if p.as_os_str().is_empty() => shipped("image.pub", ".cache/keys/image.pub"),
        p => Ok(p),
    }
}

/// Returns the program that shows each app's windows, from this app's own signed bundle.
pub(super) fn window_app() -> Result<PathBuf, String> {
    let app = shipped(
        "SealedOff Window.app",
        "target/release/SealedOff Window.app",
    )?;
    Ok(app.join("Contents/MacOS/sealedoff-window"))
}

/// Opens the engine on the state folder. Returns the engine, whether its keys need Touch ID, and
/// the path of the folder.
///
/// If another copy of the app has the folder open, this process ends here.
pub(crate) fn open_engine() -> Result<(SpaceManager, bool, PathBuf), Box<dyn std::error::Error>> {
    let state = state_dir();
    let image = match env_path("SEALEDOFF_IMAGE", PathBuf::new) {
        p if p.as_os_str().is_empty() => shipped("space", ".cache/guest/space")?,
        p => p,
    };
    let key = image_key_path()?;
    let vmm = match env_path("SEALEDOFF_VMM", PathBuf::new) {
        p if p.as_os_str().is_empty() => shipped("sealedoff-vmm", "target/release/sealedoff-vmm")?,
        p => p,
    };
    std::fs::create_dir_all(&state).map_err(|e| format!("{}: {e}", state.display()))?;
    // The real path is needed: if the state folder is a symlink (to another disk, say), each VM
    // process must still reach it from its sandbox, which allows real paths only.
    let state = std::fs::canonicalize(&state)?;
    // If another copy of the app had this folder open too, both would write the same Spaces' disks.
    // The copy that runs comes to the front, and this one ends. A copy that is just quitting is
    // given five seconds.
    if !sealedoff_engine::only_one::hold(&state, std::time::Duration::from_secs(5))? {
        eprintln!("SealedOff: another copy has these Spaces open");
        sealedoff_platform_macos::other_copy_to_front();
        std::process::exit(0);
    }
    let image = std::fs::canonicalize(&image)?;
    let hypervisor = sealedoff_hypervisor::process::ProcessHypervisor {
        vmm,
        args: std::iter::once(state.join("logs").to_string_lossy().into_owned())
            .chain(sealedoff_desktop_macos::Strings::load().mac_arguments())
            .collect(),
        run_as: None,
        control_timeout: None,
    };
    let (keys, touch_id) = key_store(&state)?;
    eprintln!("SealedOff: state {}", state.display());
    // A development run can fetch packages through a cache on this Mac. This is not compiled into a
    // release app, so that one can never be pointed at another source of packages.
    #[cfg(feature = "dev-keys")]
    if let Some(port) = std::env::var("SEALEDOFF_MIRROR")
        .ok()
        .and_then(|p| p.parse().ok())
    {
        sealedoff_engine::templates::use_dev_mirror(port);
    }
    let base = base_config(&image, &key)?;
    // On a new Mac, Touch ID is asked for in the first run when the user presses for it, and not
    // here.
    let settings = load_settings(&state.join("app-settings.json"));
    let first = settings.onboarding.as_deref() != Some("done") && !state.join("first-run").exists();
    let open = match first {
        true => SpaceManager::open_asking_later,
        false => SpaceManager::open,
    };
    let mut m = open(&state, base, Box::new(hypervisor), keys)?;
    // Until the app connects, only the terms it handed to this very version before count.
    m.expect_terms(crate::shell::VERSION);
    // An engine that is opened again, with the app connected, keeps to the terms of that app.
    if let Some(t) = crate::terms::carried() {
        m.set_terms(t);
    }
    // These are the devices plugged into this Mac. If this copy of the app is not signed with
    // Apple's permission to take them, the panel says so and offers nothing.
    m.set_device_host(crate::journeys::devices());
    // Each Space's sound is played by a process of its own, which runs this program.
    m.set_sound_host(crate::journeys::heard(sealedoff_sound_macos::PlayHost {
        program: shipped("sealedoff-play", "target/release/sealedoff-play")?,
    }));
    // Each Space's network is carried by a process of its own, which can do nothing else.
    m.set_net_host(std::sync::Arc::new(sealedoff_net_keeper::Program {
        path: shipped("sealedoff-net", "target/release/sealedoff-net")?,
        memory: |pid| sealedoff_hypervisor::usage::process_usage(pid).map(|u| u.resident),
    }));
    m.output_is(crate::output::now());
    // The encrypted volumes that a pause is written to. Without them nothing can be paused.
    m.set_sealed_volumes(std::sync::Arc::new(
        sealedoff_platform_macos::volumes::DiskImages,
    ));
    // The apps in Spaces are told this language, region and time zone, unless a Space has its own.
    let (tag, region, zone) = sealedoff_platform_macos::language::own();
    m.set_own_language(tag, &region, zone.as_deref());
    Ok((m, touch_id, state))
}

/// The store that holds the Spaces' keys.
pub(super) type Keys = Box<dyn sealedoff_hypervisor::KeyStore>;

/// Opens the key store that holds the Spaces' keys, and returns whether it asks for Touch ID. This
/// is the Secure Enclave.
///
/// The development store keeps what unlocks the keys next to them, so it protects nothing. It is
/// compiled in only with the feature `dev-keys` (the scripts, the journeys), which a release
/// build refuses. Such a build uses it unless `SEALEDOFF_KEYS=se` is set, so that automated runs
/// need no finger.
pub(super) fn key_store(state: &Path) -> Result<(Keys, bool), sealedoff_hypervisor::PlatformError> {
    #[cfg(feature = "dev-keys")]
    if std::env::var("SEALEDOFF_KEYS").ok().as_deref() != Some("se") {
        let keys = sealedoff_engine::devkeys::DevKeyStore::open(state)?;
        return Ok((Box::new(keys), false));
    }
    let keys = sealedoff_keys_apple::SecureEnclaveKeyStore::open(state, true)?;
    Ok((Box::new(keys), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state folder is never the one that versions up to 0.4.0 used.
    #[test]
    fn the_state_folder_is_not_the_one_earlier_versions_used() {
        assert!(!["SealedOff", "SealedOff-dev"].contains(&STATE_FOLDER));
    }

    /// The environment can choose paths only in a development build.
    #[test]
    fn a_release_build_ignores_paths_from_the_environment() {
        let default = || PathBuf::from("/shipped");
        let evil = Some(std::ffi::OsString::from("/tmp/evil"));
        assert_eq!(
            chosen_path(evil.clone(), false, default),
            PathBuf::from("/shipped")
        );
        assert_eq!(chosen_path(evil, true, default), PathBuf::from("/tmp/evil"));
        assert_eq!(chosen_path(None, true, default), PathBuf::from("/shipped"));
    }
}
