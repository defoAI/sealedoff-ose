// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lists every command of `sealedoff-dev`, for `help`.
//!
//! Where it fits:
//! - `main.rs` prints [`text`] for `help`, and also when `--state` is missing.
//! - The commands are chosen in `run` in `main.rs`. A test here checks that both lists name the
//!   same ones.
//! - `file help` has its own, longer text in `file.rs`.

/// A subject and its commands. Each command is what to type and what it does.
type Subject = (&'static str, &'static [(&'static str, &'static str)]);

/// Every command, in the order in which `help` prints them. `a|b` before the first space stands for
/// two commands.
const COMMANDS: &[Subject] = &[
    (
        "Before any other command, once for a state folder",
        &[(
            "terms [read [terms|privacy]|agree]",
            "SealedOff's terms: in short, in full; agree to them",
        )],
    ),
    (
        "Spaces",
        &[
            ("list", "the Spaces in the state folder"),
            (
                "create <kind> [name]",
                "money, work, personal, coding, incognito, other or vault",
            ),
            ("start <space>", "open it, until this command ends"),
            ("lock <space>", "close it"),
            (
                "pause <space>",
                "put it aside as it is; the next start brings it back",
            ),
            (
                "pause-check <space> [rounds] [app]",
                "pause a real one and bring it back, and hold it to what it was",
            ),
            ("lock-all", "close every Space"),
            ("delete <space>", "it and what is in it"),
            (
                "look <space> [--name N] [--color C] [--symbol S]",
                "its name, colour and symbol",
            ),
            (
                "size <space> [<GB>|auto] [<processors>|auto]",
                "its memory and processors",
            ),
            ("language <space> [<tag>|same]", "the language of its apps"),
            (
                "sound <space> on|off|0-100",
                "whether it is heard, and how loud",
            ),
            (
                "project <space> <folder> [all] [stop-after <bytes>]",
                "copy a project from the Mac into it",
            ),
            ("room <space>", "open it, and how much room its home has"),
            (
                "sites <space> [a.example,b.example]",
                "the only websites it reaches",
            ),
            (
                "devices [<space> none|keys|drives|both]",
                "what is plugged in; what a Space may be handed",
            ),
            (
                "without-asking <space> on|off",
                "its coding assistant works without asking",
            ),
            (
                "go-back <space>",
                "its home as it was before the assistant started",
            ),
            ("first-run", "the Vault, once for a state folder"),
            ("demo", "three Spaces start, close and are deleted"),
        ],
    ),
    (
        "Personas",
        &[
            ("personas", "every persona"),
            (
                "persona <name> me|work|brand|private [normal|tor|vpn] [site …]",
                "make one",
            ),
            ("persona-sites <persona> [site …]", "its sites"),
            (
                "persona-site <persona> <site>",
                "the address one of them opens",
            ),
        ],
    ),
    (
        "Templates, apps and kits",
        &[
            ("template [list]", "every template, its version and apps"),
            (
                "template build|update <t>",
                "make it what its recipe says; bring it up to date",
            ),
            ("template refresh", "fetch the list of apps"),
            ("template catalog [words]", "the list of apps"),
            (
                "template install|remove <t> <app>…",
                "a new version with these apps, or without",
            ),
            (
                "template duplicate|rename <t> <name>",
                "a copy; another name",
            ),
            (
                "template delete <t> <other>",
                "its Spaces move to the other",
            ),
            (
                "template undo|reset <t>",
                "the last change back; a stock template as it came",
            ),
            (
                "space-template <space> <t>",
                "build a Space on another template",
            ),
            ("apps <space>", "its template's apps, and which are on"),
            ("app <space> on|off <app>", "turn one on or off"),
            (
                "save-apps <space> <name>",
                "a template of the apps that are on",
            ),
            (
                "save-as-template <space> <name>",
                "a template that holds the Space's data",
            ),
            (
                "start-from <t> <name> [owner/project]",
                "a Space from such a template",
            ),
            (
                "clone <space> <name> [--apps-only|--last-stop]",
                "another Space like it, with its files or without",
            ),
            (
                "startup <space> [set <folder>|allow|off|remove|try|log]",
                "its start-up script, run as root at each start; `startup help` has every flag",
            ),
            ("kits", "every kit and where it is on"),
            ("kit <space> <kit>", "add one"),
            ("kit-remove <space> <kit>", "take one out"),
            (
                "tools <space> [words]",
                "those it has, or those a search finds",
            ),
        ],
    ),
    (
        "The internet",
        &[
            (
                "internet <space> normal|off|<pihole,tor,vpn>",
                "how it gets there, the nearest first",
            ),
            (
                "net <space> [secs]",
                "open it and print its checks as they pass",
            ),
            (
                "net-verify <space> [site]",
                "the same seen from the Mac: only Tor relays, or nothing",
            ),
            (
                "net-probe <space> resolve|http|leaks [name]",
                "one question from inside it",
            ),
            (
                "vpn-test <space> [wireguard|openvpn]",
                "a VPN end to end, against a server VM here",
            ),
            (
                "pihole-verify <space>",
                "what a Pi-hole stops and lets through",
            ),
            ("block|unblock <space> <site>", "a website it never reaches"),
            (
                "connections <space> [site] [secs] [file.pcap]",
                "what it is connected to",
            ),
        ],
    ),
    (
        "The firewall; --every for all Spaces, --json for a script, --check to change nothing",
        &[
            ("firewall [show <space>]", "the rules, for every Space and for each"),
            (
                "firewall allow|block|forget <space>|--every <website>",
                "a website and all under it",
            ),
            (
                "firewall traffic web,mail,code,files,desktops on|off",
                "whole kinds of traffic, for every Space",
            ),
            (
                "firewall rule add <space>|--every allow|block <to|any> [ports] [--at N] [--note TEXT]",
                "an exact rule, at the top",
            ),
            (
                "firewall rule set|move|on|off|delete <space>|--every <rule> …",
                "change one, by its id",
            ),
            (
                "firewall follow <space> on|off",
                "whether the blocks for every Space hold in it",
            ),
            (
                "firewall wall <space> on|off",
                "a virtual machine in front of it",
            ),
            (
                "firewall export|apply <file> [--if-stamp S]",
                "all rules as a file",
            ),
            (
                "try <space> <to> [port]",
                "what would become of a connection; nothing is sent",
            ),
            (
                "capture <space> [secs] [stopped] [headers] [file] [fetch=a.example]",
                "open it, and what it sends and gets",
            ),
            (
                "firewall-verify <space> [wall]",
                "on a real VM: what a try says is what happens",
            ),
        ],
    ),
    (
        "Windows and checks on a real VM",
        &[
            (
                "services <space> [--run] [--empty docker|postgres] [--pause] [--cut]",
                "open it, wait for its services, run projects/check/run.sh in it, close it",
            ),
            (
                "show <space> [secs] [--app A] [--resize WxH] [--png FILE] [--self-test]",
                "its windows on this Mac",
            ),
            (
                "desktop <space>[:<app>]… [--self-test]",
                "several Spaces, with pastes between them",
            ),
            ("windows <space>", "a window end to end, none shown"),
            ("ping <space>", "the agent answers a thousand times"),
            (
                "memory-check <space> [secs] [tasks]",
                "a Space short of memory",
            ),
            (
                "sound-check <space> [secs] [aloud]",
                "a tone played in it, measured",
            ),
            ("guard", "what closes when the Mac locks"),
        ],
    ),
    (
        "Space files and Mac Spaces",
        &[
            (
                "file help",
                "Space files: what one asks, add it, save a Space as one",
            ),
            (
                "mac latest|create|setup|open|size",
                "a whole Mac in a Space; the download is about 26 GB",
            ),
        ],
    ),
];

/// Returns the whole help text: how to call the tool, its options, then the commands by subject.
pub fn text() -> String {
    let mut out = String::from(
        "sealedoff-dev: SealedOff's engine from a terminal, for development. Never shipped.\n\n\
         sealedoff-dev --state DIR [options] <command>\n\n\
         \x20 --backend fake|apple|apple-vmm   no VM (the default); a VM in this process; one in its own\n\
         \x20 --keys dev|se|se-test            keys that protect nothing (the default); the Secure Enclave,\n\
         \x20                                  with Touch ID or without\n\
         \x20 --kernel, --initramfs, --base    the image a VM boots, from .cache/guest/space\n\
         \x20 --image-key FILE                 the key it is signed with\n\
         \x20 --vmm FILE                       another program for the VM's process\n\n\
         scripts/sealedoff-dev.sh builds and signs it, which a real VM needs. In use, with every\n\
         option: docs/development.md.\n",
    );
    for (subject, commands) in COMMANDS {
        out.push_str(&format!("\n{subject}\n"));
        for (typed, does) in *commands {
            // A command too wide for its column gets a line to itself, and its explanation goes
            // below.
            let gap = if typed.len() > 48 { "\n  " } else { "" };
            let pad = if gap.is_empty() { typed.len() } else { 0 };
            let space = " ".repeat(49 - pad);
            out.push_str(&format!("  {typed}{gap}{space}{does}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    /// The commands that `run` in `main.rs` knows are the ones that `help` names. `run` is read as
    /// text: each command there is written as a string in a `Some` pattern.
    #[test]
    fn help_names_every_command_and_no_other() {
        let main = include_str!("main.rs");
        let run = &main[main.find("fn run(").unwrap()..];
        let known: BTreeSet<&str> = run
            .split("Some(\"")
            .skip(1)
            .filter_map(|s| s.split('"').next())
            .collect();
        let named: BTreeSet<&str> = super::COMMANDS
            .iter()
            .flat_map(|(_, commands)| *commands)
            .flat_map(|(typed, _)| typed.split([' ', '[']).next().unwrap().split('|'))
            .collect();
        assert_eq!(known, named);
    }
}
