<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/lockup-on-dark.svg">
    <img src="brand/lockup-on-light.svg" alt="SealedOff" width="240">
  </picture>
</p>

<p align="center">
  <b>Sealed Spaces on your Mac. A problem in one stays in that one.</b><br>
  <a href="https://sealedoff.app/download/">Download</a> ·
  <a href="https://sealedoff.app/help/getting-started/">Getting started</a> ·
  <a href="https://sealedoff.app/help/">Help</a> ·
  <a href="docs/security-model.md">Security</a> ·
  <a href="#run-it-from-this-repository">Run from source</a>
</p>

# SealedOff

SealedOff splits one Mac into **Spaces**. Your bank goes in one, your work in another, an AI agent in a third. Each Space is
a separate computer inside your Mac, with its own apps, its own encrypted disk and its own rules for the internet. A wrong
click or a bad download in one Space should stay in that Space.

You use it like any Mac app. A Space's apps open in windows on your Mac, each with a frame in its Space's colour.

> [!NOTE]
> **Get the app at [sealedoff.app](https://sealedoff.app/download/), not here.** The files under *Releases* on this page
> are the engine and its sources, not the app. This page is on GitHub because the engine, the part that holds your keys and
> your Spaces, is open source. The app around it is not. To run Spaces without the app,
> [build the engine from this source](#run-it-from-this-repository).

<p align="center"><img src="docs/pictures/spaces.webp" width="860" alt="SealedOff's main window with sample Spaces as cards: Vault, Private bank, Crypto, Family office, Properties and Personal. Two are running, the others are sealed."></p>

## What you can do with it

- **Bank in a Space that reaches only your bank.** You list its websites, and the Space is held to them.
- **Keep passwords in the Vault,** a Space that is never online.
- **Give an AI agent a Space of its own.** Claude Code gets your project, and not your Mac or your other Spaces.
- **Open what you don't trust in a throwaway Space.** SealedOff keeps nothing of it once its last window is closed.
- **Choose how a Space goes online:** your normal internet, Tor, your VPN, or not at all.
- **Decide what crosses.** Text and files move between Spaces only as you allow.

## Get started

You need a Mac with an Apple chip (M1 or later) and macOS 27. SealedOff is free for private use and has no account. For
work, you need a [licence](https://sealedoff.app/licence/) before you start, even to try it.

1. **Download it** from [sealedoff.app/download](https://sealedoff.app/download/). That page also says how much room it
   needs and how to remove it.
2. **Install it.** Open the file and drag SealedOff to Applications.
3. **Open it and follow the first start.** You agree to the terms, turn on Touch ID (on a Mac without it, your Mac's
   password does), choose a master password, store a recovery key and tick the Spaces you want, such as Personal, Work
   and Money. Then SealedOff downloads each Space's apps. That takes several minutes.
4. **Click an app on a Space's card.** The Space starts and the app opens.

The recovery key gets you back in if you forget the master password. Keep it away from your Mac: we have no copy of either.

Then: [a Space for your bank](https://sealedoff.app/help/getting-started/) · [Questions and answers](https://sealedoff.app/faq/)

## An AI agent in a Space

On your Mac, an agent such as Claude Code runs commands as you, next to all your files and sign-ins. In a Space it has that
Space's files, and not your Mac's.

1. In SealedOff, open **Kits › Development** and press **Add to a new Space**.
2. When it is ready, press **Open Claude Code** and sign in to Claude.
3. Get your project from GitHub, or bring its folder from your Mac. Have Claude commit and push: that is how work gets out.

It has the whole internet unless you hold the Space to a list of websites, and it can send out everything in its Space, your
GitHub sign-in too. So keep one project in each Space. [Every step, and what to know](docs/assistants.md#an-agent-inside-a-space).

## Before you rely on it

No software makes a computer safe from everything. This one doesn't either.

- **If your Mac itself is taken over, so are your Spaces.**
- **It keeps Spaces apart. It doesn't check what is inside one.** A bad file is still bad in its Space.
- **It doesn't make you anonymous.** Tor hides your address, not who you are when you sign in.
- **What you allow gets through.** Read each question before you say yes.
- **A flaw in Apple's virtualisation or in our code can break the wall.**

[What to know, and what you can do about it](docs/security-limits.md) · [Every known limit](docs/security-model.md#known-limits)

---

## This repository

It has SealedOff's engine, its command line tools, and what runs inside a Space. The Mac app around the engine is not open
source.

<p align="center"><img src="docs/pictures/engine-and-app.svg" width="860" alt="A white case with solid walls: the Mac app, which is not open source. Inside it a glass box that you can look into: the engine, which is open source and holds your keys and your Spaces."></p>

| Program | What it does |
| --- | --- |
| `sealedoff-engine` | Holds the keys, runs the virtual machines, decides what crosses between them |
| `sealedoff-ask` | Shows and changes your Spaces, from a shell or over MCP. Talks to the engine, not to the app, and asks for Touch ID |
| `sealedoff` | Makes and checks [Space files](docs/space-file-format.md), a Space's set-up as one file. Runs on macOS and Linux |

The engine asks for passwords in its own windows. It asks you itself before a Space is protected less, renamed or deleted, and
before its files go somewhere your settings say *Ask*. It does **not** ask before the app starts a Space, opens a website in
one, or installs an app. [Exactly what it asks about](docs/security-model.md#what-you-have-to-trust).

## Verify

Your SealedOff contains the engine exactly as GitHub built it from this source. You can check that, from version 0.7.0 on.

With [GitHub's command line tool](https://cli.github.com) installed and signed in:

```bash
git clone https://github.com/defoAI/sealedoff-ose.git && cd sealedoff-ose
scripts/verify-app.sh        # checks /Applications/SealedOff.app
```

| It checks that | With |
| --- | --- |
| DefoAI signed the app and the engine, and neither has changed since | `codesign` |
| This repository's release workflow made the list of the engine's files, on GitHub, from that version's tag | `gh attestation verify` |
| The engine in your app has exactly those files | SHA-256 |
| A program called `sealedoff-engine` that is running is that one | `ps`, `codesign` |

This proves **which source your engine was built from**. It doesn't prove that the source is good, and says nothing about the
app around it: that could start something else as well. You still trust GitHub, Apple and DefoAI, and a build of your own won't be byte for byte the same.
[Details, and how to do it by hand](docs/release.md#check-the-engine-in-an-app).

## Security

- **Isolation.** One virtual machine for each Space, on Apple's hypervisor. A Linux Space has its own kernel and no shared
  folders. Pastes and files cross only through the engine.
- **Keys.** Wrapped by the Secure Enclave, opened with Touch ID or a password.
- **Network.** Every packet passes the engine. If Tor or your VPN fails, a Space that uses it goes offline.
- **What it can't do.** Help when your Mac itself is taken over, when Apple's virtualisation or our code has a flaw, or when
  you allow the wrong thing.

The [security model](docs/security-model.md) is a short read, with the known limits in one table. Found a way round it?
[Tell us privately](SECURITY.md).

## Assistants and the command line

`sealedoff-ask` lets you, or an assistant on your Mac such as Claude Code, look at your Spaces and change them. It does
**not** confine that assistant: for that, [run it in a Space](#an-ai-agent-in-a-space).

```bash
claude mcp add sealedoff -- "<path that SealedOff shows>/sealedoff-ask" mcp            # connects Claude Code

sealedoff-ask show spaces                                                              # your Spaces, running or stopped
sealedoff-ask do   make-space Research work --internet listed --websites example.org   # makes a Space
sealedoff-ask ask  start-space research                                                # asks you, then starts it
```

The tool is inside the app and not on your `PATH`: turn on *Let assistants connect* in **Settings › Assistants**, which
shows the path. Each connection, and each of these commands, asks for Touch ID.
What makes a Space stricter happens at once. What loosens, starts, installs or deletes is a question on your screen first.
Nothing shows a password, or what is inside a Space.
[Assistants](docs/assistants.md#an-assistant-that-manages-your-spaces) · [The command line, set up and used](docs/command-line.md) ·
[The assistant's own guide](crates/ask/GUIDE.md)

## Run it from this repository

You don't need the app or its download to run Spaces. The developer's command line builds the engine from this source and
runs Spaces of its own, apart from those of an installed SealedOff. It has no main window: you make Spaces with commands,
and their apps open in Mac windows.

You need a Mac with Apple silicon and macOS 27, Xcode's command line tools, [rustup](https://rustup.rs),
[Homebrew](https://brew.sh), Node 22 or newer and Python 3.11 or newer.

```bash
git clone https://github.com/defoAI/sealedoff-ose.git && cd sealedoff-ose
brew install squashfs e2fsprogs
scripts/build-space-image.sh --checks       # the Linux system that Spaces start from

# A short name for the tool with its settings. Your Spaces go in the folder after --state.
so() { scripts/sealedoff-dev.sh --state ~/sealedoff-dev --backend apple-vmm --kernel .cache/guest/space/Image \
  --initramfs .cache/guest/space/initramfs.cpio --base .cache/guest/space/base.img --image-key .cache/keys/image.pub "$@"; }

so terms                            # what you agree to, in short; `so terms read` has all of it
so terms agree                      # once for a state folder
so template build browser           # a set of apps with Firefox, fetched from Alpine Linux
so create work                      # a Space named Work
so space-template work browser      # builds it on that set of apps
so app work on firefox
so show work 600 --app firefox      # Firefox from the Space in a Mac window, for ten minutes
```

**This is for trying it and for development.** Its keys lie in a file in the state folder and protect nothing, where the
app keeps them in the Secure Enclave. Don't put anything that matters in these Spaces. `so help` lists every command, and
[Development](docs/development.md#the-dev-cli) explains them: websites, Tor, a VPN, kits, Claude Code, Mac Spaces.

## Build

`scripts/sealedoff-dev.sh` above builds what it runs. The other parts:

```bash
cargo build -p sealedoff-host                   # the engine as the program that an app connects to
cargo build --release -p sealedoff-tool         # the Space file tool, by itself; on Linux too
scripts/ci.sh                                   # every check a pull request has to pass
```

A build of your own has no main window, and the installed app does not accept it. Next:
[Development](docs/development.md) · [Architecture](docs/architecture.md) · [All documents](docs/README.md)

**Contributing.** Bug reports and ideas are welcome. We can't merge code from outside yet: [what helps now](CONTRIBUTING.md).

## Licence

The engine is [GPL-3.0](LICENSE). The Space file format, its tool and the interface between app and engine are
[Apache-2.0](crates/spacefile/LICENSE). You may use all of it at work. The name and the mark are [not licensed](NOTICE.md),
and the Mac app has terms of its own. The developer's command line asks you to agree to the same terms before it does
anything. They take away no right that these licences give you, commercial use included.
