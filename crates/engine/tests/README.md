# The engine's tests

A suite here uses the engine as the app does, on the fake backend: no VM starts, no chip is asked,
nothing outside a temporary folder is touched. What a module does by itself is tested in the module.
`common/mod.rs` is what every suite starts from.

| Suite | What it covers |
|---|---|
| `lifecycle.rs` | a Space's making, name, look, apps, start, lock and deletion; what is kept of it on disk |
| `images.rs` | signed images, and when one is hashed again |
| `settings.rs`, `size.rs` | a Space's own settings; its memory and cores (`src/size.rs`) |
| `rules.rs` | the *Always allow*s, and what a crossing does under them (`src/rules.rs`) |
| `crossings.rs`, `to_mac.rs` | text and files from Space to Space, and to the Mac (`src/crossings.rs`, `src/files.rs`, `src/to_mac.rs`) |
| `throwaways.rs`, `vault.rs`, `personas.rs`, `macs.rs` | the kinds with rules of their own |
| `snapshots.rs` | snapshots |
| `appliances.rs` | Tor, a VPN and a Pi-hole as a Space's choice, and blocked websites (`src/netview.rs`); the checks of a running chain are in `src/appliances/guard/tests.rs` |
| `keyring.rs`, `getback.rs` | the master password and the recovery key; a state folder from another computer |
| `audit_and_report.rs` | the Audit log, records that can't be read, *Engine & keys* (`src/audit.rs`, `src/report.rs`, `src/sealed.rs`) |
| `assistants.rs` | what an assistant may see and change (`src/assistants/`) |
| `devices.rs`, `sound.rs`, `microphone.rs` | USB devices, sound, the microphone |
| `keeprunning.rs`, `terms.rs`, `session.rs` | the modules of those names |
| `names_in_every_language.rs` | names and refusals in SealedOff's language (`src/kinds.rs`, `src/look.rs`, `src/vpnfile.rs`) |
