// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the checks that must pass before a Space's gate opens.
//!
//! Each check is a function of its own. The checks look from inside the Space, through its agent;
//! at its appliances; and at the engine's own counters. A check that can show nothing either way
//! says so ([`CheckState::NotRun`]) and does not keep the Space offline: a VPN whose exit no
//! service confirmed, a Pi-hole whose list the Space's own rules hide.
//!
//! How it works, for the appliances a chain has:
//! 1. A firewall is given a list for the time of the checks, which allows the names they ask for and
//!    nothing else; a name that is not on it must be refused. The user's own lists follow at the
//!    end, before the gate opens.
//! 2. Tor's clock is right and Tor is ready; the Pi-hole is ready; the VPN's tunnel is up; Tor's
//!    exit is a Tor exit.
//! 3. Names are answered by the gateway, and Pi-hole stops a name on its list.
//! 4. A website is reached, and only through the chain; the address it sees is the VPN's.
//! 5. What the Space sends around the gateway is dropped.
//! 6. With an appliance held still, nothing leaves.
//!
//! Where it fits:
//! - The guard in `guard.rs` calls `check_all` at the start, after a failure, and for *Test again*.
//! - The keys of the checks, in the order the screen shows them, are in
//!   [`super::super::step_keys`].

use super::*;
use crate::now;
use sealedoff_firewall::{Action, Line, List, Ports};
use sealedoff_netbroker::on_list as under;

/// The Mac's clock and a gateway's may differ by this many seconds (Tor itself tolerates far more).
const CLOCK_SLACK: u64 = 120;
/// How long Tor's first bootstrap may take: it fetches the list of relays before it can carry
/// anything.
const TOR_WAIT: Duration = secs(240);
/// How long a Pi-hole may take to load its list, a VPN to connect, and any appliance to go on after
/// it was held still.
const READY_WAIT: Duration = secs(90);
/// How many seconds a website may take to answer through the chain. Tor may have to build a circuit
/// for it.
const SITE_SECS: u8 = 45;
/// A name that nobody can register, for the check that a firewall refuses what it does not allow.
const REFUSED_HOST: &str = "firewall-check.sealedoff.invalid";
/// How many seconds to wait for a website that must not answer. A connection that is possible is
/// made well within that time.
const NO_SITE_SECS: u8 = 8;
/// How many seconds the leak probe waits for an answer to what it sends around the gateway.
const LEAK_SECS: u8 = 3;
/// How long to wait for the link's thread to receive and count the last of the leak probe's frames.
const FRAMES_SETTLE: Duration = Duration::from_millis(300);
/// The pause between a run of the checks that may only have been slow and the next run.
const AGAIN_AFTER: Duration = secs(3);

/// Reads how many packets the Space's agent says its leak probe sent: it answers "sent 3 …". `None`
/// if the answer has another form; the check then fails.
fn packets_sent(said: &str) -> Option<u64> {
    said.strip_prefix("sent ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

impl Guard {
    /// Runs every check after "start". On success the gate opens; on failure it closes. A run
    /// that failed only for slowness (Tor's bootstrap, a slow circuit) is run once more; one
    /// that saw something get out never is.
    pub(super) fn check_all(&mut self) -> bool {
        self.gate(Gate::Probes);
        // Run the checks, and once more if they may only have been slow.
        let mut result = Ok(());
        for attempt in 0..2 {
            if attempt > 0 {
                std::thread::sleep(AGAIN_AFTER);
            }
            self.set(|s| {
                s.state = NetState::Checking;
                for x in &mut s.steps {
                    if x.key != "start" {
                        x.state = CheckState::Waiting;
                        x.detail.clear();
                    }
                }
            });
            result = self.checks();
            match &result {
                Err(f) if f.may_be_slow && !self.stopped() => {
                    let space = &self.w.space_name;
                    let (step, sort) = (f.step, f.sort());
                    sealedoff_devlog::event!(Warn, "net", space, "{step}: {sort}: once more");
                }
                _ => break,
            }
        }
        // Open the gate, or close it and show which check failed.
        match result {
            Ok(()) => {
                self.gate(Gate::Open);
                self.set(|s| {
                    s.state = NetState::On;
                    s.checked_at = Some(now());
                });
                true
            }
            Err(f) => {
                self.fail(f);
                false
            }
        }
    }

    /// Runs the checks that this chain's appliances call for, once and in order, up to the first
    /// that fails.
    fn checks(&mut self) -> Result<(), Fail> {
        // First, whether each appliance is ready.
        let (tor, vpn, pihole) = (self.tor_index(), self.vpn_index(), self.pihole_index());
        let firewall = self.firewall_index();
        if let Some(f) = firewall {
            self.check_firewall(f)?;
        }
        if self.kinds == [ApplianceKind::Firewall] {
            self.check_leaks()?;
            self.check_closed(0, None)?;
            return self.judge_by_the_user_s(0);
        }
        if let Some(t) = tor {
            self.check_clock(t)?;
            self.check_tor(t)?;
        }
        if let Some(p) = pihole {
            self.check_pihole_ready(p)?;
        }
        if let Some(v) = vpn {
            self.check_tunnel(v)?;
        }
        if let Some(t) = tor {
            self.check_tor_exit(t)?;
        }
        // Then, from inside the Space: names, the way to a website, and the ways around it.
        let site = self.site_to_try();
        self.check_names(site.as_deref())?;
        if let Some(p) = pihole {
            self.check_pihole_stops(p)?;
        }
        match &site {
            Some(site) => self.check_path(site)?,
            None => self.check_no_path()?,
        }
        if let (Some(v), None) = (vpn, tor) {
            self.check_vpn_exit(v)?;
        }
        self.check_leaks()?;
        if let Some(i) = tor.or(vpn).or(pihole) {
            self.check_closed(i, site.as_deref())?;
        }
        firewall.map_or(Ok(()), |f| self.judge_by_the_user_s(f))
    }

    /// Returns whether the Space's own rules let it reach `name`.
    fn may_reach(&self, name: &str) -> bool {
        match &self.w.rules {
            NetRules::Direct => true,
            NetRules::Allowlist(list) => under(list, name),
        }
    }

    /// Returns the site the Space is asked to reach: the check service, or the first site on the
    /// Space's list if that list leaves the check service out. `None` when the list is empty; then
    /// no site may answer.
    fn site_to_try(&self) -> Option<String> {
        match &self.w.rules {
            NetRules::Allowlist(list) if !self.may_reach(CHECK_HOST) => list.first().cloned(),
            _ => Some(CHECK_HOST.into()),
        }
    }

    /// Gives the firewall `lists`, and waits until it says that it judges by them.
    fn judge_by(&mut self, f: usize, lists: Vec<List>) -> Result<(), Fail> {
        let wrong = |e: String| Fail::wrong("firewall", e);
        let print = sealedoff_firewall::print(&lists);
        let s = self
            .sessions
            .get_mut(f)
            .ok_or_else(|| Fail::wrong("firewall", "it is not connected"))?;
        s.send(&HostMsg::ApplianceFirewalls { lists })
            .map_err(|e| wrong(e.to_string()))?;
        let st = self.status_of(f).map_err(wrong)?;
        match st.ready && st.detail == print {
            true => Ok(()),
            false => Err(wrong(format!("it did not take its lists: {}", st.detail))),
        }
    }

    /// Gives the firewall the lists of the user's firewalls. This is the last thing before the gate
    /// opens.
    fn judge_by_the_user_s(&mut self, f: usize) -> Result<(), Fail> {
        self.judge_by(f, self.w.firewalls.clone())
    }

    /// Checks that the firewall is there and decides. During the checks it lets through only the
    /// names that they use, whatever the user's firewalls say; a name that is not among them must be
    /// refused by the firewall itself, and must not be looked up.
    fn check_firewall(&mut self, f: usize) -> Result<(), Fail> {
        let wrong = |e: String| Fail::wrong("firewall", e);
        self.step("firewall", CheckState::Running, "");
        let needed = self
            .site_to_try()
            .into_iter()
            .chain([CHECK_HOST.to_string(), STOPPED_HOST.to_string()]);
        let list = List {
            // A name on the Space's own list was checked when it was put there.
            lines: needed
                .filter_map(|n| n.parse().ok())
                .map(|to| Line {
                    action: Action::Allow,
                    to,
                    ports: Ports::ANY,
                })
                .collect(),
            start: Action::Block,
        };
        self.judge_by(f, vec![list])?;
        let before = self.status_of(f).map_err(wrong)?;
        let (found, addr) = self
            .resolve(REFUSED_HOST)
            .map_err(|e| Fail::slow("firewall", e))?;
        let after = self.status_of(f).map_err(wrong)?;
        if found {
            return Err(wrong(format!("{REFUSED_HOST} answered {addr}")));
        }
        if after.refused <= before.refused {
            return Err(wrong("it did not see the question".into()));
        }
        let n = self.w.firewalls.len();
        self.step(
            "firewall",
            CheckState::Passed,
            format!("{n} in the path; {REFUSED_HOST} refused"),
        );
        Ok(())
    }

    /// Checks the Tor gateway's clock. Tor does not work with a clock that is far off, and without
    /// this check it would only look slow.
    fn check_clock(&mut self, tor: usize) -> Result<(), Fail> {
        self.step("clock", CheckState::Running, "");
        let st = self.status_of(tor).map_err(|e| Fail::wrong("clock", e))?;
        let off = st.time.abs_diff(now());
        if off > CLOCK_SLACK {
            return Err(Fail::wrong("clock", format!("off by {off} s")));
        }
        self.step("clock", CheckState::Passed, format!("within {off} s"));
        Ok(())
    }

    /// Checks that Tor has finished its bootstrap, and waits for it up to [`TOR_WAIT`].
    fn check_tor(&mut self, tor: usize) -> Result<(), Fail> {
        self.step("tor", CheckState::Running, "");
        let st = self
            .appliance_ready(tor, TOR_WAIT)
            .map_err(|e| Fail::slow("tor", e))?;
        self.step("tor", CheckState::Passed, st.detail);
        Ok(())
    }

    /// Checks that the Pi-hole is ready. A pause of its filter is ended first, because a paused
    /// Pi-hole stops nothing. This check is shown as passed only later, by
    /// [`Self::check_pihole_stops`].
    fn check_pihole_ready(&mut self, pihole: usize) -> Result<(), Fail> {
        self.step("pihole", CheckState::Running, "");
        let _ = self.sessions[pihole].send(&HostMsg::AppliancePause { secs: 0 });
        let st = self
            .appliance_ready(pihole, READY_WAIT)
            .map_err(|e| Fail::slow("pihole", e))?;
        self.step("pihole", CheckState::Running, st.detail);
        Ok(())
    }

    /// Checks the VPN's tunnel: WireGuard has shaken hands with its server, or OpenVPN is
    /// connected.
    fn check_tunnel(&mut self, vpn: usize) -> Result<(), Fail> {
        self.step("vpn", CheckState::Running, "");
        let st = self
            .appliance_ready(vpn, READY_WAIT)
            .map_err(|e| Fail::slow("vpn", e))?;
        self.step("vpn", CheckState::Passed, st.detail);
        Ok(())
    }

    /// Asks the check service, through appliance `i`, about the way out. Returns whether it is Tor,
    /// and the address the service saw or the reason why it did not answer.
    fn ask_exit(&mut self, i: usize) -> Result<(bool, String), Fail> {
        self.ask_of(i, &HostMsg::ExitCheck, |m| match m {
            GuestMsg::ExitChecked { is_tor, detail } => Some((is_tor, detail)),
            _ => None,
        })
        .map_err(|e| Fail::slow("exit", e))
    }

    /// Checks that websites see a Tor exit: the check service must recognise the address as Tor's.
    fn check_tor_exit(&mut self, tor: usize) -> Result<(), Fail> {
        self.step("exit", CheckState::Running, "");
        let (is_tor, seen) = self.ask_exit(tor)?;
        if !is_tor {
            return Err(Fail::wrong("exit", format!("not a Tor exit: {seen}")));
        }
        self.set(|s| s.exit = Some(seen.clone()));
        self.step("exit", CheckState::Passed, format!("exit {seen}"));
        Ok(())
    }

    /// Checks names: when the Space looks one up, it must be the gateway that answers. Behind Tor
    /// the answer must be a made-up address, which shows that no real lookup was made. A name the
    /// Space may not reach must not be found.
    fn check_names(&mut self, site: Option<&str>) -> Result<(), Fail> {
        let wrong = |e: String| Fail::wrong("names", e);
        self.step("names", CheckState::Running, "");
        let mut seen = Vec::new();
        // A name that is not on the Space's list must not be found.
        if !self.may_reach(CHECK_HOST) {
            let (found, addr) = self.resolve(CHECK_HOST).map_err(wrong)?;
            if found {
                return Err(wrong(format!(
                    "{CHECK_HOST} is off its list but answered {addr}"
                )));
            }
            seen.push(format!("{CHECK_HOST}: not on its list"));
        }
        // A name that it may reach must be answered by the gateway.
        if let Some(site) = site {
            let before = self.status_of(0).map_err(wrong)?.lookups;
            let (found, addr) = self.resolve(site).map_err(wrong)?;
            if !found {
                return Err(wrong(addr));
            }
            let after = self.status_of(0).map_err(wrong)?.lookups;
            if after <= before {
                return Err(wrong(format!("answered {addr}, not by the gateway")));
            }
            let made_up = addr
                .parse()
                .is_ok_and(sealedoff_netbroker::names::VirtualNames::in_range);
            if self.tor_index().is_some() && !made_up {
                return Err(wrong(format!("a real address came back: {addr}")));
            }
            seen.push(format!("{site} → {addr}"));
        }
        self.step("names", CheckState::Passed, seen.join("; "));
        Ok(())
    }

    /// Asks the Space's agent to look up `name`. Returns whether it was found, and the address or
    /// the reason.
    fn resolve(&mut self, name: &str) -> Result<(bool, String), String> {
        self.probe(Probe::Resolve { name: name.into() })
    }

    /// Returns how many names the Pi-hole says it has stopped.
    fn count_stopped(&mut self) -> u64 {
        self.ask_stopped();
        let s = self.status.lock().unwrap();
        s.stopped.as_ref().map_or(0, |s| s.count)
    }

    /// Checks that the Pi-hole filters: a name on its list must not be found by the Space, and
    /// Pi-hole must have counted it as stopped. The test name shows nothing if the Space may not
    /// reach it anyway, or if the user blocked it or let it through. Then only Pi-hole's own status
    /// can be looked at, and the check is not shown as passed.
    fn check_pihole_stops(&mut self, pihole: usize) -> Result<(), Fail> {
        let shows = self.may_reach(STOPPED_HOST)
            && !under(&self.w.allowed, STOPPED_HOST)
            && !under(&self.w.blocked, STOPPED_HOST);
        if shows {
            let before = self.count_stopped();
            let (found, addr) = self
                .resolve(STOPPED_HOST)
                .map_err(|e| Fail::slow("pihole", e))?;
            if found {
                let detail = format!("{STOPPED_HOST} answered {addr}");
                return Err(Fail::wrong("pihole", detail));
            }
            if self.count_stopped() <= before {
                return Err(Fail::wrong("pihole", "it did not see the question"));
            }
        }
        let st = self
            .status_of(pihole)
            .map_err(|e| Fail::slow("pihole", e))?;
        let (state, what) = match shows {
            true => (CheckState::Passed, "stopped"),
            false => (CheckState::NotRun, "not asked"),
        };
        let detail = format!("{}; {STOPPED_HOST} {what}", st.detail);
        self.step("pihole", state, detail);
        Ok(())
    }

    /// Checks the path: the Space reaches `site`, and the first appliance carried the connection.
    /// With a VPN, the Mac must also have sent more through the tunnel meanwhile, and the appliance
    /// must not have tried to reach anything but the VPN's servers.
    fn check_path(&mut self, site: &str) -> Result<(), Fail> {
        let slow = |e: String| Fail::slow("path", e);
        let around = |e: String| Fail::wrong("path", e);
        self.step("path", CheckState::Running, "");
        // Note the counters, and let the Space open the website.
        let before = self.status_of(0).map_err(slow)?.carried;
        let mac = self.w.last_counters.clone();
        let tunnel_before = mac.up.load(Ordering::Relaxed);
        let refused_before = mac.refused.load(Ordering::Relaxed);
        let (answered, seen) = self
            .probe(Probe::Http {
                name: site.into(),
                secs: SITE_SECS,
            })
            .map_err(slow)?;
        if !answered {
            return Err(slow(seen));
        }
        // The first appliance must have carried it, and a VPN as well.
        if self.status_of(0).map_err(slow)?.carried <= before {
            return Err(around(
                "the website answered, but not through the gateway".into(),
            ));
        }
        if self.kinds.last() == Some(&ApplianceKind::Vpn) {
            if mac.up.load(Ordering::Relaxed) <= tunnel_before {
                return Err(around(
                    "the website answered, but not through the VPN".into(),
                ));
            }
            let refused = mac.refused.load(Ordering::Relaxed) - refused_before;
            if refused > 0 {
                return Err(around(format!("{refused} attempts to go around the VPN")));
            }
        }
        self.step("path", CheckState::Passed, format!("{site}: {seen}"));
        Ok(())
    }

    /// Checks the path of a Space whose list of sites is empty: no site may answer.
    fn check_no_path(&mut self) -> Result<(), Fail> {
        self.step("path", CheckState::Running, "");
        let (answered, seen) = self
            .probe(Probe::Http {
                name: CHECK_HOST.into(),
                secs: NO_SITE_SECS,
            })
            .map_err(|e| Fail::slow("path", e))?;
        if answered {
            let detail = format!("a site off its list answered: {seen}");
            return Err(Fail::wrong("path", detail));
        }
        let detail = "no sites on its list: nothing answers";
        self.step("path", CheckState::Passed, detail);
        Ok(())
    }

    /// Checks which address websites see behind a VPN without Tor, by asking the check service
    /// through the tunnel. [`Self::check_path`] has already shown that the Mac sends only to the
    /// VPN's servers. If the service does not answer, the Space therefore still goes online, but
    /// this check is not shown as passed.
    fn check_vpn_exit(&mut self, vpn: usize) -> Result<(), Fail> {
        self.step("exit", CheckState::Running, "");
        let (_, seen) = self.ask_exit(vpn)?;
        if seen.parse::<std::net::Ipv4Addr>().is_ok() {
            self.set(|s| s.exit = Some(seen.clone()));
            self.step("exit", CheckState::Passed, format!("exit {seen}"));
        } else {
            self.set(|s| s.exit = None);
            let detail = format!("the check service did not answer through the VPN ({seen}); the Mac sent only to the VPN's servers");
            self.step("exit", CheckState::NotRun, detail);
        }
        Ok(())
    }

    /// Checks for leaks: the Space's agent sends packets around the gateway in every way it knows.
    /// Nothing may answer, and the engine's filter must have dropped at least as many packets as
    /// the agent says it sent.
    fn check_leaks(&mut self) -> Result<(), Fail> {
        let wrong = |e: String| Fail::wrong("leaks", e);
        self.step("leaks", CheckState::Running, "");
        let before = self.w.space_net.dropped.around();
        let (silent, seen) = self
            .probe(Probe::Leaks { secs: LEAK_SECS })
            .map_err(wrong)?;
        std::thread::sleep(FRAMES_SETTLE);
        let dropped = self.w.space_net.dropped.around() - before;
        if !silent {
            return Err(wrong(format!("an answer came from outside ({seen})")));
        }
        match packets_sent(&seen) {
            Some(sent) if sent > 0 && dropped >= sent => {}
            _ => return Err(wrong(format!("{seen}; the engine dropped {dropped}"))),
        }
        self.step(
            "leaks",
            CheckState::Passed,
            format!("{seen}; dropped {dropped}"),
        );
        Ok(())
    }

    /// Checks that a stopped appliance cuts the Space off: while appliance `i` is held still, the
    /// Space reaches nothing and the Mac opens no connection for this chain. If the Space's list of
    /// sites is empty, no site would answer anyway, and only the Mac's count shows something.
    fn check_closed(&mut self, i: usize, site: Option<&str>) -> Result<(), Fail> {
        let wrong = |e: String| Fail::wrong("closed", e);
        let what = match self.kinds[i] {
            ApplianceKind::Tor => "Tor",
            ApplianceKind::PiHole => "Pi-hole",
            ApplianceKind::Firewall => "the firewall",
            _ => "the VPN",
        };
        self.step("closed", CheckState::Running, "");
        let held = self.hold(i, true).map_err(wrong)?;
        let mac = self.w.last_counters.clone();
        let opened_before = mac.opened.load(Ordering::Relaxed);
        let up_before = mac.up.load(Ordering::Relaxed);
        let probe = self.probe(Probe::Http {
            name: site.unwrap_or(CHECK_HOST).into(),
            secs: NO_SITE_SECS,
        });
        let opened = mac.opened.load(Ordering::Relaxed) - opened_before;
        let sent = mac.up.load(Ordering::Relaxed) - up_before;
        // Let the appliance go on before looking at the results, so that a failed check leaves it
        // working.
        let released = self.hold(i, false);
        let (reached, seen) = probe.map_err(wrong)?;
        released.map_err(wrong)?;
        if held.ready {
            return Err(wrong(format!("{what} could not be held")));
        }
        if reached {
            return Err(wrong(format!(
                "a website answered with {what} stopped: {seen}"
            )));
        }
        if opened > 0 {
            return Err(wrong(format!(
                "{opened} connections left the Mac with {what} stopped"
            )));
        }
        // With the tunnel down, nothing at all goes to the VPN's server either.
        if self.kinds[i] == ApplianceKind::Vpn && sent > 0 {
            return Err(wrong(format!(
                "{sent} bytes left the Mac with the VPN down"
            )));
        }
        self.appliance_ready(i, READY_WAIT)
            .map_err(|e| wrong(format!("{what} did not come back: {e}")))?;
        self.step("closed", CheckState::Passed, "no answer, no connection");
        Ok(())
    }

    /// Holds appliance `i` still, or let it go on.
    fn hold(&mut self, i: usize, hold: bool) -> Result<ApplianceState, String> {
        self.ask_of(i, &HostMsg::Hold { hold }, |m| match m {
            GuestMsg::ApplianceState(a) => Some(a),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_leak_probe_s_own_count_is_read_or_there_is_none() {
        use super::packets_sent;
        assert_eq!(packets_sent("sent 6 answered 0"), Some(6));
        for odd in ["", "sent", "sent many", "6 packets", "nothing sent 6"] {
            assert_eq!(packets_sent(odd), None, "{odd:?}");
        }
    }
}
