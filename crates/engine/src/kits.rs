// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Kits: ready sets of apps and tools that the user adds to a Space in one step.
//!
//! A kit is a fixed list in this file: packages, files that SealedOff writes, the websites it
//! needs, and sometimes a download from outside Alpine. It is built into the *template* of a Space,
//! so that it is there again at every start, and turned on in that Space. What comes from outside
//! Alpine must reach only Spaces whose user chose it; such a kit gives its Space a template of its
//! own first.
//!
//! How it works:
//! 1. `kit_refusal` tells whether a Space can take a kit. `prepare_kit` finds or makes the
//!    template, and returns the change to build.
//! 2. The template builder installs the packages and writes the files (`files`, `packages`,
//!    `fetches`, `hosts`).
//! 3. `kit_added` turns the kit and its apps on in the Space. `remove_kit` turns them off, and
//!    returns the change that removes the kit from the template when no Space uses it any more.
//!
//! Where it fits:
//! - The app's page *Kits* calls this (`crates/host/src/engine/kits.rs`), and `jobs/plan.rs` runs
//!   the build as a job.
//! - The start scripts are in `crates/engine/kits/`. Keys and hashes of what comes from outside
//!   Alpine are in `pins.rs`.

pub use crate::pins::{Fetch, Repo, ANTHROPIC, PIHOLE_FTL, PIHOLE_LIST, PIHOLE_SCHEMA, VSCODIUM};
use sealedoff_protocol::{KitFile, Service};

/// The entry a kit writes so that a Space can open it.
pub struct Entry {
    /// "" for the kit's own entry (`sealedoff-kit-<kit>`); another entry is
    /// `sealedoff-kit-<kit>.<id>`.
    pub id: &'static str,
    pub name: &'static str,
    /// The command that opens it.
    pub exec: &'static str,
}

/// A ready set of apps and tools.
pub struct Kit {
    pub id: &'static str,
    /// Packages, Alpine's by name and a second repository's as `name@tag`.
    pub packages: &'static [&'static str],
    pub repo: Option<&'static Repo>,
    /// A release that is downloaded directly, not by a package manager.
    pub fetch: Option<&'static Fetch>,
    /// The entries by which the user opens it; the first is the kit's own.
    pub entries: &'static [Entry],
    /// Other files that are written into the template: path, mode, contents.
    pub files: &'static [(&'static str, u32, &'static str)],
    /// The websites it needs, for a Space with a list of websites. A name covers its subdomains.
    pub sites: &'static [&'static str],
    /// Whether it is useless without the internet. It is then refused for a Space that has none.
    pub internet: bool,
    /// Whether it brings something from outside Alpine, a package or a download. Its Space then
    /// needs a template of its own.
    pub own_template: bool,
    /// Whether it brings an assistant. The Space then has a switch for whether the assistant may
    /// work without asking.
    pub assistant: bool,
    /// Whether work with it needs much memory and many processors.
    pub builds: bool,
    /// What it runs in the background for as long as the Space is open. Such a kit keeps data of its own
    /// in the home.
    pub service: Option<Service>,
}

/// Returns the app id of a kit's own entry, `sealedoff-kit-<id>`.
pub fn entry_id(kit: &str) -> String {
    format!("sealedoff-kit-{kit}")
}

/// Returns the app id of one of a kit's entries: the kit's own, or `sealedoff-kit-<kit>.<entry>`.
pub fn entry_file_id(kit: &str, entry: &Entry) -> String {
    if entry.id.is_empty() {
        entry_id(kit)
    } else {
        format!("sealedoff-kit-{kit}.{}", entry.id)
    }
}

/// Returns the package name under which the guest lists a kit's entries.
pub fn entry_package(kit: &str) -> String {
    format!("kit-{kit}")
}

/// Returns the kit that an app's package belongs to, if the app is a kit's entry.
pub fn kit_of_package(package: &str) -> Option<&'static Kit> {
    package.strip_prefix("kit-").and_then(get)
}

/// The script that starts Claude Code in a terminal.
const CLAUDE_START: &str = include_str!("../kits/claude-start.sh");

/// The script that starts the Development kit's editor: VSCodium's server on this Space's own
/// loopback address, shown in a Firefox window with a profile of its own. Like every app it runs as
/// the Space's user, so every app in the Space can read its token and control it. What keeps others
/// out is the boundary of the Space, not the token. The switch for working without asking reaches
/// the editor's terminals as well.
const EDITOR_START: &str = include_str!("../kits/editor-start.sh");

/// Claude Code's settings for every session in the Space, written to the path Anthropic defines for
/// Linux. Its own updates are off, because the template updates it and a copy it installed itself
/// would end up in the home. Its usage and error reports are off, so that a Space's list of
/// websites need not allow their hosts. How the user signs in is not restricted.
const CLAUDE_SETTINGS: &str = r#"{
  "env": {
    "DISABLE_AUTOUPDATER": "1",
    "DISABLE_UPDATES": "1",
    "DISABLE_TELEMETRY": "1",
    "DISABLE_ERROR_REPORTING": "1"
  }
}
"#;

/// What Claude Code is told about the Space in every session, at the path Anthropic defines for Linux.
/// Without it Claude tries `sudo` and `apk`, which can't work here.
const CLAUDE_KNOWS: &str = include_str!("../kits/claude-knows.md");

/// What Claude Code needs to sign in and to work: Anthropic's websites, and the two that check for
/// a human.
const CLAUDE_SITES: &[&str] = &[
    "anthropic.com",
    "claude.ai",
    "claude.com",
    "claudeusercontent.com",
    "hcaptcha.com",
    "challenges.cloudflare.com",
];

/// GitHub's own website and the two that its pages and downloads come from. Its sign-in page doesn't work
/// without them. A name covers its subdomains.
const GITHUB_SITES: &[&str] = &["github.com", "githubassets.com", "githubusercontent.com"];
/// Docker Hub: its service, its sign-in, and where its images come from.
const DOCKER_SITES: &[&str] = &["docker.io", "docker.com"];
/// The other registries that many projects take images from, and where those send a download on to.
const REGISTRY_SITES: &[&str] = &[
    "ghcr.io",
    "pkg-containers.githubusercontent.com",
    "public.ecr.aws",
    "quay.io",
    "mcr.microsoft.com",
];
/// Where images of Debian, Ubuntu and Alpine get packages while an image is built.
const SYSTEM_SITES: &[&str] = &[
    "deb.debian.org",
    "security.debian.org",
    "ports.ubuntu.com",
    "archive.ubuntu.com",
    "security.ubuntu.com",
    "dl-cdn.alpinelinux.org",
];
/// Where npm and pip get packages.
const PACKAGE_SITES: &[&str] = &["npmjs.org", "pypi.org", "pythonhosted.org"];

/// Returns the websites called `name`: a kit's own, or one of the sets that the user can choose beside
/// them: `github`, `packages`, `registries` and `system`.
pub fn sites_called(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "github" => Some(GITHUB_SITES),
        "packages" => Some(PACKAGE_SITES),
        "registries" => Some(REGISTRY_SITES),
        "system" => Some(SYSTEM_SITES),
        kit => get(kit).map(|k| k.sites),
    }
}

/// The start script of Claude Code and its settings.
const CLAUDE_FILES: &[(&str, u32, &str)] = &[
    ("/etc/sealedoff/kits/claude-start", 0o755, CLAUDE_START),
    (
        "/etc/claude-code/managed-settings.json",
        0o644,
        CLAUDE_SETTINGS,
    ),
    ("/etc/claude-code/CLAUDE.md", 0o644, CLAUDE_KNOWS),
];

/// Every kit there is.
pub const KITS: &[Kit] = &[
    Kit {
        id: "python",
        packages: &["python3", "py3-pip", "foot", "git"],
        repo: None,
        fetch: None,
        entries: &[Entry {
            id: "",
            name: "Python",
            exec: "foot python3",
        }],
        files: &[],
        sites: &[],
        internet: false,
        own_template: false,
        assistant: false,
        builds: true,
        service: None,
    },
    Kit {
        id: "web",
        packages: &["nodejs", "npm", "firefox", "foot", "git"],
        repo: None,
        fetch: None,
        entries: &[],
        files: &[],
        sites: &[],
        internet: false,
        own_template: false,
        assistant: false,
        builds: true,
        service: None,
    },
    Kit {
        id: "claude",
        packages: &[
            "claude-code@anthropic",
            "bash",
            "git",
            "foot",
            "firefox",
            // What nearly every project needs. An app in a Space is never root, so the assistant can't add
            // it by itself.
            "github-cli",
            "git-lfs",
            "nodejs",
            "npm",
            "python3",
            "py3-pip",
            "ripgrep",
            "openssh-client-default",
        ],
        repo: Some(&ANTHROPIC),
        fetch: None,
        entries: &[Entry {
            id: "",
            name: "Claude Code",
            exec: "foot /etc/sealedoff/kits/claude-start",
        }],
        files: CLAUDE_FILES,
        sites: CLAUDE_SITES,
        internet: true,
        own_template: true,
        assistant: true,
        builds: true,
        service: None,
    },
    Kit {
        id: "photos",
        packages: &["gimp", "inkscape"],
        repo: None,
        fetch: None,
        entries: &[],
        files: &[],
        sites: &[],
        internet: false,
        own_template: false,
        assistant: false,
        builds: false,
        service: None,
    },
    // An editor and the coding assistant in one kit. VSCodium is fetched by curl in the builder,
    // and its server needs libstdc++. Claude Code is the same as in the kit `claude`.
    Kit {
        id: "dev",
        packages: &[
            "claude-code@anthropic",
            "bash",
            "git",
            "foot",
            "firefox",
            "curl",
            "libstdc++",
            "libgcc",
            "github-cli",
            "git-lfs",
            "nodejs",
            "npm",
            "python3",
            "py3-pip",
            "ripgrep",
            "openssh-client-default",
        ],
        repo: Some(&ANTHROPIC),
        fetch: Some(&VSCODIUM),
        entries: &[
            Entry {
                id: "",
                name: "VSCodium",
                exec: "/etc/sealedoff/kits/editor-start",
            },
            Entry {
                id: "claude",
                name: "Claude Code",
                exec: "foot /etc/sealedoff/kits/claude-start",
            },
        ],
        files: &[
            ("/etc/sealedoff/kits/editor-start", 0o755, EDITOR_START),
            CLAUDE_FILES[0],
            CLAUDE_FILES[1],
            CLAUDE_FILES[2],
        ],
        sites: &[
            CLAUDE_SITES[0],
            CLAUDE_SITES[1],
            CLAUDE_SITES[2],
            CLAUDE_SITES[3],
            CLAUDE_SITES[4],
            CLAUDE_SITES[5],
            "open-vsx.org",
            "openvsxorg.blob.core.windows.net",
        ],
        internet: true,
        own_template: true,
        assistant: true,
        builds: true,
        service: None,
    },
    // Docker without root: the administrator inside a container is the Space's ordinary user outside
    // it. `shadow-subids` and `slirp4netns` are what that needs beside Docker itself.
    Kit {
        id: "docker",
        packages: &[
            "docker",
            "docker-cli-compose",
            "docker-cli-buildx",
            "docker-rootless-extras",
            "iptables",
            "shadow-subids",
            "slirp4netns",
            "foot",
        ],
        repo: None,
        fetch: None,
        entries: &[],
        files: &[],
        sites: DOCKER_SITES,
        internet: true,
        own_template: false,
        assistant: false,
        builds: true,
        service: Some(Service::Docker),
    },
    // The version is part of the package's name, so no update changes it: data of one version can't be
    // opened by another.
    Kit {
        id: "postgres",
        packages: &["postgresql18", "postgresql18-client", "foot"],
        repo: None,
        fetch: None,
        entries: &[],
        files: &[],
        sites: &[],
        internet: false,
        own_template: false,
        assistant: false,
        builds: false,
        service: Some(Service::Postgres),
    },
];

/// Returns the kit called `id`.
pub fn get(id: &str) -> Option<&'static Kit> {
    KITS.iter().find(|k| k.id == id)
}

/// Returns the name that a package has once it is installed: `claude-code@anthropic` is
/// `claude-code`.
pub fn package_name(spec: &str) -> &str {
    spec.split_once('@').map_or(spec, |(n, _)| n)
}

impl Kit {
    /// Returns the path of the file that tells Alpine's package manager about the kit's repository,
    /// if the kit has one.
    fn repo_list(&self) -> Option<String> {
        self.repo
            .map(|_| format!("/etc/apk/repositories.d/sealedoff-kit-{}.list", self.id))
    }

    /// Returns everything the kit writes into a template: its repository and key, its app entries,
    /// and its other files.
    pub fn files(&self) -> Vec<KitFile> {
        let mut out = Vec::new();
        // The repository and its key, so that Alpine's package manager accepts its packages.
        if let (Some(repo), Some(list)) = (self.repo, self.repo_list()) {
            out.push(KitFile {
                path: list,
                mode: 0o644,
                data: format!("@{} {}\n", repo.tag, repo.url).into_bytes(),
            });
            out.push(KitFile {
                path: format!("/etc/apk/keys/{}", repo.key_name),
                mode: 0o644,
                data: repo.key.as_bytes().to_vec(),
            });
        }
        // An entry in the list of apps for each way to open the kit.
        for e in self.entries {
            out.push(KitFile {
                path: format!(
                    "/usr/share/applications/{}.desktop",
                    entry_file_id(self.id, e)
                ),
                mode: 0o644,
                data: format!(
                    "[Desktop Entry]\nType=Application\nName={}\nExec={}\nCategories=Development;\n",
                    e.name, e.exec
                )
                .into_bytes(),
            });
        }
        // Its scripts and settings.
        for (path, mode, text) in self.files {
            out.push(KitFile {
                path: path.to_string(),
                mode: *mode,
                data: text.as_bytes().to_vec(),
            });
        }
        out
    }

    /// Returns the paths of everything the kit writes, to remove them again.
    pub fn paths(&self) -> Vec<String> {
        self.files().into_iter().map(|f| f.path).collect()
    }
}

/// Returns every package of these kits, each once, in the form that Alpine's package manager takes
/// (`name` or `name@tag`).
pub fn packages(kits: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in kits.iter().filter_map(|k| get(k)) {
        for p in k.packages {
            if !out.iter().any(|o| package_name(o) == package_name(p)) {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// Returns the hosts that a builder may reach in addition for these kits: those of their
/// repositories and downloads.
pub fn hosts(kits: &[String]) -> Vec<String> {
    let kits: Vec<&Kit> = kits.iter().filter_map(|k| get(k)).collect();
    let mut out: Vec<String> = kits
        .iter()
        .filter_map(|k| k.repo)
        .map(|r| r.host.to_string())
        .chain(
            kits.iter()
                .filter_map(|k| k.fetch)
                .flat_map(|f| f.hosts.iter().map(|h| h.to_string())),
        )
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Returns the downloads of these kits, each once.
pub fn fetches(kits: &[String]) -> Vec<&'static Fetch> {
    let mut out: Vec<&'static Fetch> = Vec::new();
    for f in kits.iter().filter_map(|k| get(k)).filter_map(|k| k.fetch) {
        if !out.iter().any(|o| o.name == f.name) {
            out.push(f);
        }
    }
    out
}

/// A set of websites that the user can add beside a kit's own, once the kit is there.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MoreSites {
    /// The name [`sites_called`] knows it by.
    pub id: &'static str,
    pub sites: &'static [&'static str],
}

/// A kit as the page *Kits* shows it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct KitInfo {
    pub id: &'static str,
    /// What is in it, by package. The screen has the words for each.
    pub packages: Vec<String>,
    pub sites: Vec<&'static str>,
    /// Other websites that work with it may need. Only Docker has some.
    pub more: Vec<MoreSites>,
    pub internet: bool,
    pub own_template: bool,
    pub assistant: bool,
    /// What it runs in the background, if anything.
    pub service: Option<Service>,
    /// The app that opens it, if it has one of its own.
    pub entry: Option<String>,
    /// All of its entries, its own first.
    pub entries: Vec<String>,
    /// Where its download comes from, if it has one.
    pub fetch: Option<&'static str>,
    /// The Spaces in which it is turned on.
    pub spaces: Vec<String>,
}

/// Why a Space cannot take a kit. The app has the words for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Refusal {
    /// It is a Mac Space, which has no template to build a kit into (MS-3).
    Mac,
    /// The kit needs the internet, and the Space has none.
    NoInternet,
    /// It is a throwaway, which is gone when its last window closes.
    Throwaway,
    /// It starts clean every time, so what the kit's service keeps would be gone.
    Forgets,
    /// It is a persona, which is kept to one side of the user online.
    Persona,
    /// It is the Vault, which is kept for passwords.
    Vault,
}

/// Why a kit cannot be added to a Space or changed in one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KitError {
    #[error("not a kit: {0}")]
    Unknown(String),
    #[error("{0} cannot go in this Space: {1:?}")]
    Refused(&'static str, Refusal),
    /// The template was built, but without the kit.
    #[error("{0} is not in the template")]
    NotInTemplate(String),
    #[error("{0} has no assistant")]
    NoAssistant(String),
    /// The Space comes from a template that the user set up, and whether the assistant asks is part
    /// of that.
    #[error("{0} asks as its template was set up")]
    TemplateDecides(String),
}

impl crate::SpaceManager {
    /// Returns every kit, each with the Spaces it is turned on in.
    pub fn kits(&self) -> Vec<KitInfo> {
        KITS.iter()
            .map(|k| KitInfo {
                id: k.id,
                packages: k
                    .packages
                    .iter()
                    .map(|p| package_name(p).to_string())
                    .collect(),
                sites: k.sites.to_vec(),
                more: match k.service {
                    Some(Service::Docker) => ["registries", "system", "packages"]
                        .into_iter()
                        .filter_map(|id| {
                            Some(MoreSites {
                                id,
                                sites: sites_called(id)?,
                            })
                        })
                        .collect(),
                    _ => Vec::new(),
                },
                internet: k.internet,
                own_template: k.own_template,
                assistant: k.assistant,
                service: k.service,
                entry: k.entries.first().map(|e| entry_file_id(k.id, e)),
                entries: k.entries.iter().map(|e| entry_file_id(k.id, e)).collect(),
                fetch: k.fetch.map(|f| f.url),
                spaces: self
                    .spaces
                    .values()
                    .filter(|r| !r.setup && r.kits.iter().any(|x| x == k.id))
                    .map(|r| r.id.clone())
                    .collect(),
            })
            .collect()
    }

    /// Returns why Space `space` cannot take `kit`, or `None` if it can.
    pub fn kit_refusal(
        &self,
        space: &str,
        kit: &str,
    ) -> Result<Option<Refusal>, crate::EngineError> {
        let k = get(kit).ok_or_else(|| KitError::Unknown(kit.into()))?;
        let r = self.record(space)?;
        Ok(if r.is_mac() {
            Some(Refusal::Mac)
        } else if r.throwaway {
            Some(Refusal::Throwaway)
        } else if k.internet
            && (r.internet == crate::appliances::Internet::Airgapped
                || r.protection.network == sealedoff_policy::Network::None)
        {
            Some(Refusal::NoInternet)
        } else if k.service.is_none() {
            None
        } else if r.disposable {
            Some(Refusal::Forgets)
        } else if r.is_persona() || r.persona.is_some() {
            Some(Refusal::Persona)
        } else if r.kind == crate::kinds::Kind::Vault {
            Some(Refusal::Vault)
        } else {
            None
        })
    }

    /// Returns the hosts from which `kit` fetches what is not from Alpine. `None` for a kit that is
    /// wholly from Alpine.
    pub fn kit_from(&self, kit: &str) -> Option<Vec<&'static str>> {
        let k = get(kit).filter(|k| k.own_template)?;
        let mut from: Vec<&str> = k.repo.iter().map(|r| r.host).collect();
        from.extend(k.fetch.iter().flat_map(|f| f.hosts).copied());
        Some(from)
    }

    /// Prepares Space `space` to take `kit`. Returns the template to build and the change to make.
    /// For a kit with something from outside Alpine, the Space gets a copy of its template first,
    /// unless it has a template of its own already, so that the kit reaches no Space whose user did
    /// not choose it.
    pub fn prepare_kit(
        &mut self,
        space: &str,
        kit: &str,
    ) -> Result<(String, crate::templates::BuildRequest), crate::EngineError> {
        let k = get(kit).ok_or_else(|| KitError::Unknown(kit.into()))?;
        if let Some(why) = self.kit_refusal(space, kit)? {
            return Err(KitError::Refused(k.id, why).into());
        }
        let r = self.record(space)?.clone();
        // A kit from outside Alpine needs a template that no other Space shares.
        let mut template = r
            .template
            .clone()
            .ok_or_else(|| crate::EngineError::Legacy(r.name.clone()))?;
        if k.own_template {
            let t = self.template(&template)?;
            let shared = self
                .spaces
                .values()
                .any(|o| o.id != r.id && o.template.as_deref() == Some(template.as_str()));
            // A template that the user set up holds their data, and every Space from it gets its
            // tools, so it is copied as well.
            if t.stock || shared || t.current.data.is_some() {
                let name = sealedoff_words::Words::load().t("name.tools", &[("name", &r.name)]);
                let name = self.free_template_name(&sealedoff_words::plain(&name));
                let own = self.duplicate_tools(&template, &name)?;
                self.set_space_template(space, &own)?;
                template = own;
            }
        }
        Ok((
            template,
            crate::templates::BuildRequest {
                add_kits: vec![kit.to_string()],
                ..Default::default()
            },
        ))
    }

    /// Returns `want` as a template's name, or `want 2` and so on if another template has that
    /// name.
    pub(crate) fn free_template_name(&self, want: &str) -> String {
        let taken = |n: &str| {
            self.templates.templates.values().any(|t| {
                t.name
                    .as_deref()
                    .is_some_and(|x| crate::look::same_name(x, n))
            })
        };
        // Leave room for a number.
        let want = sealedoff_protocol::first_seen(want, crate::look::MAX_NAME - 3);
        (1..)
            .map(|i| {
                if i == 1 {
                    want.to_string()
                } else {
                    format!("{want} {i}")
                }
            })
            .find(|n| !taken(n))
            .expect("a free name")
    }

    /// Returns the apps that `kit` has in `template`: its own entries and the apps of its packages.
    pub fn kit_apps(&self, template: &str, kit: &str) -> Vec<String> {
        let Some(k) = get(kit) else {
            return Vec::new();
        };
        let own = entry_package(kit);
        self.template_apps(template)
            .into_iter()
            .filter(|a| a.package == own || k.packages.iter().any(|p| package_name(p) == a.package))
            .map(|a| a.id)
            .collect()
    }

    /// Turns `kit` and its apps on in Space `space`, once the template with it is built.
    pub fn kit_added(&mut self, space: &str, kit: &str) -> Result<(), crate::EngineError> {
        let template = self
            .record(space)?
            .template
            .clone()
            .ok_or_else(|| crate::EngineError::Legacy(space.into()))?;
        if !self.template(&template)?.kits.iter().any(|x| x == kit) {
            return Err(KitError::NotInTemplate(kit.into()).into());
        }
        let apps = self.kit_apps(&template, kit);
        let r = self.spaces.get_mut(space).expect("checked above");
        let before = r.clone();
        if !r.kits.iter().any(|x| x == kit) {
            r.kits.push(kit.to_string());
        }
        for a in apps {
            if !r.apps.contains(&a) {
                r.add_app(&a);
            }
        }
        self.save_change(space, before)?;
        self.note_or_say(
            "feed.kit.added",
            sealedoff_policy::Endpoint::Space(space.into()),
            sealedoff_policy::Endpoint::Mac,
            None,
            None,
        );
        Ok(())
    }

    /// Turns `kit` off in Space `space`, together with its apps, except those that belong to
    /// another kit of the Space as well. The Space's files are not touched. If no Space on the
    /// template has the kit any more, returns the change that removes it from the template, to be
    /// built.
    pub fn remove_kit(
        &mut self,
        space: &str,
        kit: &str,
    ) -> Result<Option<(String, crate::templates::BuildRequest)>, crate::EngineError> {
        let r = self.record(space)?.clone();
        let template = r
            .template
            .clone()
            .ok_or_else(|| crate::EngineError::Legacy(r.name.clone()))?;
        // Work out which apps go: those of this kit that no other kit of the Space needs.
        let others: Vec<String> = r.kits.iter().filter(|x| *x != kit).cloned().collect();
        let keep: std::collections::BTreeSet<String> = others
            .iter()
            .flat_map(|o| self.kit_apps(&template, o))
            .collect();
        let mine = self.kit_apps(&template, kit);
        let rec = self.spaces.get_mut(space).expect("checked above");
        rec.kits.retain(|x| x != kit);
        rec.apps.retain(|a| !mine.contains(a) || keep.contains(a));
        if get(kit).is_some_and(|k| k.assistant)
            && !rec.kits.iter().any(|x| get(x).is_some_and(|k| k.assistant))
        {
            rec.without_asking = false;
        }
        self.save_change(space, r)?;
        self.note_or_say(
            "feed.kit.removed",
            sealedoff_policy::Endpoint::Space(space.into()),
            sealedoff_policy::Endpoint::Mac,
            None,
            None,
        );
        // Remove the kit from the template if nobody uses it any more.
        let still = self.spaces.values().any(|o| {
            o.template.as_deref() == Some(template.as_str()) && o.kits.iter().any(|x| x == kit)
        });
        // A template that the user set up keeps its kits.
        let t = self.template(&template)?;
        let held = t.current.data.is_none() && t.draft.is_none() && t.kits.iter().any(|x| x == kit);
        Ok((!still && held).then(|| {
            (
                template,
                crate::templates::BuildRequest {
                    remove_kits: vec![kit.to_string()],
                    ..Default::default()
                },
            )
        }))
    }

    /// Sets whether the assistant in Space `space` may work without asking. Only a Space with an
    /// assistant kit has this switch. Each change is noted in the feed.
    pub fn set_without_asking(&mut self, space: &str, on: bool) -> Result<(), crate::EngineError> {
        let r = self.record(space)?;
        if on && !r.kits.iter().any(|x| get(x).is_some_and(|k| k.assistant)) {
            return Err(KitError::NoAssistant(r.name.clone()).into());
        }
        // In a Space from a template with data, the user's own settings of the assistant decide.
        if on && r.from_data {
            return Err(KitError::TemplateDecides(r.name.clone()).into());
        }
        if r.without_asking == on {
            return Ok(());
        }
        let before = r.clone();
        self.spaces
            .get_mut(space)
            .expect("checked above")
            .without_asking = on;
        self.save_change(space, before)?;
        self.note_or_say(
            if on {
                "feed.kit.withoutAsking.on"
            } else {
                "feed.kit.withoutAsking.off"
            },
            sealedoff_policy::Endpoint::Space(space.into()),
            sealedoff_policy::Endpoint::Mac,
            None,
            None,
        );
        Ok(())
    }

    /// Returns whether the assistant in Space `space` starts allowed to work without asking.
    pub fn without_asking(&self, space: &str) -> bool {
        self.space(space).is_some_and(|r| r.without_asking)
    }

    /// Adds the websites called `kit` ([`sites_called`]) to the list of Space `space`, if the user chose
    /// that.
    pub fn add_kit_sites(&mut self, space: &str, kit: &str) -> Result<(), crate::EngineError> {
        let sites = sites_called(kit).ok_or_else(|| KitError::Unknown(kit.into()))?;
        let mut list = self.record(space)?.allowlist.clone();
        for s in sites {
            if !list.iter().any(|x| x == s) {
                list.push(s.to_string());
            }
        }
        self.set_allowlist(space, list)?;
        self.note_or_say(
            "feed.kit.sites",
            sealedoff_policy::Endpoint::Space(space.into()),
            sealedoff_policy::Endpoint::Mac,
            None,
            None,
        );
        Ok(())
    }

    /// Removes the websites called `kit` from the list of Space `space`, if the user asks for it.
    pub fn remove_kit_sites(&mut self, space: &str, kit: &str) -> Result<(), crate::EngineError> {
        let sites = sites_called(kit).ok_or_else(|| KitError::Unknown(kit.into()))?;
        let mut list = self.record(space)?.allowlist.clone();
        list.retain(|x| !sites.contains(&x.as_str()));
        self.set_allowlist(space, list)
    }

    /// Takes a snapshot of a Space as it starts, if its assistant may work without asking, so that
    /// the user can go back.
    pub(crate) fn snapshot_before_assistant(&mut self, r: &crate::SpaceRecord) {
        if !r.unwatched_assistant()
            || r.setup
            || r.disposable
            || r.throwaway
            || !self.top_path(&r.id).exists()
        {
            return;
        }
        if let Err(e) = self.take_snapshot(&r.id, crate::snapshots::Reason::BeforeAssistant) {
            crate::error::say(format_args!(
                "{}: no snapshot before its assistant: {}",
                r.id,
                e.for_log()
            ));
        }
    }

    /// Returns the newest snapshot that was taken before the assistant could work without asking.
    pub fn before_assistant(&self, space: &str) -> Option<String> {
        self.snapshots(space)
            .into_iter()
            .find(|s| s.snapshot.reason == crate::snapshots::Reason::BeforeAssistant)
            .map(|s| s.snapshot.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn a_second_repository_s_key_is_the_one_its_publisher_documents() {
        for k in KITS {
            if let Some(r) = k.repo {
                assert_eq!(crate::hex(&Sha256::digest(r.key.as_bytes())), r.key_sha256);
                assert!(sealedoff_protocol::repo_tag_ok(r.tag));
                assert!(r.url.starts_with(&format!("https://{}/", r.host)));
            }
        }
    }

    /// The snapshot is taken when the assistant is allowed in, and not when the user cancels the
    /// opening.
    #[test]
    fn a_cancelled_opening_takes_no_snapshot() {
        use crate::snapshots::Reason;
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let keys = crate::devkeys::DevKeyStore::open(dir.path()).unwrap();
        let refuse = keys.refuse.clone();
        let vms = Box::<sealedoff_hypervisor::fake::FakeHypervisor>::default();
        let mut m = crate::testkit::open(dir.path(), vms, Box::new(keys));
        let id = m.create(crate::kinds::Kind::Coding, None).unwrap().id;
        let r = m.spaces.get_mut(&id).unwrap();
        r.kits = vec!["claude".into()];
        r.without_asking = true;
        assert!(r.unwatched_assistant());
        refuse.store(true, Ordering::SeqCst);
        assert!(m.start(&id).is_err());
        assert!(m.snapshots(&id).is_empty());
        refuse.store(false, Ordering::SeqCst);
        m.start(&id).unwrap();
        let taken: Vec<_> = m.snapshots(&id);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].snapshot.reason, Reason::BeforeAssistant);
    }

    #[test]
    fn every_kit_is_something_a_builder_accepts() {
        for k in KITS {
            // Every package is well formed, and one from another repository names the kit's own.
            for p in k.packages {
                assert!(sealedoff_protocol::package_spec_ok(p), "{p}");
                if let Some((_, tag)) = p.split_once('@') {
                    assert_eq!(
                        k.repo.map(|r| r.tag),
                        Some(tag),
                        "{p} names its kit's repository"
                    );
                }
            }
            // Its files are accepted, and fit into one message to the builder.
            let files = k.files();
            assert!(files.len() <= sealedoff_protocol::MAX_KIT_FILES);
            for f in &files {
                assert!(f.ok(), "{}", f.path);
            }
            let msg = sealedoff_protocol::HostMsg::KitFiles {
                write: files,
                remove: Vec::new(),
            };
            assert!(
                sealedoff_protocol::encode(&msg).is_ok(),
                "{} fits one frame",
                k.id
            );
            assert_eq!(
                k.own_template,
                k.repo.is_some() || k.fetch.is_some(),
                "{}",
                k.id
            );
            // A download is accepted, and its address is on one of its own hosts.
            if let Some(f) = k.fetch {
                assert!(f.message().ok(), "{}", f.name);
                let host = f.url.trim_start_matches("https://").split('/').next();
                assert!(host.is_some_and(|h| f.hosts.contains(&h)), "{}", f.name);
                let m = sealedoff_protocol::HostMsg::KitFetch {
                    fetch: vec![f.message()],
                    remove: Vec::new(),
                };
                assert!(sealedoff_protocol::Validate::validate(&m).is_ok());
            }
            // Every entry has an id that can be started.
            for e in k.entries {
                assert!(sealedoff_protocol::app_id_ok(&entry_file_id(k.id, e)));
            }
        }
    }

    /// The scripts of a kit can be parsed by the shell they name.
    #[test]
    fn every_shell_program_of_a_kit_parses() {
        for text in [CLAUDE_START, EDITOR_START] {
            let shell = text.lines().next().and_then(|l| l.strip_prefix("#!"));
            let ran = std::process::Command::new(shell.unwrap())
                .args(["-n", "-c", text])
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&ran.stderr);
            assert!(ran.status.success(), "{said}");
        }
    }

    /// Both kits with an assistant bring what it needs to install a project's own packages, and the sets
    /// of websites beside a kit's own are names that a list can hold.
    #[test]
    fn an_assistant_finds_the_tools_of_a_project() {
        for k in KITS.iter().filter(|k| k.assistant) {
            for tool in [
                "github-cli",
                "git-lfs",
                "nodejs",
                "npm",
                "python3",
                "py3-pip",
            ] {
                assert!(k.packages.contains(&tool), "{} has no {tool}", k.id);
            }
        }
        for set in ["github", "packages", "claude"] {
            let sites = sites_called(set).unwrap();
            assert!(!sites.is_empty());
            assert!(
                sites.iter().all(|s| sealedoff_protocol::host_name_ok(s)),
                "{set}"
            );
        }
        assert!(sites_called("none").is_none());
    }

    #[test]
    fn kits_share_packages_once_and_name_only_their_hosts() {
        let both = vec!["python".to_string(), "claude".to_string()];
        let p = packages(&both);
        assert_eq!(p.iter().filter(|p| package_name(p) == "git").count(), 1);
        assert!(p.contains(&"claude-code@anthropic".to_string()));
        assert_eq!(hosts(&both), ["downloads.claude.ai"]);
        assert!(hosts(&["python".to_string()]).is_empty());
        assert_eq!(package_name("claude-code@anthropic"), "claude-code");
        assert_eq!(kit_of_package("kit-claude").map(|k| k.id), Some("claude"));
        // The Development kit adds GitHub's hosts for its download.
        let dev = vec!["dev".to_string(), "claude".to_string()];
        assert_eq!(
            hosts(&dev),
            [
                "downloads.claude.ai",
                "github.com",
                "objects.githubusercontent.com",
                "release-assets.githubusercontent.com"
            ]
        );
        assert_eq!(fetches(&dev).len(), 1);
        assert!(fetches(&both).is_empty());
        let files: Vec<String> = get("dev").unwrap().paths();
        assert!(files.contains(&"/usr/share/applications/sealedoff-kit-dev.desktop".to_string()));
        assert!(
            files.contains(&"/usr/share/applications/sealedoff-kit-dev.claude.desktop".to_string())
        );
        assert!(kit_of_package("firefox").is_none());
    }
}
