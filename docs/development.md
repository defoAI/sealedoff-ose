# Development

## Needs

| | |
| --- | --- |
| An Apple Silicon Mac with macOS 27 or later, and Xcode's command line tools | For the engine and real VMs |
| [rustup](https://rustup.rs) | It fetches the Rust in `rust-toolchain.toml` by itself, with its targets: what runs inside a Space, and the gate's Linux lint |
| Node 22 or newer | The scripts for the words and the bundles |
| Python 3.11 or newer | The scripts |
| `cargo install --locked cargo-deny` | The gate's check of dependencies for known faults; without it the gate says that it did not look |
| `brew install squashfs e2fsprogs` | The guest kernel's modules; the image's filesystems |

**Without such a Mac**, on Linux, the portable crates (named in `scripts/ci.sh`) and the maker's tool build and lint;
their tests are written for it too, but the gate runs them on the Mac only.
`node scripts/words-check.mjs` and `python3 -I scripts/check-doc-links.py` run anywhere. No VM starts there.

No cross toolchain is needed: guest binaries link with `rust-lld` and Rust's own musl
(`.cargo/config.toml`).

## The gate

```bash
scripts/ci.sh            # format, clippy (warnings are errors), tests, guest cross-build, the guest's own tests in a VM, Space files on real VMs, doc links
scripts/ci.sh --quick    # the same without anything on a real VM
scripts/ci.sh --part tests   # one part of that alone: lint, tests or rest
```

The gate runs on your Mac, before every commit; on GitHub a pull request gets only `--quick`. The whole of it takes many
minutes. **None of it is on your screen**: no window, no sound, no app that comes to
the front, and a clipboard of its own, so you can go on using the Mac. The Space files are skipped when there is no Space
image yet.

Parts of the gate, each run alone:

```bash
scripts/listen-test.sh             # the microphone's own app, with a tone for a microphone; opens no microphone
scripts/guest-tests.sh             # the guest crates' own tests where they run: as root in a small VM with no window, the agent against what an app could try, typing end to end. Words of a test's name run only those
scripts/home-test.sh               # a home grows on real VMs, and is killed while it does
scripts/project-test.sh            # a project from the Mac on a real VM: Git finds it unchanged
scripts/clone-test.sh              # a Space cloned on real VMs: each clone opens with the same files
scripts/firewall-test.sh           # firewalls on real VMs: what a rule says is what happens. Needs the internet, so ci.sh leaves it out
scripts/space-files-test.sh        # Space files on real VMs: the round trip, and every bad file refused
python3 -I scripts/one-door.py     # every listener, program started and variable read is on the kept list
```

Not in the gate, only by hand:

```bash
scripts/services-test.sh           # tools, PostgreSQL and Docker in a Space on real VMs; needs the network, for images from Docker Hub
scripts/startup-test.sh            # a start-up script on a real VM: it is root, a failure is said, its names stay in the Space; needs no network
scripts/apps-test.sh               # which app comes to the front and which must not, with real windows; takes the front for some seconds
sudo scripts/g1-escape-test.sh     # a VM process of one Space against another's disk, one Mac user for each. Makes two hidden users and removes them: read it first
```

## The image

```bash
scripts/build-space-image.sh --checks   # with the programs the self-tests use; without it, the image a release has. .cache/guest/space/: kernel, initramfs (the agent and its modules), base.img (signed Alpine base), private.img (an empty home)
scripts/build-agent-image.sh   # .cache/guest/agent/: the agent and the compositor, no disk root (the escape test and protocol checks)
```

Both run `scripts/build-guest-kernel.sh` first: Alpine's `linux-virt`
kernel unpacked to a raw arm64 Image, the modules the images load, libxkbcommon and the keymaps,
and the Alpine minirootfs, downloaded once into `.cache/`, which git ignores. Every file is checked
against `scripts/alpine-inputs.sha256`. The image is signed with a development key made in `.cache/keys`; the engine
refuses an image that does not match its manifest. A new image means every template is built again from it (the app
does that itself). `scripts/image-sources.sh .cache/guest/space` says whether an image was built from the guest crates
as they are now.

Template builds fetch Alpine's packages through a cache on this Mac, `scripts/dev-mirror.py`, which the development
scripts start by themselves.
`SEALEDOFF_MIRROR=off` goes to Alpine itself: never loop builds that way.

## The engine

```bash
scripts/sealedoff-dev.sh --state /tmp/so terms agree   # once for a state folder: `terms` shows what you agree to, `terms read` all of it
scripts/sealedoff-dev.sh --state /tmp/so list   # the developer's CLI: builds and signs sealedoff-vmm (the VM process), then works on Spaces of its own
cargo build -p sealedoff-host                   # the engine as the program that an app connects to
scripts/engine-app.sh                           # SealedOff Engine.app as a release, signed ad hoc for this Mac (needs an image without --checks)
```

**The engine has no main window.** It draws the windows of the apps in Spaces, the menu bar panel, and its own questions;
a main window is a program of its own that connects to it. SealedOff's is not in this repository. What the two say to
each other is in [`crates/api`](../crates/api/src/lib.rs), under Apache-2.0. A release engine lets in only an app with
DefoAI's signature; a development build lets in the program that `SEALEDOFF_APP` names.

Every word the engine says is in `words/en.js`, and translated in `words/lang/`. `node scripts/words-check.mjs` says what
is missing. The commands that begin with `test_` (`crates/host/src/journeys/`) are for the Mac app's tests, which click
through it on real VMs. They are in no release.

## Devices

A device plugged into the Mac is handed to a Space in the menu bar panel. Only a bundled app signed with the right to
take devices can do it, started as a person starts an app:

- A development build and the dev CLI can't: the panel says *This copy of SealedOff can't use devices*.
  `scripts/sealedoff-dev.sh … devices` lists what is plugged in and what SealedOff makes of each,
  taking nothing; `… devices <space> none|keys|drives|both` sets what a Space may be handed.
- A build that can is signed with a profile for its bundle id with *Claim USB Accessory*
  (`scripts/sign-engine.sh`), and opened from the Finder or with `open`. The right without a profile
  makes macOS end the program as it starts, so an ad hoc build never carries it.
- **Never start it from a terminal to try a device.** macOS then holds the terminal's app
  responsible for the Space's VM: a drive fails inside the Space with `can't set config #1, error
  -32` (the Mac's log says `System Policy … deny iokit-open-service IOUSBHostInterface`), and the
  hand-overs made in the Mac's menu belong to that way of starting, not to the app.
- The Mac's log is read with `/usr/bin/log`: zsh has a `log` of its own that says nothing.

## The development log

Every development run keeps a log, on by default.
**Read it first** when something fails, hangs or is slow:

| File | Of |
| --- | --- |
| `.cache/logs/cli.log` | `scripts/sealedoff-dev.sh` |
| `.cache/logs/engine.log` | A development build of `sealedoff-engine` |

A line is the date and time, seconds since the start, level, area, Space (`-` for none), and what
happened. A new run is added to the end, after a line with `====`; at 32 MB the file is put aside
as `….log.1`.

```bash
tail -f .cache/logs/cli.log                               # as it happens
grep -E ' (WARN|ERROR) ' .cache/logs/cli.log              # what went wrong
grep -E 'took=[0-9]{4,}ms' .cache/logs/cli.log            # what took a second or more
grep -E ' (space|launch|guest|vmm) +work ' .cache/logs/cli.log   # one Space: its start, apps and guest
grep -E ' lock ' .cache/logs/cli.log                      # who held the engine's lock, who waited
grep 'still going' .cache/logs/cli.log                    # what hangs, and the last step it passed
SEALEDOFF_LOG=debug scripts/sealedoff-dev.sh …                           # off, error, warn, info (the default), debug (every command of the screen), trace
SEALEDOFF_LOG_FILE=/tmp/a.log scripts/sealedoff-dev.sh …                 # another file, for two runs side by side
SEALEDOFF_NET_TRACE=1 scripts/sealedoff-dev.sh …                         # …with each Space's open connections every 2 s
```

| Area | Says |
| --- | --- |
| `space` | A Space's open, start and stop, step by step; a VM that ended by itself |
| `launch`, `window` | An app from the click to its first window; windows opened and closed; messages dropped for coming too fast |
| `app`, `mac` | What was asked for in the app, from start to end; the main thread too busy to answer; the Mac locking and going to sleep |
| `screen` | The page's errors, commands that failed or took over 100 ms, the page too busy to draw |
| `feed` | Everything SealedOff decided or changed: pastes, sends, blocks, starts (the activity feed's keys) |
| `build` | A job and each step of it; the list of apps |
| `net` | The Tor and VPN checks; connections that failed or were slow, slow lookups (never which site) |
| `disk` | Images hashed, data copied, snapshots restored |
| `send` | Files sent: how many, how large, how long |
| `usage` | Each VM's CPU, memory, network and disk, on average over 30 s |
| `lock` | Who held the engine's lock over 100 ms, who waited for it over 50 ms |
| `agent`, `guest`, `vmm` | A guest's slow answers; its console; its VM process's slow answers and own words |
| `stderr`, `panic`, `log` | Whatever else was printed; a panic and where; the log's own start and end |

What is asked all the time (each answer of a guest or a VM process, each connection) is a line only
when slow, and always with `SEALEDOFF_LOG=debug`.

New code that takes time or can fail says so, in place of `eprintln!`:

```rust
let mut timed = sealedoff_devlog::span("space", id, || "start".into()); // "begins"
timed.step("key unlocked");                                             // took= since the last step
timed.end(out.as_ref().err());                                          // done, or failed and why
sealedoff_devlog::took("disk", id, began, slow, || "copied".into());      // INFO when slow, else DEBUG
sealedoff_devlog::event!(Info, "net", id, "{n} links open");            // one line; free when off
```

Never log a key, a password, what was copied, a file's name, a site or a command's arguments. A
release build has none of this: `event!` and `span` compile to nothing there, so what must be said in a
shipped app too stays `eprintln!`.

## The dev CLI

`scripts/sealedoff-dev.sh` builds the `sealedoff-dev` CLI in release (debug builds encrypt gigabyte
disks far too slowly), signs it and runs it. (`sealedoff` alone is the maker's tool for Space files,
`crates/tool`.) With `I=.cache/guest/space`, every real-VM
command takes:

```bash
D="scripts/sealedoff-dev.sh --state /tmp/so --backend apple-vmm --kernel $I/Image --initramfs $I/initramfs.cpio --base $I/base.img --image-key .cache/keys/image.pub"
```

| Command | Does |
| --- | --- |
| `$D terms`, `terms read [privacy]`, `terms agree` | SealedOff's terms, the same as the app's. Every other command asks for them first, once for a state folder; without a terminal it stops until `terms agree` was run |
| `$D create work`, `list`, `start work`, `lock work`, `delete work` | A Space's life |
| `$D look work --name Acme --color green --symbol globe` | Its name, colour and symbol |
| `$D template build browser` | A stock template's first build (builder VM, network); also `list`, `install`, `remove`, `update`, `refresh`, `catalog`, `duplicate`, `rename`, `delete`, `undo`, `reset` |
| `$D space-template work my-office`, `$D app work on gimp`, `$D show work 20 --app gimp` | Move a Space, turn an app on, open it in real Mac windows |
| `$D desktop work personal [--self-test]` | Several Spaces in one host; pastes decided by policy |
| `$D sites money bank.example` | The websites of a Space that reaches only a list |
| `$D template build tor-gateway`, `vpn-gateway`, `pihole`, `vpn-test-server` | The appliances' templates |
| `$D internet personal normal\|off\|pihole\|tor\|vpn\|pihole,tor,vpn` | How a Space reaches the internet |
| `$D net personal` | Open it and print its checks as they pass |
| `$D net-verify personal example.com` | Independent of the checks: `lsof` shows only Tor relays; No internet and the normal internet as controls |
| `$D net-probe personal resolve\|http\|leaks [name]` | One probe from inside a running Space |
| `$D pihole-verify personal` | Pi-hole end to end from inside a Space: a known ad stopped, let through, stopped again, a pause |
| `$D firewall block --every ads.example.net`, `$D firewall allow work client.example`, `$D firewall rule add work allow 203.0.113.40 8443` | Rules for every Space or for one; `firewall` and `firewall show work` look; `--json` for a script, `--check` changes nothing and says which Spaces could reach more |
| `$D firewall export f.json`, `$D firewall apply f.json` | All rules as a file, put back in one step; `--if-stamp S` only if they are still those that were looked at |
| `$D try work client.example 443` | What would become of a connection of a Space, and what decides; nothing is sent. Ends with 0 (goes out), 1 (stopped) or 2 (can't be read) |
| `$D capture work 30 [stopped] [headers] [file.pcapng] fetch=example.com` | What a Space sends and gets, and which rule stopped what |
| `$D firewall-verify work [wall]` | The firewall end to end on a real VM: after each change, two websites are asked for, and what happens has to be what `try` says. With `wall`, a VM enforces the rules, else the process, which is also killed once |
| `$D vpn-test personal wireguard\|openvpn` | The VPN end to end against a local test server VM (fresh keys and certificates each run) |
| `$D first-run` | The Vault, airgapped, on Passwords (what the first run's Vault step does); once per state |
| `$D connections personal example.com 45 [file.pcap]` | What a Space is connected to while its agent fetches a site, Tor paths too; optionally a packet record |
| `$D pause-check work 5 [app]` | A Space paused and brought back 5 times, its window as it was, each step timed |
| `$D block personal example.com`, `unblock` | Block a site in a Space |
| `$D kits`, `kit code python`, `kit-remove code python` | Kits: list them, add one to a Space (its template built), take it out |
| `$D kit code claude`, `without-asking code on`, `go-back code` | The coding assistant, its switch, its snapshot |
| `$D kit code dev`, `show code 60 --app sealedoff-kit-dev` | The Development kit, opened |
| `$D persona "Night Owl" private tor bluesky`, `personas`, `persona-site night-owl bluesky` | A persona, every persona, the address a site opens |
| `$D kit code docker`, `services code [--run] [--empty docker] [--pause] [--cut]` | Docker or PostgreSQL in a Space: open it, see how they do, run `projects/check/run.sh` in it (image with `--checks`), close it or cut it off. With `--pause`, they are asked again after a pause |
| `$D startup code set my-startup --names files.example.org`, `startup code allow`, `startup code try`, `startup code log` | A start-up script: take a folder, let it run as root at each start, run it and its `check` on a real Space and print what they say, read it again. `startup help` has the rest |
| `$D tools code psql`, `tools code` | Find a package without a window; those a Space has. `template install <t> <package>` adds one |
| `$D save-as-template code "My dev setup"`, `start-from my-dev-setup "Billing bug" owner/project` | A Space's data as a template, a Space from it |
| `$D clone work "Work 2" [--apps-only\|--last-stop]` | Another Space like it, with its files or without |
| `$D sound work on\|off`, `sound-check work`, `desktop work:firefox 6 --page-sound` | A Space's sound; a tone played in it and measured; a page that plays |
| `$D memory-check work [seconds] [tasks]` | A Space run short of memory |
| `$D mac create Studio`, `mac setup studio`, `mac open studio 60`, `mac latest`, `mac size studio 4 8192` | A Mac Space: the download is about 26 GB, kept in the state folder |
| `$D file plan Desk.sealedoff`, `file add Desk.sealedoff`, `file save desk Back.sealedoff --with-files`, `file proof [--in-a-space]` | Space files; `file help` has every flag |

`scripts/build-agent-image.sh` makes a smaller image, the agent alone, reproducible. With
`A=.cache/guest/agent`, `--kernel $A/Image --initramfs $A/initramfs.cpio --image-key .cache/keys/image.pub` and no
`--base`: `ping work` (hello, 1000 pings), `windows work` (a check with no window shown), `show work 30 [--self-test]`.

### Space files and assistants

```bash
cargo run -p sealedoff-tool -- new my-space --id com.example.desk --name "Desk"   # a maker's folder
cargo run -p sealedoff-tool -- check my-space                                     # held to every rule; the Add sheet as SealedOff will say it
cargo run -p sealedoff-tool -- pack my-space -o Desk.sealedoff                    # also: show, unpack, sign, verify, link, badge, diff, key, explain, schema, guide
SEALEDOFF_CORPUS_WRITE=1 cargo test -p sealedoff-spacefile --features breaks --test corpus   # add to the kept set after a change to the format; read the diff
cargo run -p sealedoff-ask -- guide        # an assistant's tool, against a development engine with assistants turned on
cargo run -p sealedoff-ask -- show spaces  # also: plan|do|ask <change>, help <change>, schema, explain AS-501, mcp
```

Build the maker's tool with `-p sealedoff-tool`, never with the whole workspace: the CLI turns on the format crate's
feature `breaks`, which knows the test keys, and Cargo shares features between what it builds together.

Other switches: `SEALEDOFF_NET_TRACE=1` prints the broker's open connections every 2 s (development
builds only);
`SEALEDOFF_KEYMAP=de:mac` tries a guest keyboard layout; `--keys se-test` uses the Secure Enclave.
`cargo run -p sealedoff-cli -- --state /tmp/so demo` runs a Space's life on the fake backend, once the terms are agreed to.
`python3 -I scripts/make-icons.py` draws the app's icons from the [brand mark](../brand/README.md).

## Measurements

A number in the docs was measured, on a Mac that is named with it. A
new number goes there with its machine and date; a target is labelled as a target. A probe written to measure
something lives outside `crates/`, nothing depends on it, and it goes once its numbers are recorded.

[← docs](README.md)
