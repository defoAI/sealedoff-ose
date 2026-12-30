// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes, lists and deletes Spaces and changes their settings, with a function for each command.
//!
//! Where it fits:
//! - `main.rs` calls these functions. The commands `start`, `lock` and `delete` go from there
//!   straight to the engine.
//! - What a Space may do on the internet is in `network.rs`, and its template and apps are in
//!   `templates.rs`.

use crate::{Args, Done};
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::SpaceManager;

/// Makes a Space: `create <kind> [name]`.
pub fn create(m: &mut SpaceManager, args: Args) -> Done {
    let kind = args
        .word(1)
        .and_then(Kind::parse)
        .ok_or("kind: money, work, personal, coding, incognito, other or vault")?;
    let r = m.create(kind, args.word(2))?;
    println!(
        "created {} ({:?}, {}{})",
        r.name,
        r.kind,
        r.protection.brief(),
        if r.disposable {
            ", forgets when closed"
        } else {
            ""
        }
    );
    Ok(())
}

/// Prints every Space with its id, its kind, its settings in short and whether it runs: `list`.
pub fn list(m: &mut SpaceManager) -> Done {
    for s in m.spaces() {
        println!(
            "{:<12} {:<8} {:<9} {:?}",
            s.id,
            format!("{:?}", s.kind),
            s.protection.brief(),
            m.state(&s.id)
        );
    }
    Ok(())
}

/// Shows or sets a Space's memory and processors: `size <space> [<GB>|auto] [<processors>|auto]`.
///
/// `auto` is *Automatic*: SealedOff chooses.
pub fn size(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    // Nothing given leaves a value alone (`None`), `auto` clears it (`Some(None)`), and a number
    // sets it.
    let n = |i: usize| -> Result<Option<Option<u64>>, std::num::ParseIntError> {
        match args.word(i) {
            None => Ok(None),
            Some("auto") => Ok(Some(None)),
            Some(n) => Ok(Some(Some(n.parse()?))),
        }
    };
    if let Some(gb) = n(2)? {
        m.set_memory(id, gb.map(|g| g << 10))?;
    }
    if let Some(cpus) = n(3)? {
        m.set_cpus(id, cpus.map(|c| c as u32))?;
    }
    let v = m.size_view(id).ok_or("not a Linux Space")?;
    println!(
        "{id}: {} MB ({}), {} processors ({}); Automatic is {} MB and {}",
        v.memory_mb,
        if v.memory_chosen {
            "chosen"
        } else {
            "Automatic"
        },
        v.cpus,
        if v.cpus_chosen { "chosen" } else { "Automatic" },
        v.automatic_mb,
        v.automatic_cpus
    );
    Ok(())
}

/// Shows or sets the language of a Space's apps: `language <space> [<tag>|same]`.
///
/// `same` follows SealedOff's own language. If the Space's template lacks the translations for a
/// new language, they are built into it.
pub fn language(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    if let Some(tag) = args.word(2) {
        m.set_language(id, (tag != "same").then_some(tag))?;
        if !m.language_ready(id) {
            let t = m.space(id).and_then(|r| r.template.clone());
            crate::templates::build(
                m,
                &t.ok_or("made before templates: delete it")?,
                sealedoff_engine::templates::BuildRequest {
                    languages: true,
                    ..Default::default()
                },
            )?;
        }
    }
    let v = m.language_view(id).ok_or("not a Linux Space")?;
    println!(
        "{id}: {} ({}), told {} and {}; {}",
        v.tag,
        match (&v.chosen, v.hides) {
            (Some(_), _) => "chosen",
            (None, true) => "it hides who its owner is",
            (None, false) => "same as SealedOff",
        },
        v.locale,
        v.zone,
        if v.ready {
            "translations there"
        } else {
            "translations missing"
        }
    );
    Ok(())
}

/// Changes a Space's name, colour or symbol: `look <space> [--name N] [--color C] [--symbol S]`.
pub fn look(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_engine::look::{Color, Symbol};
    let id = args.space()?;
    let flag = |name: &str| {
        args.rest(1)
            .windows(2)
            .find(|w| w[0] == name)
            .map(|w| w[1].as_str())
    };
    let color = match flag("--color") {
        Some(c) => Some(
            Color::parse(c)
                .ok_or("colour: blue, teal, magenta, amber, green, violet, graphite or red")?,
        ),
        None => None,
    };
    let symbol = match flag("--symbol") {
        Some(c) => Some(Symbol::parse(c).ok_or("symbol: briefcase, house, bank, code, flask, spark, heart, school, cart, people, travel, globe, games, leaf, book or camera")?),
        None => None,
    };
    let r = m.set_look(id, flag("--name"), color, symbol)?;
    println!(
        "{}: {} {}",
        r.name,
        r.color.key(),
        r.symbol.map(|s| s.key()).unwrap_or("-")
    );
    Ok(())
}

/// Lists the devices that are plugged in, or sets which kinds a Space may be given: `devices
/// [<space> none|keys|drives|both]`.
///
/// The list says what SealedOff makes of each device, and takes none of them. Only the app can hand
/// a device to a Space, from its menu bar panel, because only the app is signed with the permission
/// to take one from the Mac.
pub fn devices(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_hypervisor::DeviceHost;
    use sealedoff_policy::devices::{classify, Classified};
    // With a Space, its setting is changed.
    if let Some(id) = args.word(1) {
        let d = match args.word(2).ok_or("none, keys, drives or both")? {
            "none" => sealedoff_policy::Devices::NONE,
            "keys" => sealedoff_policy::Devices {
                keys: true,
                drives: false,
            },
            "drives" => sealedoff_policy::Devices {
                keys: false,
                drives: true,
            },
            "both" => sealedoff_policy::Devices {
                keys: true,
                drives: true,
            },
            _ => return Err("none, keys, drives or both".into()),
        };
        let applied = m.set_protection(id, sealedoff_engine::Protect::Devices(d))?;
        println!(
            "{id}: keys and wallets {}, drives {} ({applied:?})",
            d.keys, d.drives
        );
        return Ok(());
    }
    // Without one, what is plugged in is listed, then the Spaces that may be given something.
    #[cfg(target_os = "macos")]
    let host = sealedoff_platform_macos::devices::MacDevices::new();
    #[cfg(not(target_os = "macos"))]
    let host = sealedoff_hypervisor::NoDevices;
    println!(
        "this tool may take devices: {} (the app does, when signed for it)",
        host.can_take()
    );
    for p in host.plugged() {
        let what = match classify(&p.identity) {
            Classified::Known { kind, maker } => format!("{maker} {kind:?}"),
            Classified::Unlisted { kind } => format!("{kind:?}, not on the list"),
            Classified::Refused { why } => format!("never: {why:?}"),
        };
        println!(
            "{:#010x}  {:04x}:{:04x}  {:<34}  {}{}",
            p.at,
            p.identity.vendor,
            p.identity.product,
            p.name.chars().take(34).collect::<String>(),
            what,
            p.bytes
                .map(|b| format!(", {} GB", b / 1_000_000_000))
                .unwrap_or_default()
        );
    }
    for id in m.spaces().map(|r| r.id.clone()).collect::<Vec<_>>() {
        let d = m
            .space(&id)
            .map(|r| r.settings().devices)
            .unwrap_or_default();
        if d.any() {
            println!(
                "{id} may be handed: {}{}",
                if d.keys { "keys and wallets " } else { "" },
                if d.drives { "drives" } else { "" }
            );
        }
    }
    Ok(())
}

/// Turns a Space's sound on or off, or sets how loud it is: `sound <space> on|off|0-100`.
pub fn sound(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    match args.word(2).ok_or("on, off or 0 to 100")? {
        "on" => println!("{id}: {:?}", m.set_sound(id, true)?),
        "off" => println!("{id}: {:?}", m.set_sound(id, false)?),
        v => m.set_volume(id, v.parse()?)?,
    }
    println!("{:?}", m.sound_now(id));
    Ok(())
}

/// Sets the only websites that a Space with a website list may reach (NW-1): `sites <space>
/// [a.example,b.example]`. Without any, it reaches none. The preset *Locked down* has such a list.
pub fn sites(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    let names: Vec<String> = args
        .word(2)
        .unwrap_or("")
        .split(',')
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect();
    m.set_allowlist(id, names.clone())?;
    println!("{id} reaches only {names:?} (when Strict)");
    Ok(())
}

/// Makes the Vault, as the app's first run does, once for each state folder: `first-run`.
pub fn first_run(m: &mut SpaceManager) -> Done {
    match m.first_run()? {
        Some(v) => println!(
            "made {} ({:?}, {}, template {}, airgapped {})",
            v.name,
            v.kind,
            v.protection.brief(),
            v.template.as_deref().unwrap_or("-"),
            v.airgapped()
        ),
        None => println!("first run already happened here"),
    }
    Ok(())
}

/// Prints every persona, which is a Space of the kind *Social*: who it is, how it goes online, its
/// websites, and which other personas are seen under the same internet address.
pub fn personas(m: &mut SpaceManager) -> Done {
    for r in m.personas() {
        let part = m.persona_part(&r.id)?;
        let shares = m.shares_address_with(&r.id);
        println!(
            "{:<16} {:<8} {:<10} internet {:?} sites [{}]{}",
            r.id,
            part.who.key(),
            r.color.key(),
            r.internet,
            part.sites.join(" "),
            if shares.is_empty() {
                String::new()
            } else {
                format!(" same address as [{}]", shares.join(", "))
            }
        );
    }
    Ok(())
}

/// Makes a persona: `persona <name> me|work|brand|private [normal|tor|vpn] [site …]`. If no way
/// online is given, the persona gets the usual one for who it is.
pub fn persona(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    let usage = "persona <name> me|work|brand|private [normal|tor|vpn] [site …]";
    let name = args.word(1).ok_or(usage)?;
    let who = args
        .word(2)
        .and_then(sealedoff_engine::personas::Who::parse)
        .ok_or(usage)?;
    let (internet, from) = match args.word(3) {
        Some("normal") => (Some(Internet::Normal), 4),
        Some("tor") => (Some(Internet::Through(vec![ApplianceKind::Tor])), 4),
        // A persona behind a VPN stays offline until its VPN file is chosen, which is done in the
        // app.
        Some("vpn") => (Some(Internet::Off), 4),
        _ => (None, 3),
    };
    let sites: Vec<String> = (from..)
        .map_while(|n| args.word(n).map(str::to_string))
        .collect();
    let r = m.create_persona(name, who, None, &sites, internet)?;
    println!(
        "{} is a persona: {} on {}, internet {:?}, sites {:?}",
        r.id,
        r.color.key(),
        r.template.as_deref().unwrap_or(""),
        r.internet,
        m.persona_part(&r.id)?.sites
    );
    Ok(())
}

/// Replaces a persona's list of websites: `persona-sites <persona> [site …]`.
pub fn persona_sites(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("persona-sites <persona> [site …]")?;
    let sites: Vec<String> = (2..)
        .map_while(|n| args.word(n).map(str::to_string))
        .collect();
    println!("{id}: {:?}", m.set_persona_sites(id, &sites)?);
    Ok(())
}

/// Prints the address that one of a persona's websites opens: `persona-site <persona> <site>`.
pub fn persona_site(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("persona-site <persona> <site>")?;
    let entry = args.word(2).ok_or("persona-site <persona> <site>")?;
    println!("{}", m.persona_site(id, entry)?);
    Ok(())
}

/// Sets whether the assistant in a Space may work without asking: `without-asking <space> on|off`.
pub fn without_asking(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("without-asking <space> on|off")?;
    let on = match args.word(2) {
        Some("on") => true,
        Some("off") => false,
        _ => return Err("without-asking <space> on|off".into()),
    };
    m.set_without_asking(id, on)?;
    println!("without asking in {id}: {on}");
    Ok(())
}

/// Puts a Space's files back as they were before its assistant could work without asking: `go-back
/// <space>`.
pub fn go_back(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("go-back <space>")?;
    let name = m.before_assistant(id).ok_or("no snapshot to go back to")?;
    m.restore_snapshot(id, &name)?;
    println!("{id} is back to snapshot {name}");
    Ok(())
}

/// Makes, starts, locks and deletes three Spaces, to see the engine work: `demo`.
///
/// At the end it deletes every Space in the state folder and not only these three, so it is meant
/// for an empty one.
pub fn demo(m: &mut SpaceManager) -> Done {
    for k in [Kind::Work, Kind::Money, Kind::Incognito] {
        let r = m.create(k, None)?;
        m.start(&r.id)?;
        println!("{:<8} started  {:?}", r.name, m.state(&r.id));
    }
    m.lock_all()?;
    println!(
        "lock-all: {}",
        m.spaces()
            .map(|s| format!("{} {:?}", s.id, m.state(&s.id)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let ids: Vec<String> = m.spaces().map(|s| s.id.clone()).collect();
    for id in ids {
        // Locking only pauses a Space that forgets. It must be ended before it can be deleted.
        if m.is_running(&id) {
            m.forget(&id, sealedoff_engine::throwaways::Ended::Forgotten)?;
        }
        m.delete(&id)?;
    }
    println!("deleted: {} Spaces left", m.spaces().count());
    Ok(())
}

/// Copies a project into a Space: `project <space> <folder> [all] [stop-after <bytes>]`.
///
/// `all` takes the folders along that can be made again. With `stop-after` the copy is stopped once so
/// many bytes have gone, as the user could. Prints what was counted and what became of it.
pub fn project(m: &mut SpaceManager, state: &std::path::Path, args: Args) -> Done {
    use sealedoff_engine::project::{Project, Refused};
    use std::sync::atomic::{AtomicBool, Ordering};
    let id = args.space()?.to_string();
    let folder = args.word(2).ok_or("which folder?")?;
    let all = args.word(3) == Some("all");
    let words = args.rest(3);
    let after = words.iter().position(|w| w == "stop-after");
    let after: Option<u64> = match after {
        Some(i) => Some(words.get(i + 1).ok_or("after how many bytes?")?.parse()?),
        None => None,
    };
    if !m.takes_project(&id) {
        return Err(format!("{id} takes no project").into());
    }
    let stop = AtomicBool::new(false);
    let why = |r| format!("refused: {r:?}");
    let home = sealedoff_engine::home();
    let began = std::time::Instant::now();
    let p = Project::look(folder.as_ref(), &home, state, all, &stop).map_err(why)?;
    println!(
        "counted: {} files, {} entries, {} bytes in {:.1?}",
        p.list.files,
        p.list.entries(),
        p.list.bytes,
        began.elapsed()
    );
    println!("hidden: {}", p.list.hidden.join(" "));
    for a in &p.list.again {
        println!(
            "left out, can be made again: {} ({} files)",
            a.path, a.files
        );
    }
    for l in &p.list.left_out {
        println!("left out: {l}");
    }
    m.start(&id)?;
    let began = std::time::Instant::now();
    let mut connect = || {
        let lost = |e: crate::Error| Refused::NotThere(e.to_string());
        crate::guest::session(m, &id).map_err(lost)
    };
    let landed = p.copy_into(&mut connect, &stop, &mut |done| {
        if after.is_some_and(|n| done >= n) {
            stop.store(true, Ordering::SeqCst);
        }
    });
    let took = began.elapsed();
    if landed.is_err() {
        // The agent clears up on its own time, and the Space must not stop before it has.
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    m.lock(&id)?;
    let landed = landed.map_err(why)?;
    for l in &landed.left_out {
        println!("left out late: {l}");
    }
    println!("landed: {} in {took:.1?}", landed.name);
    Ok(())
}
