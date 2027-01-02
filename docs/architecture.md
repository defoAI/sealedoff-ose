# Architecture

SealedOff on the Mac is two programs: the **engine**, whose source this is, and an **app** around it that shows the main
window and is not open source. The app opens the engine and both end together; there is no daemon and no server. Every Space, and every
small VM between a Space and the internet, is a virtual machine of its own on Apple's hypervisor, never a
shared-kernel container. What each boundary is worth is in the
[security model](security-model.md); the words are in the [glossary](glossary.md).

- [Processes](#processes)
- [How the parts work](#how-the-parts-work): VMs, windows, disks, keys, network, templates
- [The crates](#the-crates), and [the engine's modules](#inside-the-engine)
- [An app around the engine](#an-app-around-the-engine)
- [A portable engine](#a-portable-engine)
- [Where things are kept](#where-things-are-kept)

## Processes

```mermaid
flowchart TB
    subgraph MAC["The Mac, as the signed-in user"]
        UI["SealedOff.app<br/>the main window, not open source"]
        subgraph APP["SealedOff Engine.app"]
            ENG["Engine<br/>Spaces, keys, records, policy,<br/>disks, network broker"]
            HOST["Mac host session<br/>windows' input, clipboard, sends,<br/>devices, menu bar panel,<br/>passwords and questions"]
        end
        WIN["sealedoff-window<br/>one per app of a Space"]
        PLAY["sealedoff-play<br/>one per Space that plays"]
        NETP["sealedoff-net<br/>one per Space, can open nothing"]
        LISTEN["sealedoff-listen<br/>only while a Space hears the microphone"]
        ASK["sealedoff-ask<br/>an assistant's tool"]
        VMM["sealedoff-vmm<br/>one per VM, sandboxed, no key"]
        APPLE["Apple's VM process<br/>one per VM: processors and devices"]
    end
    subgraph VM["A Space's VM (Linux)"]
        AGENT["Agent (root)"]
        COMP["Compositor"]
        APPS["Apps and Files<br/>as an ordinary user"]
    end
    subgraph APPL["An appliance's VM: a firewall, Pi-hole, Tor or a VPN"]
        GW["Agent and network broker"]
    end
    SE["Secure Enclave<br/>Touch ID"]
    NET(("Internet"))

    UI -- "commands, one local socket" --> ENG
    ENG --- HOST
    ENG -- "wrap, unwrap" --> SE
    ENG -- "control, private socket" --> VMM
    VMM --- APPLE
    APPLE === VM
    ENG -- "decrypted blocks, NBD on a Unix socket" --> VMM
    ENG -- "one protocol over vsock" --> AGENT
    HOST -- "vsock" --> COMP
    COMP -- "display memory" --> WIN
    HOST -- "which window, what to draw" --> WIN
    VMM -- "sound samples" --> PLAY
    LISTEN -- "sound samples" --> VMM
    ASK -- "one local socket, Touch ID" --> APP
    VM -- "network frames" --> ENG
    ENG -- "frames, when the Space has appliances" --> GW
    GW -- "frames" --> ENG
    ENG -- "the Mac's own sockets" --> NET
```

| Process | One for each | Holds | May |
| --- | --- | --- | --- |
| `sealedoff-engine` | Mac | Every open Space's key, the sealed records, the policy | Everything the signed-in user may; it is not sandboxed |
| SealedOff.app | Mac | What the engine tells it to show: names, settings, window titles, connections, and small pictures of windows ([which](security-model.md#what-you-have-to-trust)). No key and no password | Everything the signed-in user may; it is not sandboxed. Of the engine, what [its commands](#an-app-around-the-engine) allow |
| `sealedoff-vmm` | VM | Nothing secret | Reach its own disk sockets, and read its own boot files. A Mac Space's may also draw a window, use device drivers, and reach the internet while macOS is being installed |
| Apple's `com.apple.Virtualization.VirtualMachine` | VM | The VM's memory | What Apple gives it |
| `sealedoff-window` | App of a Space that is open | A read-only view of that Space's display memory | Draw windows, say which keys and clicks it saw |
| `sealedoff-play` | Space that plays | That Space's sound samples | Play |
| `sealedoff-net` | Space that is open and has no appliance | That Space's traffic, and its rules | Nothing but ask the engine for a name or a connection |
| `sealedoff-listen` | Space that is let listen | What the microphone hears, while it hears it | Open the microphone; no other program has that right |
| `sealedoff-ask` | Assistant's session, or command | Nothing | Connect to the engine, when its person has turned that on |

The helpers are started by the engine, but `sealedoff-ask`, which the assistant starts. The Mac's side decides, and a helper
draws, plays or carries; none of them believes what a guest says of itself.

## How the parts work

| Part | How |
| --- | --- |
| **VMs** | Virtualization.framework behind the `Hypervisor` trait, each VM with a small set of virtio devices (VM-2). A Mac Space is a macOS guest in one window, two at most |
| **Linux windows** | A compositor in each Space (Smithay) draws every app window into memory the Mac owns, and says over vsock what changed; the Mac draws that memory with Metal in a native window, inside a frame and tag of its own. Menus stay inside their window. There is no 3D acceleration in a Space: apps draw on the processor |
| **Disks** | Raw images encrypted by the engine (AES-256-XTS, each 4 KiB sector), served to the VM as a network block device on a Unix socket in `/tmp/sealedoff-<uid>` (0700), only to that Space's own VM process and under a secret name made at each start. A Space has two: a **root**, a throwaway layer over its template's checked image, new at every start; and its **home**, which is kept |
| **Keys** | Each Space's key is wrapped for a Secure Enclave key, bound to that Space; Touch ID or the Mac's password unwraps it. It is also sealed to the master password and the recovery key, unless the Space has a password of its own. Records that decide trust are sealed under a key the chip computes |
| **Network** | No VM touches the Mac's network. Each VM's network card is a link the engine serves. A process that can open nothing (`sealedoff-net`) ends the Space's connections in a userspace stack and asks the engine for each name and connection; the engine decides by the Space's rules, connects from the Mac, hands the connection over, and keeps a second handle to cut it. With Pi-hole, Tor, a VPN or *A stronger wall* the link goes through small VMs first, the Space's firewall nearest it, behind a gate that opens when no check has failed |
| **Templates** | A recipe (the signed Alpine base and its packages) and its versions, built in a builder VM with Alpine's own package manager. One job at a time, in a line the app shows |
| **Crossings** | A paste or a file between Spaces, or to the Mac, is decided by the policy of both sides and asked by the Mac |
| **Sound, devices** | A virtio sound card of SealedOff's own; Apple's USB passthrough for a device its owner hands over |
| **Pausing** | A Space's VM saves its memory into an encrypted volume the engine makes for it, sealed under the Space's key; the volume is closed before the Space counts as paused, and removed before it runs again. Its network process or its small VMs end with the pause; a resume starts new ones, under the rules of that moment |
| **Locking** | A Space that asks before it opens is paused, or stopped, when the Mac locks, sleeps or switches user; the others stay open |

## The crates

The root `Cargo.toml` is one workspace.

**The engine as a program**

| Crate | What it is |
| --- | --- |
| `host` | `sealedoff-engine`: the commands an app may call, the menu bar panel, the windows for passwords and keys, the questions before a change, the door for assistants |
| `api` | What an app and the engine say to each other. Apache-2.0 |
| `command` | The attribute that makes a function a command an app can call |

**Portable**: no platform API; the gate lints them for Linux too.

| Crate | What it is |
| --- | --- |
| `engine` | Everything SealedOff decides and keeps: Spaces, templates, jobs, crossings, appliances, records ([its modules](#inside-the-engine)) |
| `hypervisor` | The platform traits, what a VM may have, a fake backend for tests, and one VM process per Space over a private socket |
| `protocol` | The one protocol between a Space and the Mac: framing, messages, limits, checks; what a VPN file may say; the languages; a keymap |
| `policy` | A Space's settings, the presets a new one starts with, what a crossing gets (allow, ask, block), which devices are which |
| `storage` | Encrypted disk images and the block-device server. A home can grow past its base image, which never changes |
| `keyring` | The master password and the recovery key |
| `netbroker` | The network stack in front of every VM, and inside appliances |
| `net-keeper` | Both sides of a Space's network process: what it may ask for, and the engine's part that decides, connects and cuts |
| `net-macos` | The program `sealedoff-net`: carries one Space's network, shut in |
| `shut-in-macos` | Takes every right away from a program that reads what a Space sends |
| `firewall` | The firewall's rules and what they decide: one piece of code for the engine, the network process, the firewall's VM and the command line, and the comparison that tells whether a change opens anything |
| `git-gate` | Lets Git in a Space fetch and push one project on GitHub, and keeps the key outside. Nothing uses it yet |
| `git-macos` | The program `sealedoff-git`: makes the encrypted connection to GitHub, and can open nothing itself. Nothing uses it yet |
| `image` | Space images: a reproducible initramfs, and the signed manifest checked before a VM starts |
| `window-core` | A guest's windows checked against the real display memory; the Mac's keys as Linux's |
| `sound` | The sound card's streams, mix, limiter, clock and resampler, with no device |
| `words` | The engine's lines in every language (the tables are in `words/`), and each language's rules for counts, lists, dates and sizes |
| `devlog` | The development log; nothing at all without its feature `on` |
| `spacefile` | A Space file: read, written, packed, sealed, marked. Apache-2.0 ([the format](space-file-format.md)) |
| `tool` | `sealedoff`, the maker's tool for Space files: no engine, VM or network. Apache-2.0 |
| `control` | The one table of what an assistant can show and change, its codes and its frames |

**The Mac's**

| Crate | What it is |
| --- | --- |
| `hv-apple` | Virtualization.framework behind the traits; `sealedoff-vmm`; the display, sound and USB devices; a macOS guest and its window |
| `keys-apple` | Keys in the Secure Enclave, Touch ID, the records' key |
| `platform-macos` | Windows, input methods, the clipboard, the menu bar panel, devices, notifications, the login item; `sealedoff-window` |
| `desktop-macos` | The Mac host session the engine and the CLI share: which window is whose, input, launches, pastes, sends, device hand-overs |
| `sound-macos` | `sealedoff-play` |
| `listen-macos` | `sealedoff-listen` |
| `peer-macos` | Whose program is at the other end of a local socket. Apache-2.0 |
| `ask` | `sealedoff-ask`, the assistant's tool, in a shell and over MCP: no engine, no key |
| `helper-apple` | A hidden Mac user per Space, for an engine that runs as root. SealedOff does not use it |

**Inside a Space** (built for aarch64 Linux, musl)

| Crate | What it is |
| --- | --- |
| `guest-agent` | Root's one process of ours: starts apps, moves files, builds templates, runs Docker and PostgreSQL as the user, runs a Space's start-up script as root, runs firewall, Tor, VPN and Pi-hole gateways, makes the network checks' probes |
| `guest-compositor` | Wayland windows into the display memory; menus, text input |
| `guest-files` | Files, the app in every Space |
| `guest-check` | A test window that counts keys and clicks, for the self-tests |

**Tools**: `cli` is `sealedoff-dev`, the developer's CLI, on a fake or a real backend.

### Inside the engine

| Module | What it does |
| --- | --- |
| `lib.rs` | What the crate is, its modules by subject, how its locks are used |
| `manager.rs`, `load.rs`, `record.rs`, `error.rs`, `host.rs` | The Space manager's state; the state folder read and written; a Space's record; every refusal; what is asked of the operating system |
| `keybind.rs`, `keyring.rs` | A Space's key: stored, opened, held to its Space; the master password and the recovery key |
| `create.rs`, `start.rs`, `stop.rs` | A Space's life, one step after the other |
| `protection.rs`, `apps.rs`, `rules.rs`, `clipboard.rs` | A Space's settings; its apps; each *always allow*; copies and pastes |
| `images.rs` | Boot files and disk images, checked before they are used |
| `sealed.rs` | The one sealed root over every record that decides trust; what isn't trusted becomes the safest |
| `opening.rs`, `session.rs` | How a Space opens; the control session with its agent |
| `getback.rs`, `easy.rs` | Another Mac's folder, the ways back in; passwords too easy to guess |
| `disk.rs`, `snapshots.rs` | Disks served to one process; copies of a Space's home |
| `templates/` | `model`, `stock`, `store` and `manage`: what a template is, those SealedOff brings, the record, what its owner does. `prepare`, `build`, `image` and `commit`: a build before, while and after it runs. `catalog`: the list of apps. `tools`: packages without a window. `reach`: what a builder reaches. `due`: what waits for an update. `data`, with its `copy` and `clone`: templates that hold a Space's data, how it is copied, and clones of a Space |
| `kits.rs`, `services.rs` | Kits; what a Space runs in the background, and what it says about it |
| `startup.rs` | A Space's start-up script: the folder kept for it, the yes for it, its own names, how its runs went |
| `jobs.rs`, `jobs/`, `monitor.rs` | The line of work, with `plan` (what a job comes to at its turn) and `control` (what ends a running build from outside); what every VM uses, once a second |
| `updates.rs` | When updates run, what waits for a yes, and what was seen of SealedOff's own versions |
| `crossings.rs`, `files.rs`, `to_mac.rs`, `pictures.rs` | Copies, sends, the Mac's clipboard, a picture cleaned of place and time |
| `project/` | A project's folder on the Mac: what it may be, what is in it, and its way into a Space |
| `firewall/` | The firewall: whose rules hold for which Space, the sealed record of those for every Space, what a person typed, a try |
| `capture/` | What a Space sends and gets, followed on its link: what became of each connection, and the pcapng file |
| `appliances/`, `net.rs`, `vpnfile.rs`, `netview.rs`, `packets.rs` | The chain and its checks; every VM's link and gate; a VPN's file, sealed; connections; packet records |
| `throwaways.rs`, `personas.rs`, `macs.rs`, `kinds.rs`, `look.rs` | Kinds of Space; colours and symbols |
| `keeprunning.rs`, `only_one.rs`, `size.rs`, `accounts.rs` | Keep running; one program per state folder; memory and processors; accounts when root |
| `sound.rs`, `microphone.rs`, `devices.rs`, `language.rs` | Sound; who hears the microphone; devices; what apps are told of language and place |
| `spacefile.rs`, `spacefile/save.rs` | A Space from a Space file; one saved |
| `assistants/` | What an assistant may see, what it may change (`change`), and its door |
| `pins.rs` | Everything fetched from outside Alpine: each repository by its key, each download by its size and hash |
| `audit.rs`, `report.rs`, `terms.rs` | The sealed log; Engine & keys' checks; the terms' gate |
| `devkeys.rs`, `testkit.rs` | A key store for development and tests that protects nothing, only in a build with the feature `dev-keys`, which a release refuses; an engine for tests |

## An app around the engine

The app opens the engine, connects to its socket and calls [commands](../crates/host/src/engine/mod.rs) by name. The
engine tells it what to show.

- **Who is let in.** The engine checks the signature of the program at the other end, and again that it is still the same
  program before it acts on a message. One app at a time, of the same version.
- **Secrets.** No message has a field for a password or a key. The engine asks for those in windows of its own
  ([`secrets.rs`](../crates/host/src/secrets.rs)).
- **Questions.** Before an app may protect a Space less, delete, rename or copy it, or end a question for good, the engine
  asks, in its own words and in a window the Mac draws ([`sure.rs`](../crates/host/src/control/sure.rs)). Each command is on one of
  two lists: it asks, or it never does. A command on neither is refused.
- **Paths.** No message to the engine has a path. A file crosses open, and a folder is chosen in a panel that the engine opens.
- **Terms.** The app hands over its terms as it connects, and the engine does nothing until the user agreed to them. Before
  the app connects, only the terms it handed to the same version count; after an update the engine waits for it. The
  developer's CLI hands over the same terms and asks in the terminal.

## A portable engine

Portable crates reach the platform only through the traits `Hypervisor`, `Vm` and `KeyStore`
(PL-1). `scripts/ci.sh` lints them for x86_64 and aarch64 Linux and fails if one depends on a
platform API. There is no Linux or Windows host yet.

## Where things are kept

| Where | What |
| --- | --- |
| `~/Library/Application Support/SealedOff Spaces` | Everything: encrypted disks, wrapped keys, sealed records, templates, the Audit log, SealedOff's settings. `…-dev` for a development build |
| `/tmp/sealedoff-<uid>` | The sockets for disks, assistants and the app, while SealedOff runs |
| The engine's bundle | The Space image, its signed manifest and the public key it is checked with; the helpers; the languages; the licences |

[← docs](README.md)
