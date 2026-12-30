<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/lockup-on-dark.svg">
    <img src="brand/lockup-on-light.svg" alt="SealedOff" width="240">
  </picture>
</p>

# SealedOff engine

SealedOff runs apps and AI agents on a Mac in **Spaces**. A Space is a separate computer inside your Mac: a virtual
machine with its own disk and its own rules for the internet. Trouble in one should stay in that one.

This repository has the engine that does this, its command line tools, and what runs inside a Space. The Mac app around
the engine is not open source.

> **Looking for the app?** Get it at **[sealedoff.app](https://sealedoff.app)**. There is no app to download on this page.
> The app is free for private use; [work use needs a licence](mailto:info@defoai.com). It needs a Mac with Apple silicon
> and macOS 27.

| I want to… | |
| --- | --- |
| check that my app has this engine | [Verify](#verify) |
| know what it protects, and what it doesn't | [Security](#security) |
| keep an AI agent away from my Mac | [Run it in a Space](#an-agent-inside-a-space) |
| let an AI assistant set up my Spaces | [Connect it](#an-assistant-that-manages-your-spaces) |
| make and run Spaces from the command line | [Command line](#command-line) |
| build it | [Build](#build) |

## Two programs, one of them open

<p align="center"><img src="docs/pictures/engine-and-app.svg" width="860" alt="A white case with solid walls: the Mac app, which is not open source. Inside it a glass box that you can look into: the engine, which is open source and holds your keys and your Spaces."></p>

```mermaid
flowchart LR
    A["SealedOff.app<br/>the main window<br/><b>not open source</b>"] -- "commands,<br/>no password, no key" --> E
    subgraph open["Open source, in this repository"]
        S["sealedoff-ask<br/>your assistant or shell"] -- "Touch ID" --> E
        E["SealedOff Engine<br/>keys, rules, disks, network"]
        E --> V1["Space: Work<br/>a VM"]
        E --> V2["Space: Vault<br/>a VM, never online"]
    end
```

| Program | What it does |
| --- | --- |
| `sealedoff-engine` | Holds the keys, runs the virtual machines, decides what crosses between them |
| `sealedoff-ask` | Shows and changes your Spaces, from a shell or over MCP |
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

## AI agents

There are two ways, and they do opposite things.

### An agent inside a Space

**Use this if you worry about what an agent can reach.** Claude Code then has that Space's files, not your Mac's. To get it
working on a project of yours, install SealedOff from [sealedoff.app](https://sealedoff.app) and finish its first start, which
takes several minutes. Using it for work, a trial included, needs a [licence](https://sealedoff.app/licence/) first.

1. In SealedOff, open **Kits › Development** and press **Add to a new Space**. It brings Claude Code, VSCodium, Git with LFS,
   GitHub's command line, Node.js with npm, Python with pip, ripgrep, SSH and Firefox. *Let it work without stopping to
   ask* is on: turn it off to approve each step.
2. When it is ready, press **Open Claude Code** and sign in to Claude, in the Space's own Firefox.
3. Leave Claude with `/exit`. The window is now a terminal in the Space. Get your project and tell Git who you are:

   ```bash
   gh auth login
   gh repo clone <owner>/<project> ~/projects/<project>
   git config --global user.name "<your name>"
   git config --global user.email "<your address>"
   ```

   `gh auth login` asks a few questions: choose *GitHub.com*, *HTTPS*, *Yes* to sign Git in too, and the web browser. That
   sign-in reaches every repository that you can reach, not only this one.

4. Close the window and open Claude Code again. It starts in your project if that is the only one.
5. Have it commit and push. That is how work gets out.

Good to know:

- **It has the whole internet, unless you hold the Space to a list of websites.** It can be misled by what it reads, and can
  use and send out everything in its Space, your GitHub sign-in too. Keep one project in each Space.
- **A project can come from your Mac too.** *Bring a project from your Mac* copies its folder into `~/projects`, with `.git`
  and the other hidden files. Take out passwords and keys first. Nothing hidden comes back: work gets out by a push.
- **A project from your Mac may use SSH for GitHub.** The sign-in above is for HTTPS. If `git remote -v` shows
  `git@github.com:`, type `git remote set-url origin https://github.com/<owner>/<project>.git` in the project.
- **You can go back.** SealedOff keeps a copy of the Space's files before Claude works without asking.
- **Give each project a Space of its own,** and sign in there again. A template made from a Space that held a project passes
  that project on. *Clone* with *Apps only* makes the next one with the same apps and settings, and nothing of the project.
- **Claude can't install system tools,** because no app in a Space is an administrator. Add them to the Space in SealedOff.
- **There is no Docker in a Space,** and a server in it can be opened only in the Space's own browser.

### An assistant that manages your Spaces

This lets a program on your Mac, such as Claude Code, look at your Spaces and change them. **It does not confine that
program.**

1. In SealedOff, open **Settings › Assistants** and turn on *Let assistants connect*.
2. Copy the line it shows and run it. For Claude Code it has this form:

   ```bash
   claude mcp add sealedoff -- "<path that SealedOff shows>/sealedoff-ask" mcp
   ```

3. When it connects, your Mac asks for Touch ID.

| Through SealedOff, an assistant can | You are asked for |
| --- | --- |
| See your Spaces' names, settings, website lists, apps, templates and snapshot times, and SealedOff's own settings | Touch ID, once for each connection |
| Make a setting stricter, make an ordinary new Space, open an app in a running Space | Nothing more |
| Loosen a setting, start or stop a Space, install apps, delete | A yes to a question that lists every change, then Touch ID |
| See passwords, or what is inside a Space | It can't |

What it sees goes to the company that makes it. SealedOff can't tell you which program is asking to connect, so say yes only
when you expect it. A program on your Mac can still read your Mac's own files, and one that controls your screen can press
buttons as you do. [The assistant's guide](crates/ask/GUIDE.md).

## Command line

`sealedoff-ask` works on the Spaces of the installed app. Turn on *Let assistants connect* in **Settings › Assistants**
first. The tool is inside the app and not on your `PATH`, so give it a short name, with the path from the line shown there:

```bash
alias sealedoff-ask='"<path that SealedOff shows>/sealedoff-ask"'
```

**Make a Space.** A name, then what it is for: `money`, `work`, `personal`, `code`, `incognito` or `other`.

```bash
sealedoff-ask plan make-space Research work --internet listed --websites example.org   # what it would be like; makes nothing
sealedoff-ask do   make-space Research work --internet listed --websites example.org   # makes it
```

**Start it and open an app.** The app's name is the `id` that `show space` gives.

```bash
sealedoff-ask ask start-space research
sealedoff-ask show space research              # its settings and its apps
sealedoff-ask do  open-app research firefox    # opens on your screen
```

**Change it.** `do` makes what is stricter at once. What is looser needs `ask`.

```bash
sealedoff-ask do  set-space research --copying-out block --microphone block
sealedoff-ask ask add-websites research example.net
sealedoff-ask ask add-kit research claude      # Claude Code, a terminal, Git and Firefox; opens no website
# What Claude needs to sign in and work: Anthropic's websites, and two that check for a human.
sealedoff-ask ask add-websites research anthropic.com,claude.ai,claude.com,claudeusercontent.com,hcaptcha.com,challenges.cloudflare.com
sealedoff-ask ask add-websites research github.com,githubassets.com,githubusercontent.com   # to get a project from there
sealedoff-ask ask add-websites research npmjs.org,pypi.org,pythonhosted.org                 # for npm and pip
sealedoff-ask show jobs                        # how far an install is
sealedoff-ask ask restart-space research       # once it is done: a Space gets new apps when it starts
sealedoff-ask show space research              # has the id of Claude Code now, for open-app
```

**Look after it.**

```bash
sealedoff-ask show spaces                      # all of them, running or stopped
sealedoff-ask ask stop-space research
sealedoff-ask ask take-snapshot research       # keeps a copy of its files; would stop it if it ran
sealedoff-ask show snapshots research
sealedoff-ask ask restore-snapshot research <id from the list>
sealedoff-ask ask delete-space research        # its files, snapshots and key, for good
```

| Verb | What it does |
| --- | --- |
| `show` | Looks |
| `plan` | Says what a change would do, and whether it needs your yes. Changes nothing |
| `do` | Makes the change if it needs no yes. Otherwise it does nothing and says so |
| `ask` | Shows you the change on your Mac's screen, and makes it if you agree |

Every command here asks for Touch ID, and `ask` once more after your yes. Answers are JSON. Exit codes: `0` done, `1` refused
or answered no, `2` not a valid request. `sealedoff-ask help make-space` lists every setting, and `sealedoff-ask guide` is
the whole guide.

**Without the app**, `scripts/sealedoff-dev.sh` from this repository makes and runs Spaces of its own, for development:
[how](docs/development.md).

## Build

You need a Mac with Apple silicon and macOS 27, Xcode's command line tools, [rustup](https://rustup.rs),
[Homebrew](https://brew.sh), Node 22 or newer and Python 3.11 or newer.

```bash
git clone https://github.com/defoAI/sealedoff-ose.git && cd sealedoff-ose
brew install squashfs e2fsprogs
scripts/build-space-image.sh --checks           # the Linux system that Spaces start from
scripts/sealedoff-dev.sh --state /tmp/so list   # the developer's command line; asks for the terms once, then prints nothing until you make a Space
```

The Space file tool builds by itself, on Linux too: `cargo build --release -p sealedoff-tool`.

A build of your own has no main window, and the installed app does not accept it. Next:
[Development](docs/development.md) · [Architecture](docs/architecture.md) · [All documents](docs/README.md)

**Contributing.** Bug reports and ideas are welcome. We can't merge code from outside yet: [what helps now](CONTRIBUTING.md).

## Licence

The engine is [GPL-3.0](LICENSE). The Space file format, its tool and the interface between app and engine are
[Apache-2.0](crates/spacefile/LICENSE). You may use all of it at work. The name and the mark are [not licensed](NOTICE.md),
and the Mac app has terms of its own. The developer's command line asks you to agree to the same terms before it does
anything. They take away no right that these licences give you, commercial use included.
