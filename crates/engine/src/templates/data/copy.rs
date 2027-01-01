// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Copies a Space's disk: into a template's data, from there into a new Space, or into a set-up.
//!
//! A copy takes seconds and must not block the engine. A [`CopyJob`] is made with the engine's lock
//! held, runs without it, and is recorded with the lock held again. Until then no record names the
//! copied file, and the file is deleted with the job.
//!
//! How it works:
//! 1. One of the `prepare_…` functions checks the request, opens the disk to copy from and creates
//!    the new one under a new key. It also reserves the name and the ids, so that nothing else uses
//!    them meanwhile.
//! 2. [`CopyJob::run`] copies the written sectors, and compares a template's data with the digest
//!    in its record.
//! 3. [`SpaceManager::finish_copy`] moves the file into place, stores its key and records the Space
//!    or the template. If anything fails, everything is as it was.
//!
//! Where it fits:
//! - Called by the app (`crates/host/src/ready.rs`) and the CLI. What a template's data is, is
//!   explained in `data.rs`.

use super::*;

/// The room left free beside a copy, so that the Mac's disk is never filled completely.
pub(crate) const SPARE_ROOM: u64 = 1 << 30;

/// What a copy becomes once it is recorded.
pub(super) enum Becomes {
    /// A Space started from a template, or a template's set-up, which comes with its draft.
    Space(Box<SpaceRecord>, Option<Box<Template>>),
    /// The data of a template that was set up; this is its draft's id.
    SetUp(String),
    /// The data of a new template made from a Space: the Space's id and the template's name.
    FromSpace(String, String),
    /// A clone of a Space: its record, and the id of the Space it was made from.
    Clone(Box<SpaceRecord>, String),
}

/// What a template that is to be changed begins with.
pub enum Changing {
    /// A copy of its data, which has to be run and recorded first.
    Copy(Box<CopyJob>),
    /// The template holds no data, so the draft and the Space it is set up in exist already.
    Ready { draft: String, space: String },
}

impl From<CopyJob> for Changing {
    fn from(job: CopyJob) -> Self {
        Changing::Copy(Box::new(job))
    }
}

/// A copy that is ready to run without the engine's lock. If it is dropped before it is recorded,
/// the half-made file is deleted.
pub struct CopyJob {
    /// The disk to copy from, and the new one.
    from: Layered<File, File>,
    to: Layered<File, File>,
    /// The new disk's file, under its temporary name.
    part: Part,
    /// The new disk's key.
    key: VolumeKey,
    /// What the copied data must match, when it is a template's.
    expect: Option<Data>,
    /// What to record afterwards.
    done: Done,
    /// How far the copy is, for the screen.
    pub steps: Arc<Steps>,
    /// Set from outside to stop the copy.
    cancel: Arc<AtomicBool>,
    /// A copy of the disk that is read instead of the disk itself. It is deleted with the job.
    pub(super) still: Option<Part>,
}

/// The ending of a half-made copy's file name.
pub(super) const PART: &str = ".part";

/// The half-made file, which is deleted when this is dropped, unless it was moved into place.
pub(super) struct Part(pub(super) PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        // After a recorded copy there is no file by this name any more.
        crate::remove_said(&self.0);
    }
}

/// What to record once a copy is complete.
pub(super) struct Done {
    /// What the copy is to be recorded as.
    pub(super) becomes: Becomes,
    /// Where the file goes once it is complete.
    pub(super) part_of: PathBuf,
    /// The id that the new Space or data gets.
    pub(super) id: String,
    /// What the copy is made from, which can't be used meanwhile: a Space, or a template that is
    /// being changed.
    pub(super) source: Option<String>,
    /// The template whose data is copied, if it is a template's.
    pub(super) template: Option<String>,
}

/// A copy that ran, for [`SpaceManager::finish_copy`] to record, whether it succeeded or not.
pub struct Copied {
    /// What to record.
    done: Done,
    /// The new file, its key, its digest and the number of sectors, or why it failed.
    out: Result<(Part, VolumeKey, String, u64), EngineError>,
}

/// What a recorded copy became: a new Space, or one of the two below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Made {
    Space(Box<SpaceRecord>),
    /// A template's set-up is ready for changes: its draft, and its Space.
    SetUp {
        draft: String,
        space: String,
    },
    /// A saved template. `trim` are the packages of apps that were off in the Space it came from.
    Template {
        id: String,
        trim: Vec<String>,
    },
}

impl CopyJob {
    /// Returns the flag that stops the copy when it is set.
    pub fn cancel(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    /// Copies the disk, checks the copy and waits until it is safely stored. This takes seconds and
    /// needs no lock.
    pub fn run(self) -> Copied {
        let CopyJob {
            mut from,
            mut to,
            part,
            key,
            expect,
            done,
            steps,
            cancel,
            still,
        } = self;
        let mut copy = || -> Result<(String, u64), EngineError> {
            // Copy the sectors that were ever written, and hash them on the way.
            let total = from.written_sectors();
            steps.begin("copy");
            let digest = from
                .copy_written(&mut to, |n| {
                    steps.progress("copy", n * SECTOR as u64, total * SECTOR as u64);
                    !cancel.load(SeqCst)
                })?
                .ok_or(EngineError::Stopped(crate::jobs::Stop::Cancelled))?;
            let digest = hex(&digest);
            // A template's data must be exactly what was saved.
            if let Some(d) = &expect {
                if d.digest != digest || d.sectors != total {
                    return Err(EngineError::DataChanged(
                        done.template.clone().unwrap_or_default(),
                    ));
                }
            }
            steps.begin("lock");
            to.sync()?;
            Ok((digest, total))
        };
        let timed = sealedoff_devlog::span("disk", "-", || "copy a Space's data".into());
        let out = copy();
        timed.end(out.as_ref().err());
        // The new disk is closed before it is moved into place.
        drop(to);
        // What was read is closed, and deleted if it was made for this copy.
        drop(from);
        drop(still);
        Copied {
            done,
            out: out.map(|(digest, sectors)| (part, key, digest, sectors)),
        }
    }
}

/// Returns the steps of a copy, for the screen.
pub(super) fn copy_steps() -> Arc<Steps> {
    Steps::new(&["copy", "lock"])
}

/// Returns the entry that stands for "template `id` is being changed" among the ids that are being
/// copied. It has a space in it, which no id has.
pub(super) fn changing(id: &str) -> String {
    format!("change {id}")
}

impl SpaceManager {
    /// Prepares a change of template `id` (*Change it*): a draft whose set-up begins as a copy of
    /// its data. The template stays as it is until the draft is saved. If it has no data, or its
    /// data was lost, the set-up begins empty and needs no copy.
    pub fn prepare_change(
        &mut self,
        id: &str,
        secret: Option<Secret<'_>>,
    ) -> Result<Changing, EngineError> {
        self.require_terms()?;
        let src = self.template(id)?.clone();
        if src.stock || is_appliance_template(id) {
            return Err(EngineError::Stock(id.into()));
        }
        // It must not be in the middle of a build or of another change.
        if self.building.contains(id) {
            return Err(EngineError::Building(id.into()));
        }
        if src.draft.is_some()
            || self.draft_of(id).is_some()
            || self.copying.contains_key(&changing(id))
        {
            return Err(EngineError::BeingSetUp(id.into()));
        }
        // The draft is a copy of the template, which remembers what it changes.
        let mut t = src.clone();
        t.id = self.unique_id(id);
        t.previous = None;
        t.change = None;
        t.lost = false;
        t.from = Some(id.into());
        t.draft = Some(Draft {
            of: Some(id.into()),
        });
        let data = t.current.data.take().filter(|_| !src.lost);
        let Some(data) = data else {
            let (draft, space) = self.empty_set_up(t)?;
            return Ok(Changing::Ready { draft, space });
        };
        // Its set-up begins as a copy of the data.
        let record = self.set_up_record(&t);
        self.copy_data(
            &data,
            id,
            record.id.clone(),
            Becomes::Space(Box::new(record), Some(Box::new(t))),
            secret,
        )
        .map(Changing::from)
    }

    /// Prepares saving a draft (*Save template*): its set-up, which must be stopped, is copied as
    /// the template's data.
    pub fn prepare_save(&mut self, draft: &str) -> Result<CopyJob, EngineError> {
        self.require_terms()?;
        let t = self.template(draft)?;
        let of = match &t.draft {
            Some(d) => d.of.clone(),
            None => return Err(EngineError::NoSuchTemplate(draft.into())),
        };
        for id in [Some(draft.to_string()), of].into_iter().flatten() {
            if self.building.contains(&id) {
                return Err(EngineError::Building(id));
            }
        }
        // A template that waits for a build can't be saved, because its Spaces would start without
        // its apps.
        if t.needs_build_now(&hex(&self.base.sha256)) {
            return Err(EngineError::NotReady(draft.into()));
        }
        let space = self
            .set_up_of(draft)
            .map(|r| r.id.clone())
            .ok_or_else(|| EngineError::NoSuchSpace(draft.into()))?;
        self.copy_space(&space, Becomes::SetUp(draft.into()))
    }

    /// Prepares a new template called `name` from Space `id` (*Save as template…*): the Space,
    /// which must be stopped, is copied as the template's data.
    pub fn prepare_save_space(&mut self, id: &str, name: &str) -> Result<CopyJob, EngineError> {
        self.require_terms()?;
        if let Some(why) = self.not_a_template(id)? {
            return Err(EngineError::CannotBeTemplate(id.into(), why));
        }
        // A Space whose template was never built has nothing in it yet, and which apps it has is
        // not known.
        if self.record(id)?.fresh {
            return Err(EngineError::NotReady(self.record(id)?.name.clone()));
        }
        let name = self.check_name(name, None)?;
        self.copy_space(id, Becomes::FromSpace(id.into(), name))
    }

    /// Prepares a copy of Space `id`'s closed home as a template's data.
    pub(super) fn copy_space(
        &mut self,
        id: &str,
        becomes: Becomes,
    ) -> Result<CopyJob, EngineError> {
        let record = self.record(id)?.clone();
        if self.running.contains_key(id) {
            return Err(EngineError::Running(record.name));
        }
        if self.copying.contains_key(id) {
            return Err(EngineError::Copying(record.name));
        }
        self.not_paused(id)?;
        // Open its home with its stored key.
        let key = self.open_key(id, &record, Unlock::KeyStore)?.key;
        let from = Layered::open(
            self.private_base()?,
            file_rw(&self.top_path(id), false)?,
            &key,
        )?;
        // The copy gets a new id, under which its file and key are stored.
        let data = new_data_id()?;
        fs::create_dir_all(self.data_dir())?;
        self.job(
            from,
            Done {
                becomes,
                part_of: self.data_path(&data),
                id: data,
                source: Some(id.into()),
                template: None,
            },
            None,
        )
    }

    /// Prepares a new Space from template `id`: its home begins as a copy of the template's data,
    /// under a key of its own. Once the copy is recorded, the Space is started like any other.
    pub fn prepare_from(
        &mut self,
        id: &str,
        new: NewFrom,
        secret: Option<Secret<'_>>,
    ) -> Result<CopyJob, EngineError> {
        self.require_terms()?;
        // The template must be whole and hold data, and the project must be a valid name.
        let t = self.template(id)?.clone();
        if t.draft.is_some() {
            return Err(EngineError::NoSuchTemplate(id.into()));
        }
        if t.lost {
            return Err(EngineError::DataChanged(id.into()));
        }
        let data = t
            .current
            .data
            .clone()
            .ok_or_else(|| EngineError::HoldsNoData(id.into()))?;
        if let Some(p) = &new.project {
            if !sealedoff_protocol::project_ok(p) {
                return Err(EngineError::NotAProject(p.clone()));
            }
        }
        let kind = new.kind.unwrap_or(Kind::Coding);
        // A Space that forgets begins empty at every start, a Mac Space has no template, and a
        // persona is made in a way of its own, so none of them can begin with a template's data.
        if kind.defaults().disposable || matches!(kind, Kind::Mac | Kind::Social) {
            return Err(EngineError::TakesNoData(kind));
        }
        // Make the Space's record from its kind, the template and what the user chose.
        let (space, name) = self.new_space_id(Some(&new.name), kind)?;
        let color = new.color.unwrap_or_else(|| self.suggested_color(kind));
        let d = kind.defaults();
        let mut r = SpaceRecord::new(
            space.clone(),
            name,
            kind,
            d.level,
            color,
            new.symbol.unwrap_or_else(|| t.shown_symbol()),
        );
        if new.airgapped {
            r.protection = sealedoff_policy::Level::NoInternet.settings();
            r.internet = crate::appliances::Internet::Airgapped;
        } else if let Some(s) = new.start {
            r.protection = s;
        }
        r.template = Some(id.into());
        r.from_data = true;
        r.project = new.project.filter(|_| !new.airgapped);
        self.copy_data(&data, id, space, Becomes::Space(Box::new(r), None), secret)
    }

    /// Prepares a copy of `data`, which belongs to template `template`, as the home of Space
    /// `space`. If the data is missing or does not open with its key, it is marked as lost.
    pub(super) fn copy_data(
        &mut self,
        data: &Data,
        template: &str,
        space: String,
        becomes: Becomes,
        secret: Option<Secret<'_>>,
    ) -> Result<CopyJob, EngineError> {
        let path = self.data_path(&data.id);
        if !data_id_ok(&data.id) || !path.exists() {
            self.lose_data(template);
            return Err(EngineError::DataChanged(template.into()));
        }
        // Open the data with its key.
        let key = self.open_data_key(&data.id, template, secret)?;
        let from = match Layered::open(self.private_base()?, file_rw(&path, false)?, &key) {
            Ok(l) => l,
            // The key belongs to this data alone, so a file that it does not open is another one.
            Err(e) => {
                say(format_args!("{template}: its data does not open: {e}"));
                self.lose_data(template);
                return Err(EngineError::DataChanged(template.into()));
            }
        };
        // A template that is being changed can't be changed a second time meanwhile.
        let changes = matches!(becomes, Becomes::Space(_, Some(_))).then(|| changing(template));
        self.job(
            from,
            Done {
                becomes,
                part_of: self.top_path(&space),
                id: space,
                source: changes,
                template: Some(template.into()),
            },
            Some(data.clone()),
        )
    }

    /// Fails if a copy of `bytes` doesn't fit on the Mac's disk with some room left.
    pub(super) fn room_for(&self, bytes: u64) -> Result<(), EngineError> {
        let need = bytes.saturating_add(self.copy_room);
        match crate::free_bytes(self.dir()) {
            Some(free) if free < need => Err(EngineError::NoRoom {
                free_mb: free >> 20,
                need_mb: need.div_ceil(1 << 20),
            }),
            _ => Ok(()),
        }
    }

    /// Returns a copy that is ready to run, from the disk `from`; `done` says what is recorded
    /// afterwards. Fails if the Mac's disk has too little room.
    pub(super) fn job(
        &mut self,
        from: Layered<File, File>,
        done: Done,
        expect: Option<Data>,
    ) -> Result<CopyJob, EngineError> {
        self.room_for(from.written_sectors() * SECTOR as u64)?;
        // Create the new disk, under a new key and a name that marks it as half made.
        let key = VolumeKey::generate()?;
        let mut path = done.part_of.clone().into_os_string();
        path.push(PART);
        let part = Part(path.into());
        let mut to = Layered::create(self.private_base()?, file_rw(&part.0, true)?, &key)?;
        to.grow(from.sectors(), crate::disk::HOME_ROOM)?;
        // Until the copy is recorded, nothing else gets its name or id, and nothing opens the disk
        // it is read from.
        let name = match &done.becomes {
            Becomes::Space(r, None) | Becomes::Clone(r, _) => r.name.clone(),
            _ => String::new(),
        };
        self.copying.insert(done.id.clone(), name);
        if let Some(s) = &done.source {
            self.copying.insert(s.clone(), String::new());
        }
        Ok(CopyJob {
            from,
            to,
            part,
            key,
            expect,
            done,
            steps: copy_steps(),
            cancel: Arc::default(),
            still: None,
        })
    }

    /// Records what a copy became. If it failed or was stopped, everything is as it was.
    pub fn finish_copy(&mut self, copied: Copied) -> Result<Made, EngineError> {
        let Copied { done, out } = copied;
        self.copying.remove(&done.id);
        if let Some(s) = &done.source {
            self.copying.remove(s);
        }
        // A copy that failed leaves no file. If the data was not what was saved, the template says
        // so.
        let (part, key, digest, sectors) = match out {
            Ok(x) => x,
            Err(e) => {
                if let (EngineError::DataChanged(_), Some(t)) = (&e, &done.template) {
                    self.lose_data(t);
                }
                return Err(e);
            }
        };
        // Move the file into place, then store its key and record it.
        fs::rename(&part.0, &done.part_of)?;
        let recorded = self.store_key(&done.id, &key).and_then(|key_mark| {
            let data = Data {
                id: done.id.clone(),
                digest,
                sectors,
                at: crate::now(),
            };
            match done.becomes {
                Becomes::Space(mut r, draft) => {
                    r.key_mark = key_mark;
                    self.record_space(*r, draft)
                }
                Becomes::Clone(mut r, of) => {
                    r.key_mark = key_mark;
                    self.record_clone(*r, &of)
                }
                Becomes::SetUp(draft) => self.record_set_up(&draft, data),
                Becomes::FromSpace(space, name) => self.record_from_space(&space, &name, data),
            }
        });
        if recorded.is_err() {
            // No record names the file, so it is deleted with its key.
            crate::remove_said(&done.part_of);
            self.forget_key_files(&done.id);
        }
        recorded
    }

    /// Writes a line about a template in the log. What it reports is recorded already, so a failure
    /// is only printed.
    pub(super) fn note_template(&self, line: &str, from: Endpoint) {
        said(
            format_args!("{line}: not in the log"),
            self.record_feed(line, from, Endpoint::Mac),
        );
    }

    /// Records the copy as a new Space's home, or as a set-up if there is a `draft`.
    pub(super) fn record_space(
        &mut self,
        mut r: SpaceRecord,
        draft: Option<Box<Template>>,
    ) -> Result<Made, EngineError> {
        let id = r.id.clone();
        let template = r.template.clone().unwrap_or_default();
        // The template may have been updated or deleted while the copy ran, so its present state
        // counts.
        let t = match &draft {
            Some(d) => (**d).clone(),
            None => self.template(&template)?.clone(),
        };
        self.give_tools(&mut r, &t);
        if let Some(d) = draft {
            // If the template that it changes was deleted meanwhile, the draft becomes a new
            // template.
            let mut d = *d;
            if let Some(of) = d.draft.as_mut() {
                of.of = of.of.take().filter(|o| self.template(o).is_ok());
            }
            self.add_draft(d, r)?;
            return Ok(Made::SetUp {
                draft: template,
                space: id,
            });
        }
        // An ordinary new Space is saved, or is not there at all.
        self.spaces.insert(id.clone(), r.clone());
        if let Err(e) = self.save() {
            self.spaces.remove(&id);
            return Err(e);
        }
        self.note_template("feed.template.started", Endpoint::Space(id));
        Ok(Made::Space(Box::new(r)))
    }

    /// Records the copy as a set-up's data. The draft becomes a template, or a new version of the
    /// one it changes.
    pub(super) fn record_set_up(&mut self, draft: &str, data: Data) -> Result<Made, EngineError> {
        let mut d = self.template(draft)?.clone();
        let of = d
            .draft
            .take()
            .and_then(|x| x.of)
            .filter(|o| self.template(o).is_ok());
        d.current.data = Some(data);
        // The draft leaves the list, and its version goes to the template it changes.
        let before = self.templates.clone();
        self.templates.templates.remove(draft);
        // The changed template gets the new version and keeps the old one for *Undo*. A new
        // template just loses its mark as a draft.
        let id = match of {
            Some(of) => {
                let t = self.template_mut(&of)?;
                let old = std::mem::replace(&mut t.current, d.current);
                t.previous = Some(old);
                t.recipe = d.recipe;
                t.kits = d.kits;
                t.change = Some(Change::SetUp);
                t.updated_at = d.updated_at.max(t.updated_at);
                t.forget_failure();
                t.lost = false;
                of
            }
            None => {
                d.previous = None;
                d.change = None;
                self.templates.templates.insert(draft.into(), d);
                draft.into()
            }
        };
        self.save_templates_or(before)?;
        // From here on the record names the data, so no error may be returned: the caller would
        // delete it. If what follows is cut short, the next start tidies up. The Spaces have the
        // tools in memory already, and the next change of any Space saves them.
        let old = self
            .template(&id)?
            .previous
            .as_ref()
            .and_then(|v| v.apps.clone());
        said(
            format_args!("{id}: that its Spaces have its tools is not kept"),
            self.bring_tools(&id, old.map(|a| default_apps(&a))),
        );
        // The set-up's Space has done its work.
        if let Some(s) = self.set_up_of(draft).map(|r| r.id.clone()) {
            said(format_args!("{s}: a set-up was left"), self.delete(&s));
        }
        self.collect_images();
        self.note_template("feed.template.saved", Endpoint::Mac);
        Ok(Made::Template {
            id,
            trim: Vec::new(),
        })
    }

    /// Records the copy as the data of a new template called `name`, made from Space `space`.
    pub(super) fn record_from_space(
        &mut self,
        space: &str,
        name: &str,
        data: Data,
    ) -> Result<Made, EngineError> {
        let (id, mut trim) = self.save_space_apps(space, name)?;
        // A tool for the terminal, such as git, has no app that could be off, so it stays.
        let apps = self.template_apps(&id);
        trim.retain(|p| apps.iter().any(|a| a.package == *p));
        self.template_mut(&id)?.current.data = Some(data);
        if let Err(e) = self.save_templates() {
            self.templates.templates.remove(&id);
            return Err(e);
        }
        self.note_template("feed.template.savedSpace", Endpoint::Space(space.into()));
        Ok(Made::Template { id, trim })
    }
}
