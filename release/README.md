# Release

What a release is made with, besides the source ([docs/release.md](../docs/release.md)).

| File | What it is |
| --- | --- |
| `image.pub` | The public half of the key the Space image of every release is signed with (Ed25519, base64). A signed app trusts no other |
| `update.pub` | The public halves of the two keys that may sign a release note, from which SealedOff updates itself: the one in use, and its spare |
| `languages.json` | Who has read each language's table and its safety wording. A name in it is public: it goes in only when the person agreed to that |
| `notes/<version>/` | Each version's release notes, a file for each language |
