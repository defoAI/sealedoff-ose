# Releases

A release of the engine is a disk image (`.dmg`) with `SealedOff Engine.app`, signed with DefoAI's Developer ID,
notarised by Apple and stapled. [`.github/workflows/release.yml`](../.github/workflows/release.yml) builds it on GitHub's
own runner from a tag on `main`, and publishes a list of its files that GitHub vouches for. The run stops if Apple has
not notarised it. What changed in each is in [`release/notes`](../release/notes/).

The Mac app is built elsewhere, from source that is not public. It takes the engine from this release and changes nothing
in it. People download the app from [sealedoff.app](https://sealedoff.app).

**The first release is 0.7.0.**

- [Check the engine in an app](#check-the-engine-in-an-app)
- [What is signed, with what](#what-is-signed-with-what)
- [How a release is built](#how-a-release-is-built)
- [What goes into the image](#what-goes-into-the-image), and [its source](#the-source-of-the-gpl-software)
- [The languages](#the-languages)
- [In a fork](#in-a-fork)

## Check the engine in an app

```bash
scripts/verify-app.sh                      # /Applications/SealedOff.app; needs GitHub's command line tool, signed in
scripts/verify-app.sh <another app>
```

| It checks | With |
| --- | --- |
| The app and the engine are signed by DefoAI, and nothing in them was changed since | `codesign` |
| The list of the engine's files was made by this repository's release workflow, from the tag of that version | `gh attestation verify` on `engine-files.txt` of the release |
| The engine in the app has exactly the files on that list, each with the same SHA-256 | [`scripts/engine-files.sh`](../scripts/engine-files.sh) |
| A program called `sealedoff-engine` that is running is that one | `ps`, `codesign` |

What it does not say:

- **Nothing about the app around the engine**, but who signed it. Its source is not public. It could also start another
  program beside the engine.
- **Names and contents only.** The list doesn't hold who may read or run a file, or what the Mac notes beside it.
- **Not that it is the newest.** An older engine that is genuine passes too. The script names its version, and says when
  there is a newer one.
- **Not that the source is good.** It says which source the engine was built from. You, or somebody you trust, can read it.
- **GitHub, Apple and DefoAI are trusted**: GitHub to have run the build it says it ran, Apple for its signatures.
- **A build of your own will not be byte for byte the same.** The Space files the maker's tool packs, and the minimal
  agent image's initial filesystem, are reproducible; the engine and its signature are not.

By hand, without the script:

```bash
v=<version>; app=/Applications/SealedOff.app
codesign --verify --deep --strict "$app"
gh release download "v$v" --repo defoAI/sealedoff-ose --pattern engine-files.txt
gh attestation verify engine-files.txt --repo defoAI/sealedoff-ose --source-ref "refs/tags/v$v" \
  --signer-workflow defoAI/sealedoff-ose/.github/workflows/release.yml --deny-self-hosted-runners
scripts/engine-files.sh "$app/Contents/Resources/SealedOff Engine.app" | diff - engine-files.txt   # prints nothing
```

The engine trusts only a Space image signed with one key. Its public half is
[`release/image.pub`](../release/image.pub) in this repository, and inside the engine. *Engine & keys* in the app (with
Advanced on) shows the fingerprint of the key in use and whether the boot files' signature holds. The source of the GPL
software in the Space image is a file beside the release: `SealedOff_<version>_alpine-sources.tar`.

## What is signed, with what

| What | Key | Checked by |
| --- | --- | --- |
| The engine, its helpers and the disk image | A Developer ID Application certificate, with the hardened runtime and a secure timestamp; then Apple's notarisation | macOS, when it is opened |
| `sealedoff-vmm` | The same, with the virtualization entitlement and nothing else | macOS |
| `sealedoff-listen` | The same, and the only one with the right to the microphone: signing stops if another has it | macOS |
| The Space image (kernel, first filesystem, base) | The release image key (Ed25519), which is not the development key | The engine, before a VM starts |
| The release note, from which SealedOff learns of a newer version | The update key (Ed25519), kept apart from all others | The engine, before it downloads anything |
| What a Space installs | Alpine's keys, in the signed base; a kit's, held by its hash in the engine | `apk`, in the builder VM |

The signing keys are in the GitHub environment **release**, which only `main` and `v*` tags can use and which waits for
a required reviewer. The job that signs writes them to its own temporary folder and keychain and deletes both at its end.

## How a release is built

1. The version is set in `Cargo.toml`, and the change is on `main`. `scripts/ci.sh` is green, with `cargo-deny`
   installed, and `scripts/fuzz.sh 300` finds nothing.
2. `release/notes/next/` becomes `release/notes/<version>/`, finished in every language SealedOff speaks;
   `node scripts/release-languages.mjs --release` must say nothing.
3. A tag `v<version>` starts the run. A commit that is not on `main`, or a tag that is not the engine's version, is
   refused.
4. **Build**, a job with no secret, takes the kept source of the GPL software and builds the Space image, the engine
   and a disk image signed for that Mac alone.
5. **Sign**, on a fresh Mac, waits for the reviewer, who checks that the tag is theirs. It builds nothing: it signs
   what the first job made, has Apple notarise it, staples it, and only then lists its files. GitHub signs that this
   run made the list and the disk image; it does so only for a public repository.
6. A third job makes a **draft** release with all files. If it fails it is run again by itself: nothing is built or
   notarised twice.
7. The draft is tried on another Mac, then published.

Started by hand, the same workflow makes a **trial build**: every step but the proof and the draft. In a public repository its disk image is not
kept, for anyone could take it. It is how a new step is tried before a tag depends on it.

`scripts/engine-app.sh` makes the same engine on a Mac, signed *ad hoc*, for that Mac only.
[`scripts/sign-engine-dmg.sh`](../scripts/sign-engine-dmg.sh) says what it needs to sign one for others.

**The provisioning profile.** The engine may take a USB device only when it is
signed with `com.apple.developer.accessory-access.usb`, which macOS accepts only with a provisioning profile that
grants it (*Claim USB Accessory* on the App ID, an ordinary capability). `sign-engine.sh` does so when
`SEALEDOFF_PROFILE` names one. The
same profile grants its keychain group, where it keeps how new its records are ([L-01](security-model.md#known-limits)).
A release is not signed without it. A build of your own is, and then the menu bar panel says it can't use devices.

## The release note

SealedOff updates itself from a signed release note, one small file on sealedoff.app. It names a version, and the size and
hash of its disk image. It is signed with the **update key**, which is not in GitHub, not on a server and not in any build:
its secret half is in the maintainer's own key store behind Touch ID, and a spare is offline. Both public halves are in
[`release/update.pub`](../release/update.pub) and built into every engine.

After the app's disk image is published, on the maintainer's Mac:

```bash
# <key> is a file that only the maintainer can read, for as long as this takes. --new-terms at the end if they changed.
sealedoff-image release-note <key> SealedOff_<version>_aarch64.dmg 27.0 90 update.json
sealedoff-image release-note-verify release/update.pub update.json SealedOff_<version>_aarch64.dmg
```

- **Publish the disk image first**, then `update.json` with the website.
- **A note ends after 90 days at most.** Sign it again before that, also without a release: past its end every SealedOff
  says that it can't find out whether there is a newer one.
- **To withdraw a release**, sign a later note that names the version before it. Whoever has the bad one keeps it until a
  higher version comes.
- **If the key is lost or stolen**, sign with the spare a release that has new keys in `release/update.pub`.

## What goes into the image

Everything the Space image takes from Alpine is pinned by SHA-256 in
[`scripts/alpine-inputs.sha256`](../scripts/alpine-inputs.sha256); the build stops at a file that does not match,
cached or fresh. `python3 -I scripts/pin-alpine.py <version>` writes that table from files Alpine signed.

**Alpine takes an old package off its servers when a new one comes.** A build then takes the file from the copies kept
beside this repository's releases (`scripts/alpine-inputs-keep.sh` keeps them); the hash is what makes either safe.

## The source of the GPL software

The notices in the app promise the source of the GPL software in the image to whoever asks, for three years after a
version was last offered. It depends only on the Alpine files the image is built from, so it is gathered once for each
set of them, by `scripts/alpine-sources.py`, which checks it by Alpine's own hashes. It is kept as a file of a release
named `alpine-sources-…`, pinned by its SHA-256 in [`scripts/alpine-sources.kept`](../scripts/alpine-sources.kept). A
release takes that file and asks Alpine for nothing; the gate refuses a kept file that is for other Alpine
files.

After a change of the pinned files: `scripts/alpine-sources-kept.sh keep`, then commit the pin. An `alpine-sources-…`
release is never deleted while a release built from it is within its three years.

## The languages

SealedOff ships in English. Other languages are added one at a time: SealedOff speaks one of `words/lang/` once
[`release/languages.json`](../release/languages.json) has its reviewer and two readings of its safety wording. Until then a
Mac set to it gets the next language on its list, or English. That file decides for the engine, for Files in a Space, for
the languages the bundles name and for the notes that go in.

A release is refused while a language it speaks lacks one of these (LA-11):

- **A reviewer** who has read its whole table: `node scripts/release-languages.mjs --reviewed de "<name>"`.
- **Its safety wording read twice** beside the English and the [security model](security-model.md): `--safety de`
  prints it, `--safety-read de "<name>"` records each reading. A safety line changed later, in English or in that
  language, ends the readings.
- **Its release notes**, `release/notes/<version>/<language>.md`, with the English one's headings and points.

The name of a reviewer is written into a public file: **it goes in only with their consent**, and may be initials.
After recording a review, build the Space image again. A language that is not offered yet is tried in a development build with `SEALEDOFF_LANG=<tag>`.

## In a fork

A fork has none of the keys above, and needs its own: a Developer ID and a notary key from Apple, an image key
(`scripts/build-space-image.sh` makes a development one), its own public half in `release/image.pub`, its own bundle
identifier and name, and its own kept Alpine source (`scripts/alpine-sources-kept.sh keep` makes a release in the
repository it runs in). Without any of them `scripts/engine-app.sh` still makes an engine for the Mac that built it.

[← docs](README.md)
