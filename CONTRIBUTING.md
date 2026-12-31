# Contributing

**We cannot take code from outside yet.** It needs an agreement with whoever wrote it, and there is none so
far. Until there is, a pull request is not merged, however good. What helps now:

- **A report of something that does not work**, as an [issue](https://github.com/defoAI/sealedoff-ose/issues): what
  you did, what you expected, what happened, and the versions of SealedOff and macOS.
- **An idea**, as an issue too: what you want to do that you can't, before how it should look.
- **A security problem**, never as an issue: [SECURITY.md](SECURITY.md).

You may build it, change it and pass it on under its licences (`LICENSE`): GPL-3.0 for the engine,
Apache-2.0 for the Space file format, the maker's tool and what an app and the engine share (`crates/spacefile`,
`crates/tool`, `crates/api`, `crates/peer-macos`). The Mac app around the engine is not in this repository and not under
these licences.
The rest of this page is for whoever works on the source.

## Build it

What you need and the commands are in the [README](README.md#run-it-from-this-repository). What you build has Spaces of its own, apart
from an installed SealedOff. A test on a real VM needs a real Mac: a Mac inside a virtual machine cannot start one.

More, with what to do when something fails: [docs/development.md](docs/development.md). What each script does:
[scripts/README.md](scripts/README.md).

## The gate

```bash
scripts/ci.sh --quick   # format, lint, tests, words, notices, links
scripts/ci.sh           # and what needs real VMs
```

The whole gate passes before a change is merged. The full run takes many minutes and shows nothing on
your screen: you can go on using the Mac. What shows only on a real VM is tested there, not by unit tests.

## How the source is written

- **Small and direct.** The simplest change that is right. No layer that is used once, and no fallback that
  hides a failure.
- **Portable code stays portable.** The shared crates build for Linux too, and call no platform API; that is
  behind the traits in `crates/hypervisor`.
- **Every file is commented in one form**: [how the code is commented](docs/code-comments.md). `python3 -I scripts/source-headers.py --write`
  puts the copyright and licence lines there.
- **A comment says why**, or what must hold, in plain British English. It does not tell what changed; the
  history does. It gives the reason itself, never the number of an issue. An `unsafe` block has a
  `// SAFETY:` line with the real reason.
- **A claim is exactly true.** SealedOff is never called "totally secure" or "anonymous". Protection is
  described as [the security model](docs/security-model.md) does, limits included.
- **A number is measured**, and says on which Mac and when.
- **Every word a person reads** is in `words/en.js`, and in every table in `words/lang/`, in plain words.
- **A change in behaviour has a test** that fails without it. No check is weakened to make something pass.
- **Old Spaces still open.** Encryption labels, the disk's marker, sealed records, and the paths and ids inside
  templates are part of the format.
- **Nothing private in the source**: no key, no name, no path of your own Mac.

The project's own words: [the glossary](docs/glossary.md).

## Translations

SealedOff offers a language once one person has read all of it and two different people have read its safety lines
([how](docs/release.md#the-languages)); the agreed words are in
[words/lang/GLOSSARY.md](words/lang/GLOSSARY.md). A reader's name goes into a public file: say whether you want it there.

## Larger changes

A choice between technologies, or a change to how something works, is talked over in an issue first: what is wrong today, what
else was looked at, and what follows.

## Commits

One thing each. The first line says what is true with it (`fix: a build does not end when a file is gone`),
starting with `feat`, `fix`, `docs`, `refactor`, `test`, `build`, `ci` or `chore`. The body says why.

## How a change gets to `main`

`main` is what is released, and nobody pushes to it, the maintainers included:

1. A branch, named for what it does (`fix/build-ends-early`), and a pull request.
2. GitHub's checks pass, and every conversation is resolved. Whoever merges has run the whole gate, `scripts/ci.sh`, on a Mac.
3. It is squashed into one signed commit. The pull request's title becomes the first line and its description the body, so both are
   written as above.

The history of `main` and the release tags can't be rewritten.

How people treat each other here: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
