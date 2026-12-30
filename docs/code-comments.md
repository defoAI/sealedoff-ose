# How the code is commented

Somebody who opens any file here for the first time should understand what it does, how it does it and where it fits, without
opening another. So every file is commented in the same way, in every language.

## The top of a file

Always in this order, with these words. The two header lines are put there by `scripts/source-headers.py --write`.

```rust
// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Stops, locks and deletes Spaces.
//!
//! Locking a Space stops its virtual machine and removes its key from memory, so that its files are
//! unreadable until the user opens it again. A Space that forgets everything when it closes is the
//! exception: stopping it would erase its files, so it is paused and its key stays in memory.
//!
//! How it works:
//! 1. What the Space was using is taken back: the microphone, a USB device, its place on the
//!    clipboard.
//! 2. The VM is stopped, then its appliances, and its encrypted disks are closed.
//! 3. A snapshot of its files is taken from the closed disk, if one was asked for.
//!
//! Where it fits:
//! - Called by the app when the user stops or deletes a Space, and through the Mac host session
//!   (`crates/desktop-macos/src/ending.rs`) when the Mac locks, sleeps or switches user.
//! - Starting a Space is the reverse, and is in `start.rs`. Erasing a throwaway is in
//!   `throwaways.rs`; what a snapshot is, is in `snapshots.rs`.
```

| Part | What it says | When |
| --- | --- | --- |
| First line | What the file does, as one sentence that begins with a verb: *Stops, locks and deletes Spaces.* A file that holds one thing may name it: *The encrypted disk of a Space.* | Always |
| Paragraph | What a reader has to know to follow the code: the idea, the rule that must hold, the word that needs explaining | Always, but for a file of a few lines |
| `How it works:` | The steps or the parts, in their order | When there is more than one step |
| `Where it fits:` | Who calls it, what it uses, and which file has the neighbouring job | Always; one line is enough |

JavaScript, Objective-C, Swift, shell, CSS and Python have the same four parts, in that language's own comment.
The first file of a crate or a folder (`lib.rs`, `mod.rs`) also lists the files beside it, with a line for each.

## Types, functions, fields

- **A type** says what one of it stands for, and what is always true of it: *A running Space: its virtual machine, its open disks and its
  key. Dropping it closes the disks and wipes the key.*
- **A function** begins with a verb in the third person: *Starts*, *Returns*, *Checks*. Then, where they matter: what its
  parameters mean, what it returns, when it fails, what must be true before it is called (a lock held or not held, which thread).
- **A constant** says what it is for, and why it has this value.
- **A field or a variant** gets a short phrase when its name does not say it all.
- **A test** says the rule it proves, unless its name already does.

```rust
/// Locks Space `id`, and takes a snapshot of its home once its disk is closed (never of a Space
/// that forgets). `snapshot` is the reason the snapshot is given; with `None`, no snapshot is
/// taken. A restore passes `None`, because it takes its own "before" snapshot.
pub fn lock_with(
    &mut self,
    id: &str,
    snapshot: Option<snapshots::Reason>,
) -> Result<(), EngineError>;
```

## Inside a function

A longer function has a comment above each step, which says what the step is for. Read one after another, they tell the
story of the function. A line that needs a reason gets one. A line that is plain gets nothing.

## The words

- **Whole sentences**, in plain British English, with a subject. Not *Said once.* but *The notice is shown only once.*
- **Name the thing.** *The Space*, *the VM process*, *the socket*; *it* only when nobody can mistake what it is.
- **The usual technical word** where there is one: process, thread, lock, queue, socket, file descriptor, callback, timeout, handshake.
- **The same word for the same thing:** the *user* is the person at the Mac; the *app* is SealedOff's Mac app; the *engine* is
  `crates/engine`; the *agent* is SealedOff's program inside a Space; a *Space*, a *template* and the rest are in the [glossary](glossary.md).
- **Why, not what changed.** Nothing about earlier versions, unless old files must still be read. No number of an issue or of a
  decision, and no document that is not in this repository.
- **True.** *Never*, *always* and *only* are written where the code makes sure of them.
- `// SAFETY:` above an `unsafe` block gives the reason it is sound.

[← docs](README.md)
