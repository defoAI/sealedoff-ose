# sealedoff-spacefile

The Space file format: a Space of [SealedOff](https://sealedoff.app) as one file (`.sealedoff`). This crate reads,
checks, packs, locks and marks them. SealedOff's app, the program inside each Space and the maker's tool
(`sealedoff`, in `crates/tool`) all read with this code.

```rust,no_run
let mut file = std::fs::File::open("Wiki.sealedoff")?;
let space = sealedoff_spacefile::open(&mut file, None)?;   // every rule is checked here
println!("{} {}", space.card.name, space.card.version);
```

- **The format** is written down in `docs/space-file-format.md`, in enough detail to read or write one without this
  crate. `tests/corpus` and `tests/kat` are what a reader and a writer can be held to.
- **Format 1 does not change, and format 2 is format 1 with a start-up script.** What a Space file means today it means in every later release; anything an older
  reader would misread takes a new format number. The strings in it that carry the product's name (the first line,
  the labels of the seal and the mark, how keys and links begin) are part of the format and stay as they are.
- **The crate's own interface may change** until it is published by itself: its version is not the format's.
- **macOS and Linux only.** Packing and unpacking use `openat` and its relatives, so that no link is ever followed.
- **A stranger's file.** Reading one is bounded by what the format allows; unpacking follows no link and makes every
  file anew. SealedOff unpacks only inside a VM with no network, and so should you.
- **A password is slow on purpose**: it takes 256 MiB of memory, or 1 GiB, and a moment.
- **Codes SF-501 to SF-509 are SealedOff's own**: they are about the Mac a file is added on, not about the file. They
  are here so that a code means one thing wherever it is read. The English of the app's lines is here for the same
  reason; in SealedOff's repository a test holds the two together.
- `src/endings.txt` is the [Public Suffix List](https://publicsuffix.org/list/), under the MPL-2.0. An old list lets a new
  public ending pass for one website: `scripts/public-endings.py` writes it anew, before each release.

Apache-2.0, but for `src/endings.txt`. The rest of SealedOff's repository is GPL-3.0, and none of it is in here.
