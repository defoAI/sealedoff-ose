# SealedOff 0.7

The first version. SealedOff gives each part of your life a Space of its own on your Mac: a small virtual computer with its own encrypted files, internet access and clipboard. Its apps open as ordinary windows, framed in the Space’s colour.

## Spaces

- **Each Space is kept apart** from the others and from your Mac’s files. Text and files cross only as the settings of both sides allow: always, after a question, or never.
- **You choose the internet for each Space:** any website, only the ones on your list, or none. A Space can also go through Tor, your VPN or Pi-hole.
- **A throwaway for what you don’t trust.** Open a link or a file in it. It forgets everything when you close its last window.
- **Every Space is encrypted,** and opens with Touch ID, your Mac’s password or a password of its own.
- **Up to 64 GB for the files of a Space,** by what your Mac has free. When your Mac is full, a Space waits and SealedOff tells you.
- **Earlier copies.** SealedOff keeps snapshots of a Space’s files, so you can go back.

## A coding assistant that can’t reach your Mac

- **Claude Code in a Space of its own,** with Git, GitHub’s command line, Node.js and Python.
- **Bring a project from your Mac** as a copy, with `.git` and its other hidden files. SealedOff shows what goes in and asks first. If you rename a file by its capitals alone, tell Git in the Space first: `git config core.ignorecase false`.
- **It uses the sign-ins you give it in that Space.** A GitHub sign-in there reaches every project that you can reach.

## You can check what holds your keys

- **SealedOff’s engine is open source.** It holds your keys, runs your Spaces and enforces every rule. Anyone can read how at *github.com/defoAI/sealedoff-ose*. The Mac app around it, with the window you see, is not open source.
- **Check that yours is the real one.** The engine in your app was built and signed on GitHub from that source. *sealedoff.app/security/check-the-engine* says how to check.
- **The engine asks you itself.** You type passwords and see recovery keys in its own windows. Before a Space is protected less or deleted, it asks in its own words.

## Good to know

- SealedOff needs a Mac with Apple silicon and macOS 27. The first time you open it, your Mac checks the whole app, which can take a minute or more.
- Once a day it asks *sealedoff.app* for the number of the newest version, and sends nothing about you. You download a new version yourself.
- SealedOff is in English. Other languages will follow.
- What it can’t protect you from is on *sealedoff.app/security/limits*.
