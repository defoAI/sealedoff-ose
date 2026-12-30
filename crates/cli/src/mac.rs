// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes, sets up and opens Mac Spaces: the command `mac`.
//!
//! A Mac Space is a whole macOS in one window. Setting one up downloads macOS from Apple, about 26
//! GB, and installs it.
//!
//! Where it fits:
//! - `main.rs` calls [`mac`] with the words after `mac`.
//! - The work is done by the engine (`crates/engine/src/macs.rs`). The app takes the same steps,
//!   but does not hold the engine while they run.

use crate::{Args, Done};
use sealedoff_engine::SpaceManager;

/// Runs one of the `mac` commands:
///
/// - `latest` names the newest macOS that this Mac can run.
/// - `create [name]` makes a Mac Space, still without macOS.
/// - `setup <space>` downloads and installs macOS, and prints how far it is.
/// - `open <space> [secs]` starts it, shows its window for that long (60 seconds by default), then
///   shuts it down and locks it. It prints how long starting and locking took.
/// - `size <space> <cpus> <memory-mb>` sets its processors and its memory.
pub fn mac(m: &mut SpaceManager, args: Args) -> Done {
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;
    match args.word(0) {
        Some("latest") => {
            let i = m.mac_images().latest()?;
            println!("macOS {} ({}): {}", i.version, i.build, i.url);
        }
        Some("create") => {
            let r = m.create_mac(args.word(1), None, None)?;
            println!("created {} ({}): set it up with `mac setup {}`", r.name, r.id, r.id);
        }
        Some("setup") => {
            let id = args.space()?.to_string();
            let steps = m.mac_setup_steps(&id)?;
            // Another thread prints how far the setup is, every five seconds and only if it
            // changed.
            let done = std::sync::Arc::new(AtomicBool::new(false));
            let printer = {
                let (steps, done) = (steps.clone(), done.clone());
                std::thread::spawn(move || {
                    let mut last = String::new();
                    while !done.load(std::sync::atomic::Ordering::SeqCst) {
                        let line = steps
                            .list()
                            .iter()
                            .filter(|s| s.state == sealedoff_engine::monitor::StepState::Running)
                            .map(|s| match s.key {
                                "install" => format!("install {:.0}%", s.done as f64 / 10.0),
                                k => format!("{k} {} of {} MB", s.done >> 20, s.total >> 20),
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        if line != last && !line.is_empty() {
                            eprintln!("{line}");
                            last = line;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(5));
                    }
                })
            };
            // The setup itself takes this thread until it ends.
            let t0 = Instant::now();
            let r = m.set_up_mac(&id, steps, &AtomicBool::new(false));
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = printer.join();
            r?;
            let rec = m.space(&id).and_then(|r| r.mac.clone()).ok_or("no Mac")?;
            println!(
                "{id}: set up with macOS {} in {:.0} s; its disk takes {} MB on this Mac",
                rec.macos.unwrap_or_default(),
                t0.elapsed().as_secs_f64(),
                m.volume_bytes(&id) >> 20
            );
        }
        #[cfg(target_os = "macos")]
        Some("open") => {
            let id = args.space()?.to_string();
            let secs: u64 = args.word(2).unwrap_or("60").parse()?;
            let t0 = Instant::now();
            m.start(&id)?;
            let started = t0.elapsed();
            let r = m.space(&id).cloned().ok_or("no such Space")?;
            let strings = sealedoff_desktop_macos::Strings::load();
            let look = sealedoff_desktop_macos::Frame::of(&r).mac_look(&strings, true);
            m.show_mac(&id, &look)?;
            println!("{id}: started in {:.1} s; its window is open for {secs} s", started.as_secs_f64());
            // The Space's window is drawn by its VM's process, so this one only has to wait.
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let t1 = Instant::now();
            m.lock(&id)?;
            println!(
                "{id}: locked in {:.1} s (asked to shut down, then its key dropped); its disk takes {} MB",
                t1.elapsed().as_secs_f64(),
                m.volume_bytes(&id) >> 20
            );
        }
        Some("size") => {
            let id = args.space()?;
            let cpus: u32 = args.word(2).ok_or("how many CPUs?")?.parse()?;
            let memory: u64 = args.word(3).ok_or("how much memory (MB)?")?.parse()?;
            m.set_mac_size(id, cpus, memory)?;
        }
        _ => return Err("mac latest | create [name] | setup <space> | open <space> [secs] | size <space> <cpus> <memory-mb>".into()),
    }
    Ok(())
}
