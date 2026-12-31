// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides when the apps in the Spaces are updated, and what the Updates page shows (UP-11 to
//! UP-26).
//!
//! This part has no VM and no screen. It holds the user's choices (on, paused or off, and by which
//! route downloads travel), and works out from the state of the templates and the Spaces what is to
//! be said and done. The results are keys and names, never sentences: the words belong to the app.
//! SealedOff itself is updated by the app (`crates/host/src/newer.rs`), which keeps here what it has
//! seen.
//!
//! How it works:
//! 1. [`moment`] says whether the daily update may start by itself: the Mac is on power and left
//!    alone, or the update has waited for days.
//! 2. After an update a running Space is still on its old apps. A Space with no window open is
//!    restarted by itself ([`SpaceManager::restart_by_themselves`]). A Space with a window waits
//!    for the user.
//! 3. [`SpaceManager::update_rows`] gives each Space with something to report a row, and
//!    [`heading`] picks the most pressing one for the page.
//! 4. *Finish updating* closes the Spaces that wait. [`SpaceManager::update_plan`] lists them, with
//!    what becomes of each ([`After`]).
//!
//! Where it fits:
//! - The app asks and acts (`crates/host/src/updates.rs`): it starts the builds, shows the page
//!   and carries out the plan.
//! - Which templates are due is in `templates/due.rs`, what a build does is in `templates/`, and
//!   the line of builds is `jobs.rs`.

use crate::templates::Why;
use crate::DAY;
use crate::{EngineError, SpaceManager};
use sealedoff_policy::Endpoint;
use serde::{Deserialize, Serialize};

/// How often the apps of a template in use are updated, in seconds (TP-8).
pub const UPDATE_EVERY: u64 = DAY;

/// How long an update waits for a quiet moment on power before it goes ahead anyway (TP-8), so that
/// a laptop that is never both plugged in and left alone is updated too. The value is a choice, not
/// a measurement.
pub const GO_AHEAD_AFTER: u64 = 3 * DAY;

/// How long a Space may be open on older apps, or an update stay undone, before the sidebar, the
/// Spaces page and the menu bar panel mention it (UP-16). The value is a choice, not a measurement.
pub const TOLD_AFTER: u64 = 7 * DAY;

/// How long a template may go without a successful update before the page's heading names it
/// (UP-15). Until then a failure is only shown in its row, because the next try may succeed. The
/// value is a choice, not a measurement.
pub const LASTING_AFTER: u64 = 3 * DAY;

/// How old the last successful check may be before the page stops saying *up to date* (UP-15).
pub const STALE_AFTER: u64 = 14 * DAY;

/// How long the Mac must be left alone before a Space with no window open is restarted on its new
/// apps (UP-12), in seconds.
pub const ALONE_FOR: u64 = 5 * 60;

/// How long the Mac must be left alone on power before a plan for *Tonight* runs, in seconds. The
/// value is a choice, not a measurement.
pub const TONIGHT_ALONE_FOR: u64 = 30 * 60;
/// How long the user's yes to *Tonight* counts, in seconds.
pub const TONIGHT_STANDS: u64 = DAY;

/// By how many seconds the newest thing seen may be ahead of this Mac's clock, because two clocks
/// never agree completely.
const CLOCK_GRACE: u64 = 60;

/// Checks whether the daily update may start now: the Mac is on power and left alone
/// (`quiet_on_power`), or the update has waited for [`GO_AHEAD_AFTER`]. `overdue` is for how many
/// seconds past its day the longest waiting update has waited.
pub fn moment(quiet_on_power: bool, overdue: Option<u64>) -> bool {
    quiet_on_power || overdue.is_some_and(|waited| waited >= GO_AHEAD_AFTER)
}

// The switch and the pause (UP-20).

/// The end of a pause that has none: *until I say*.
pub const UNTIL_I_SAY: u64 = u64::MAX;

/// By which route SealedOff's own downloads travel (UP-24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Route {
    /// From this Mac's own address.
    #[default]
    Direct,
    /// Through a Tor gateway that no Space uses.
    Tor,
}

/// What the user chose about updates. It is kept in a sealed record. If the seal does not hold, the
/// record is not used, and nothing is fetched until the user has been asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    /// Whether the apps in the Spaces are kept up to date at all.
    pub on: bool,
    /// The end of a pause (seconds since 1970), or [`UNTIL_I_SAY`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_until: Option<u64>,
    /// The way SealedOff's own downloads take.
    #[serde(default)]
    pub route: Route,
}

impl Default for Choices {
    fn default() -> Self {
        Choices {
            on: true,
            paused_until: None,
            route: Route::Direct,
        }
    }
}

/// Whether updates run, for the page, the sidebar and the menu bar panel: they are on, paused or
/// off, or the record can't be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "is", content = "until", rename_all = "snake_case")]
pub enum Standing {
    On,
    /// Paused until this time (seconds since 1970), or [`UNTIL_I_SAY`].
    Paused(u64),
    Off,
    /// The record of the user's choice can't be trusted. Nothing is fetched until the user answers
    /// again.
    Untrusted,
}

impl Standing {
    /// Checks whether SealedOff fetches anything by itself. *Check now* is asked for by the user,
    /// so it does not count.
    pub fn by_itself(self) -> bool {
        self == Standing::On
    }
}

impl Choices {
    /// Returns whether updates run at `now`. A pause ends by itself when its time is up.
    pub fn standing(&self, now: u64) -> Standing {
        match self.paused_until {
            _ if !self.on => Standing::Off,
            Some(until) if until > now => Standing::Paused(until),
            _ => Standing::On,
        }
    }
}

// The rows and the heading of the page (UP-15).

/// What there is to report about the apps of one Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum RowState {
    /// The Space runs on older apps than its template holds. With `windows`, one of its windows is
    /// open, so it waits for the user; without, it is restarted when the Mac is left alone.
    Older {
        windows: bool,
    },
    /// The user undid an update or, for `Kept`, keeps the apps as they are.
    Undone,
    Kept,
    /// An update waits for the user's yes, because these apps would go.
    Asks {
        apps: Vec<String>,
    },
    /// Its apps could not be updated. `lasting`: for so long that the heading names it.
    Failed {
        lasting: bool,
    },
}

/// One row of the page: a Space, what there is to report about it, since when, and which apps
/// changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    /// The Space's id, and below its name.
    pub space: String,
    pub name: String,
    /// The id of the template that its apps come from.
    pub template: String,
    /// What there is to report.
    #[serde(flatten)]
    pub state: RowState,
    /// Since when this is so (seconds since 1970).
    pub since: u64,
    /// The names of a few apps that changed. `more` is how many other packages did.
    pub what: Vec<String>,
    pub more: usize,
    /// Whether the Space is running, so that it can be restarted from the row.
    pub running: bool,
}

/// The page's heading, in the order of how pressing each is. The page says *up to date* only when
/// none of the others applies. `Untrusted`, `Off` and `Paused` are about the user's choice
/// ([`Standing`]), the others about the Spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Heading {
    Untrusted,
    Off,
    Paused {
        until: u64,
    },
    /// This Mac's clock is earlier than the newest thing SealedOff has seen.
    Clock,
    /// These Spaces are open on older apps and wait for a restart.
    Waits {
        names: Vec<String>,
    },
    /// The apps in these Spaces have not been updated since `since`, because it kept failing.
    Lasting {
        names: Vec<String>,
        since: u64,
    },
    /// There was no successful check since `since`.
    Stale {
        since: u64,
    },
    /// Everything is up to date except these Spaces, where an update was undone or the apps are
    /// kept.
    Except {
        names: Vec<String>,
    },
    UpToDate,
}

/// What the sidebar, the Spaces page and the menu bar panel say about updates, if anything (UP-16).
/// It never holds a Space's name, because other people may see the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Told {
    /// The record of the user's choice can't be trusted.
    Untrusted,
    Off,
    Paused,
    /// A Space has been open on older apps for a long time.
    Finish,
    /// Something on the page needs the user's attention: the clock, a failure, or an update that
    /// asks.
    Look,
    /// An update has been undone for a long time.
    Undone,
}

/// Returns the heading for the page. `checked` is the last successful check, and `seen` the newest
/// time found in any template's record, by which a wrong clock is noticed.
pub fn heading(
    standing: Standing,
    rows: &[Row],
    checked: Option<u64>,
    seen: u64,
    now: u64,
) -> Heading {
    // Collects the names of the Spaces whose row `pick` accepts, each once.
    let names = |pick: &dyn Fn(&Row) -> bool| -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for r in rows.iter().filter(|r| pick(r)) {
            if !names.contains(&r.name) {
                names.push(r.name.clone());
            }
        }
        names
    };
    // Spaces that wait, that keep failing, and that are kept back on purpose.
    let waits = names(&|r| matches!(r.state, RowState::Older { windows: true }));
    let lasting = names(&|r| matches!(r.state, RowState::Failed { lasting: true }));
    let except = names(&|r| matches!(r.state, RowState::Undone | RowState::Kept));
    // The first that applies, from the most pressing down.
    match standing {
        Standing::Untrusted => Heading::Untrusted,
        Standing::Off => Heading::Off,
        Standing::Paused(until) => Heading::Paused { until },
        _ if seen > now + CLOCK_GRACE => Heading::Clock,
        _ if !waits.is_empty() => Heading::Waits { names: waits },
        _ if !lasting.is_empty() => Heading::Lasting {
            names: lasting,
            since: rows
                .iter()
                .filter(|r| matches!(r.state, RowState::Failed { lasting: true }))
                .map(|r| r.since)
                .min()
                .unwrap_or(now),
        },
        _ if checked.is_some_and(|at| now.saturating_sub(at) > STALE_AFTER) => Heading::Stale {
            since: checked.unwrap_or(0),
        },
        _ if !except.is_empty() => Heading::Except { names: except },
        _ => Heading::UpToDate,
    }
}

/// Returns what is said outside the page, if anything. A Space that is open on older apps shows
/// this on its own windows from the first day, but outside the page only after [`TOLD_AFTER`].
pub fn told(heading: &Heading, rows: &[Row], now: u64) -> Option<Told> {
    let long = |pick: &dyn Fn(&RowState) -> bool| {
        rows.iter()
            .any(|r| pick(&r.state) && now.saturating_sub(r.since) >= TOLD_AFTER)
    };
    match heading {
        Heading::Untrusted => Some(Told::Untrusted),
        Heading::Off => Some(Told::Off),
        Heading::Paused { .. } => Some(Told::Paused),
        Heading::Clock | Heading::Lasting { .. } | Heading::Stale { .. } => Some(Told::Look),
        Heading::Waits { .. } if long(&|s| matches!(s, RowState::Older { windows: true })) => {
            Some(Told::Finish)
        }
        _ if rows
            .iter()
            .any(|r| matches!(r.state, RowState::Asks { .. })) =>
        {
            Some(Told::Look)
        }
        _ if long(&|s| matches!(s, RowState::Undone)) => Some(Told::Undone),
        _ => None,
    }
}

// The plan behind *Finish updating* (UP-13, UP-14).

/// What becomes of a Space that the plan closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum After {
    /// It is opened again, with the apps that were open in it.
    Reopens,
    /// It is opened again, but asks for its own password or Touch ID first, as at any start.
    ReopensAsking,
    /// It is set to keep running, so it starts by itself, once, and waits for Touch ID.
    StartsItself,
    /// It goes online through Tor or a VPN, or has no internet, so the plan does not open it again.
    StaysClosed,
    /// It forgets, so what is in it is erased, and it is not opened again.
    Erased,
}

/// Something going on in a Space that the user would want to know before it closes: it plays sound,
/// hears the microphone, has a device, is sending a file, or runs containers or a database in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Busy {
    Sound,
    Microphone,
    Device,
    Sending,
    /// A container runs in it, or a program is connected to its database.
    Service,
}

/// What the plan has to know about one running Space.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// Whether one of its windows is open.
    pub windows: bool,
    /// What is going on in it.
    pub busy: Vec<Busy>,
    /// Whether it is set to keep running.
    pub keeps_running: bool,
    /// A throwaway, or a Space that forgets.
    pub forgets: bool,
    /// It reaches the internet through Tor or a VPN, or not at all.
    pub hidden: bool,
    /// Starting it asks nothing, because it opens with SealedOff.
    pub opens_unasked: bool,
}

impl Facts {
    /// Returns what becomes of the Space when the plan closes it.
    pub fn after(&self) -> After {
        match self {
            f if f.forgets => After::Erased,
            f if f.hidden => After::StaysClosed,
            f if f.keeps_running => After::StartsItself,
            f if f.opens_unasked => After::Reopens,
            _ => After::ReopensAsking,
        }
    }

    /// Checks whether the Space may be restarted on its new apps without asking the user (UP-12).
    /// That is so if it has no window and is not busy with anything, if the plan would open it
    /// again, and if opening it asks nothing.
    pub fn by_itself(&self) -> bool {
        !self.windows && self.busy.is_empty() && self.after() == After::Reopens
    }
}

/// One line of the sheet that asks before *Finish updating*: a Space that the plan would close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanLine {
    /// The Space's id, and below its name.
    pub space: String,
    pub name: String,
    /// What becomes of it, and below what is going on in it.
    pub after: After,
    pub busy: Vec<Busy>,
}

/// What *Finish updating* would do, for the sheet that the Mac draws. The web page can't add a
/// Space to it; it only asks for everything, for the sheet's ticks, or for one row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub lines: Vec<PlanLine>,
}

impl Plan {
    /// Checks whether closing the `ticked` Spaces erases anything, so that the button says so
    /// (*Close, erase and update*).
    pub fn erases(&self, ticked: &[String]) -> bool {
        self.lines
            .iter()
            .any(|l| l.after == After::Erased && ticked.contains(&l.space))
    }

    /// Returns the lines of the plan that were ticked, each once and in the plan's order. A tick
    /// for a Space that is not in the plan is ignored.
    pub fn ticked(&self, ticks: &[String]) -> Vec<&PlanLine> {
        self.lines
            .iter()
            .filter(|l| ticks.contains(&l.space))
            .collect()
    }
}

/// The user's yes to finish updating these Spaces *Tonight*. It is carried out the first time the
/// Mac is locked or has been left alone on power for [`TONIGHT_ALONE_FOR`]. It is only kept in
/// memory, and lapses after a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tonight {
    /// The ids of the Spaces that were ticked.
    pub spaces: Vec<String>,
    /// When the user said yes (seconds since 1970).
    pub asked: u64,
}

impl Tonight {
    /// Checks whether to start now: the Mac is `locked`, or was left alone on power for
    /// `alone_on_power` seconds.
    pub fn moment(&self, locked: bool, alone_on_power: Option<u64>, now: u64) -> bool {
        self.stands(now) && (locked || alone_on_power.is_some_and(|s| s >= TONIGHT_ALONE_FOR))
    }

    /// Checks whether the user's yes still counts.
    pub fn stands(&self, now: u64) -> bool {
        now.saturating_sub(self.asked) < TONIGHT_STANDS
    }
}

/// The sealed record that holds [`Choices`].
const RECORD: &str = "updates.json";
/// The feed's line when this version can't read that record.
const UNREADABLE: &str = "feed.safety.unreadable.updates";

/// The user's choices as the engine holds them.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    choices: Choices,
    /// The record could not be trusted, so nothing is fetched until the user has answered.
    untrusted: bool,
}

/// Everything the Updates page shows, in keys and names.
#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub standing: Standing,
    pub route: Route,
    pub heading: Heading,
    /// What the sidebar and the other places outside the page say, if anything.
    pub told: Option<Told>,
    /// The Spaces with something to report.
    pub rows: Vec<Row>,
    /// The last successful check for updates (seconds since 1970); `None` before the first.
    pub checked: Option<u64>,
    /// How many Spaces have no row: *Your other Spaces are up to date.*
    pub others: usize,
    /// The last update of each template in use, newest first, for *What changed lately*.
    pub lately: Vec<Lately>,
    /// The time by which all of this was worked out.
    pub now: u64,
}

/// One line of *What changed lately*. It never names a Space that forgets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lately {
    /// When the version was made (seconds since 1970).
    pub at: u64,
    /// The names of a few apps that changed, and below how many other packages did.
    pub what: Vec<String>,
    pub more: usize,
    /// The names of the Spaces on these apps.
    pub spaces: Vec<String>,
    /// A Space on these apps, if the update can be undone, for the line's button.
    pub undo: Option<String>,
}

/// How many apps a row names before it says *and more*.
const NAMED: usize = 2;

impl SpaceManager {
    /// Reads the user's choices at start. A record that can't be trusted or read may have said no,
    /// so it is neither used nor written over, and nothing is fetched until the user has been asked
    /// (UP-20).
    pub(crate) fn load_updates(&mut self) {
        use crate::sealed::Choices as Found;
        let (choices, untrusted) = match self.read_choices(RECORD, UNREADABLE) {
            Found::Read(choices) => (choices, false),
            Found::Missing => (Choices::default(), false),
            Found::Untrusted | Found::Unreadable => (Choices::default(), true),
        };
        self.updates = Kept { choices, untrusted };
    }

    /// Saves `choices` as the user's answer. If that fails, the earlier choices still hold.
    fn choose_updates(&mut self, choices: Choices) -> Result<(), EngineError> {
        self.root
            .write(RECORD, &serde_json::to_vec_pretty(&choices)?)?;
        self.updates = Kept {
            choices,
            untrusted: false,
        };
        Ok(())
    }

    /// Returns the templates that *Check now* updates: every one in use that may be updated,
    /// however recent its last update. The user asked for it, so neither the switch nor a pause
    /// matters. If the record of the choices could not be trusted, the list is empty until the user
    /// has answered.
    pub fn updates_to_check(&self) -> Result<Vec<String>, EngineError> {
        self.require_terms()?;
        if self.updates.untrusted {
            return Ok(Vec::new());
        }
        Ok(self.templates_due(0))
    }

    /// Makes running Space `id` look as if it had started on older apps than its template has now,
    /// as after an update while it was open. Only for the journeys (tests on the real app); no
    /// image changes.
    #[cfg(feature = "pretend")]
    pub fn pretend_older(&mut self, id: &str) -> bool {
        let Some(template) = self.space(id).and_then(|r| r.template.clone()) else {
            return false;
        };
        match self.running.get_mut(id) {
            Some(r) if r.booted.is_some() => r.booted = Some("older".into()),
            _ => return false,
        }
        // A real update would have written the template's version just now.
        if let Ok(t) = self.template_mut(&template) {
            t.current.at = crate::now();
        }
        true
    }

    /// Returns whether updates run now.
    pub fn updates_standing(&self) -> Standing {
        if self.updates.untrusted {
            Standing::Untrusted
        } else {
            self.updates.choices.standing(crate::now())
        }
    }

    /// Returns by which route SealedOff's own downloads travel now.
    pub fn updates_route(&self) -> Route {
        self.updates.choices.route
    }

    /// Turns updates on or off. Any answer also replaces a record that could not be trusted, and
    /// turning updates on ends a pause.
    pub fn set_updates(&mut self, on: bool) -> Result<(), EngineError> {
        self.require_terms()?;
        let mut choices = self.updates.choices.clone();
        choices.on = on;
        if on {
            choices.paused_until = None;
        }
        self.choose_updates(choices)?;
        self.note_update(
            if on {
                "feed.update.on"
            } else {
                "feed.update.off"
            },
            None,
        );
        Ok(())
    }

    /// Pauses updates until `until` (with [`UNTIL_I_SAY`] for good), or ends a pause with `None`.
    pub fn pause_updates(&mut self, until: Option<u64>) -> Result<(), EngineError> {
        self.require_terms()?;
        let mut choices = self.updates.choices.clone();
        choices.paused_until = until;
        self.choose_updates(choices)?;
        let key = match until {
            Some(_) => "feed.update.paused",
            None => "feed.update.resumed",
        };
        self.note_update(key, None);
        Ok(())
    }

    /// Writes a line about updates in the Audit log (UP-26). With `space` it is that Space's line,
    /// and a Space that forgets gets none.
    pub fn note_update(&self, key: &str, space: Option<&str>) {
        let to = match space {
            Some(id) => Endpoint::Space(id.into()),
            None => Endpoint::Mac,
        };
        self.note_or_say(key, Endpoint::Mac, to, None, None);
    }

    /// Returns what an update of `template` changed: the names of a few apps whose own package
    /// changed, and how many other packages did.
    fn what_changed(&self, template: &str) -> (Vec<String>, usize) {
        let Ok(t) = self.template(template) else {
            return (Vec::new(), 0);
        };
        let moved = &t.current.changed;
        let mut names: Vec<String> = Vec::new();
        for a in t.current.apps.iter().flatten() {
            if moved.iter().any(|c| c.name == a.package) && !names.contains(&a.name) {
                names.push(a.name.clone());
            }
        }
        let shown: Vec<String> = names.into_iter().take(NAMED).collect();
        let more = moved.len().saturating_sub(shown.len());
        (shown, more)
    }

    /// Returns the page's rows: one for each Space with something to report, and only the most
    /// pressing thing about it. `windows` says whether a running Space has a window open.
    pub fn update_rows(&self, windows: &dyn Fn(&str) -> bool) -> Vec<Row> {
        let now = crate::now();
        let mut rows = Vec::new();
        // A Space without a template (a Mac Space) has no apps to update.
        for r in self.spaces() {
            let Some(template) = r.template.as_deref() else {
                continue;
            };
            let Ok(t) = self.template(template) else {
                continue;
            };
            let running = self.is_running(&r.id);
            // In order: an update that asks, older apps, apps kept as they are, a failure.
            let (state, since) = if let Some(a) = &t.asks {
                (
                    RowState::Asks {
                        apps: a.names.clone(),
                    },
                    a.at,
                )
            } else if self.is_behind(&r.id) {
                (
                    RowState::Older {
                        windows: windows(&r.id),
                    },
                    t.current.at,
                )
            } else if let Some(h) = t.held {
                let state = match h.why {
                    Why::Undone => RowState::Undone,
                    Why::Kept => RowState::Kept,
                };
                (state, h.at)
            } else if let Some((at, _)) = &t.failed {
                let good = t.updated_at.unwrap_or(*at);
                (
                    RowState::Failed {
                        lasting: now.saturating_sub(good) >= LASTING_AFTER,
                    },
                    good,
                )
            } else {
                continue;
            };
            // Only a Space on older apps says what changed.
            let (what, more) = match state {
                RowState::Older { .. } => self.what_changed(template),
                _ => (Vec::new(), 0),
            };
            // Everything the row shows.
            rows.push(Row {
                space: r.id.clone(),
                name: r.name.clone(),
                template: template.to_string(),
                state,
                since,
                what,
                more,
                running,
            });
        }
        // Rows that wait for the user come first. The others keep their order, so that the page
        // does not jump.
        rows.sort_by_key(|r| !matches!(r.state, RowState::Older { windows: true }));
        rows
    }

    /// Returns everything the Updates page shows.
    pub fn updates_view(&self, windows: &dyn Fn(&str) -> bool) -> View {
        let now = crate::now();
        let rows = self.update_rows(windows);
        let used = self.templates_used();
        // Returns the newest of a time over all templates in use.
        let of = |pick: &dyn Fn(&crate::templates::Template) -> Option<u64>| {
            used.iter()
                .filter_map(|id| self.template(id).ok())
                .filter_map(pick)
                .max()
        };
        let checked = of(&|t| t.updated_at);
        let seen = of(&|t| t.updated_at.max(Some(t.current.at))).unwrap_or(0);
        let standing = self.updates_standing();
        // The heading and what is said outside the page follow from the rows.
        let heading = heading(standing, &rows, checked, seen, now);
        let told = told(&heading, &rows, now);
        let spaces = self.spaces().filter(|r| r.template.is_some()).count();
        let with_rows: std::collections::BTreeSet<&str> =
            rows.iter().map(|r| r.space.as_str()).collect();
        // What changed lately: one line for each template whose version came from an update.
        let mut lately: Vec<Lately> = used
            .iter()
            .filter_map(|id| self.template(id).ok())
            .filter(|t| !t.current.changed.is_empty())
            .map(|t| {
                let (what, more) = self.what_changed(&t.id);
                let on: Vec<&crate::SpaceRecord> = self
                    .spaces()
                    .filter(|r| r.template.as_deref() == Some(t.id.as_str()))
                    .collect();
                Lately {
                    at: t.current.at,
                    what,
                    more,
                    // A Space that forgets is not named, because this can be read later.
                    spaces: on
                        .iter()
                        .filter(|r| !r.disposable && !r.throwaway)
                        .map(|r| r.name.clone())
                        .collect(),
                    undo: (t.previous.is_some()
                        && t.change == Some(crate::templates::Change::Update))
                    .then(|| on.first().map(|r| r.id.clone()))
                    .flatten(),
                }
            })
            .collect();
        lately.sort_by_key(|l| std::cmp::Reverse(l.at));
        View {
            standing,
            route: self.updates_route(),
            heading,
            told,
            others: spaces - with_rows.len(),
            rows,
            checked,
            lately,
            now,
        }
    }

    /// Returns what the plan has to know about running Space `id`. The Mac host session says
    /// whether it has `windows` and is `sending` a file. `restart_only`: SealedOff itself keeps
    /// running, so a restart of the Space asks nothing.
    pub fn update_facts(
        &self,
        id: &str,
        windows: bool,
        sending: bool,
        restart_only: bool,
    ) -> Facts {
        let Some(r) = self.space(id) else {
            return Facts::default();
        };
        // Everything that the user would notice if the Space closed now.
        let mut busy = Vec::new();
        if self.sound_now(id).is_some_and(|s| s.playing) {
            busy.push(Busy::Sound);
        }
        if self.listening_now().is_some_and(|l| l.space == id) {
            busy.push(Busy::Microphone);
        }
        if self.device_of(id).is_some() {
            busy.push(Busy::Device);
        }
        if sending {
            busy.push(Busy::Sending);
        }
        if self.service_in_use(id) {
            busy.push(Busy::Service);
        }
        // A Space that is offline, or that does not show the Mac's own address, is not opened again
        // by the plan.
        let none = r.protection.network == sealedoff_policy::Network::None;
        Facts {
            windows,
            busy,
            keeps_running: self.keeps_running(id),
            forgets: r.disposable || r.throwaway,
            hidden: !r.internet.own_address() || none,
            opens_unasked: restart_only
                || self
                    .opens(id)
                    .is_ok_and(|u| u == sealedoff_policy::Unlock::WithSealedOff),
        }
    }

    /// Returns what *Finish updating* would close: every running Space on older apps. `live` says
    /// of a Space whether it has a window open, and whether it is sending a file.
    pub fn update_plan(&self, live: &dyn Fn(&str) -> (bool, bool)) -> Plan {
        let lines = self
            .update_rows(&|id| live(id).0)
            .into_iter()
            .filter(|r| matches!(r.state, RowState::Older { .. }))
            .map(|r| {
                let (windows, sending) = live(&r.space);
                let facts = self.update_facts(&r.space, windows, sending, true);
                PlanLine {
                    space: r.space,
                    name: r.name,
                    after: facts.after(),
                    busy: facts.busy,
                }
            })
            .collect();
        Plan { lines }
    }

    /// Returns the running Spaces on older apps that may be restarted now without asking the user
    /// (UP-12). There are none while updates are paused or off.
    pub fn restart_by_themselves(&self, live: &dyn Fn(&str) -> (bool, bool)) -> Vec<String> {
        if !self.updates_standing().by_itself() {
            return Vec::new();
        }
        self.update_rows(&|id| live(id).0)
            .into_iter()
            .filter(|r| matches!(r.state, RowState::Older { windows: false }))
            .filter(|r| {
                let (windows, sending) = live(&r.space);
                self.update_facts(&r.space, windows, sending, true)
                    .by_itself()
            })
            .map(|r| r.space)
            .collect()
    }

    /// Returns the names of the other Spaces on the same template as `id`, sorted: undoing an
    /// update takes them all back (UP-19).
    pub fn shares_apps_with(&self, id: &str) -> Vec<String> {
        let Some(template) = self.space(id).and_then(|r| r.template.clone()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = self
            .spaces()
            .filter(|r| r.template.as_deref() == Some(template.as_str()) && r.id != id)
            .map(|r| r.name.clone())
            .collect();
        names.sort();
        names
    }
}

/// The record of the newest version of SealedOff that the user was told about.
const TOLD: &str = "newer-told";
/// The record of the newest release note: when it was signed, and when it was last known whether
/// there is a newer version.
const SEEN: &str = "newer-seen";
/// The record of the version that could not be put in place.
const FAILED: &str = "newer-failed";
/// The record of the version that ran last.
const RAN: &str = "newer-ran";

impl crate::SpaceManager {
    /// Returns whether the user has yet to be told that `version` of SealedOff is there, and remembers
    /// that they are told now.
    pub fn tell_once(&self, version: &str) -> bool {
        let told = matches!(self.root.read(TOLD), crate::sealed::Record::Trusted(b) if b == version.as_bytes());
        !told && self.root.write(TOLD, version.as_bytes()).is_ok()
    }

    /// Returns when the newest release note that was seen had been signed, and when it was last known
    /// whether there is a newer version. Both are 0 if there is no record that can be trusted.
    pub fn newer_seen(&self) -> (u64, u64) {
        match self.root.read(SEEN) {
            crate::sealed::Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => (0, 0),
        }
    }

    /// Records a release note that was signed at `issued` and read at `now`. An older note never takes
    /// a newer one's place.
    pub fn set_newer_seen(&self, issued: u64, now: u64) {
        let seen = (issued.max(self.newer_seen().0), now);
        if let Err(e) = self
            .root
            .write(SEEN, &serde_json::to_vec(&seen).unwrap_or_default())
        {
            eprintln!("SealedOff: the release note's date was not kept: {e}");
        }
    }

    /// Records the first time that it could not be learned whether there is a newer version, so that
    /// the page can say since when.
    pub fn newer_not_known(&self, now: u64) {
        if self.newer_seen().1 == 0 {
            self.set_newer_seen(0, now);
        }
    }

    /// Returns whether `version` could not be put in place when that was tried.
    pub fn newer_failed(&self, version: &str) -> bool {
        matches!(self.root.read(FAILED), crate::sealed::Record::Trusted(b) if b == version.as_bytes())
    }

    /// Records that `version` could not be put in place, so that it is not fetched again and again.
    pub fn set_newer_failed(&self, version: &str) {
        let _ = self.root.write(FAILED, version.as_bytes());
    }

    /// Returns whether another version than `version` ran here last, and remembers this one. The first
    /// version that asks is not new.
    pub fn version_is_new(&self, version: &str) -> bool {
        let ran = self.root.read(RAN);
        if matches!(&ran, crate::sealed::Record::Trusted(b) if b == version.as_bytes()) {
            return false;
        }
        let kept = self.root.write(RAN, version.as_bytes()).is_ok();
        kept && matches!(ran, crate::sealed::Record::Trusted(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The daily update waits for the Mac to be on power and left alone, but no longer than three
    /// days (TP-8).
    #[test]
    fn the_daily_update_waits_for_a_quiet_moment_three_days_at_most() {
        assert!(moment(true, None));
        assert!(moment(true, Some(0)));
        assert!(!moment(false, None), "nothing is due");
        assert!(!moment(false, Some(GO_AHEAD_AFTER - 1)));
        assert!(moment(false, Some(GO_AHEAD_AFTER)), "on battery, in use");
    }

    /// There is one switch and a pause (UP-20). A pause ends by itself; off stays off.
    #[test]
    fn one_switch_and_a_pause() {
        let now = 1_800_000_000;
        let mut c = Choices::default();
        assert_eq!(c.standing(now), Standing::On);
        assert!(c.standing(now).by_itself());
        c.paused_until = Some(now + DAY);
        assert_eq!(c.standing(now), Standing::Paused(now + DAY));
        assert!(!c.standing(now).by_itself());
        assert_eq!(c.standing(now + DAY), Standing::On, "over without a word");
        c.paused_until = Some(UNTIL_I_SAY);
        assert_eq!(c.standing(now + 400 * DAY), Standing::Paused(UNTIL_I_SAY));
        c.on = false;
        assert_eq!(c.standing(now), Standing::Off, "off goes before a pause");
        assert!(!Standing::Untrusted.by_itself() && !Standing::Off.by_itself());
        // What was saved can be read again, and so can a record that was written before a field was
        // added.
        let kept = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Choices>(&kept).unwrap(), c);
        let old: Choices = serde_json::from_str(r#"{"on":true}"#).unwrap();
        assert_eq!(old, Choices::default());
    }

    fn row(name: &str, state: RowState, since: u64) -> Row {
        Row {
            space: name.to_lowercase(),
            name: name.into(),
            template: "everyday".into(),
            state,
            since,
            what: Vec::new(),
            more: 0,
            running: true,
        }
    }

    /// Every heading the page can have, the most pressing first, and never *up to date* while
    /// another one applies (UP-15).
    #[test]
    fn the_heading_says_which_and_never_up_to_date_meanwhile() {
        let now = 1_800_000_000;
        let h = |s, rows: &[Row], checked| heading(s, rows, checked, now, now);
        let older = row("Work", RowState::Older { windows: true }, now - DAY);
        let quiet = row("Notes", RowState::Older { windows: false }, now - DAY);
        let failed = row("Money", RowState::Failed { lasting: true }, now - 4 * DAY);
        let soon = row("Money", RowState::Failed { lasting: false }, now - DAY);
        let undone = row("Trust", RowState::Undone, now - DAY);
        let all = [older.clone(), failed.clone(), undone.clone()];

        assert_eq!(h(Standing::On, &[], Some(now)), Heading::UpToDate);
        assert_eq!(
            h(Standing::On, &[], None),
            Heading::UpToDate,
            "nothing to check"
        );
        assert_eq!(h(Standing::Untrusted, &all, Some(now)), Heading::Untrusted);
        assert_eq!(h(Standing::Off, &all, Some(now)), Heading::Off);
        let paused = Standing::Paused(now + DAY);
        assert_eq!(
            h(paused, &all, Some(now)),
            Heading::Paused { until: now + DAY }
        );
        let waits = Heading::Waits {
            names: vec!["Work".into()],
        };
        assert_eq!(h(Standing::On, &all, Some(now)), waits);
        // A Space with no window open is restarted by itself, so it waits for nobody.
        assert_eq!(h(Standing::On, &[quiet], Some(now)), Heading::UpToDate);
        let lasting = Heading::Lasting {
            names: vec!["Money".into()],
            since: now - 4 * DAY,
        };
        assert_eq!(h(Standing::On, &all[1..], Some(now)), lasting);
        // A failure that is not lasting is shown in its row, never in the heading.
        assert_eq!(h(Standing::On, &[soon], Some(now)), Heading::UpToDate);
        let stale = Heading::Stale {
            since: now - 15 * DAY,
        };
        assert_eq!(h(Standing::On, &all[2..], Some(now - 15 * DAY)), stale);
        let except = Heading::Except {
            names: vec!["Trust".into()],
        };
        assert_eq!(h(Standing::On, &all[2..], Some(now)), except);
        // Two Spaces on one template are both named, each once.
        let two = [
            older.clone(),
            older.clone(),
            row("Money", RowState::Older { windows: true }, now),
        ];
        let Heading::Waits { names } = h(Standing::On, &two, Some(now)) else {
            panic!()
        };
        assert_eq!(names, ["Work", "Money"]);
        // With a clock that is earlier than what SealedOff has seen, nothing can be said about
        // dates.
        assert_eq!(
            heading(Standing::On, &[], Some(now), now + 3600, now),
            Heading::Clock
        );
    }

    /// Outside the page, a Space that is open on older apps is mentioned only after a while, but
    /// updates that are off or paused are mentioned at once (UP-16).
    #[test]
    fn the_sidebar_says_it_in_words_after_a_while() {
        let now = 1_800_000_000;
        let say = |s, rows: &[Row]| told(&heading(s, rows, Some(now), now, now), rows, now);
        let fresh = [row("Work", RowState::Older { windows: true }, now - DAY)];
        let week = [row(
            "Work",
            RowState::Older { windows: true },
            now - TOLD_AFTER,
        )];
        assert_eq!(say(Standing::On, &[]), None);
        assert_eq!(say(Standing::On, &fresh), None, "its own windows say so");
        assert_eq!(say(Standing::On, &week), Some(Told::Finish));
        assert_eq!(say(Standing::Off, &[]), Some(Told::Off));
        assert_eq!(say(Standing::Paused(now + 9), &[]), Some(Told::Paused));
        assert_eq!(say(Standing::Untrusted, &[]), Some(Told::Untrusted));
        let undone = |since| [row("Work", RowState::Undone, since)];
        assert_eq!(say(Standing::On, &undone(now - DAY)), None);
        assert_eq!(
            say(Standing::On, &undone(now - TOLD_AFTER)),
            Some(Told::Undone)
        );
        let asks = [row(
            "Work",
            RowState::Asks {
                apps: vec!["GIMP".into()],
            },
            now,
        )];
        assert_eq!(say(Standing::On, &asks), Some(Told::Look));
        let failed = [row(
            "Work",
            RowState::Failed { lasting: true },
            now - 4 * DAY,
        )];
        assert_eq!(say(Standing::On, &failed), Some(Told::Look));
    }

    /// What becomes of each kind of Space that the plan closes, and which Spaces may be restarted
    /// without asking (UP-12).
    #[test]
    fn what_becomes_of_a_space_the_plan_closes() {
        let plain = Facts {
            opens_unasked: true,
            ..Default::default()
        };
        assert_eq!(plain.after(), After::Reopens);
        assert!(plain.by_itself());
        let of = |change: &dyn Fn(&mut Facts)| {
            let mut f = plain.clone();
            change(&mut f);
            f
        };
        assert_eq!(
            of(&|f| f.opens_unasked = false).after(),
            After::ReopensAsking
        );
        assert_eq!(of(&|f| f.hidden = true).after(), After::StaysClosed);
        assert_eq!(of(&|f| f.keeps_running = true).after(), After::StartsItself);
        assert_eq!(of(&|f| f.forgets = true).after(), After::Erased);
        // A Space that forgets is erased, whatever else it is; one that goes through Tor stays
        // closed even if it is set to keep running.
        let both = of(&|f| (f.forgets, f.hidden, f.keeps_running) = (true, true, true));
        assert_eq!(both.after(), After::Erased);
        assert_eq!(
            of(&|f| (f.hidden, f.keeps_running) = (true, true)).after(),
            After::StaysClosed
        );
        for not in [
            of(&|f| f.windows = true),
            of(&|f| f.busy = vec![Busy::Sound]),
            of(&|f| f.busy = vec![Busy::Microphone]),
            of(&|f| f.busy = vec![Busy::Device]),
            of(&|f| f.busy = vec![Busy::Sending]),
            of(&|f| f.keeps_running = true),
            of(&|f| f.forgets = true),
            of(&|f| f.hidden = true),
            of(&|f| f.opens_unasked = false),
        ] {
            assert!(!not.by_itself(), "{not:?}");
        }
    }

    /// The sheet's ticks choose among the plan's own lines and can add none (UP-13).
    #[test]
    fn the_ticks_choose_among_the_plans_own_lines() {
        let line = |space: &str, after| PlanLine {
            space: space.into(),
            name: space.to_uppercase(),
            after,
            busy: Vec::new(),
        };
        let plan = Plan {
            lines: vec![
                line("work", After::Reopens),
                line("sources", After::StaysClosed),
                line("throwaway-2", After::Erased),
            ],
        };
        let ticks = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let named = |v: &[&str]| -> Vec<String> {
            plan.ticked(&ticks(v))
                .iter()
                .map(|l| l.space.clone())
                .collect()
        };
        assert_eq!(
            named(&["sources", "work", "nope", "work"]),
            ["work", "sources"]
        );
        assert!(named(&[]).is_empty());
        assert!(!plan.erases(&ticks(&["work", "sources"])));
        assert!(plan.erases(&ticks(&["work", "throwaway-2"])));
    }

    /// *Tonight* counts for one night, and starts at the first lock or when the Mac is left alone
    /// on power.
    #[test]
    fn tonight_is_one_yes_for_one_night() {
        let asked = 1_800_000_000;
        let t = Tonight {
            spaces: vec!["work".into()],
            asked,
        };
        assert!(!t.moment(false, None, asked + 60));
        assert!(!t.moment(false, Some(TONIGHT_ALONE_FOR - 1), asked + 3600));
        assert!(t.moment(false, Some(TONIGHT_ALONE_FOR), asked + 3600));
        assert!(t.moment(true, None, asked + 60), "the first lock");
        assert!(
            !t.moment(true, None, asked + TONIGHT_STANDS),
            "the yes is over"
        );
    }

    // From here on, tests with an engine on the fake backend.

    use crate::testkit::{change, everyday, manager, updated};

    /// The choices are sealed (UP-20). If the record can't be trusted, nothing is fetched or
    /// restarted by itself until the user has answered, and the record is not written over.
    #[test]
    fn the_choices_are_sealed_and_an_untrusted_record_fetches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut m = manager(dir.path());
            assert_eq!(m.updates_standing(), Standing::On, "the start");
            m.pause_updates(Some(crate::now() + DAY)).unwrap();
            assert!(matches!(m.updates_standing(), Standing::Paused(_)));
            m.pause_updates(None).unwrap();
            assert_eq!(m.updates_standing(), Standing::On);
            m.set_updates(false).unwrap();
        }
        let record = dir.path().join(RECORD);
        {
            let m = manager(dir.path());
            assert_eq!(m.updates_standing(), Standing::Off, "kept across a quit");
        }
        // Somebody writes "on" into the record without its seal.
        std::fs::write(&record, br#"{"on":true}"#).unwrap();
        let mut m = manager(dir.path());
        assert_eq!(m.updates_standing(), Standing::Untrusted);
        assert!(!m.updates_standing().by_itself());
        assert!(m.restart_by_themselves(&|_| (false, false)).is_empty());
        assert_eq!(
            std::fs::read(&record).unwrap(),
            br#"{"on":true}"#,
            "not written over before its owner has said"
        );
        // The user's answer replaces the record.
        m.set_updates(true).unwrap();
        assert_eq!(m.updates_standing(), Standing::On);
        drop(m);
        assert_eq!(manager(dir.path()).updates_standing(), Standing::On);
        // Turning updates on ends a pause.
        let mut m = manager(dir.path());
        m.pause_updates(Some(UNTIL_I_SAY)).unwrap();
        m.set_updates(true).unwrap();
        assert_eq!(m.updates_standing(), Standing::On);
        let keys: Vec<String> = m.activity(0).into_iter().map(|e| e.key).collect();
        for key in ["feed.update.off", "feed.update.on", "feed.update.paused"] {
            assert!(keys.iter().any(|k| k == key), "{key} in {keys:?}");
        }
    }

    /// A Space that is open on older apps has a row that says what changed. With a window it waits
    /// and is named in the heading; without one it is restarted without asking. The plan lists it
    /// and what becomes of it (UP-12, UP-13, UP-15).
    #[test]
    fn a_space_on_older_apps_waits_with_a_window_and_moves_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox", "gimp"]);
        let name = m.space(&work).unwrap().name.clone();
        m.start(&work).unwrap();
        let none = |_: &str| false;
        let open = |_: &str| true;
        // Before the update there is nothing to report.
        let view = m.updates_view(&none);
        assert_eq!(view.heading, Heading::UpToDate);
        assert!(view.rows.is_empty() && view.others == 1 && view.told.is_none());
        assert!(view.checked.is_some());

        // An update while the Space is open: the page names the Space, the app that changed and one
        // more package.
        let moved = [
            change("firefox", "146.0-r0", "146.0.1-r0"),
            change("musl", "1", "2"),
        ];
        updated(&mut m, Some(2), &["firefox", "gimp"], &moved);
        let view = m.updates_view(&open);
        assert_eq!(
            view.heading,
            Heading::Waits {
                names: vec![name.clone()]
            }
        );
        assert_eq!(view.others, 0);
        let row = &view.rows[0];
        assert_eq!(row.state, RowState::Older { windows: true });
        assert_eq!(
            (row.what.clone(), row.more),
            (vec!["firefox".to_string()], 1)
        );
        assert!(row.running);
        assert_eq!(view.lately.len(), 1);
        assert_eq!(view.lately[0].spaces, std::slice::from_ref(&name));
        assert_eq!(view.lately[0].undo.as_deref(), Some(work.as_str()));
        // With a window open, the user decides.
        assert!(m.restart_by_themselves(&|_| (true, false)).is_empty());
        let plan = m.update_plan(&|_| (true, false));
        assert_eq!(plan.lines.len(), 1);
        assert_eq!(
            (plan.lines[0].space.as_str(), plan.lines[0].after),
            (work.as_str(), After::Reopens)
        );
        // Without one, and with nothing going on in it, it is restarted by itself, but not while it
        // sends a file.
        assert_eq!(m.updates_view(&none).heading, Heading::UpToDate);
        assert_eq!(
            m.restart_by_themselves(&|_| (false, false)),
            std::slice::from_ref(&work)
        );
        assert!(m.restart_by_themselves(&|_| (false, true)).is_empty());
        // It is not restarted while updates are paused or off.
        m.pause_updates(Some(crate::now() + DAY)).unwrap();
        assert!(m.restart_by_themselves(&|_| (false, false)).is_empty());
        assert!(matches!(
            m.updates_view(&open).heading,
            Heading::Paused { .. }
        ));
        m.pause_updates(None).unwrap();

        // After a restart nothing waits, and the update is still listed under *What changed
        // lately*.
        m.restart(&work).unwrap();
        let view = m.updates_view(&open);
        assert_eq!(view.heading, Heading::UpToDate);
        assert!(view.rows.is_empty() && view.lately.len() == 1);

        // While an update is undone, the page never says *up to date*, and the row says why.
        m.undo("everyday").unwrap();
        m.restart(&work).unwrap();
        let view = m.updates_view(&open);
        assert_eq!(view.heading, Heading::Except { names: vec![name] });
        assert_eq!(view.rows[0].state, RowState::Undone);
        m.lock(&work).unwrap();
    }

    /// In the plan, a Space that forgets is erased, and a Space without the Mac's own address stays
    /// closed. Neither is restarted by itself, and a Space that forgets is not named under *What
    /// changed lately*.
    #[test]
    fn what_forgets_or_hides_is_never_opened_by_the_plan() {
        use crate::appliances::Internet;
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox"]);
        // Three Spaces on one template: an ordinary one, one without internet, and one that
        // forgets.
        let hidden = m
            .create(crate::kinds::Kind::Work, Some("Sources"))
            .unwrap()
            .id;
        m.spaces.get_mut(&hidden).unwrap().internet = Internet::Off;
        let forgets = m
            .create(crate::kinds::Kind::Work, Some("Scratch"))
            .unwrap()
            .id;
        m.spaces.get_mut(&forgets).unwrap().disposable = true;
        for id in [&work, &hidden, &forgets] {
            m.start(id).unwrap();
        }
        updated(
            &mut m,
            Some(2),
            &["firefox"],
            &[change("firefox", "1", "2")],
        );
        // The plan opens only the first again, and says that the last is erased.
        let plan = m.update_plan(&|_| (true, false));
        let after = |id: &str| plan.lines.iter().find(|l| l.space == id).unwrap().after;
        assert_eq!(after(&work), After::Reopens);
        assert_eq!(after(&hidden), After::StaysClosed);
        assert_eq!(after(&forgets), After::Erased);
        assert!(plan.erases(std::slice::from_ref(&forgets)));
        assert!(!plan.erases(std::slice::from_ref(&work)));
        assert_eq!(
            m.restart_by_themselves(&|_| (false, false)),
            std::slice::from_ref(&work)
        );
        // The name of the Space that forgets is not in the list that can be read later.
        let view = m.updates_view(&|_| true);
        assert!(!view.lately[0].spaces.iter().any(|n| n == "Scratch"));
        assert!(view.lately[0].spaces.iter().any(|n| n == "Sources"));
        assert_eq!(m.shares_apps_with(&work), ["Scratch", "Sources"]);
        for id in [&work, &hidden, &forgets] {
            m.lock(id).unwrap();
        }
    }

    /// What is remembered about SealedOff's own versions: an older release note never replaces a newer
    /// one, and an update is noticed once.
    #[test]
    fn a_newer_release_note_stays_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        assert_eq!(m.newer_seen(), (0, 0));
        m.newer_not_known(50);
        m.newer_not_known(60);
        assert_eq!(m.newer_seen(), (0, 50), "since when it is not known");
        m.set_newer_seen(100, 200);
        m.set_newer_seen(90, 300);
        assert_eq!(m.newer_seen(), (100, 300));
        m.newer_not_known(400);
        assert_eq!(m.newer_seen(), (100, 300));
        assert!(!m.newer_failed("0.8.1"));
        m.set_newer_failed("0.8.1");
        assert!(m.newer_failed("0.8.1") && !m.newer_failed("0.8.2"));
        assert!(!m.version_is_new("0.8.0"), "the first is no update");
        assert!(!m.version_is_new("0.8.0"));
        assert!(m.version_is_new("0.8.1"));
        assert!(!m.version_is_new("0.8.1"));
    }
}
