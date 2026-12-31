# SealedOff docs

New here: the [README](../README.md), then the [specification](product-requirements.md), then whichever of these you need.

| Read | For |
| --- | --- |
| **What it is** | |
| [Specification](product-requirements.md) | The ideas, what a new Space starts with, what is fetched from whom |
| [Requirements](spec/requirements.md) | What each part must do, by the IDs the code cites |
| [Glossary](glossary.md) | The project's own words |
| **How safe it is** | |
| [Security model](security-model.md) | What it protects you from, what it can't, what you trust, and the known limits |
| [What to know before you rely on it](security-limits.md) | Where the protection ends, and what you can do about it |
| [SECURITY.md](../SECURITY.md) | How to report a vulnerability |
| **How it is built** | |
| [Architecture](architecture.md) | Every process, crate and engine module, and what passes between them |
| [Development](development.md) | Building, running, testing, the development log, the developer's CLI |
| [Releases](release.md) | How a release is built and signed, and how to check one |
| [How the code is commented](code-comments.md) | The one form every file, type and function is described in |
| [Contributing](../CONTRIBUTING.md) | Taking part |
| **Formats and tools** | |
| [The Space file format](space-file-format.md) | To write a reader or a writer of `.sealedoff` files |
| [The maker's guide](../crates/tool/GUIDE.md) | Making, checking and signing a Space file (`sealedoff guide` prints it) |
| [AI agents and assistants](assistants.md) | Claude Code inside a Space, and an assistant on your Mac that manages your Spaces |
| [`sealedoff-ask` from a shell](command-line.md) | Making, changing and running the installed app's Spaces with commands |
| [The assistant's guide](../crates/ask/GUIDE.md) | Working SealedOff from a program (`sealedoff-ask guide` prints it with its tables) |
