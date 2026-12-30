# Keys of the repositories a kit brings

`claude-code.rsa.pub` is the public key Anthropic signs its Alpine packages of Claude Code with. It
is Anthropic's, and is here so that a build takes no other. Where it comes from, checked on
2026-12-21: the repository is `https://downloads.claude.ai/claude-code/apk/stable`, its index is
signed with this key, and Anthropic documents the key's SHA-256. The hash, and what else is pinned,
is in [`src/pins.rs`](../src/pins.rs); a test compares this file with it:

```bash
shasum -a 256 crates/engine/kits/claude-code.rsa.pub
```

To replace it, compare the new key with the hash in Anthropic's documentation, not with anything in
the repository the key is for.
