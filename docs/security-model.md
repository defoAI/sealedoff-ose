# Security model

**A problem in one Space stays in that Space.** That is what SealedOff is built to do.

Each Space is its own virtual machine with its own encrypted disk. If you open something bad in one, it can harm what is in
that Space. It should not reach your other Spaces, your files or your Mac.

<p align="center"><img src="pictures/held.webp" width="860" alt="Three white rooms that stand apart. In the red one a tower of blocks has collapsed against its walls. The blue one and the green one are untouched."></p>

No software is totally secure. This page says what SealedOff protects, what it doesn't, and which limits we know of.

- [What it protects you from](#what-it-protects-you-from)
- [What it can't protect you from](#what-it-cant-protect-you-from)
- [What you have to trust](#what-you-have-to-trust)
- [Good to know when you use it](#good-to-know-when-you-use-it)
- [How it works](#how-it-works), for technical readers
- [Known limits](#known-limits)

## What it protects you from

| If | Then |
| --- | --- |
| You open a bad link, file or browser extension in a Space | It can't read your other Spaces, your files or your Mac's passwords |
| An AI agent or a package in a Space does something harmful | It has that Space and its internet, not your Mac. Unless you hold the Space to a list of websites, that is the whole internet |
| Your Mac is lost or stolen while it is off | Your Spaces' files are encrypted. They open with Touch ID, your Mac's password, or your master password or recovery key |
| It is stolen while it is on, but locked | Spaces that ask each time have been paused and sealed, or stopped. Spaces that open with SealedOff stay open, protected by your Mac's lock like your other apps |
| Another app on your Mac looks into SealedOff's folder | It finds your Spaces' files encrypted. Their settings, website lists, password hints and the Audit log are encrypted too. **It can see file names, which are made from your Spaces' names**, and sizes and times. If it changes them, SealedOff uses the strictest settings. The same goes for an older copy put back, in a released engine ([L-01](#known-limits)) |
| Tor or your VPN stops working | A Space that uses it goes offline. It does not fall back to your normal internet |
| You want something never to go online | An airgapped Space, such as the Vault, has no network at all, and that can't be changed |

## What it can't protect you from

- **A Mac that is itself taken over.** If macOS or SealedOff is compromised, so is every Space.
- **A flaw in the walls.** A bug in Apple's virtualisation or in our code could let something out of a Space. This is the
  main risk that is left.
- **Harm inside one Space.** Apps in the same Space are not kept apart. Keep things that shouldn't meet in different Spaces.
- **Your own yes.** If you paste into Money, send a file to another Space or type a password into a fake page, SealedOff
  can't undo it.
- **Someone who can unlock your Mac.** With your Mac's password they can open every Space that has no password of its own.
- **Being recognised.** Tor and a VPN hide your address from websites. They don't hide who you are when you sign in, how you
  write, or what makes your browser stand out. They never make you anonymous.

## What you have to trust

<p align="center"><img src="pictures/engine-and-app.svg" width="860" alt="A white case with solid walls: the Mac app, which is not open source. Inside it a glass box that you can look into: the engine, which is open source and holds your keys and your Spaces."></p>

| | Because |
| --- | --- |
| macOS, Apple's virtualisation and the Secure Enclave | They hold the walls and the keys |
| SealedOff's engine | It holds the key of every open Space. Its source is here, and you can [check that yours was built from it](release.md#check-the-engine-in-an-app) |
| SealedOff's app, the window around the engine | It shows you your Spaces and passes on what you press. **Its source is not public.** It never gets a password or a key. It does see the names, settings and window titles of your Spaces, the websites they are connected to, and small pictures of their open windows. It gets no pictures of Spaces that use Tor or a VPN, are offline or forget, of throwaways and Mac Spaces, or while *Hide details* is on |
| Whoever made what you install in a Space | Alpine Linux for most apps, and each kit's makers. A bad app can harm the Space it is in |

**About the app.** The engine can't tell what you pressed from what the app says you pressed. So for what matters it asks you
itself, in its own words and in its own window.

| The engine asks you before | It does not ask before the app |
| --- | --- |
| a Space is protected less: its internet, websites, Tor or VPN, copying, files, microphone, devices, how it opens and for how long | starts, stops or restarts a Space, or opens an app or website in one |
| a Space, a template, a set-up, snapshots, what Docker or PostgreSQL keeps, or old Audit log lines are deleted, or a Space's files are put back to an older copy | makes a new Space without files in it, or adds a Space file that doesn't bring Docker |
| a Space or template gets another name | changes how a Space looks |
| a Space's files go into a template, from a template into a Space, into a clone of it, or into a file without a password | saves the Audit log or a list of connections to your Downloads |
| files go from one place to another, where your settings say *Ask*, or a project comes from your Mac | sends files where your settings say *Allow*, or sends a picture without cleaning it first |
| *Always allow*, an assistant working without asking, assistants being let in, Docker being added to a Space, or its start-up script running | pauses updates or the Pi-hole for a while, shows a notification, or lets links open in the same Space instead of a new throwaway |
| a Space's traffic is recorded, or its VPN file is replaced | installs an app, a tool or a kit other than Docker, or changes which template a Space uses |

A yes counts only if the question was in full view for a whole second, with no other program's window over it. Until then its
button is off, and the question names the app that is in the way. After three times no the engine asks nothing for a minute and
says so, except when you press *Restart to update*. A no doesn't count towards these three if something was in the way of a yes
all the time.

## Good to know when you use it

**Passwords and keys**
- If you lose both your master password and your recovery key, Touch ID or your Mac's password still opens your Spaces on this
  Mac. On another Mac they are gone. Nobody can open a Space whose own password is forgotten.
- Anyone who copies SealedOff's folder can try to guess your master password for as long as they like. A long one is the
  defence.
- Whoever has your recovery key and that folder can open every Space without a password of its own.

**Copying and sending**
- Text you paste to your Mac can be read by every app on your Mac.
- A bad file is still bad in the Space you send it to. SealedOff doesn't scan it. Open what you don't trust in a throwaway.
- A drive that comes back from a Space opens on your Mac at once. Treat it like a stranger's drive.

**Tor and VPNs**
- Your VPN company sees what your internet provider would have seen.
- Websites can still learn your language, time zone and browser. Through Tor, a Space says English and UTC.
- Personas keep accounts apart. The same phone number, card or writing style can still link them.

**AI assistants**
- An agent inside a Space can be misled by what it reads, and can send out anything in its Space. Keep one project there,
  and give the Space a list of websites if you can.
- An assistant on your Mac that you connect to SealedOff sees your Spaces' names, settings, website lists, apps and
  snapshot times, and sends what it sees to its maker. Making anything looser takes your yes and your finger.

**Afterwards**
- A throwaway leaves nothing in SealedOff. macOS, websites and your internet provider may still have traces.

**Pausing and stopping**
- A paused Space keeps more on your disk than a stopped one: what was in its memory too, such as open documents, passwords
  and sign-ins. It is sealed under that Space's own key, so only someone who can open the Space can read it.
- Stop is the stronger choice. A Space that is Locked down always stops when your Mac locks.
- A pause can be used once, and an old copy put back is refused.
- For the seconds a Space is being paused or resumed, another app running as you could read what was in its memory.

## How it works

| Wall | What holds it |
| --- | --- |
| **A Space and the Mac** | Hardware virtualisation, with a Linux kernel for each Space. They talk over one protocol of ours: every message is checked, limited in size and rate, and believed only for the Space whose channel it came on |
| **A Space and another Space** | There is no path between them. A paste or a file goes through the engine, by the settings of both |
| **A Space and its disk** | The engine decrypts each disk and serves it only to that Space's own process, under a secret name made at each start. The process never has the key |
| **A Space and the internet** | The Space's network code runs in a process of its own that can open no file, no connection and no program. It asks the engine for each name and connection, and the engine decides by the Space's rules. Whoever took the process over would have that Space's traffic and what that Space may reach, and nothing of another Space. With Tor, a VPN or Pi-hole, small VMs of the Space's own stand in between instead, and its connections wait until no check has failed |
| **SealedOff's folder and other apps** | Records that decide trust are sealed with a key that only the Secure Enclave can compute. A changed one is not believed |
| **The app and the engine** | One local socket. The engine checks the app's signature, and no message can carry a password, a key or a path |
| **An assistant and the engine** | A socket that is off until you turn it on. Touch ID for each connection |

### Hardening built in

- **One process for each VM, in a sandbox, without keys.** The same goes for the helpers that draw windows, play sound and
  open the microphone. If the one that draws windows can't enter its sandbox, the engine draws them itself.
- **Few devices.** No shared folders and no graphics card in a Linux Space. A USB socket exists only where you allow
  devices, and is empty until you hand one over.
- **Written in Rust**, without kernel extensions. What guests send, strangers'
  files and network packets are tested with millions of broken inputs ([how](../scripts/fuzz.sh)).
- **Signed boot files.** The engine checks a Space's system before it starts, and the shared system image on every read. A
  Space's own files are encrypted, not checked (L-02).
- **A few undocumented Apple interfaces**: for the sandbox, for noticing that the Mac locks, for names in the Dock, for two
  keys of Japanese keyboards, for text from right to left, for USB devices and for VoiceOver on the menu bar icon.

### Programs inside a Linux Space

- **None is root, but a start-up script its owner let run.** Apps, Docker and PostgreSQL run as one ordinary user, and an app
  can't gain rights by starting a program that has more. Docker's own two helpers can: they give containers account numbers
  that belong to nobody else. A Space can be given a *start-up script*, which runs as root in it each time it starts,
  before its apps open. It runs only after a yes for that very script, which a changed script and a record that can't be
  trusted lose. A clone of the Space has the same script and the same yes. It comes with a Space file, or you choose its folder in the engine's own chooser. You give the yes in
  the engine's own window; an assistant can't. A script from a Space file is opened by nothing on the Mac: it stays packed
  as it came and is unpacked only in its Space, after your yes. The script is kept on the Mac
  and handed to the Space at each start, so nothing in the Space can change it.
- **What the wall is.** The Mac and the other Spaces are protected by the virtual machine, not by who a program in it is: a
  root script gets no key, reaches only what the Space's firewall lets out, and what it changes in the Space's system is gone
  at the next start. One thing was held back inside the Space, by its own agent: which parts of a USB device an app sees.
  So a Space whose start-up script may run, or has run since it started, is handed no device.
- **A fixed kernel.** Which parts of Linux a Space loads is decided as it starts, and before a start-up script runs. After
  that not even root can load one.
- **What a Space says about itself is shown, not trusted**: that a container runs, or that it closed properly.

### Why virtual machines and not containers

Containers share one kernel, so one bug in it can open them all. Here each Space has its own.

### Where an escape would land

Apple runs each VM in a process of its own, which SealedOff can't restrict further. Something that breaks out of a Space
lands there, or in that Space's own sandboxed process. Neither has a key or another Space's disk. But all these processes
run as you, the Mac's user, so macOS's own limits on them matter.

## Known limits

The ones that matter for your security. [What to know before you rely on it](security-limits.md) says what you can do about
them.

| | Limit |
| --- | --- |
| | **SealedOff's folder on your disk** |
| L-01 | An engine you build yourself doesn't notice when another program puts old records back. A released one does, unless an old copy of your whole keychain is put back with them |
| L-02 | A Space's disk or snapshot can be damaged or replaced by an older copy without SealedOff noticing. It stays unreadable |
| L-03 | If you say yes to another program's Touch ID prompt, SealedOff might believe records it wrote |
| L-04 | On another Mac, a disk or keyring that somebody swapped in the folder can't be told apart |
| L-06 | Boot files are checked and then opened by name, so they could be swapped in between. An older signed image would pass |
| L-28 | The files in SealedOff's folder are named after your Spaces, so an app that runs as you can see what they were first called, and when they are used |
| L-31 | On a network disk without file locks, two SealedOffs could open the folder at once and destroy a Space's disk. Keep it on your Mac |
| | **Keys and locking** |
| L-05 | A kept copy of a Touch ID period's key file still works on this Mac with your finger |
| L-27 | SealedOff learns that the Mac locked from a name Apple doesn't document. Without it, Spaces that should close at the lock would close only at sleep |
| | **Internet and updates** |
| L-07 | A Tor gateway that was broken into could reach any address, not only Tor's. With Tor, only the gateway holds a Space to its website list |
| L-08 | App updates are checked in the VM that builds them and not again on the Mac. The list of apps isn't signed |
| L-24 | Whoever has both the key that signs release notes and DefoAI's Developer ID can ship a false update. A program that already runs as you can stop updates. If a new version doesn't start, the one before it is not put back by itself: download it again |
| L-30 | A Space can reach your router at its public address, where some routers answer. Keep the router's password set |
| | **Walls and sandboxes** |
| L-09 | Every VM process runs as you, not as a user of its own |
| L-14 | The sandboxes of a Mac Space, of the windows and of the microphone allow more than those of a Linux Space |
| L-33 | A start-up script is a program nobody at SealedOff has looked at, and it is root in its Space: it reads and changes everything there, what goes to and from websites too, and what it leaves in the Space's files stays after it is turned off. It talks to the virtual machine's devices directly, so a flaw in Apple's virtualisation or in SealedOff's own devices is one step closer than from an app |
| L-32 | In a Space with Docker, its programs can use more of that Space's Linux: layered files, and networks of their own. A flaw there could make one of them root in its Space. Your Mac and other Spaces are behind the same wall as before |
| L-15 | The app around the engine isn't open source. The engine asks you about [what matters most](#what-you-have-to-trust), not about everything the app does |
| L-23 | After a Mac Space wasn't shut down properly, its boot settings go unchecked once, and Activity says so |
| L-29 | A program on your Mac can draw windows of its own that look like SealedOff's questions |
| | **Space files, devices and assistants** |
| L-11 | SealedOff doesn't check who made a Space file. One with a weak password can be opened by guessing |
| L-17 | Your Mac opens a drive as soon as it comes back from a Space |
| L-18 | *Always use this device* believes what a device says it is |
| L-20 | SealedOff can't say which program wants to connect, and an assistant can test whether a name is taken |
| L-21 | If you choose to show what was open on a Space's card, up to three names are kept unencrypted |

Found something that isn't here? [Tell us privately](../SECURITY.md).

[← docs](README.md)
