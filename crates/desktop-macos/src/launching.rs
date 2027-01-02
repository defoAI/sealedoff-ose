// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens apps in a Space, and brings their windows to the front.
//!
//! The engine decides which apps may start, from the Space's sealed record. The agent in the Space
//! only does as it is asked. Opening an app opens its Space first if need be, which can take
//! seconds, so the app's screen is told about each stage.
//!
//! How it works ([`Desktop::launch_staged`]):
//! 1. The engine checks that the app is turned on in the Space.
//! 2. If the Space is closed or paused, it is unlocked and started.
//! 3. If the app is open already, its windows come to the front, and that is all.
//! 4. The app's place in the Dock is made ready, and the agent is asked to start the app.
//! 5. The function waits until the app's first window has drawn, or a time limit passes.
//!
//! Where it fits:
//! - The app's screen calls `launch_staged` (`crates/host/src/engine/apps.rs`). Throwaways, Space
//!   files and the developer's CLI call [`Desktop::launch`], which does not wait for a window.
//! - `opening.rs` opens the Space; `launches.rs` follows the wait for the window.

use crate::answers::Did;
use crate::launches::{Launched, Stage};
use crate::view::{global, SpaceView};
use crate::{Desktop, Error, OpeningAnother};
use sealedoff_engine::{EngineError, SpaceManager};
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_platform_macos::apps::{Face, Picture};
use std::sync::Arc;
use std::time::Duration;

/// How long an app may take to show its first window before the screen says that it is taking
/// longer than usual. This limit and [`WINDOW_LIMIT`] were chosen from measured launch times.
pub const SLOW_AFTER: Duration = Duration::from_secs(10);

/// How long the host waits for an app's first window. The app may still show one later.
pub const WINDOW_LIMIT: Duration = Duration::from_secs(60);

/// The name under which Files, which every Space has, is opened like an app (AP-9). No app can have
/// this id, since `app_id_ok` refuses the colon.
pub const FILES: &str = "sealedoff:files";

/// An app's window process that is held ready during a launch ([`windowhost::prepare`]). Dropping
/// it lets the process go, however the launch ended. The fields are the Space's display slot and
/// the app's id.
struct Ready<'a>(u8, &'a str);

impl Drop for Ready<'_> {
    fn drop(&mut self) {
        windowhost::let_go(self.0, self.1);
    }
}

impl Desktop {
    /// Returns how `app` in Space `id` appears in the Dock: its name and its icon. The icon comes
    /// from the engine as checked pixels, never as a file from the Space.
    pub(crate) fn face_of(&self, id: &str, app: &str) -> Face {
        if app == FILES {
            return Face {
                id: app.into(),
                name: self.strings.t("files.button", &[]),
                picture: Picture::Symbol("folder"),
            };
        }
        let eng = self.engine.lock().unwrap();
        // SealedOff's own apps have a name in every language. Other apps are called what their
        // template says.
        let key = format!("app.{app}");
        let own = self.strings.t(&key, &[]);
        let name = if own == key {
            eng.app_name(id, app).unwrap_or_else(|| app.to_string())
        } else {
            own
        };
        Face {
            id: app.into(),
            name,
            picture: eng.icon(app).map_or(Picture::Space, Picture::Pixels),
        }
    }

    /// Starts `app` in Space `id`, opening the Space first, and returns the agent's answer. Does
    /// not wait for a window.
    ///
    /// Fails if the app isn't turned on in the Space, or isn't part of the template version that
    /// the Space started from.
    pub fn launch(self: &Arc<Self>, id: &str, app: &str) -> Result<String, Error> {
        self.engine.lock().unwrap().check_launch(id, app)?;
        let v = self.open(id)?;
        self.engine.lock().unwrap().check_launch(id, app)?;
        v.grant_focus();
        let out = self.ask_launch(&v, id, app)?;
        if Did::Started.is(&out) {
            let mut l = v.launched.lock().unwrap();
            l.retain(|a| a != app);
            l.push(app.to_string());
        }
        Ok(out)
    }

    /// Opens one of persona `id`'s websites in the persona's own browser, opening the Space first.
    /// `entry` names the website in the persona's record: the address comes from the engine, never
    /// from the screen.
    pub fn open_site(self: &Arc<Self>, id: &str, entry: &str) -> Result<String, Error> {
        let url = self.engine.lock().unwrap().persona_site(id, entry)?;
        let v = self.open(id)?;
        v.grant_focus();
        let out = v.session.lock().unwrap().open_link(&url)?;
        Ok(out)
    }

    /// Opens what the Space file that Space `id` was made from asks for, opening the Space first.
    /// Each entry is an address for the Space's browser, or an app. The list comes from the Space's
    /// sealed record, never from the screen. Returns the agent's answers.
    pub fn open_from_file(self: &Arc<Self>, id: &str) -> Result<Vec<String>, Error> {
        let entries = self.engine.lock().unwrap().file_opens(id);
        let v = self.open(id)?;
        v.grant_focus();
        let mut out = Vec::new();
        for e in entries {
            out.push(match e.address {
                Some(url) => v.session.lock().unwrap().open_link(&url)?,
                None => {
                    let app = self.engine.lock().unwrap().file_app(id, &e.app)?;
                    self.launch(id, &app)?
                }
            });
        }
        Ok(out)
    }

    /// Asks the agent to start `app`, and returns its answer. An app that came with a kit is also
    /// told whether it may work without asking, as the Space's sealed record says.
    fn ask_launch(
        &self,
        v: &SpaceView,
        id: &str,
        app: &str,
    ) -> Result<String, sealedoff_engine::EngineError> {
        if app.starts_with("sealedoff-kit-") {
            let (without_asking, project) = {
                let eng = self.engine.lock().unwrap();
                (eng.without_asking(id), eng.project_of(id))
            };
            v.session
                .lock()
                .unwrap()
                .launch_kit(app, without_asking, project)
        } else {
            v.session.lock().unwrap().launch(app)
        }
    }

    /// Opens `app` in Space `id`, and waits for its first window on the Mac's screen.
    ///
    /// `start` unlocks and starts the Space if it is closed or paused. `stage` is called at each
    /// stage. An app that is open already comes to the front instead. Fails with [`OpeningAnother`]
    /// while another app is opening in the Space.
    pub fn launch_staged(
        self: &Arc<Self>,
        id: &str,
        app: &str,
        start: &dyn Fn(&mut SpaceManager) -> Result<(), EngineError>,
        stage: &dyn Fn(Stage),
    ) -> Result<Launched, Error> {
        let files = app == FILES;
        if !files {
            self.engine.lock().unwrap().check_launch(id, app)?;
        }
        // Open the Space first, if it is closed or paused.
        let paused = self.engine.lock().unwrap().is_paused(id);
        if self.space(id).is_none() || paused {
            stage(Stage::Unlocking);
            self.open_staged(id, start, &|| {
                stage(match self.turning(id) {
                    Some(_) => Stage::Resuming,
                    None => Stage::Starting,
                })
            })?;
        }
        let v = self.space(id).ok_or("the Space closed")?;
        // The Space may be open and still be set up by its start-up script.
        self.startup_wait(&v);
        // An app that is open already only comes to the front.
        if self.focus_app(id, app) {
            return Ok(Launched::AlreadyOpen);
        }
        // The engine is asked again, since the Space may have started from another template version
        // than before.
        if !files {
            self.engine.lock().unwrap().check_launch(id, app)?;
        }
        if !v.launches.begin(app) {
            return Err(OpeningAnother.into());
        }
        stage(Stage::Opening);
        // The app's place in the Dock is made ready while the app starts, and appears together with
        // its window.
        let face = self.face_of(id, app);
        {
            let frame = v.frame();
            windowhost::prepare(v.slot, &face, frame.look(), &frame.name);
        }
        v.faces.lock().unwrap().insert(app.to_string(), face);
        let _ready = Ready(v.slot, app);
        v.grant_focus();
        // Ask the agent to start the app. If it fails or refuses, there is no window to wait for.
        let asked = if files {
            v.session.lock().unwrap().open_files(&[])
        } else {
            self.ask_launch(&v, id, app)
        };
        let out = match asked {
            Ok(out) => out,
            Err(e) => {
                v.launches.abandon();
                return Err(e.into());
            }
        };
        let did = if files { Did::Opened } else { Did::Started };
        if let Err(why) = did.or_why(out) {
            v.launches.abandon();
            return Err(why);
        }
        {
            let mut l = v.launched.lock().unwrap();
            l.retain(|a| a != app);
            l.push(app.to_string());
        }
        Ok(v.launches
            .wait(SLOW_AFTER, WINDOW_LIMIT, || stage(Stage::Slow)))
    }

    /// Stops waiting for the app that is opening in Space `id`. The app's window still opens if it
    /// comes.
    pub fn stop_waiting(&self, id: &str) {
        if let Some(v) = self.space(id) {
            v.launches.stop();
        }
    }

    /// Lets the app that is opening in Space `id` give way to another, if it is already slow.
    pub fn give_way(&self, id: &str) {
        if let Some(v) = self.space(id) {
            v.launches.give_way();
        }
    }

    /// Brings the windows of `app` in Space `id` to the front. Returns false when it has none.
    pub fn focus_app(&self, id: &str, app: &str) -> bool {
        let Some(v) = self.space(id) else {
            return false;
        };
        let open: Vec<u32> = v.windows.lock().unwrap().iter().map(|w| w.id).collect();
        let mine = v.launches.windows_of(app, &open);
        for w in &mine {
            windowhost::focus(global(v.slot, *w));
        }
        !mine.is_empty()
    }

    /// Brings one window of Space `id` to the front. Returns false when the window is gone.
    pub fn focus_window(&self, id: &str, window: u32) -> bool {
        let Some(v) = self.space(id) else {
            return false;
        };
        let open = v.windows.lock().unwrap().get(window).is_some();
        if open {
            windowhost::focus(global(v.slot, window));
        }
        open
    }

    /// Brings all windows of Space `id` to the front. Returns false when it has none.
    pub fn focus(&self, id: &str) -> bool {
        let Some(v) = self.space(id) else {
            return false;
        };
        let windows = v.windows();
        for w in &windows {
            windowhost::focus(*w);
        }
        !windows.is_empty()
    }
}
