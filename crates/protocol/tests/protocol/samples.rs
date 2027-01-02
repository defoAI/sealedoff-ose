// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives the other test files one of each message, and the pieces they are made of.
//!
//! Where it fits:
//! - `frames.rs` sends every sample through a decoder, and checks that no message is missing here.
//! - The other files take a good piece from here and change what they test.

use sealedoff_protocol::*;

/// Returns a `WindowDamage` with `n` rectangles.
pub fn damage(n: usize) -> GuestMsg {
    GuestMsg::WindowDamage {
        window: 1,
        slot: 0,
        rects: vec![
            Rect {
                x: 0,
                y: 0,
                w: 10,
                h: 10
            };
            n
        ],
    }
}

/// Returns at least one of every message that a guest sends.
pub fn samples() -> Vec<GuestMsg> {
    vec![
        GuestMsg::TakesText,
        GuestMsg::TextField {
            window: 7,
            field: TextField::Text {
                kind: FieldKind::Plain,
                cursor: Some(Rect {
                    x: 10,
                    y: 20,
                    w: 2,
                    h: 18,
                }),
            },
        },
        GuestMsg::TextField {
            window: 7,
            field: TextField::Keys,
        },
        GuestMsg::Hello {
            agent: "sealedoff-agent 0.1".into(),
        },
        GuestMsg::WindowCreated {
            window: 7,
            offset: 0,
            width: 1440,
            height: 900,
            title: "Firefox".into(),
        },
        damage(3),
        GuestMsg::WindowClosed { window: 7 },
        GuestMsg::ClipboardOffer {
            mime_types: vec!["text/plain".into()],
            bytes: 212,
        },
        GuestMsg::Notification {
            title: "Download".into(),
            body: "done".into(),
        },
        GuestMsg::Pong { seq: 9 },
        GuestMsg::ClipboardData {
            request: 3,
            data: b"Launch moves to Thursday".to_vec(),
            last: true,
        },
        GuestMsg::Apps {
            apps: vec![firefox_installed()],
            last: true,
        },
        GuestMsg::Catalog {
            entries: vec![firefox_entry()],
            last: false,
        },
        GuestMsg::Icons {
            icons: vec![icon("firefox")],
            last: true,
        },
        GuestMsg::Progress {
            stage: Stage::Packages,
            done: 162,
            total: 338,
        },
        GuestMsg::OpenElsewhere {
            request: 1,
            what: Elsewhere::File {
                name: "invoice.pdf".into(),
                mime: "application/pdf".into(),
                bytes: 48_213,
            },
        },
        GuestMsg::OpenElsewhere {
            request: 2,
            what: Elsewhere::Link {
                url: "https://example.com/a?b=c#d".into(),
            },
        },
        GuestMsg::FileData {
            request: 1,
            data: b"%PDF-1.7".to_vec(),
            last: true,
        },
        GuestMsg::SendOffer {
            request: 3,
            mode: SendMode::Move,
            entries: vec![
                send_entry(&["Photos"], true, 0),
                send_entry(&["Photos", "trip", "a.jpg"], false, 48_213),
            ],
            last: true,
        },
        GuestMsg::SendData {
            request: 3,
            index: 1,
            data: vec![0xff, 0xd8, 0xff],
            last: false,
        },
        GuestMsg::SendFinished {
            request: 3,
            ok: true,
        },
        GuestMsg::Received {
            transfer: 9,
            ok: true,
            names: vec!["invoice 2.pdf".into(), "Photos 2".into()],
        },
        GuestMsg::Room { free: 1 << 33 },
        GuestMsg::HomeUnpacked {
            code: "SF-402".into(),
        },
        GuestMsg::HomeData {
            data: vec![7; 100],
            last: true,
        },
        GuestMsg::HomePacked {
            code: String::new(),
            entries: 12,
            bytes: 1 << 20,
            left_out: 1,
        },
        GuestMsg::ProjectEnded(ProjectEnd::There {
            name: "shop 2".into(),
        }),
        GuestMsg::Abilities {
            known: vec![ABILITY_PROJECT.into()],
        },
        GuestMsg::Services {
            list: vec![
                ServiceInfo {
                    service: Service::Docker,
                    state: ServiceState::Running,
                    in_use: 3,
                },
                ServiceInfo {
                    service: Service::Postgres,
                    state: ServiceState::OtherVersion,
                    in_use: 0,
                },
            ],
        },
        GuestMsg::ServiceEmptied { ok: true },
        GuestMsg::Tools {
            entries: vec![ToolEntry {
                name: "postgresql18-client".into(),
                summary: "PostgreSQL client".into(),
                commands: vec!["psql".into(), "postgresql-client".into()],
            }],
            last: true,
        },
        GuestMsg::Startup {
            what: StartupWhat::Script,
            state: StartupState::Ended,
            exit: 3,
            seconds: 7,
            from: 0,
            output: b"ready\n".to_vec(),
            more: false,
            cut: false,
        },
        GuestMsg::ProjectEnded(ProjectEnd::NoRoom),
        GuestMsg::ProjectEnded(ProjectEnd::Failed),
        GuestMsg::Updated {
            changes: vec![
                package_change("firefox", "146.0-r0", "146.0.1-r0"),
                package_change("libfoo", "", "1.2-r3"),
            ],
            last: true,
        },
        GuestMsg::ApplianceState(ApplianceState {
            ready: true,
            progress: 100,
            time: 1_794_000_000,
            lookups: 3,
            carried: 2,
            refused: 0,
            detail: "Bootstrapped 100% (done)".into(),
        }),
        GuestMsg::ExitChecked {
            is_tor: true,
            detail: "198.51.100.4".into(),
        },
        GuestMsg::Probed {
            ok: true,
            detail: "10.192.0.1".into(),
        },
        GuestMsg::ApplianceFlows {
            flows: vec![flow("news.example.org", Some(7))],
            circuits: vec![circuit(7)],
        },
        GuestMsg::WindowResized {
            window: 7,
            width: 800,
            height: 600,
            offset: 4096,
        },
        GuestMsg::ApplianceStopped {
            count: 12,
            recent: vec!["ads.example.net".into()],
            paused_secs: 60,
        },
        GuestMsg::DeviceReady {
            found: true,
            readable: false,
        },
        GuestMsg::DeviceDone { clean: true },
        GuestMsg::Memory {
            total_mb: 4096,
            available_mb: 1024,
        },
        GuestMsg::MemoryClosed {
            name: "Web Content".into(),
        },
        GuestMsg::WrittenOut,
    ]
}

/// Returns a connection to `name`, carried by the Tor circuit `circuit` if there is one.
pub fn flow(name: &str, circuit: Option<u32>) -> FlowInfo {
    FlowInfo {
        id: 12,
        name: name.into(),
        addr: "10.192.0.5:443".parse().unwrap(),
        udp: false,
        up: 2_048,
        down: 1 << 20,
        secs: 64,
        circuit,
        remote: Some("203.0.113.14:443".parse().unwrap()),
        closed: false,
    }
}

/// Returns a relay of a Tor circuit, each with a number `n` of its own.
pub fn relay(n: u8) -> Relay {
    Relay {
        fingerprint: format!("{:040X}", n),
        nickname: format!("relay{n}"),
        ip: Some(std::net::Ipv4Addr::new(192, 0, 2, n)),
        country: "de".into(),
    }
}

/// Returns a circuit with three relays.
pub fn circuit(id: u32) -> Circuit {
    Circuit {
        id,
        relays: (1..=3).map(relay).collect(),
    }
}

/// Returns an entry of a send with a date in 2026.
pub fn send_entry(path: &[&str], folder: bool, bytes: u64) -> SendEntry {
    SendEntry {
        path: path.iter().map(|s| s.to_string()).collect(),
        folder,
        bytes,
        modified: 1_767_225_600,
    }
}

/// Returns an icon for the app `id`, in one colour.
pub fn icon(id: &str) -> AppIcon {
    AppIcon {
        id: id.into(),
        rgba: vec![0x80; ICON_BYTES],
    }
}

/// Returns Firefox as an app in an image.
pub fn firefox_installed() -> InstalledApp {
    InstalledApp {
        id: "firefox".into(),
        name: "Firefox".into(),
        package: "firefox".into(),
    }
}

/// Returns Firefox as an app in the catalog, in English only.
pub fn firefox_entry() -> CatalogEntry {
    CatalogEntry {
        id: "firefox".into(),
        name: "Firefox".into(),
        summary: "Web browser".into(),
        package: "firefox".into(),
        categories: vec!["Network".into(), "WebBrowser".into()],
        translated: vec![],
    }
}

/// Returns the name of an app in the language `lang`, without a summary.
pub fn said(lang: &str, name: &str) -> Translated {
    Translated {
        lang: lang.into(),
        name: Some(name.into()),
        summary: None,
    }
}

/// Returns at least one of every message that the Mac sends.
pub fn host_samples() -> Vec<HostMsg> {
    vec![
        HostMsg::KeyTable { keys: every_key() },
        HostMsg::Focus { window: 1 },
        HostMsg::Preedit {
            window: 1,
            text: "かな".into(),
            from: 3,
            to: 6,
        },
        HostMsg::Commit {
            window: 1,
            text: "仮名".into(),
            replace: 1,
        },
        HostMsg::HelloAck { session: 1 },
        HostMsg::Key {
            window: 1,
            code: 30,
            state: KeyState::Pressed,
        },
        HostMsg::Pointer {
            window: 1,
            x: 10,
            y: 20,
            buttons: 1,
        },
        HostMsg::Resize {
            window: 1,
            width: 800,
            height: 600,
        },
        HostMsg::Launch {
            app_id: "org.mozilla.firefox".into(),
        },
        HostMsg::Keymap {
            layout: "de".into(),
            variant: "mac".into(),
        },
        language("ja", "ja_JP", "Asia/Tokyo"),
        HostMsg::Translations {
            languages: vec!["ja".into()],
        },
        HostMsg::ClipboardRequest {
            request: 3,
            mime: "text/plain;charset=utf-8".into(),
        },
        HostMsg::ClipboardSet {
            request: 3,
            mime_types: vec!["text/plain;charset=utf-8".into(), "UTF8_STRING".into()],
            data: b"hi".to_vec(),
            last: true,
        },
        HostMsg::Watch,
        HostMsg::FileRequest { request: 1 },
        HostMsg::OpenAnswer {
            request: 1,
            opened: true,
        },
        HostMsg::PutFile {
            name: "invoice.pdf".into(),
            data: b"%PDF-1.7".to_vec(),
            first: true,
            last: false,
        },
        HostMsg::OpenFile {
            name: "invoice.pdf".into(),
        },
        HostMsg::OpenLink {
            url: "http://example.com/".into(),
        },
        HostMsg::LinkRule { on: true },
        HostMsg::SendPull { request: 3 },
        HostMsg::SendCancel { request: 3 },
        HostMsg::SendFinish {
            request: 3,
            delete: true,
        },
        HostMsg::ReceiveStart {
            transfer: 9,
            from: "From Work".into(),
        },
        HostMsg::ReceiveEntry {
            transfer: 9,
            path: vec!["Photos".into(), "a.jpg".into()],
            folder: false,
            modified: 1_767_225_600,
        },
        HostMsg::ReceiveData {
            transfer: 9,
            data: vec![1, 2, 3],
            last: true,
        },
        HostMsg::ReceiveCommit { transfer: 9 },
        HostMsg::ReceiveAbort { transfer: 9 },
        HostMsg::Room,
        HostMsg::OpenFiles { path: vec![] },
        HostMsg::OpenFiles {
            path: vec!["From other Spaces".into(), "From Work".into()],
        },
        HostMsg::Shutdown,
        HostMsg::Close { window: 1 },
        HostMsg::Install {
            app_id: "org.mozilla.firefox".into(),
        },
        HostMsg::Ping { seq: 9 },
        HostMsg::Scroll {
            window: 1,
            dx: 0,
            dy: -120,
        },
        HostMsg::Scale { scale: 2 },
        HostMsg::Pinch {
            window: 1,
            phase: PinchPhase::Update,
            scale: 1250,
        },
        HostMsg::SystemChange {
            add: vec!["firefox".into()],
            remove: vec!["gimp".into()],
        },
        HostMsg::ListApps,
        HostMsg::FetchCatalog,
        HostMsg::SystemUpgrade,
        HostMsg::ApplianceStart {
            role: ApplianceRole::Tor,
            rules: NetRules::Allowlist(vec!["bank.example".into()]),
            keeps: true,
            last: true,
            vpn: None,
        },
        HostMsg::ApplianceRules {
            rules: NetRules::Direct,
        },
        HostMsg::ApplianceStatus,
        HostMsg::ExitCheck,
        HostMsg::Hold { hold: true },
        HostMsg::NetProbe {
            probe: Probe::Http {
                name: "check.torproject.org".into(),
                secs: 20,
            },
        },
        HostMsg::ApplianceFlows,
        HostMsg::ApplianceClose { id: 12 },
        HostMsg::ApplianceBlock {
            names: vec!["ads.example.net".into()],
        },
        HostMsg::ApplianceNewPath,
        HostMsg::ApplianceAllow {
            names: vec!["shop.example.net".into()],
        },
        HostMsg::AppliancePause { secs: 60 },
        HostMsg::ApplianceStopped,
        HostMsg::ApplianceFirewalls {
            rules: sealedoff_protocol::rules_for_firewall(&sealedoff_firewall::Rules::new(
                sealedoff_firewall::Reach::Listed,
            ))
            .unwrap(),
        },
        HostMsg::KitFiles {
            write: vec![KitFile {
                path: "/etc/apk/keys/claude-code.rsa.pub".into(),
                mode: 0o644,
                data: b"key".to_vec(),
            }],
            remove: vec![],
        },
        HostMsg::LaunchKit {
            app_id: "sealedoff-kit-claude".into(),
            without_asking: false,
            project: Some("owner/project".into()),
        },
        HostMsg::KitFetch {
            fetch: vec![],
            remove: vec!["vscodium".into()],
        },
        HostMsg::Device { drive: true },
        HostMsg::DeviceLeaving,
        HostMsg::MemorySize { mb: 4096 },
        HostMsg::HomeUnpack {
            size: 1 << 20,
            entries: 12,
            bytes: 1 << 21,
        },
        HostMsg::HomeBytes {
            data: vec![7; 100],
            last: true,
        },
        HostMsg::HomePack,
        HostMsg::HomePull,
        HostMsg::ProjectStart {
            name: "shop".into(),
            entries: 1284,
            bytes: 48 << 20,
        },
        HostMsg::ProjectBytes { data: vec![7; 100] },
        HostMsg::ProjectDone {
            entries: 1284,
            bytes: 48 << 20,
        },
        HostMsg::Abilities,
        HostMsg::Services {
            run: Service::ALL.to_vec(),
        },
        HostMsg::ServiceEmpty {
            service: Service::Docker,
        },
        HostMsg::FetchTools,
        HostMsg::WriteOut,
        HostMsg::Clock { ms: 1 },
        HostMsg::StartupFile {
            path: "bin/serve".into(),
            mode: 0o755,
            data: vec![7; 40],
            first: true,
            last: true,
        },
        HostMsg::StartupRun { within: 180 },
        HostMsg::StartupCheck { within: 60 },
        HostMsg::StartupAsk {
            what: StartupWhat::Check,
            from: 12,
        },
        HostMsg::StartupPacked {
            entries: 4,
            bytes: 900,
        },
    ]
}

/// Returns a key table with every key, each typing the longest text there may be.
pub fn every_key() -> Vec<keymap::KeyChars> {
    keymap::KEY_NAMES
        .iter()
        .map(|(code, _)| keymap::KeyChars {
            code: *code,
            levels: std::array::from_fn(|_| {
                keymap::Typed::Text("\u{1F468}".repeat(keymap::MAX_KEY_TEXT))
            }),
        })
        .collect()
}

/// Returns a change of the package `name` from version `old` to `new`.
pub fn package_change(name: &str, old: &str, new: &str) -> sealedoff_protocol::PackageChange {
    sealedoff_protocol::PackageChange {
        name: name.into(),
        old: old.into(),
        new: new.into(),
    }
}

/// Returns a `Language` message.
pub fn language(tag: &str, locale: &str, zone: &str) -> HostMsg {
    HostMsg::Language {
        tag: tag.into(),
        locale: locale.into(),
        zone: zone.into(),
    }
}
