// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Builds and changes templates, their apps and kits, and makes Spaces from them.
//!
//! A template is the set of apps that Spaces are built on. A change to one is built in a VM of its
//! own. The app does that beside its other work; here [`build`] and [`copy`] do the same steps one
//! after the other.
//!
//! Where it fits:
//! - `main.rs` calls a function here for each command, and [`template`] for all that begin with
//!   `template`.
//! - `spaces.rs` uses [`build`] for the translations of a Space's language.
//! - The engine's side is `crates/engine/src/templates/` and `crates/engine/src/kits.rs`.

use crate::{Args, Done, Error};
use sealedoff_engine::templates::BuildRequest;
use sealedoff_engine::SpaceManager;

/// Moves a Space to another template: `space-template <space> <t>`.
pub fn space_template(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    let t = args.word(2).ok_or("which template?")?;
    m.set_space_template(id, t)?;
    println!("{id} is built on {t}");
    Ok(())
}

/// Makes a template of the apps that are on in a Space: `save-apps <space> <name>`.
pub fn save_apps(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    let name = args.rest(2).join(" ");
    if name.is_empty() {
        return Err("a name".into());
    }
    let (t, remove) = m.save_space_apps(id, &name)?;
    println!("template {t} from {id}'s apps");
    // The new template begins as a copy, so the apps that are off must be removed by a build.
    if !remove.is_empty() {
        build(
            m,
            &t,
            BuildRequest {
                remove,
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

/// Prints the apps of a Space's template and which of them are on in the Space: `apps <space>`.
pub fn apps(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    let r = m.space(id).ok_or("no such Space")?.clone();
    let sys = r
        .template
        .clone()
        .ok_or("made before templates: delete it")?;
    println!("{} on {sys}", r.name);
    for a in m.template_apps(&sys) {
        let on = r.apps.contains(&a.id);
        println!(
            "  [{}] {:<32} {} ({})",
            if on { "on" } else { "  " },
            a.id,
            a.name,
            a.package
        );
    }
    // Apps for tests are in the image itself and in no template, so they are listed by themselves.
    for a in r
        .apps
        .iter()
        .filter(|a| sealedoff_engine::templates::is_dev_app(a))
    {
        println!("  [on] {a} (development)");
    }
    Ok(())
}

/// Prints every kit with its packages, its websites and the Spaces it is on in: `kits`.
pub fn kits(m: &mut SpaceManager) -> Done {
    for k in m.kits() {
        println!(
            "{:<8} packages [{}] sites [{}] on in [{}]",
            k.id,
            k.packages.join(" "),
            k.sites.join(" "),
            k.spaces.join(" ")
        );
    }
    Ok(())
}

/// Adds a kit to a Space: `kit <space> <kit>`. The kit is built into the Space's template, then
/// turned on.
pub fn kit(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("kit <space> <kit>")?;
    let kit = args.word(2).ok_or("kit <space> <kit>")?;
    let (t, req) = m.prepare_kit(id, kit)?;
    println!("{kit} goes into template {t}");
    build(m, &t, req)?;
    m.kit_added(id, kit)?;
    println!(
        "{kit} is on in {id}: apps {:?}",
        m.space(id).map(|r| r.apps.clone())
    );
    Ok(())
}

/// Removes a kit from a Space: `kit-remove <space> <kit>`. It leaves the template too, unless
/// another Space on it still has the kit.
pub fn kit_remove(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("kit-remove <space> <kit>")?;
    let kit = args.word(2).ok_or("kit-remove <space> <kit>")?;
    match m.remove_kit(id, kit)? {
        Some((t, req)) => {
            println!("{kit} comes out of template {t}");
            build(m, &t, req)?;
        }
        None => println!("{kit} is off in {id}; another Space on its template still has it"),
    }
    Ok(())
}

/// Prints the packages without a window that a Space's template has, or those that a search finds:
/// `tools <space> [words]`.
pub fn tools(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("tools <space> [words]")?;
    let words = args.rest(2).join(" ");
    if words.is_empty() {
        println!("{}", m.tools_of(id).join(" "));
        return Ok(());
    }
    for t in m.find_tools(&words) {
        println!("{:<32} {} [{}]", t.name, t.summary, t.commands.join(" "));
    }
    Ok(())
}

/// Makes a template that holds a copy of a Space's data: `save-as-template <space> <name>`. The
/// Space must be stopped.
pub fn save_as_template(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.word(1).ok_or("save-as-template <space> <name>")?;
    let name = args.word(2).ok_or("save-as-template <space> <name>")?;
    let job = m.prepare_save_space(id, name)?;
    println!("{:?}", copy(m, job)?);
    Ok(())
}

/// Makes a Space that begins with a copy of a template's data: `start-from <template> <name>
/// [owner/project]`. The project is the one on GitHub that the Space is for.
pub fn start_from(m: &mut SpaceManager, args: Args) -> Done {
    let t = args
        .word(1)
        .ok_or("start-from <template> <name> [owner/project]")?;
    let new = sealedoff_engine::ready::NewFrom {
        name: args.word(2).ok_or("start-from <template> <name>")?.into(),
        project: args.word(3).map(String::from),
        ..Default::default()
    };
    let job = m.prepare_from(t, new, None)?;
    if let sealedoff_engine::ready::Made::Space(r) = copy(m, job)? {
        println!("{} ({}) from {t}", r.name, r.id);
    }
    Ok(())
}

/// Makes another Space like one that is there: `clone <space> <name> [--apps-only|--last-stop]`.
/// Without a flag it gets the files as they are now, and the Space must be stopped.
pub fn clone(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_engine::ready::{Files, Made, NewClone};
    let usage = "clone <space> <name> [--apps-only|--last-stop]";
    let id = args.word(1).ok_or(usage)?;
    let new = NewClone {
        name: args.word(2).ok_or(usage)?.into(),
        color: None,
    };
    let files = match args.word(3) {
        None => Files::Now,
        Some("--last-stop") => Files::Snapshot(m.last_stop(id).ok_or("it never stopped")?.name),
        Some("--apps-only") => {
            let r = m.clone_set_up(id, &new)?;
            println!("{} ({}) like {id}, empty", r.name, r.id);
            return Ok(());
        }
        Some(_) => return Err(usage.into()),
    };
    let job = m.prepare_clone(id, &files, &new)?;
    if let Made::Space(r) = copy(m, job)? {
        println!("{} ({}) is a clone of {id}", r.name, r.id);
    }
    Ok(())
}

/// Turns an app of its template on or off in a Space: `app <space> on|off <app>`.
pub fn app(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    let on = match args.word(2) {
        Some("on") => true,
        Some("off") => false,
        _ => return Err("app <space> on|off <app>".into()),
    };
    let app = args.word(3).ok_or("which app?")?;
    m.set_app(id, app, on)?;
    println!("{app} is {} in {id}", if on { "on" } else { "off" });
    Ok(())
}

/// Builds template `t` with the change `req`, in the engine's three steps: prepare, run, commit.
/// Prints how far each step is, and how long it took.
pub fn build(m: &mut SpaceManager, t: &str, req: BuildRequest) -> Done {
    let started = std::time::Instant::now();
    let job = m.prepare_build(t, req)?;
    // Another thread prints the steps each time they change, with how far the packages in the VM
    // are.
    let steps = job.steps();
    let control = job.control();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = done.clone();
    let printer = std::thread::spawn(move || {
        let mut shown = String::new();
        loop {
            let finished = stop.load(std::sync::atomic::Ordering::SeqCst);
            let now: Vec<String> = steps
                .list()
                .iter()
                .map(|s| {
                    let mark = match s.state {
                        sealedoff_engine::monitor::StepState::Done => "✓",
                        sealedoff_engine::monitor::StepState::Running => "…",
                        sealedoff_engine::monitor::StepState::Waiting => " ",
                    };
                    if s.total > 0 {
                        format!("{mark}{} {}/{}", s.key, s.done, s.total)
                    } else {
                        format!("{mark}{}", s.key)
                    }
                })
                .collect();
            let line = now.join("  ");
            if line != shown {
                println!("{:>6.1} s  {line}", started.elapsed().as_secs_f64());
                shown = line;
            }
            if finished {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
    let result = job.run();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = printer.join();
    // The longest time in which nothing moved, for each step. It shows how close the build came to
    // being given up as stuck.
    println!("quiet at most, ms: {:?}", control.longest_quiet());
    // A finished build becomes the template's current version. A failed one is noted on the
    // template.
    let info = match result {
        Ok(b) => m.commit_build(b)?,
        Err(e) => {
            m.build_failed(t, &e);
            return Err(e.into());
        }
    };
    println!(
        "{} version {}: {} apps, {} MB ({:.1} s)",
        info.id,
        info.version,
        info.apps.as_ref().map(Vec::len).unwrap_or(0),
        info.bytes >> 20,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Runs the copy of a Space's data and records what became of it. Prints how large it was and how
/// long it took.
fn copy(
    m: &mut SpaceManager,
    job: sealedoff_engine::ready::CopyJob,
) -> Result<sealedoff_engine::ready::Made, Error> {
    let steps = job.steps.clone();
    let started = std::time::Instant::now();
    let copied = job.run();
    let took = started.elapsed();
    let made = m.finish_copy(copied)?;
    let bytes = steps.list().first().map_or(0, |s| s.total);
    println!(
        "copied {:.1} MB in {:.2} s",
        bytes as f64 / 1e6,
        took.as_secs_f64()
    );
    Ok(made)
}

/// Runs one of the `template` commands, on template `everyday` if none is named: `template
/// <command> [<t>] …`.
pub fn template(m: &mut SpaceManager, args: Args) -> Done {
    let t = args.word(1).unwrap_or("everyday").to_string();
    let rest = || args.rest(2).join(" ");
    // Apps can be given by their id or as a package. An id is looked up in the template's apps,
    // then in the catalog; what is found in neither is taken for the name of a package.
    let packages = |m: &SpaceManager| -> Vec<String> {
        args.rest(2)
            .iter()
            .map(|a| m.package_of(&t, a).unwrap_or_else(|| a.clone()))
            .collect()
    };
    match args.word(0).unwrap_or("list") {
        "list" => {
            for i in m.templates() {
                println!(
                    "{:<12} {:<14} version {}  {} MB  {}{}{}  recipe [{}]",
                    i.id,
                    i.name.clone().unwrap_or_else(|| "(stock)".into()),
                    i.version,
                    i.bytes >> 20,
                    if i.needs_build { "needs a build " } else { "" },
                    if i.can_undo { "can undo " } else { "" },
                    i.failed
                        .as_ref()
                        .map(|f| format!("failed: {} ", f.1))
                        .unwrap_or_default(),
                    i.recipe.join(" ")
                );
                if let Some(apps) = &i.apps {
                    for a in apps {
                        println!("    {:<32} {} ({})", a.id, a.name, a.package);
                    }
                }
            }
            println!("catalog: {} apps", m.catalog().len());
        }
        "build" => build(m, &t, BuildRequest::default())?,
        "update" => build(
            m,
            &t,
            BuildRequest {
                upgrade: true,
                ..Default::default()
            },
        )?,
        "refresh" => {
            // The catalog is the list of apps of Alpine's repository. It is fetched in a small VM
            // of its own.
            let start = std::time::Instant::now();
            let job = m.prepare_catalog_fetch()?;
            let result = job.run();
            m.commit_catalog(result)?;
            let icons = m
                .catalog()
                .iter()
                .filter(|e| m.icon(&e.id).is_some())
                .count();
            println!(
                "catalog: {} apps, {icons} icons in {:.1} s",
                m.catalog().len(),
                start.elapsed().as_secs_f64()
            );
        }
        "catalog" => {
            // An app is listed if every word is in its id, name or summary.
            let words: Vec<String> = args.rest(1).iter().map(|w| w.to_lowercase()).collect();
            let all = m.catalog();
            let hits: Vec<_> = all
                .iter()
                .filter(|e| {
                    let text = format!("{} {} {}", e.id, e.name, e.summary).to_lowercase();
                    words.iter().all(|w| text.contains(w))
                })
                .collect();
            for e in &hits {
                println!(
                    "{:<40} {:<28} {:<24} {}",
                    e.id,
                    e.name,
                    e.package,
                    e.categories.join(",")
                );
            }
            println!("{} of {}", hits.len(), all.len());
        }
        "install" => {
            let add = packages(m);
            if add.is_empty() {
                return Err("template install <t> <app-or-package>…".into());
            }
            build(
                m,
                &t,
                BuildRequest {
                    add,
                    ..Default::default()
                },
            )?
        }
        "remove" => {
            let remove = packages(m);
            if remove.is_empty() {
                return Err("template remove <t> <app-or-package>…".into());
            }
            build(
                m,
                &t,
                BuildRequest {
                    remove,
                    ..Default::default()
                },
            )?
        }
        "duplicate" => println!("{}", m.duplicate(&t, &rest())?),
        "rename" => m.rename_template(&t, &rest())?,
        "delete" => m.delete_template(
            &t,
            args.word(2).ok_or("move its Spaces to which template?")?,
        )?,
        "undo" => m.undo(&t)?,
        "reset" => {
            let req = m.reset_request(&t)?;
            build(m, &t, req)?
        }
        other => {
            return Err(format!(
                "template {other}: list, build, update, refresh, catalog, install, remove, \
                 duplicate, rename, delete, undo or reset"
            )
            .into())
        }
    }
    Ok(())
}
