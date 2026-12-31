# Copyright and licences

Copyright 2026 DefoAI UG (haftungsbeschränkt), Berlin.

| What | Licence |
|---|---|
| Everything in this repository not named below | GNU General Public License, version 3 only ([LICENSE](LICENSE)) |
| The Space file format and the maker's tool: `crates/spacefile`, `crates/tool` | Apache License 2.0 ([crates/spacefile/LICENSE](crates/spacefile/LICENSE), [crates/tool/LICENSE](crates/tool/LICENSE)) |
| What the engine and an app around it say to each other: `crates/api`, `crates/peer-macos` | Apache License 2.0 ([crates/api/LICENSE](crates/api/LICENSE), [crates/peer-macos/LICENSE](crates/peer-macos/LICENSE)) |
| The Public Suffix List's rules in `crates/spacefile/src/endings.txt`, by its [contributors](https://publicsuffix.org) | [Mozilla Public License 2.0](https://mozilla.org/MPL/2.0/) |
| The fonts in `crates/guest-files/tests/fonts`, for tests only | Their own: [LICENCE.txt](crates/guest-files/tests/fonts/LICENCE.txt) |
| The name SealedOff, its mark, lockups and icons (`brand/`, `crates/host/icons/`) | Not licensed. A changed version needs its own name and mark |
| The picture of the Mac app, `docs/pictures/spaces.webp` | Not licensed. The Mac app is not open source |
| Other people's work in the app and in every Space | Their own: [crates/host/legal/third-party.txt](crates/host/legal/third-party.txt) |

## Data by others in this repository

These files have no header of their own: a program reads every line of them.

| File | From | Licence |
|---|---|---|
| `crates/host/words.txt` | [EFF's Long Wordlist](https://www.eff.org/dice), by the Electronic Frontier Foundation, without its four words with a hyphen | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) |
| `crates/engine/src/easy.txt` | The most common words of [FrequencyWords](https://github.com/hermitdave/FrequencyWords) by Hermit Dave, and of [JMdict](https://www.edrdg.org/jmdict/j_jmdict.html) by the Electronic Dictionary Research and Development Group, without capitals or accents, some as another keyboard types them | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), here under GPL-3.0-only, as that licence allows |
| | The most common words of [jieba](https://github.com/fxsjy/jieba)'s dictionaries, by Sun Junyi, also in the pinyin of [pinyin-data](https://github.com/mozillazg/pinyin-data), by mozillazg | MIT |
| | `scripts/easy-words.txt`, written for SealedOff | As the repository |
| `crates/engine/kits/claude-code.rsa.pub` | Anthropic's public signing key ([its README](crates/engine/kits/README.md)) | None stated |

`scripts/easy-words.py` makes `easy.txt` and names its exact sources.
