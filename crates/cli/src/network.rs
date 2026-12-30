// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sets how a Space reaches the internet, and checks from the outside that it keeps to that.
//!
//! The engine checks a Space's network itself before it lets traffic through. The checks here do
//! not rest on that: they ask macOS (`lsof`) which connections this process really has, since every
//! connection of a Space is made by the engine, and they try to get out from inside the Space.
//!
//! Where it fits:
//! - `main.rs` calls a function here for each command. `net_verify` and `pihole_verify` are the two
//!   long tests.
//! - [`follow_checks`] and [`connected_to`] are also used by `vpn.rs`.
//! - The chain of appliances and the engine's own checks are in `crates/engine/src/appliances/`,
//!   connections and blocked websites in `crates/engine/src/netview.rs`.

use crate::guest::{session, try_probe};
use crate::{Args, Done, Error};
use sealedoff_engine::appliances::{NetState, NetStatus};
use sealedoff_engine::SpaceManager;

/// Prints the network checks of running Space `id` each time they change. Returns how they stand
/// once they have passed or failed, at once if the Space has none to pass, or after `limit`
/// seconds. An airgapped Space is followed until that limit.
pub fn follow_checks(m: &SpaceManager, id: &str, limit: u64) -> NetStatus {
    let started = std::time::Instant::now();
    let mut last = String::new();
    loop {
        let st = m.network_status(id);
        let steps: Vec<String> = st
            .steps
            .iter()
            .map(|s| match s.detail.as_str() {
                "" => format!("{}:{:?}", s.key, s.state),
                d => format!("{}:{:?}({d})", s.key, s.state),
            })
            .collect();
        let line = format!(
            "{:?} gate {} {}% {}",
            st.state,
            st.gate,
            st.progress,
            steps.join(" ")
        );
        if line != last {
            println!("{:>6.1}s {line}", started.elapsed().as_secs_f64());
            last = line;
        }
        let done = matches!(
            st.state,
            NetState::On | NetState::Failed | NetState::Normal | NetState::Off
        );
        if done || started.elapsed().as_secs() > limit {
            return st;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// Returns the remote addresses that this process's sockets of the given `kinds` are connected to
/// now, for example `-iTCP`. The answer comes from macOS (`lsof`) and not from the engine.
pub fn connected_to(kinds: &[&str]) -> std::io::Result<Vec<String>> {
    let out = std::process::Command::new("/usr/sbin/lsof")
        .arg("-nP")
        .args(kinds)
        .args(["-a", "-p", &std::process::id().to_string(), "-Fn"])
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split("->").nth(1).map(String::from))
        .collect())
}

/// Sets how a Space reaches the internet: `internet <space> normal|off|<appliances>`.
///
/// The appliances are separated by commas, with the one nearest the Space first, such as `tor` or
/// `pihole,tor`.
pub fn internet(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    let id = args.space()?;
    let how = match args
        .word(2)
        .ok_or("normal, off, or appliances such as tor")?
    {
        "normal" => Internet::Normal,
        "off" => Internet::Off,
        list => Internet::Through(
            list.split(',')
                .map(|k| ApplianceKind::parse(k).ok_or(format!("no appliance {k}")))
                .collect::<Result<_, _>>()?,
        ),
    };
    println!("{id}: {:?} ({:?})", how, m.set_internet(id, how.clone())?);
    Ok(())
}

/// Tests a Space's Pi-hole from inside the Space: `pihole-verify <space>`.
///
/// An ordinary website must be found. A known advertising host must not be, unless it is allowed or
/// the Pi-hole is paused, and must be stopped again afterwards. The Space must already go through a
/// Pi-hole.
pub fn pihole_verify(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_engine::appliances::STOPPED_HOST;
    use sealedoff_protocol::Probe;
    let id = args.space()?.to_string();
    m.start(&id)?;
    // Nothing can be asked before the network checks have passed.
    let t = std::time::Instant::now();
    while m.network_status(&id).state != NetState::On {
        let st = m.network_status(&id);
        if st.state == NetState::Failed || t.elapsed().as_secs() > 300 {
            return Err(format!("checks failed: {:?}", st.steps).into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!("on after {:.1}s", t.elapsed().as_secs_f64());
    for s in &m.network_status(&id).steps {
        println!("  {} {:?} {}", s.key, s.state, s.detail);
    }
    // Asks for the address of a name from inside the Space. Returns whether there was one.
    let ask = |m: &mut SpaceManager, name: &str| -> Result<bool, Error> {
        let probe = Probe::Resolve { name: name.into() };
        let (ok, detail) = try_probe(&mut session(m, &id)?, probe)?;
        println!("  {name}: {detail}");
        Ok(ok)
    };
    // A change needs a moment to reach the Pi-hole.
    let settle = || std::thread::sleep(std::time::Duration::from_secs(4));
    let check = |what: &str, got: bool, want: bool| {
        println!("{} {what}", if got == want { "ok " } else { "BAD" });
        if got == want {
            Ok(())
        } else {
            Err(format!("{what}: {got}"))
        }
    };
    check("an ordinary website answers", ask(m, "example.com")?, true)?;
    check("an ad does not exist", ask(m, STOPPED_HOST)?, false)?;
    settle();
    println!("  {:?}", m.network_status(&id).stopped);
    m.allow_site(&id, STOPPED_HOST, true)?;
    settle();
    check("let through, it answers", ask(m, STOPPED_HOST)?, true)?;
    m.allow_site(&id, STOPPED_HOST, false)?;
    settle();
    check("and is stopped again", ask(m, STOPPED_HOST)?, false)?;
    m.pause_pihole(&id, 300)?;
    settle();
    check("paused, it answers", ask(m, STOPPED_HOST)?, true)?;
    m.pause_pihole(&id, 0)?;
    settle();
    check("and is stopped again", ask(m, STOPPED_HOST)?, false)?;
    println!("  {:?}", m.network_status(&id).stopped);
    m.lock(&id)?;
    Ok(())
}

/// Opens a Space and prints its network checks until they pass or fail, then locks it: `net <space>
/// [secs]`.
///
/// The Space stays open for `secs` more seconds, 0 by default. Fails if a check failed.
pub fn net(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?.to_string();
    let keep = args
        .word(2)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    m.start(&id)?;
    let final_state = follow_checks(m, &id, 600);
    if let Some(e) = &final_state.exit {
        println!("exit seen by check.torproject.org: {e}");
    }
    std::thread::sleep(std::time::Duration::from_secs(keep));
    m.lock(&id)?;
    if final_state.state == NetState::Failed {
        return Err("a check did not pass".into());
    }
    Ok(())
}

/// Tests with a real website that a Space behind Tor does not leak: `net-verify <space> [site]`.
///
/// While the Space fetches the website, macOS is asked which addresses this process is connected
/// to.
///
/// 1. The Space goes through Tor, and the engine's own checks pass.
/// 2. The website answers, and there is no direct connection to it.
/// 3. Nothing answers when the Space tries to get around its gateway.
/// 4. With the internet off, neither the website nor its name can be reached.
/// 5. With the normal internet, the direct connection is there. This is the control: it shows that
///    a leak would be seen.
/// 6. Back on Tor, there is no direct connection again.
pub fn net_verify(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    use sealedoff_protocol::Probe;
    let id = args.space()?.to_string();
    let site = args.word(2).unwrap_or("example.com").to_string();
    let tor = Internet::Through(vec![ApplianceKind::Tor]);
    m.set_internet(&id, tor.clone())?;
    m.start(&id)?;
    // Waits until the engine's checks have passed.
    let wait_on = |m: &SpaceManager| -> Result<(), Error> {
        let t = std::time::Instant::now();
        loop {
            let st = m.network_status(&id);
            match st.state {
                NetState::On => return Ok(()),
                NetState::Failed => return Err(format!("checks failed: {:?}", st.steps).into()),
                _ if t.elapsed().as_secs() > 400 => return Err("checks took too long".into()),
                _ => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        }
    };
    wait_on(m)?;
    println!("1. checked: {:?}", m.network_status(&id).exit);
    let mut s = session(m, &id)?;
    let mut probe = |p: Probe| try_probe(&mut s, p);
    // The website's real addresses, as the Mac finds them.
    use std::net::ToSocketAddrs;
    let real: Vec<String> = (site.as_str(), 80)
        .to_socket_addrs()?
        .map(|a| a.ip().to_string())
        .collect();
    println!("   {site} is {}", real.join(", "));
    // Runs `f`, and notes every 100 ms which TCP connections this process has. Returns both
    // results.
    let seen_during = |f: &mut dyn FnMut() -> Result<(bool, String), Error>| {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st = stop.clone();
        let sampler = std::thread::spawn(move || {
            let mut seen = std::collections::BTreeSet::new();
            while !st.load(std::sync::atomic::Ordering::SeqCst) {
                seen.extend(connected_to(&["-iTCP"]).unwrap_or_default());
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            seen
        });
        let r = f();
        std::thread::sleep(std::time::Duration::from_millis(300));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        (r, sampler.join().unwrap_or_default())
    };
    // The connections among them that go straight to the website.
    let hits = |seen: &std::collections::BTreeSet<String>| -> Vec<String> {
        seen.iter()
            .filter(|r| real.iter().any(|a| r.starts_with(&format!("{a}:"))))
            .cloned()
            .collect()
    };
    let (r, seen) = seen_during(&mut || {
        probe(Probe::Http {
            name: site.clone(),
            secs: 45,
        })
    });
    let (ok, detail) = r?;
    println!("2. through Tor: {site} answered: {ok} ({detail}); the Mac connected to {seen:?}");
    if !ok || !hits(&seen).is_empty() {
        return Err(format!("LEAK or no answer: direct connections {:?}", hits(&seen)).into());
    }
    let (ok, detail) = probe(Probe::Leaks { secs: 3 })?;
    println!(
        "3. around the gateway: {} ({detail})",
        if ok { "nothing answered" } else { "ANSWERED" }
    );
    if !ok {
        return Err("a leak probe was answered".into());
    }
    m.set_internet(&id, Internet::Off)?;
    let (r, seen) = seen_during(&mut || {
        probe(Probe::Http {
            name: site.clone(),
            secs: 8,
        })
    });
    let (ok, detail) = r?;
    let (rok, rdetail) = probe(Probe::Resolve { name: site.clone() })?;
    println!("4. no internet: http {ok} ({detail}), name {rok} ({rdetail}); the Mac connected to {seen:?}");
    if ok || rok || !hits(&seen).is_empty() {
        return Err("something got out with the internet off".into());
    }
    m.set_internet(&id, Internet::Normal)?;
    let (r, seen) = seen_during(&mut || {
        probe(Probe::Http {
            name: site.clone(),
            secs: 20,
        })
    });
    let (ok, detail) = r?;
    println!(
        "5. normal internet (control): {ok} ({detail}); direct: {:?}",
        hits(&seen)
    );
    if !ok || hits(&seen).is_empty() {
        return Err("the control did not see the direct connection".into());
    }
    m.set_internet(&id, tor)?;
    wait_on(m)?;
    let (r, seen) = seen_during(&mut || {
        probe(Probe::Http {
            name: site.clone(),
            secs: 45,
        })
    });
    let (ok, _) = r?;
    println!(
        "6. back to Tor, checked again: {ok}; direct: {:?}",
        hits(&seen)
    );
    if !ok || !hits(&seen).is_empty() {
        return Err("LEAK after switching back to Tor".into());
    }
    m.lock(&id)?;
    println!("all good");
    Ok(())
}

/// Makes one attempt to reach something from inside a Space, and prints what came of it: `net-probe
/// <space> resolve|http|leaks [name]`.
pub fn net_probe(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_protocol::Probe;
    let id = args.space()?;
    let name = args
        .word(3)
        .unwrap_or(sealedoff_engine::appliances::CHECK_HOST)
        .to_string();
    let probe = match args.word(2).ok_or("resolve, http or leaks")? {
        "resolve" => Probe::Resolve { name },
        "http" => Probe::Http { name, secs: 30 },
        "leaks" => Probe::Leaks { secs: 3 },
        p => return Err(format!("no probe {p}").into()),
    };
    // Each run of this tool is an engine of its own, so the Space is not running yet unless this
    // command starts it.
    if !m.is_running(id) {
        m.start(id)?;
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
    let (ok, detail) = try_probe(&mut session(m, id)?, probe)?;
    println!("{} {detail}", if ok { "ok" } else { "no" });
    Ok(())
}

/// Blocks a website for every app in a Space: `block <space> <site>`.
pub fn block(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    m.block_site(id, args.word(2).ok_or("which site?")?)?;
    println!("{id} blocks {:?}", m.space(id).map(|r| &r.blocked));
    Ok(())
}

/// Lets a Space reach a blocked website again: `unblock <space> <site>`.
pub fn unblock(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    m.unblock_site(id, args.word(2).ok_or("which site?")?)?;
    println!("{id} blocks {:?}", m.space(id).map(|r| &r.blocked));
    Ok(())
}

/// Prints what a Space is connected to while its agent fetches a website: `connections <space>
/// [site] [secs] [file]`.
///
/// The agent uses the Space's own way to the internet, so the relays of Tor are shown too. With
/// `file`, the Space's packets are also recorded there. Fails if no connection was seen.
pub fn connections(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_protocol::Probe;
    let id = args.space()?.to_string();
    let name = args.word(2).unwrap_or("example.com").to_string();
    let secs = args
        .word(3)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30);
    let record = args.word(4).map(std::path::PathBuf::from);
    m.start(&id)?;
    let started = std::time::Instant::now();
    // The Space gets up to ten minutes to get online. If it does not, the rest runs all the same
    // and shows what is refused.
    loop {
        let st = m.network_status(&id).state;
        if matches!(st, NetState::On | NetState::Normal) {
            break;
        }
        if matches!(st, NetState::Failed | NetState::Off | NetState::Airgapped)
            || started.elapsed().as_secs() > 600
        {
            println!("{id} has no way out: {st:?}");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    if let Some(p) = &record {
        let r = m.start_record(&id, p)?;
        println!("recording {} ", r.path.display());
    }
    // The agent fetches the website again and again on another thread, so that there is something
    // to list.
    let mut agent = session(m, &id)?;
    let site = name.clone();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    std::thread::spawn(move || {
        while std::time::Instant::now() < until {
            let probe = Probe::Http {
                name: site.clone(),
                secs: 30,
            };
            match try_probe(&mut agent, probe) {
                Ok((true, detail)) => println!("  fetch {site}: ok {detail}"),
                Ok((false, detail)) => println!("  fetch {site}: no {detail}"),
                Err(e) => return println!("  fetch {site}: {e}"),
            }
        }
    });
    // Each connection is printed once, when it is first seen: its name and address, where it came
    // out, and through which relays.
    let mut seen = std::collections::BTreeSet::new();
    while std::time::Instant::now() < until {
        let net = m.connections(&id)?;
        for c in &net.connections {
            let line = format!(
                "{} {}:{} {}{}{}",
                c.name.as_deref().unwrap_or("-"),
                c.addr,
                c.port,
                if c.udp { "udp" } else { "tcp" },
                c.remote
                    .as_deref()
                    .map(|r| format!(" reached {r}"))
                    .unwrap_or_default(),
                c.circuit
                    .and_then(|id| net.circuits.iter().find(|x| x.id == id))
                    .map(|x| format!(
                        " via {}",
                        x.relays
                            .iter()
                            .map(|r| format!(
                                "{}({} {})",
                                r.nickname,
                                if r.country.is_empty() {
                                    "??"
                                } else {
                                    &r.country
                                },
                                r.ip.as_deref().unwrap_or("?")
                            ))
                            .collect::<Vec<_>>()
                            .join(" → ")
                    ))
                    .unwrap_or_default()
            );
            if seen.insert(line.clone()) {
                println!(
                    "{:>6.1}s {line} (↑{} ↓{} via {})",
                    started.elapsed().as_secs_f64(),
                    c.up,
                    c.down,
                    net.via.unwrap_or("the broker")
                );
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // At the end, what was refused or blocked is printed, and how large the packet record is.
    let net = m.connections(&id)?;
    println!(
        "refused: {:?} · blocked: {:?} · circuits: {}",
        net.refused,
        net.blocked,
        net.circuits.len()
    );
    if record.is_some() {
        if let Some(r) = m.stop_record(&id)? {
            println!(
                "record: {} frames, {} bytes in {}",
                r.frames,
                r.bytes,
                r.path.display()
            );
        }
    }
    m.lock(&id)?;
    if seen.is_empty() {
        return Err("no connection was seen".into());
    }
    Ok(())
}
