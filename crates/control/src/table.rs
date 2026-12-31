// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds the one table of what an assistant can show and change: every name, every field with its
//! values, and the words that describe them.
//!
//! The tool and the app are built from the same table, and compare its fingerprint when they
//! connect. A setting has the name and the values that it has in a Space file. When a change needs
//! a yes is told here in words; the app decides it, from the Space as it is at that moment.
//!
//! The parts:
//! - [`Kind`], [`Field`], [`Yes`], [`Change`] and [`Show`]: what a row is made of.
//! - [`CHANGES`] and [`SHOWS`]: the rows.
//! - [`SETTINGS`]: the settings of a Space, which two of the changes take as fields.
//! - [`WINDOW_ONLY`] and [`WINDOW_VALUES`]: what is left to the user, and where they do it.
//! - [`ALSO_CALLED`]: names an assistant may try by mistake.
//! - [`print()`]: the fingerprint of all of it.
//!
//! Where it fits:
//! - `parse.rs` checks requests against the table, and `say.rs` makes the help, the guide's tables
//!   and the schemas from it.
//! - `crates/host/src/control/acts/case.rs` works out what each change would do, by its name
//!   here, and `views.rs` beside that folder answers for everything that can be shown.

/// The kind of value a field takes. No kind is for a password or a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A new name for a Space.
    Name,
    /// Part of a name, to look for.
    Words,
    /// A Space, by its id or by its name.
    Space,
    /// The id of something else that `show` lists.
    Id,
    /// Several ids or names of packages.
    Ids,
    /// One website by its name, such as `example.org`.
    Website,
    /// Several websites by their names.
    Websites,
    /// Yes or no.
    YesNo,
    /// One of these fixed values.
    Choice(&'static [&'static str]),
    /// A file on this Mac, by its whole path. The tool opens the file and never sends the path.
    File,
    /// Answers to a Space file's questions, by the id of each question.
    Answers,
    /// Where a firewall's rule applies: a website, an address, a range or `any`; or its ports.
    Place,
    /// A whole firewall, as an object, in the form in which `show firewall` gives it.
    Firewall,
}

/// A field that a change or a request to look at something takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// The name, as it is written in a request.
    pub name: &'static str,
    /// What values it takes.
    pub kind: Kind,
    /// What it is for, in words for the assistant.
    pub does: &'static str,
}

/// When a change needs the user's yes.
///
/// The app keeps to `Always` and `Never` as they stand here. For `When`, it decides from the Space
/// as it is, and the words only describe that rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Yes {
    Always,
    Never,
    /// Sometimes: the words say when.
    When(&'static str),
}

impl Yes {
    /// Returns the words for the guide and the help.
    pub fn says(self) -> &'static str {
        match self {
            Yes::Always => "always",
            Yes::Never => "never",
            Yes::When(words) => words,
        }
    }
}

/// One change that an assistant can ask for: a row of [`CHANGES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    /// The name, as it is written in a request.
    pub name: &'static str,
    /// What the change does, in words for the assistant.
    pub does: &'static str,
    /// The fields it must have, in the order in which a shell takes them without a switch.
    pub needs: &'static [Field],
    /// The fields that may be left out.
    pub takes: &'static [Field],
    /// Whether it also takes the settings of a Space ([`SETTINGS`]).
    pub settings: bool,
    /// When it needs the user's yes.
    pub yes: Yes,
    /// Whether it must be the only change in its list: it erases something, goes back to an earlier
    /// state, or has a window of its own.
    pub alone: bool,
}

/// The colours an assistant can choose: all but red, which is Incognito's. So a window of a Space
/// that an assistant made is never taken for a throwaway.
const COLORS: &[&str] = &[
    "blue", "teal", "magenta", "amber", "green", "violet", "graphite",
];
/// The symbols an assistant can choose: all but the key, which is the Vault's, and the laptop,
/// which is a Mac Space's.
const SYMBOLS: &[&str] = &[
    "briefcase",
    "house",
    "bank",
    "code",
    "flask",
    "spark",
    "heart",
    "school",
    "cart",
    "people",
    "travel",
    "globe",
    "games",
    "leaf",
    "book",
    "camera",
];
/// The kinds of Space that an assistant can make.
pub const KINDS: &[&str] = &["money", "work", "personal", "code", "incognito", "other"];

/// Makes a [`Field`]. The name is short because the table uses it on nearly every line.
const fn f(name: &'static str, kind: Kind, does: &'static str) -> Field {
    Field { name, kind, does }
}

/// The Space that a change or a request is about.
const SPACE: Field = f(
    "space",
    Kind::Space,
    "the Space, by its id from show spaces, or by its name",
);
/// The template that a change is about.
const TEMPLATE: Field = f(
    "template",
    Kind::Id,
    "the template, by its id from show templates",
);
/// The websites that a change adds, removes, blocks or unblocks.
const WEBSITES: Field = f(
    "websites",
    Kind::Websites,
    "websites by name, such as example.org; each covers everything under it; \
        no https:// and no path",
);
/// The apps that a change installs or removes.
const APPS: Field = f(
    "apps",
    Kind::Ids,
    "packages, by the `package` that show apps gives",
);
/// The firewall that a change or a request is about.
const FIREWALL: Field = f(
    "firewall",
    Kind::Id,
    "the firewall, by its id from show firewalls",
);
/// The firewalls that a Space is put behind or taken out of.
const FIREWALLS: Field = f(
    "firewalls",
    Kind::Ids,
    "firewalls, by their ids from show firewalls",
);
/// The kinds of traffic that a firewall can turn on or off as a whole.
pub const TRAFFIC: &[&str] = &["web", "mail", "code", "files", "desktops"];
/// What can be said of a firewall as a whole.
const FIREWALL_FIELDS: [Field; 5] = [
    f(
        "start",
        Kind::Choice(&["block", "allow"]),
        "what happens to a connection that no rule fits; block if left out",
    ),
    f(
        "traffic",
        Kind::Ids,
        "the kinds of traffic that may go out, all others may not: web, mail, code, files, \
        desktops; web means every website there is",
    ),
    f(
        "allow",
        Kind::Websites,
        "its whole list of websites that are always allowed, on every port",
    ),
    f(
        "block",
        Kind::Websites,
        "its whole list of websites that are always blocked",
    ),
    f(
        "rules",
        Kind::Firewall,
        "a whole firewall instead, as `whole` of show firewall gives it; with no other field",
    ),
];
/// Whether to turn something on or off.
const ON: Field = f("on", Kind::YesNo, "yes or no");

/// The settings of a Space, with the values an assistant can set.
///
/// The strictest value comes first. `connection` is the exception, because which way out is the
/// stricter one depends on what is to be kept from whom.
pub const SETTINGS: &[Field] = &[
    f(
        "internet",
        Kind::Choice(&["none", "listed", "any"]),
        "what it may reach: nothing, only the websites on its list, or any website",
    ),
    f(
        "websites",
        Kind::Websites,
        "its whole list, for `internet` listed; an empty one reaches nothing; \
        websites by name, such as example.org; each covers everything under it",
    ),
    f(
        "connection",
        Kind::Choice(&["normal", "tor", "pihole"]),
        "how its internet goes out: as this Mac, through Tor, or through Pi-hole, \
        which stops ads; a change always needs a yes",
    ),
    f(
        "copying_out",
        Kind::Choice(&["block", "ask"]),
        "text copied in it and pasted elsewhere: never, or its person is asked \
        each time; pictures cannot be copied out",
    ),
    f(
        "files",
        Kind::Choice(&["block", "ask"]),
        "files sent to or from it: never, or its person is asked each time",
    ),
    f(
        "microphone",
        Kind::Choice(&["block", "ask"]),
        "its apps hearing the person: never, or they are asked each time",
    ),
    f("sound", Kind::YesNo, "whether its apps can play sound"),
    f(
        "security_keys",
        Kind::YesNo,
        "whether a security key or hardware wallet can be handed to it",
    ),
    f("drives", Kind::YesNo, "whether a drive can be handed to it"),
    f(
        "unlock",
        Kind::Choice(&["touch-id-every-time", "touch-id-once"]),
        "Touch ID each time it starts, or once when SealedOff opens",
    ),
    f(
        "keep_running",
        Kind::YesNo,
        "whether it runs on when the Mac locks and SealedOff's window is closed",
    ),
    f(
        "erase_each_time",
        Kind::YesNo,
        "whether its files are erased each time it stops; of a Space that is \
        there, it is changed alone, with no other setting and no other change",
    ),
];

/// The settings of yes and no for which *no* is the stricter value. For the others it is *yes*.
pub const NO_IS_STRICTER: &[&str] = &["sound", "security_keys", "drives", "keep_running"];

/// Names that an assistant is likely to try for a field, each with the field's right name.
/// `parse.rs` suggests the right one.
pub const ALSO_CALLED: &[(&str, &str)] = &[
    ("clipboard", "copying_out"),
    ("copy", "copying_out"),
    ("paste", "copying_out"),
    ("type", "kind"),
    ("network", "internet"),
    ("access", "internet"),
    ("sites", "websites"),
    ("domains", "websites"),
    ("mic", "microphone"),
    ("colour", "color"),
    ("icon", "symbol"),
    ("title", "name"),
    ("id", "space"),
];

/// Values that only the user can set: the field, the value, and the name in [`WINDOW_ONLY`] of the
/// row that says where.
pub const WINDOW_VALUES: &[(&str, &str, &str)] = &[
    ("connection", "vpn", "set-vpn"),
    ("copying_out", "allow", "allow-always"),
    ("files", "allow", "allow-always"),
    ("microphone", "allow", "allow-always"),
    ("unlock", "own-password", "set-password"),
];

/// When a change of a firewall needs a yes.
const FIREWALL_YES: &str = "when it lets out anything that was stopped, gives it another name, \
    or a Space that is running goes through it";

/// Every change that an assistant can ask for.
pub const CHANGES: &[Change] = &[
    Change {
        name: "make-space",
        does: "Make a new Space. What is left out is as its kind starts, which plan \
        shows. Money and incognito Spaces start with a list of websites, the \
        others with any website; incognito erases its files each time it stops.",
        needs: &[
            f("name", Kind::Name, "what to call it"),
            f("kind", Kind::Choice(KINDS), "what it is for"),
        ],
        takes: &[
            f(
                "template",
                Kind::Id,
                "the template its apps come from, by its id from show templates",
            ),
            f("color", Kind::Choice(COLORS), "its colour"),
            f("symbol", Kind::Choice(SYMBOLS), "its symbol"),
            f(
                "airgapped",
                Kind::YesNo,
                "made never to go online, for good",
            ),
        ],
        settings: true,
        yes: Yes::When(
            "when a setting is looser than its kind starts with, its template holds \
        data, or five Spaces you made have not been opened yet",
        ),
        alone: false,
    },
    Change {
        name: "set-space",
        does: "Change any of a Space's settings, name and look in one go. If one can't \
        be changed, none is.",
        needs: &[SPACE],
        takes: &[
            f("name", Kind::Name, "a new name"),
            f("color", Kind::Choice(COLORS), "its colour"),
            f("symbol", Kind::Choice(SYMBOLS), "its symbol"),
        ],
        settings: true,
        yes: Yes::When(
            "unless every setting given is stricter than now and ends nothing the \
        person chose, such as Always allow or Keep running",
        ),
        alone: false,
    },
    Change {
        name: "delete-space",
        does: "Delete a Space for good: its files, its snapshots and its key. A running \
        one is stopped first.",
        needs: &[SPACE],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: true,
    },
    Change {
        name: "start-space",
        does: "Start a stopped Space.",
        needs: &[SPACE],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "stop-space",
        does: "Stop a Space. Its windows close; what is not saved in them is lost.",
        needs: &[SPACE],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "restart-space",
        does: "Stop a Space and start it again, for a change that waits for its next \
        start.",
        needs: &[SPACE],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "open-app",
        does: "Open an app in a Space, on the person's screen. A stopped Space is \
        started.",
        needs: &[
            SPACE,
            f("app", Kind::Id, "the app, by its id from show space"),
        ],
        takes: &[],
        settings: false,
        yes: Yes::When("when the Space is stopped"),
        alone: false,
    },
    Change {
        name: "add-websites",
        does: "Add websites to a Space's list.",
        needs: &[SPACE, WEBSITES],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "remove-websites",
        does: "Take websites off a Space's list.",
        needs: &[SPACE, WEBSITES],
        takes: &[],
        settings: false,
        yes: Yes::Never,
        alone: false,
    },
    Change {
        name: "block-websites",
        does: "Block websites in a Space, whatever its list says.",
        needs: &[SPACE, WEBSITES],
        takes: &[],
        settings: false,
        yes: Yes::Never,
        alone: false,
    },
    Change {
        name: "unblock-websites",
        does: "Stop blocking websites in a Space.",
        needs: &[SPACE, WEBSITES],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "make-firewall",
        does: "Make a firewall: rules for what may go out. No Space goes through it until \
        add-firewalls. Without fields it lets nothing out.",
        needs: &[f("name", Kind::Name, "what to call it")],
        takes: &FIREWALL_FIELDS,
        settings: false,
        yes: Yes::Never,
        alone: false,
    },
    Change {
        name: "set-firewall",
        does: "Change a firewall for every Space that goes through it. What is left out stays.",
        needs: &[FIREWALL],
        takes: &[
            f("name", Kind::Name, "a new name; its id stays"),
            FIREWALL_FIELDS[0],
            FIREWALL_FIELDS[1],
            FIREWALL_FIELDS[2],
            FIREWALL_FIELDS[3],
            FIREWALL_FIELDS[4],
        ],
        settings: false,
        yes: Yes::When(FIREWALL_YES),
        alone: false,
    },
    Change {
        name: "add-rule",
        does: "Add a rule to a firewall. The first rule that fits a connection decides, and \
        rules come before the lists of websites and the kinds of traffic.",
        needs: &[
            FIREWALL,
            f(
                "action",
                Kind::Choice(&["block", "allow"]),
                "what it does with what fits it",
            ),
            f(
                "to",
                Kind::Place,
                "example.org and everything under it, *.example.org for only what is under it, \
                203.0.113.40, 203.0.113.0/24, or any",
            ),
        ],
        takes: &[
            f(
                "ports",
                Kind::Place,
                "such as 443, 80, 443 or 8000-8100; every port if left out",
            ),
            f(
                "place",
                Kind::Id,
                "its number in the list; the first place if left out",
            ),
            f("note", Kind::Words, "why it is there"),
        ],
        settings: false,
        yes: Yes::When(FIREWALL_YES),
        alone: false,
    },
    Change {
        name: "remove-rule",
        does: "Take a rule out of a firewall.",
        needs: &[
            FIREWALL,
            f(
                "rule",
                Kind::Id,
                "the rule, by its id from show firewall, which is not its number",
            ),
        ],
        takes: &[],
        settings: false,
        yes: Yes::When(FIREWALL_YES),
        alone: false,
    },
    Change {
        name: "delete-firewall",
        does: "Delete a firewall for good, and take it out of every Space.",
        needs: &[FIREWALL],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: true,
    },
    Change {
        name: "add-firewalls",
        does: "Put a Space behind firewalls, besides those it has. Every one of them has to \
        allow a connection.",
        needs: &[SPACE, FIREWALLS],
        takes: &[],
        settings: false,
        yes: Yes::When("when the Space is running"),
        alone: false,
    },
    Change {
        name: "remove-firewalls",
        does: "Take firewalls out of a Space's path.",
        needs: &[SPACE, FIREWALLS],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "set-app",
        does: "Turn an app that is already in a Space's template on or off in that Space.",
        needs: &[
            SPACE,
            f("app", Kind::Id, "the app, by its id from show templates"),
            ON,
        ],
        takes: &[],
        settings: false,
        yes: Yes::When("to turn it on"),
        alone: false,
    },
    Change {
        name: "take-snapshot",
        does: "Keep a copy of a Space's files as they are now. A running Space is \
        stopped first; the oldest copies may go.",
        needs: &[SPACE],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "restore-snapshot",
        does: "Put a Space's files back as a snapshot has them. What it holds now is \
        kept as another snapshot; the oldest ones may go.",
        needs: &[
            SPACE,
            f(
                "snapshot",
                Kind::Id,
                "the snapshot, by its id from show snapshots",
            ),
        ],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: true,
    },
    Change {
        name: "add-apps",
        does: "Install apps in a template. Every Space made from it can have them; \
        `space` turns them on in one. Takes minutes, as a job.",
        needs: &[TEMPLATE, APPS],
        takes: &[f("space", Kind::Space, "turn them on in this Space")],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "remove-apps",
        does: "Take apps out of a template, and so out of every Space made from it. A \
        job.",
        needs: &[TEMPLATE, APPS],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "update-template",
        does: "Get the newest versions of a template's apps. A job.",
        needs: &[TEMPLATE],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "add-kit",
        does: "Add a kit (a set of tools, from show kits) to a Space. It goes into the \
        Space's template, or the Space first gets a template of its own; plan \
        says which. It opens no website: add those with add-websites. A job.",
        needs: &[
            SPACE,
            f("kit", Kind::Id, "the kit, by its id from show kits"),
        ],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "check-updates",
        does: "Look for updates to the apps in every Space, and install them. Not for \
        SealedOff itself, nor for macOS.",
        needs: &[],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "set-updates",
        does: "Keep the apps in every Space up to date by itself, or not. Not SealedOff \
        itself: the person installs a new version of it.",
        needs: &[ON],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: false,
    },
    Change {
        name: "cancel-job",
        does: "Cancel a job that this connection began. In a shell every command is a \
        connection of its own, so this is for the tools of sealedoff-ask mcp.",
        needs: &[f("job", Kind::Id, "the job, by the id it was given")],
        takes: &[],
        settings: false,
        yes: Yes::Never,
        alone: false,
    },
    Change {
        name: "set-settings",
        does: "Change SealedOff's own settings.",
        needs: &[],
        takes: &[
            f(
                "touch_id_after_lock",
                Kind::YesNo,
                "ask for Touch ID again after the Mac locks",
            ),
            f(
                "hide_details",
                Kind::YesNo,
                "do not show on cards what is open",
            ),
        ],
        settings: false,
        yes: Yes::When("to turn one off"),
        alone: false,
    },
    Change {
        name: "add-space-file",
        does: "Offer a Space file (.sealedoff). SealedOff shows its own sheet, where the \
        person reads what it asks for and adds it or not. A locked one asks them \
        for its password there.",
        needs: &[f(
            "file",
            Kind::File,
            "the file's whole path, beginning with /",
        )],
        takes: &[
            f("name", Kind::Name, "a name to suggest"),
            f(
                "answers",
                Kind::Answers,
                "answers to suggest to its questions, by the question's id",
            ),
        ],
        settings: false,
        yes: Yes::Always,
        alone: true,
    },
    Change {
        name: "save-space-file",
        does: "Save a Space's settings as a Space file, without its files. The person \
        chooses where.",
        needs: &[SPACE],
        takes: &[],
        settings: false,
        yes: Yes::Always,
        alone: true,
    },
];

/// One thing that an assistant can look at: a row of [`SHOWS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Show {
    /// The name, as it is written in a request.
    pub what: &'static str,
    /// What is shown, in words for the assistant.
    pub does: &'static str,
    /// The fields it must have besides `what`. No field may be left out.
    pub needs: &'static [Field],
}

/// Everything that an assistant can look at.
pub const SHOWS: &[Show] = &[
    Show {
        what: "spaces",
        does: "every Space you may see, running or stopped",
        needs: &[],
    },
    Show {
        what: "space",
        does: "one Space: its settings, its apps, its template",
        needs: &[SPACE],
    },
    Show {
        what: "reach",
        does: "whether a Space can reach a website, and if not, why",
        needs: &[
            SPACE,
            f(
                "website",
                Kind::Website,
                "the website by name, such as example.org",
            ),
        ],
    },
    Show {
        what: "firewalls",
        does: "every firewall, and the Spaces you may see that go through it",
        needs: &[],
    },
    Show {
        what: "firewall",
        does: "one firewall: its rules in the order they are judged, and `whole`, which \
        set-firewall takes back as `rules`",
        needs: &[FIREWALL],
    },
    Show {
        what: "try",
        does: "whether a connection of a Space would go out, by its settings and its \
        firewalls, and what decides; nothing is sent",
        needs: &[
            SPACE,
            f("to", Kind::Place, "a website or an address"),
            f("port", Kind::Place, "the port, 443 for a website"),
        ],
    },
    Show {
        what: "snapshots",
        does: "a Space's snapshots",
        needs: &[SPACE],
    },
    Show {
        what: "templates",
        does: "the templates and the apps in each",
        needs: &[],
    },
    Show {
        what: "apps",
        does: "apps that can be installed whose name or package holds `find`",
        needs: &[f("find", Kind::Words, "part of a name, such as gimp")],
    },
    Show {
        what: "kits",
        does: "the kits there are",
        needs: &[],
    },
    Show {
        what: "updates",
        does: "whether the apps in Spaces are up to date, and when that was last looked \
        at",
        needs: &[],
    },
    Show {
        what: "jobs",
        does: "what SealedOff is working on, waiting to do, or could not do",
        needs: &[],
    },
    Show {
        what: "settings",
        does: "SealedOff's own settings",
        needs: &[],
    },
    Show {
        what: "checks",
        does: "SealedOff's checks of itself",
        needs: &[],
    },
];

/// What only the user can do: names an assistant is likely to try for it, what it is, and where in
/// SealedOff's window it is done.
pub const WINDOW_ONLY: &[(&[&str], &str, &str)] = &[
    (
        &["set-vpn", "remove-vpn", "add-vpn"],
        "a VPN and its file",
        "the Space's page › Protection › Connection",
    ),
    (
        &["allow-always"],
        "letting text or files out without being asked",
        "the Space's page › Protection",
    ),
    (
        &["make-mac", "make-mac-space"],
        "a Mac Space",
        "New Space › A Mac",
    ),
    (&["make-persona", "set-persona"], "a persona", "Social"),
    (&["make-throwaway"], "a throwaway", "Spaces › New throwaway"),
    (
        &["finish-updates", "finish-updating"],
        "closing Spaces to finish an update",
        "Updates › Finish updating",
    ),
    (&["pause-updates"], "pausing updates", "Updates"),
    (
        &["retry-job"],
        "trying a failed job again",
        "Activity › Try again; or hand the change in again",
    ),
    (
        &[
            "undo-template",
            "reset-template",
            "rename-template",
            "duplicate-template",
            "copy-template",
            "delete-template",
            "use-template",
        ],
        "undoing, resetting, renaming, duplicating, deleting or swapping a template",
        "Templates",
    ),
    (
        &["remove-kit"],
        "taking a kit out",
        "the Space's page › Kits",
    ),
    (
        &["pin-snapshot", "delete-snapshot", "set-snapshots"],
        "which snapshots are kept",
        "the Space's page",
    ),
    (
        &["set-size", "set-language"],
        "a Space's memory, processors and language",
        "the Space's page",
    ),
    (
        &["show-files", "read-file", "show-windows", "screenshot"],
        "looking inside a Space: its files, its windows, what is open",
        "the Space itself",
    ),
    (
        &["send-file", "send-files", "copy-file", "paste"],
        "sending files or text in or out of a Space",
        "right-click the file › Send to…",
    ),
    (
        &["set-password", "set-master-password", "set-recovery-key"],
        "the master password, a Space's own password and the recovery key",
        "Settings; never ask the person to tell you one",
    ),
    (
        &[
            "start-capture",
            "stop-capture",
            "show-capture",
            "capture-traffic",
        ],
        "recording what a Space sends and gets",
        "SealedOff's own window; the person reads it, not you",
    ),
    (
        &["quit", "agree-to-terms"],
        "quitting SealedOff and agreeing to its terms",
        "SealedOff's own window",
    ),
];

/// The most changes in one list. One question must be able to show them all.
pub const MAX_CHANGES: usize = 8;
/// The most websites in one list of changes, counted over all its changes, for the same reason.
pub const MAX_WEBSITES: usize = 20;
/// The longest name of a Space, in characters. The engine and Space files have the same limit; a
/// test in the app compares the three.
pub const MAX_NAME: usize = 40;

/// Returns everything on which the tool and the app must agree, each under its name in this file.
fn agreed() -> [(&'static str, String); 13] {
    [
        ("KINDS", format!("{KINDS:?}")),
        ("TRAFFIC", format!("{TRAFFIC:?}")),
        ("SETTINGS", format!("{SETTINGS:?}")),
        ("NO_IS_STRICTER", format!("{NO_IS_STRICTER:?}")),
        ("ALSO_CALLED", format!("{ALSO_CALLED:?}")),
        ("WINDOW_VALUES", format!("{WINDOW_VALUES:?}")),
        ("CHANGES", format!("{CHANGES:?}")),
        ("SHOWS", format!("{SHOWS:?}")),
        ("WINDOW_ONLY", format!("{WINDOW_ONLY:?}")),
        ("MAX_CHANGES", MAX_CHANGES.to_string()),
        ("MAX_WEBSITES", MAX_WEBSITES.to_string()),
        ("MAX_NAME", MAX_NAME.to_string()),
        ("Code::ALL", format!("{:?}", crate::Code::ALL)),
    ]
}

/// Returns the fingerprint of the table, which the tool sends when it connects. The app refuses a
/// tool with a different one, because the two would understand a request differently.
pub fn print() -> String {
    // The FNV-1a hash. It only has to notice a difference, not to withstand an attacker.
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in format!("{:?}", agreed()).bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

impl Change {
    /// Finds a change by its name.
    pub fn find(name: &str) -> Option<&'static Change> {
        CHANGES.iter().find(|c| c.name == name)
    }

    /// Returns every field the change takes: those it needs, those that may be left out, and then
    /// the settings of a Space if it takes them.
    pub fn fields(&self) -> impl Iterator<Item = &'static Field> {
        let settings: &'static [Field] = if self.settings { SETTINGS } else { &[] };
        self.needs.iter().chain(self.takes).chain(settings)
    }

    /// Finds one of the change's fields by its name.
    pub fn field(&self, name: &str) -> Option<&'static Field> {
        self.fields().find(|f| f.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every public constant in this file is part of the fingerprint, so a new one can't be
    /// forgotten.
    #[test]
    fn the_print_covers_every_table_and_limit() {
        let printed: Vec<&str> = agreed().iter().map(|(name, _)| *name).collect();
        let mut here = 0;
        for line in include_str!("table.rs").lines() {
            let Some(rest) = line.strip_prefix("pub const ") else {
                continue;
            };
            if let Some((name, _)) = rest.split_once(':') {
                here += 1;
                assert!(printed.contains(&name), "{name} is not in the print");
            }
        }
        assert_eq!(here + 1, printed.len());
    }
}
