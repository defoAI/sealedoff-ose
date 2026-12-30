// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Records what a Space plays and measures it: the command `sound-check`, and `desktop
//! --page-sound`.
//!
//! The recorder takes the place of the program that plays a Space's sound on the Mac. So it gets
//! exactly the samples that leave the Space, and a test needs nobody to listen.
//!
//! Where it fits:
//! - `main.rs` calls [`check`]. `desktop.rs` uses [`recorder`] and [`report`] for a page that
//!   plays.
//! - The samples arrive in the messages of `crates/sound/src/link.rs`. The real player is
//!   `crates/sound-macos`.

use sealedoff_engine::SpaceManager;
use sealedoff_hypervisor::{Loudness, PlatformError, Player, SoundHost};
use std::sync::{Arc, Mutex};

/// What was recorded: the samples of each message, left and right in turn, and when it came.
pub type Heard = Arc<Mutex<Vec<(std::time::Instant, Vec<i16>)>>>;
/// A sound host that records what it is given. If it has a second host, it also hands everything on
/// to that one.
struct Recorder(Heard, Option<Arc<dyn SoundHost>>);
/// The player that the engine holds while a [`Recorder`] records, with the real player behind it if
/// there is one.
struct Recording(Option<Box<dyn Player>>);
impl Player for Recording {
    /// Ignores the loudness: what is recorded does not depend on it.
    fn set(&mut self, _: Loudness) {}
    /// Returns whether the real player still runs. Without one, the recording always counts as
    /// running.
    fn alive(&mut self) -> bool {
        self.0.as_mut().is_none_or(|p| p.alive())
    }
}
/// The loudness at which the real player runs in a test: on, but too quiet for anybody to hear.
const UNHEARD: Loudness = Loudness {
    on: true,
    volume: 1,
    output: 0,
};
impl SoundHost for Recorder {
    /// Starts a thread that records what arrives on `link`, until the Space closes it.
    fn play(
        &self,
        link: std::os::fd::OwnedFd,
        _: Loudness,
    ) -> Result<Box<dyn Player>, PlatformError> {
        let heard = self.0.clone();
        let (mut on, mut player) = (None, None);
        // The real player gets a link of its own, on which each message is repeated.
        if let Some(host) = &self.1 {
            let (ours, theirs) = std::os::unix::net::UnixDatagram::pair()
                .map_err(|e| PlatformError::Backend(e.to_string()))?;
            player = Some(host.play(theirs.into(), UNHEARD)?);
            on = Some(ours);
        }
        std::thread::spawn(move || {
            use sealedoff_sound::link::{Reader, MAX_FRAMES, MAX_MESSAGE};
            let link = std::os::unix::net::UnixDatagram::from(link);
            let (mut r, mut b) = (Reader::new(MAX_FRAMES), [0u8; MAX_MESSAGE + 1]);
            while let Ok(n @ 1..) = link.recv(&mut b) {
                if r.push(&b[..n]).is_err() {
                    eprintln!("the link carried rubbish");
                    return;
                }
                if let Some(on) = &on {
                    // The message also goes to the real player. If that fails, the recording is
                    // still complete.
                    let _ = on.send(&b[..n]);
                }
                let mut s = vec![0i16; r.len() * 2];
                r.take(&mut s);
                heard.lock().unwrap().push((std::time::Instant::now(), s));
            }
        });
        Ok(Box::new(Recording(player)))
    }
}

/// Returns a sound host that records everything, and the recording. What it records is also played
/// on `through`, if given, too quiet to hear.
pub fn recorder(through: Option<Arc<dyn SoundHost>>) -> (Arc<dyn SoundHost>, Heard) {
    let heard = Heard::default();
    (Arc::new(Recorder(heard.clone(), through)), heard)
}

/// Has an app in Space `id` play a tone, and measures the tone as it leaves the Space's sound card:
/// `sound-check <space> [secs] [aloud]`.
///
/// With `aloud` the tone is played on the Mac instead, at a fifth of the full volume, and nothing
/// is measured.
#[cfg(target_os = "macos")]
pub fn check(
    m: &mut SpaceManager,
    id: &str,
    seconds: Option<&str>,
    aloud: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (host, heard) = recorder(None);
    let seconds: u64 = seconds.unwrap_or("8").parse()?;
    if aloud.is_some() {
        let program = std::env::current_exe()?.with_file_name("sealedoff-play");
        m.set_sound_host(Arc::new(sealedoff_sound_macos::PlayHost { program }));
        m.set_sound(id, true)?;
        m.set_volume(id, 20)?;
    } else {
        m.set_sound_host(host);
    }
    // Each time the Space starts or stops playing or listening, that is printed.
    let t0 = std::time::Instant::now();
    m.on_sound(Arc::new(move |id| {
        println!("{:7.3} s  {id}: changed", t0.elapsed().as_secs_f64())
    }));
    m.start(id)?;
    let mut session = crate::guest::session(m, id)?;
    // The app plays with alsa-utils, which the Space's template must have (`template install <t>
    // alsa-utils`).
    let said = session.launch("dev.sealedoff.audio-check")?;
    println!("{said}");
    if said.starts_with("could not") {
        m.lock(id)?;
        return Err("nothing to measure".into());
    }
    // Once a second, a player that ended is started again, as in the app, and the state is printed.
    for _ in 0..seconds {
        std::thread::sleep(std::time::Duration::from_secs(1));
        m.tend_sound(std::time::Instant::now());
        println!(
            "{:7.3} s  {:?}",
            t0.elapsed().as_secs_f64(),
            m.sound_now(id)
        );
    }
    m.lock(id)?;
    report(&heard);
    Ok(())
}

/// Prints how long the recorded sound is and at which pace it came, and for each channel its pitch
/// and the silences inside it.
pub fn report(heard: &Heard) {
    let heard = heard.lock().unwrap();
    let all: Vec<i16> = heard.iter().flat_map(|(_, s)| s.iter().copied()).collect();
    if let (Some(first), Some(last)) = (heard.first(), heard.last()) {
        let took = last.0.duration_since(first.0).as_secs_f64();
        let peak = all.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        println!(
            "{} frames in {took:.3} s ({:.1} a second), peak {peak}",
            all.len() / 2,
            (all.len() / 2) as f64 / took
        );
        // A silence between the first and the last sound is a gap that no app asked for. It counts
        // from 48 frames, which is 1 ms. The pitch comes from how often the wave rises through
        // zero.
        for ch in 0..2 {
            let on = |i: &usize| all[2 * i + ch] != 0;
            let n = all.len() / 2;
            let (a, b) = ((0..n).find(on), (0..n).rev().find(on));
            if let (Some(a), Some(b)) = (a, b) {
                let (mut gaps, mut run) = (0, 0);
                let mut crossings = 0;
                for i in a..b {
                    run = if on(&i) { 0 } else { run + 1 };
                    if run == 48 {
                        gaps += 1;
                    }
                    if all[2 * i + ch] <= 0 && all[2 * (i + 1) + ch] > 0 {
                        crossings += 1;
                    }
                }
                println!(
                    "channel {ch}: sound for {:.3} s, {:.1} Hz, silences of 1 ms or more: {gaps}",
                    (b - a) as f64 / 48_000.0,
                    crossings as f64 * 48_000.0 / (b - a) as f64
                );
            }
        }
    }
}
