# Scripts

Each file says at its top what it does and how it is called. Run them from anywhere: they go to the
repository's root themselves.

## Build

| Script | Does |
| --- | --- |
| `build-space-image.sh` | The Space image: the Linux system every Space and template starts from, signed. Downloads what it takes from Alpine, once |
| `build-guest-kernel.sh` | The part of it that comes from Alpine: the kernel, its modules, the keymaps, the fonts. The two image scripts run it |
| `build-agent-image.sh` | A minimal image, the agent and the compositor without a disk, for protocol checks and the escape test |
| `image-owners.py`, `image-sources.sh` | Who owns each file inside the image; a hash of all that goes into it |
| `alpine-inputs.sh` | Fetches Alpine's files and checks each by its hash (sourced) |
| `window-app.sh`, `listen-app.sh` | The two small apps inside SealedOff: the one each app's window runs in, and the one that opens the microphone |
| `engine-app.sh` | SealedOff Engine.app as a release build, signed for this Mac |
| `lib.sh` | What several scripts share (sourced) |

## Develop

| Script | Does |
| --- | --- |
| `sealedoff-dev.sh` | Builds, signs and runs the developer's CLI ([docs/development.md](../docs/development.md)) |
| `dev-mirror.py` | A cache of Alpine's packages on this Mac; the other scripts start it |

## Check

| Script | Does |
| --- | --- |
| `ci.sh` | The whole gate; `--quick` leaves out everything on real VMs |
| `home-test.sh` | The home of a Space grows and keeps its files, also when it is cut off, on real VMs |
| `project-test.sh` | A project copied from the Mac into a Space and compared, on a real VM |
| `clone-test.sh` | A Space cloned with its files and without, and each clone opened and compared, on real VMs |
| `firewall-test.sh` | Firewalls and captures on real VMs, with two websites. Needs the internet, so it is run by hand |
| `space-files-test.sh` | Space files packed, added, saved and refused, on real VMs |
| `startup-test.sh` | A Space's start-up script on a real VM: root before the apps, checked as the user, and what holds when it fails, hangs or is off |
| `apps-test.sh` | Which app comes to the front, with real windows. Takes the front for some seconds |
| `guest-tests.sh`, `guest-tests-vm.py` | The tests of what runs inside a Space, as root in a small VM: what an app could try against the agent, and typing. No window |
| `listen-test.sh` | The microphone's app, with a tone for a microphone |
| `g1-escape-test.sh` | One Space's user cannot reach another Space's disk. Needs root; makes two accounts and a group for its run |
| `alpine-inputs-test.sh` | A file from Alpine that is not the pinned one is refused |
| `words-check.mjs`, `words/` | Every line of the engine in every language, and no word in code |
| `plurals-expected.mjs` | Which form a counted line takes in each language, as JavaScript has it: what `crates/words` is tested against |
| `verify-app.sh`, `verify-app-test.sh` | Whether the engine in an installed app is the published one; that this finds every change |
| `one-door.py`, `one-door.kept` | Every way into or out of the engine, each kept with its reason |
| `check-lib-used.sh` | A script that uses something of `lib.sh` loads it |
| `check-doc-links.py` | No link in a document, and no path in a comment, to a file that is not there |
| `fuzz.sh` | Broken input for everything that reads what a stranger can send, by hand before a release. Needs `cargo-fuzz` |
| `advisories.sh` | No dependency has a known security fault, but for those `deny.toml` gives a reason for |
| `source-headers.py` | Every source file begins with the copyright, its licence and what it is for; `--write` adds the first two |
| `licence-check.py` | Every crate's licence allows a GPL-3.0 program, and ours are stated |

## Release

[docs/release.md](../docs/release.md) says in which order.

| Script | Does |
| --- | --- |
| `sign-engine-dmg.sh`, `sign-engine.sh`, `sign-image.swift` | Sign the engine in its disk image, the programs and the Space image in it, with a release's keys, and have Apple notarise it |
| `engine-files.sh` | Lists every file of an engine with its SHA-256: what a release publishes, and what an installed app is compared with |
| `microphone.entitlements` | The right that only the microphone's app is signed with |
| `release-languages.mjs` | Who has read each language, and whether each has its release notes |
| `bundle-words.mjs` | The languages and the Mac's questions, as the bundles need them |
| `alpine-sources-kept.sh`, `alpine-sources.kept` | The source of the GPL software in the image, as kept for whoever asks |
| `alpine-sources.py` | Gathers that source |
| `alpine-inputs-keep.sh` | Keeps a copy of Alpine's files, for when Alpine no longer has them |

## Made by a script, and kept

Run one after what it reads has changed, and commit what it writes.

| Script | Writes |
| --- | --- |
| `pin-alpine.py` | `alpine-inputs.sha256`: every file the image takes from Alpine, by its hash |
| `make-icons.py` | `crates/host/icons/`: the engine's icon and those of the menu bar |
| `third-party-notices.py` | `crates/host/legal/third-party.txt`, from the crates, the image and the texts in `licences/` |
| `easy-words.py` | `crates/engine/src/easy.txt`: passwords too easy to guess, from public word lists and `easy-words.txt` |
| `public-endings.py` | `crates/spacefile/src/endings.txt`: endings such as *co.uk*, which no website's name may be the whole of |

`space-fonts.txt` and `space-fonts.conf` are written by hand: the image's fonts, and which one a language takes.
