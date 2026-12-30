// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes Spaces, including Mac Spaces and personas, and changes how they look and how large they
//! are.
//!
//! The page sends what the user chose in the New Space sheet; whatever they left alone comes from
//! the Space's kind. A new Space exists at once, but it can only start when its template and its
//! appliances are built, so making one also puts those builds in line.
//!
//! Where it fits:
//! - Called by the page. The first run makes its Spaces itself, in `onboarding.rs`, and an
//!   assistant's are made in `control/acts/doing.rs`.
//! - A Space from a template that holds data is made by `../ready.rs`, which copies the data.
//! - The engine's side is in `crates/engine` (`create.rs`, `personas.rs`, `macs.rs`).

use super::engine;
use super::errors::{explain, Res};
use super::lifecycle::busy;
use super::onboarding::prepare_now;
use crate::shell::Shared;
use crate::spaces;
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_engine::appliances::Internet;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::{SpaceChoices, SpaceManager};
use sealedoff_policy::{Network, Settings, Verdict};

/// Returns the colour with this name. Fails if the page sent a name that is none.
pub(crate) fn parse_color(c: Option<String>) -> Res<Option<Color>> {
    c.map(|c| Color::parse(&c).ok_or_else(|| "unknown colour".into()))
        .transpose()
}

/// Returns the symbol with this name. Fails if the page sent a name that is none.
pub(super) fn parse_symbol(s: Option<String>) -> Res<Option<Symbol>> {
    s.map(|s| Symbol::parse(&s).ok_or_else(|| "unknown symbol".into()))
        .transpose()
}

/// Returns the settings a new Space of `kind` starts with: the kind's own, except where the New
/// Space sheet chose something else.
fn starts_with(
    kind: Kind,
    access: Option<Network>,
    copy_out: Option<Verdict>,
    files: Option<Verdict>,
) -> Settings {
    let mut s = kind.defaults().level.settings();
    s.network = access.unwrap_or(s.network);
    s.paste_out = copy_out.unwrap_or(s.paste_out);
    s.files = files.unwrap_or(s.files);
    s
}

/// Returns whether a new Space is airgapped. This is chosen when the Space is made and never
/// changes. If the sheet says nothing, the kind decides.
fn airgapped_or_its_kinds(airgapped: Option<bool>, kind: Kind) -> bool {
    airgapped.unwrap_or(kind.defaults().internet == Internet::Airgapped)
}

/// Makes a Space of a kind (SP-1), and returns its id. The colour and symbol are those the user
/// picked, or the kind's own.
///
/// The Space's template and appliances are built in the background if they never were.
#[command]
#[allow(clippy::too_many_arguments)] // one for each field of the New Space sheet, by its name
pub(super) async fn create_space(
    app: Shared<'_>,
    kind: String,
    name: String,
    template: Option<String>,
    color: Option<String>,
    symbol: Option<String>,
    airgapped: Option<bool>,
    access: Option<String>,
    copy_out: Option<String>,
    files: Option<String>,
    // These two are for *Make another Space with these apps*: the Space whose apps the new one
    // gets, and what their new template is called. The template is made together with the Space, so
    // closing the sheet without making a Space leaves nothing behind.
    apps_of: Option<String>,
    template_name: Option<String>,
    // How the Space goes online through appliances of its own: `tor`, `vpn` or `torvpn`. `None`
    // means the normal internet.
    internet: Option<String>,
) -> Res<String> {
    let internet = internet.as_deref().map(first_way).transpose()?;
    let d = app.desktop.clone();
    let (color, symbol) = (parse_color(color)?, parse_symbol(symbol)?);
    // The sheet may choose some of the Space's settings. Any it leaves out is what the kind starts
    // with.
    let access = access
        .map(|a| spaces::parse_access(&a).ok_or("unknown internet access"))
        .transpose()?;
    let verdict = |v: Option<String>| {
        v.map(|v| spaces::parse_verdict(&v).ok_or("unknown answer"))
            .transpose()
    };
    let (copy_out, files) = (verdict(copy_out)?, verdict(files)?);
    // A Space made from a template that holds data begins with a copy of that data.
    if let (Some(t), None) = (&template, &apps_of) {
        let kind = spaces::parse_kind(&kind).ok_or("unknown kind")?;
        let id = t.clone();
        let data = engine(app, move |m| {
            Ok(m.template(&id)?.current.data.is_some() && !kind.defaults().disposable)
        })
        .await?;
        if data {
            let new = sealedoff_engine::ready::NewFrom {
                name,
                kind: Some(kind),
                color,
                symbol,
                airgapped: airgapped_or_its_kinds(airgapped, kind),
                start: Some(starts_with(kind, access, copy_out, files)),
                project: None,
            };
            let id =
                crate::ready::start(app, t.clone(), new, None, false, crate::ready::data_yes(t))
                    .await?;
            if let Some(way) = internet {
                let i = id.clone();
                engine(app, move |m| m.set_internet(&i, way)).await?;
                prepare_appliances(&app, &id).await?;
            }
            return Ok(id);
        }
    }
    // Any other Space is made here, on its template or on a new one with another Space's apps.
    let (id, trim) = blocking(move || -> Res<_> {
        let kind = spaces::parse_kind(&kind).ok_or("unknown kind")?;
        let name = name.trim();
        let name = (!name.is_empty()).then_some(name);
        let mut m = d.engine.lock().unwrap();
        let template = template.unwrap_or_else(|| SpaceManager::default_template(kind).into());
        let airgapped = airgapped_or_its_kinds(airgapped, kind);
        let start = starts_with(kind, access, copy_out, files);
        let make = |m: &mut SpaceManager, template: &str| {
            m.create_space(SpaceChoices {
                kind,
                name,
                template,
                color,
                symbol,
                airgapped,
                start: Some(start),
            })
        };
        let (id, trim) = match apps_of {
            Some(from) => {
                let called = template_name.unwrap_or_default();
                let (r, template, remove) = m
                    .create_with_apps_of(&from, &called, make)
                    .map_err(|e| explain(e.into()))?;
                (r.id, (!remove.is_empty()).then_some((template, remove)))
            }
            None => {
                let r = make(&mut m, &template).map_err(|e| explain(e.into()))?;
                (r.id, None)
            }
        };
        // This is set under the same lock as the Space is made, so that the Space can never start
        // with another way online than the one chosen.
        if let Some(way) = internet {
            m.set_internet(&id, way).map_err(|e| explain(e.into()))?;
        }
        Ok((id, trim))
    })
    .await?;
    // What still has to be built is put in line.
    if let Some((template, remove)) = trim {
        crate::jobs::send(&app.handle, template, Task::Trim { packages: remove }, true);
    }
    let made = id.clone();
    let template = engine(app, move |m| {
        Ok(m.space(&made).and_then(|r| r.template.clone()))
    })
    .await?;
    if let Some(t) = template {
        prepare_now(&app.handle, t);
    }
    prepare_appliances(&app, &id).await?;
    Ok(id)
}

/// Returns how a new Space connects. A Space with a VPN has no internet until its VPN file is
/// chosen, so that it never uses the normal internet meanwhile.
pub(super) fn first_way(way: &str) -> Res<Internet> {
    use sealedoff_engine::appliances::ApplianceKind;
    match way {
        "tor" => Ok(Internet::Through(vec![ApplianceKind::Tor])),
        "vpn" | "torvpn" => Ok(Internet::Off),
        _ => Err("unknown way online".into()),
    }
}

/// Builds the template of each appliance that Space `id` goes through, if it was never built. The
/// keeper would do this within 15 seconds, but the user is waiting now.
pub(crate) async fn prepare_appliances(app: &Shared<'_>, id: &str) -> Res<()> {
    let id = id.to_string();
    for t in engine(app, move |m| Ok(appliances_missing(m, &id))).await? {
        crate::jobs::send(&app.handle, t, Task::Prepare, true);
    }
    Ok(())
}

/// Returns the templates that were never built, of the appliances Space `id` goes through.
pub(crate) fn appliances_missing(m: &sealedoff_engine::SpaceManager, id: &str) -> Vec<String> {
    let kinds = m
        .space(id)
        .map(|r| r.internet.appliances())
        .unwrap_or_default();
    kinds
        .iter()
        .filter(|k| m.appliances_ready(&[**k]).is_err())
        .map(|k| k.template().to_string())
        .collect()
}

/// Makes a new persona, and returns its id.
///
/// `who` says whose side it is, and `sites` are its websites. `internet` is `normal`, `tor`, or
/// `vpn`, which has no internet until a VPN file is chosen on the persona's page. If the Tor
/// gateway's template was never built, it is built now.
#[command]
pub(super) async fn create_persona(
    app: Shared<'_>,
    name: String,
    who: String,
    color: Option<String>,
    sites: Vec<String>,
    internet: Option<String>,
) -> Res<String> {
    use sealedoff_engine::appliances::ApplianceKind;
    let who = sealedoff_engine::personas::Who::parse(&who).ok_or("unknown answer")?;
    let color = parse_color(color)?;
    let internet = match internet.as_deref() {
        None => None,
        Some("normal") => Some(Internet::Normal),
        Some("tor") => Some(Internet::Through(vec![ApplianceKind::Tor])),
        Some("vpn") => Some(Internet::Off),
        Some(_) => return Err("unknown way online".into()),
    };
    let record = engine(app, move |m| {
        m.create_persona(name.trim(), who, color, &sites, internet)
    })
    .await?;
    prepare_appliances(&app, &record.id).await?;
    Ok(record.id)
}

/// Sets a persona's sites, as the whole list in order. Each entry is the id of a listed site or an
/// address the user typed. Returns the list as it was saved.
#[command]
pub(super) async fn set_persona_sites(
    app: Shared<'_>,
    id: String,
    sites: Vec<String>,
) -> Res<Vec<String>> {
    engine(app, move |m| m.set_persona_sites(&id, &sites)).await
}

/// Opens one of persona `id`'s sites in its own browser, starting the persona first. The address
/// comes from the persona's record in the engine: the page sends only which entry it is.
#[command]
pub(super) async fn open_site(app: Shared<'_>, id: String, site: String) -> Res<()> {
    let i = id.clone();
    let what = Some(format!("sealedoff:site:{site}"));
    busy(app, &i, "busy.opening", what, move |d| {
        d.open_site(&id, &site).map(|_| ()).map_err(explain)
    })
    .await
}

/// Makes a new Mac Space (*A Mac* under *Something else*), begins to set it up, and returns its id.
#[command]
pub(super) async fn create_mac(
    app: Shared<'_>,
    name: String,
    color: Option<String>,
    symbol: Option<String>,
    cpus: Option<u32>,
    memory_mb: Option<u64>,
) -> Res<String> {
    let d = app.desktop.clone();
    let (color, symbol) = (parse_color(color)?, parse_symbol(symbol)?);
    // The New Space sheet chooses both processors and memory. Unless both are given, the kind's own
    // are used.
    let size = cpus.zip(memory_mb);
    let id = blocking(move || {
        let name = name.trim();
        let mut m = d.engine.lock().unwrap();
        m.create_mac_sized((!name.is_empty()).then_some(name), color, symbol, size)
            .map(|r| r.id)
            .map_err(|e| explain(e.into()))
    })
    .await?;
    set_up_mac(app, id.clone()).await?;
    Ok(id)
}

/// Sets Mac Space `id` up, for the first time or again: gets macOS from Apple, then installs it.
///
/// Returns at once. The work goes on in a thread of its own, which locks the engine only between
/// steps, so that neither the app nor the lock guard waits for a download. The overview shows the
/// steps.
#[command]
pub(super) async fn set_up_mac(app: Shared<'_>, id: String) -> Res<()> {
    use sealedoff_engine::macs::MacImages;
    use std::sync::atomic::AtomicBool;
    let d = app.desktop.clone();
    let i = id.clone();
    let (steps, images) =
        engine(app, move |m| Ok((m.mac_setup_steps(&i)?, m.mac_images()))).await?;
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        // The image is downloaded, or the kept copy is used. A copy whose fingerprint is not known
        // is hashed first.
        let got = (|| {
            let image = images.latest()?;
            let path = images.fetch(&image, &|a, b| steps.progress("download", a, b), &stop)?;
            let trusted = d
                .engine
                .lock()
                .unwrap()
                .kept_image_trusted(&image.build, &path);
            if trusted.is_none() {
                let sha = MacImages::hash(&path, &|a, b| steps.progress("check", a, b))?;
                d.engine.lock().unwrap().accept_image(&image, &path, &sha)?;
            }
            d.engine.lock().unwrap().begin_mac_setup(&id, &image, &path)
        })();
        let mut setup = match got {
            Ok(s) => s,
            Err(e) => {
                sealedoff_devlog::event!(Error, "space", &id, "not set up: {e}");
                d.engine.lock().unwrap().mac_setup_failed(&id, &e);
                return;
            }
        };
        // Apple's installer runs in the VM, and the result is recorded.
        let r = setup.wait(&stop);
        if let Err(e) = d.engine.lock().unwrap().finish_mac_setup(setup, r) {
            sealedoff_devlog::event!(Error, "space", &id, "not set up: {e}");
        }
    });
    Ok(())
}

/// Sets the processors and memory of a Mac Space that is stopped (*Details*, with Advanced on).
#[command]
pub(super) async fn set_mac_size(
    app: Shared<'_>,
    id: String,
    cpus: u32,
    memory_mb: u64,
) -> Res<()> {
    engine(app, move |m| m.set_mac_size(&id, cpus, memory_mb)).await
}

/// Sets a Space's `memory` in MB, or its processors (`cpus`), with Advanced on. No value means
/// *Automatic*.
#[command]
pub(super) async fn set_space_size(
    app: Shared<'_>,
    id: String,
    what: String,
    value: Option<u64>,
) -> Res<()> {
    match what.as_str() {
        "memory" => engine(app, move |m| m.set_memory(&id, value)).await,
        "cpus" => {
            let cpus = value.map(u32::try_from).transpose();
            let cpus = cpus.map_err(|_| "more processors than there are")?;
            engine(app, move |m| m.set_cpus(&id, cpus)).await
        }
        _ => Err("unknown size".into()),
    }
}

/// Sets the language of a Space's apps. `None` means the same as SealedOff.
///
/// A language that is not in the Space's template yet is installed by a job. Setting the same
/// language again tries again if that failed.
#[command]
pub(super) async fn set_space_language(
    app: Shared<'_>,
    id: String,
    language: Option<String>,
) -> Res<()> {
    let task = engine(app, move |m| {
        m.set_language(&id, language.as_deref())?;
        let template = m.space(&id).and_then(|r| r.template.clone());
        let speaks = m.language_view(&id).filter(|v| !v.ready).map(|v| v.tag);
        Ok(template.zip(speaks).map(|(t, l)| {
            let task = Task::Language {
                space: id,
                language: l.into(),
            };
            (t, task)
        }))
    })
    .await?;
    if let Some((template, task)) = task {
        crate::jobs::send(&app.handle, template, task, true);
    }
    Ok(())
}

/// Changes a Space's name, colour or symbol. Its open windows show the change at once.
#[command]
pub(super) async fn set_look(
    app: Shared<'_>,
    id: String,
    name: Option<String>,
    color: Option<String>,
    symbol: Option<String>,
) -> Res<()> {
    let d = app.desktop.clone();
    let (color, symbol) = (parse_color(color)?, parse_symbol(symbol)?);
    blocking(move || {
        d.engine
            .lock()
            .unwrap()
            .set_look(&id, name.as_deref(), color, symbol)
            .map_err(|e| explain(e.into()))?;
        d.restyle(&id);
        Ok(())
    })
    .await
}
