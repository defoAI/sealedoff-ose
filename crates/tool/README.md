# sealedoff, the maker's tool

Makes, checks, marks and compares Space files (`.sealedoff`): a Space of [SealedOff](https://sealedoff.app) as one
file. It needs no Mac and no SealedOff, opens no network connection and runs nothing from a Space file. It builds on
macOS and Linux:

```bash
cargo build --release -p sealedoff-tool     # target/release/sealedoff
sealedoff new my-space --id com.example.my-space --name "My Space"
sealedoff check my-space && sealedoff pack my-space -o My.sealedoff
```

- **[GUIDE.md](GUIDE.md)** is the whole guide; `sealedoff guide` prints it.
- `sealedoff help <command>` has each command's switches, `sealedoff explain SF-202` a refusal's rule, and `--json` one
  JSON document for a program to read.
- The format is the crate `sealedoff-spacefile`, written down in `docs/space-file-format.md`. The tool comes with
  SealedOff and has no version of its own: `sealedoff version` says the format.

Apache-2.0. The rest of SealedOff's repository is GPL-3.0, and none of it is in here.
