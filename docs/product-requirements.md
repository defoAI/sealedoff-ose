# SealedOff — Product specification

What SealedOff is, as built: this page has the concepts and the qualities.

| Read | For |
| --- | --- |
| [Requirements](spec/requirements.md) | What each part must do, by the IDs the code and the tests cite (SP-1, NW-5 …) |
| [Architecture](architecture.md) | How it is built: processes, crates, and what crosses between them |
| [Security model](security-model.md) | What it protects against, and what it cannot |


## Summary

SealedOff splits one Mac into sealed, colour-coded **Spaces** (Work, Money, Incognito and any others)
so a problem in one cannot reach the others, without the user needing to understand virtual
machines.

- **How:** each Space is a small Linux VM with its own encrypted disk, network and clipboard
  boundary, run by one Rust engine; its apps appear as native Mac windows with a host-drawn frame
  in the Space's colour.
- **Runs on:** Apple Silicon Macs with macOS 27 or later.
  The engine is a program of its own; the app around it shows the main window.

**Simple by default, advanced on request:** one global **Advanced** switch (top right) shows the
technical detail on every screen.

## Concepts

| Concept | What the user sees | What it is |
| --- | --- | --- |
| **Space** | A sealed area with a name, colour, symbol, apps and files | One Linux VM: a root fresh from its template at every start, its own encrypted home disk, a network link the engine serves, its own settings |
| **Mac Space** | A whole second Mac in one window, framed in its colour | One macOS VM: macOS from Apple on one disk the engine encrypts, a network link the engine serves, its own settings; two at most |
| **Space kind** | The answer to "What do you want to keep safe?": Money & banking, Work, Personal, Coding, Incognito, Something else | Defaults: name, the settings it starts with, colour, symbol, size, template, whether it forgets |
| **Persona** | One side of you online, under **Social**: a round badge with its initial, its own sign-ins, files and clipboard | A Space of the kind Social: a browser and Files, on the Browser only template |
| **A Space's settings** | On its Protection tab, one row each: *Internet access* (any website, only websites I list, no internet), *Copying text out* and *Files in and out* (allow, ask me, block), *Sound*, how it unlocks | Kept in its sealed record and read by the broker, its VM's devices and every crossing ([`crates/policy`](../crates/policy/src/lib.rs)) |
| **Template** | A ready set of apps a Space is built on: Everyday, Browser only, Developer, Empty, or your own | A recipe (signed base + packages) and its versions, built in a throwaway builder VM |
| **Crossing** | Anything moving between Spaces or to the Mac: a paste, a file | An event the policy allows, asks about or refuses, written to the activity feed |
| **Throwaway** | A numbered Space for one job, gone when its last window closes | A Space made from Incognito with keys held only in memory |
| **Appliance** | "Protect with Tor", "Use a VPN" | A small VM with no windows between a Space and the internet |

**What a new Space starts with.** A kind or a purpose fills in a Space's settings from one of the
presets below; each setting can then be changed on its own, and nothing reads the preset again. An airgapped Space's stay as they are. A Space made in earlier versions kept its level's
settings.

| Preset | Internet access | Pasting text in / copying text out | Files in and out | Sound |
| --- | --- | --- | --- | --- |
| Everyday (a Mac) | Any website | Allow / allow | Allow | On |
| Ask first (Work, Personal, Coding, Something else) | Any website | Allow / ask me | Ask me | On |
| Locked down (Money, Incognito) | Only websites I list (and their subdomains) | Allow / block | Ask me | On |
| No internet | No internet: no network device | Allow / block | Ask me | On |
| Airgapped (the Vault), for good | No internet: no network device, ever | Ask me / allow, forgotten by SealedOff after 30 seconds | Ask me | Never: no sound device |

On its way to the Mac a copy asks even where the table says *Allow*, until its owner allows that for good. A Space has no camera, hears the microphone only after a yes each time, and has no device plugged into the Mac
but the one its owner hands it ([Devices](spec/requirements.md#devices-0057)). Opening a Space unwraps its key with
the Mac's key store (Touch ID with Secure Enclave keys).

## Qualities

- **Isolation:** a fully compromised guest (root in its VM) must not read another Space's memory,
  disk, clipboard, keys or network traffic, nor reach the Mac's files or LAN. The threat model and its
  limits: [security-model.md](security-model.md).
- **Small trusted code:** Rust, `unsafe` with its reason; Apple's public interfaces but for [the few the security model names](security-model.md#hardening-built-in); no kernel extensions.
- **Display integrity:** frames and labels drawn by the Mac outside the guest's pixels.
- **Crypto with known answers:** AES-256-XTS for disks (vectors from OpenSSL), AES-256-GCM for VPN
  files (the GCM specification's own test cases), Ed25519-signed images.
- **Supply chain:** the boot image and every template's base are signed; the engine refuses an
  unsigned or altered image, and checks a base against its 64 KiB hash table on every read.
- **Privacy:** no account, no telemetry, no advertising; nothing about a person or how they use SealedOff is
  sent to its maker. The app's screen loads nothing remote (system fonts, CSP `default-src 'self'`). What
  SealedOff fetches, and from whom (each sees an internet address, as any website does), and nothing before
  the terms are agreed:

  | From | What | When |
  | --- | --- | --- |
  | sealedoff.app | The signed release note: which version of SealedOff is the newest | Once a day, unless updates are off or paused |
  | downloads.sealedoff.app | A newer SealedOff | When there is one |
  | Alpine Linux | The list of apps, apps and their updates | About once a day by itself for templates in use, and when an app or a Space needs one |
  | Mozilla | Firefox's and Thunderbird's translations | While a template with one of them is built or updated |
  | A kit's makers: Anthropic, GitHub (VSCodium) | What the kit brings, and its updates | When a kit is added, and with its template's updates |
  | GitHub (Pi-hole and its list) | Pi-hole | When its template is built |
  | Apple | macOS | When a Mac Space is made |
  | Tor's network; check.torproject.org through it | A Space's traffic; whether Tor works | While a Space uses Tor |
  | Your VPN; check.torproject.org through it; Quad9 if the VPN names no DNS server | A Space's traffic; the address websites see | While a Space uses a VPN |

  What is opened inside a Space goes wherever it needs to.
- **Words:** every string of the engine in `words/en.js`, translated in `words/lang/`; the engine sends keys, not sentences.
[← docs](README.md)
