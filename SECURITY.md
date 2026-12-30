# Security

SealedOff's promise is isolation, so a way round it matters more here than any other bug. Thank you for looking.

## Report a vulnerability

**Please don't open a public issue.** Either:

- use **Report a vulnerability** under this repository's *Security* tab, or
- write to **support@defoai.com** with *security* in the subject.

Say what you found, on which version of SealedOff and macOS, and how to see it. A sketch is enough; you need no
finished exploit. If you have a date in mind for publishing, tell us, and we will agree on one with you. You are named
in the release notes if you want to be. There is no bug bounty.

Test on your own Mac and your own Spaces. Research done that way, reported here first, is welcome.

## What counts

Anything that breaks a sentence in the [security model](docs/security-model.md), above all:

- something in a Space that reads, changes or reaches another Space, the Mac, or a network it may not;
- a program on the Mac that reads a Space, or changes its protection, without SealedOff noticing;
- a Space behind Tor or a VPN that sends something another way;
- a Space file, an update or a device that does more than its owner agreed to;
- a claim in the app or in these documents that is not true.

The [known limits](docs/security-model.md#known-limits) are known: a way to close one is as welcome as a new find.
Problems in macOS, Alpine Linux, Tor or an app inside a Space belong to their makers; tell us too when SealedOff makes
them worse.

## Which versions

The newest release. SealedOff tells you when there is a newer one, and
[sealedoff.app](https://sealedoff.app) has it.
