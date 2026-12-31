// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides which services a Space runs in the background, and keeps what it says about them.
//!
//! A service comes with a kit (`kits.rs`). A Space runs it if the kit is on in the Space's own sealed
//! record and in the version of the template it starts from. A template can be shared, so what it
//! holds alone starts nothing.
//!
//! What a Space reports is its own word. It can hold up a restart, and it is shown; nothing that
//! protects anything rests on it.
//!
//! Where it fits:
//! - `crates/desktop-macos` sends [`SpaceManager::services_message`] as a Space opens, and passes on
//!   what comes back (`elsewhere.rs`).
//! - `updates.rs` asks [`SpaceManager::service_in_use`] before it restarts a Space by itself.
//! - `crates/guest-agent/src/services.rs` runs them.

use crate::{kits, SpaceManager};
use sealedoff_protocol::{HostMsg, Service, ServiceInfo};

impl SpaceManager {
    /// Returns the services that Space `id` runs when it starts now. One whose kit the Space could not be
    /// given now is left out: it may have been set to erase its files since, or come from a Space file.
    pub fn services_of(&self, id: &str) -> Vec<Service> {
        let Some(r) = self.space(id) else {
            return Vec::new();
        };
        let held = r
            .template
            .as_deref()
            .and_then(|t| self.template(t).ok())
            .map(|t| t.current.kits.as_slice())
            .unwrap_or_default();
        let mut all: Vec<Service> = r
            .kits
            .iter()
            .filter(|k| held.contains(k))
            .filter(|k| matches!(self.kit_refusal(id, k), Ok(None)))
            .filter_map(|k| kits::get(k)?.service)
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// Returns the message that tells the agent of Space `id`, which has just started, what to run. It
    /// is sent with an empty list too: from then on that Space can load no more of the kernel.
    pub fn services_message(&self, id: &str) -> HostMsg {
        HostMsg::Services {
            run: self.services_of(id),
        }
    }

    /// Keeps what running Space `id` says about its services. Returns whether that is new. A service
    /// that the Space has not is left out.
    pub fn services_said(&mut self, id: &str, mut list: Vec<ServiceInfo>) -> bool {
        let has = self.services_of(id);
        list.retain(|s| has.contains(&s.service));
        match self.running.get_mut(id) {
            Some(r) if r.services != list => {
                r.services = list;
                true
            }
            _ => false,
        }
    }

    /// Returns how the services of Space `id` are doing. The list is empty while it does not run.
    pub fn services(&self, id: &str) -> &[ServiceInfo] {
        self.running.get(id).map_or(&[], |r| &r.services)
    }

    /// Returns whether a container runs in Space `id`, or a program is connected to its database.
    pub fn service_in_use(&self, id: &str) -> bool {
        self.services(id).iter().any(|s| s.in_use > 0)
    }

    /// Notes in the feed that everything a service kept in Space `id` was deleted.
    pub fn service_emptied(&mut self, id: &str) {
        self.note_or_say(
            "feed.service.emptied",
            sealedoff_policy::Endpoint::Space(id.into()),
            sealedoff_policy::Endpoint::Mac,
            None,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::testkit::{everyday, manager};
    use sealedoff_protocol::ServiceState;

    #[test]
    fn a_service_runs_only_where_the_space_and_its_template_both_have_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox"]);
        let other = m
            .create_on(Kind::Work, Some("Other"), "everyday")
            .unwrap()
            .id;
        let template = m.space(&work).unwrap().template.clone().unwrap();
        m.spaces.get_mut(&work).unwrap().kits = vec!["postgres".into()];
        assert!(m.services_of(&work).is_empty(), "not in the template yet");
        m.template_mut(&template).unwrap().current.kits = vec!["postgres".into()];
        assert_eq!(m.services_of(&work), [Service::Postgres]);
        assert!(
            m.services_of(&other).is_empty(),
            "nobody asked for it there"
        );
        assert_eq!(
            m.services_message(&other),
            HostMsg::Services { run: vec![] }
        );
        // A Space that erases its files at each stop runs none, however it got the kit.
        m.spaces.get_mut(&work).unwrap().disposable = true;
        assert!(m.services_of(&work).is_empty());
    }

    #[test]
    fn what_a_space_says_counts_only_while_it_runs_and_for_what_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox"]);
        let template = m.space(&work).unwrap().template.clone().unwrap();
        m.spaces.get_mut(&work).unwrap().kits = vec!["postgres".into()];
        m.template_mut(&template).unwrap().current.kits = vec!["postgres".into()];
        let say = |service| ServiceInfo {
            service,
            state: ServiceState::Running,
            in_use: 2,
        };
        assert!(!m.services_said(&work, vec![say(Service::Postgres)]));
        m.start(&work).unwrap();
        assert!(!m.services_said(&work, vec![say(Service::Docker)]));
        assert!(!m.service_in_use(&work));
        assert!(m.services_said(&work, vec![say(Service::Postgres)]));
        assert!(m.service_in_use(&work));
        let facts = m.update_facts(&work, false, false, true);
        assert_eq!(facts.busy, [crate::updates::Busy::Service]);
        assert!(!facts.by_itself());
        m.lock(&work).unwrap();
        assert!(m.services(&work).is_empty());
    }
}
