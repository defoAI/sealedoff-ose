# `sealedoff-ask`: your Spaces from a shell

`sealedoff-ask` works on the Spaces of the installed app. Turn on *Let assistants connect* in **Settings › Assistants**
first. The tool is inside the app and not on your `PATH`, so give it a short name, with the path from the line shown there:

```bash
alias sealedoff-ask='"<path that SealedOff shows>/sealedoff-ask"'
```

**Make a Space.** A name, then what it is for: `money`, `work`, `personal`, `code`, `incognito` or `other`.

```bash
sealedoff-ask plan make-space Research work --internet listed --websites example.org   # what it would be like; makes nothing
sealedoff-ask do   make-space Research work --internet listed --websites example.org   # makes it
```

**Start it and open an app.** The app's name is the `id` that `show space` gives.

```bash
sealedoff-ask ask start-space research
sealedoff-ask show space research              # its settings and its apps
sealedoff-ask do  open-app research firefox    # opens on your screen
```

**Change it.** `do` makes what is stricter at once. What is looser needs `ask`.

```bash
sealedoff-ask do  set-space research --copying-out block --microphone block
sealedoff-ask ask add-websites research example.net
sealedoff-ask ask add-kit research claude      # Claude Code, a terminal, Git and Firefox; opens no website
# What Claude needs to sign in and work: Anthropic's websites, and two that check for a human.
sealedoff-ask ask add-websites research anthropic.com,claude.ai,claude.com,claudeusercontent.com,hcaptcha.com,challenges.cloudflare.com
sealedoff-ask ask add-websites research github.com,githubassets.com,githubusercontent.com   # to get a project from there
sealedoff-ask ask add-websites research npmjs.org,pypi.org,pythonhosted.org                 # for npm and pip
sealedoff-ask show jobs                        # how far an install is
sealedoff-ask ask restart-space research       # once it is done: a Space gets new apps when it starts
sealedoff-ask show space research              # has the id of Claude Code now, for open-app
```

**Hold it to rules.** The firewall decides what each Space may connect to. Rules belong to one Space or to every Space.

```bash
sealedoff-ask ask add-websites research client.example,github.com     # what it may reach, if it has a list
sealedoff-ask do  block-websites research chat.example                # and never this
sealedoff-ask ask block-for-every-space --websites ads.example.net --traffic desktops
sealedoff-ask ask add-rule allow 203.0.113.40 --space research --ports 8443 --note staging
sealedoff-ask show try research staging.client.example 8443    # would it go out, and what decides; sends nothing
sealedoff-ask show firewall                               # all rules, and the ids to take one out by
```

A Space's own rules come first: the exact ones in their order, then the website on its lists that is named most exactly. A block for
every Space holds unless the Space names that same website, or a place and its ports. No rule opens your own network or this Mac: no
Space reaches those.

**Look after it.**

```bash
sealedoff-ask show spaces                      # your Spaces, running, paused or stopped
sealedoff-ask ask stop-space research
sealedoff-ask ask take-snapshot research       # keeps a copy of its files; would stop it if it ran
sealedoff-ask show snapshots research
sealedoff-ask ask restore-snapshot research <id from the list>
sealedoff-ask ask delete-space research        # its files, snapshots and key, for good
```

| Verb | What it does |
| --- | --- |
| `show` | Looks |
| `plan` | Says what a change would do, and whether it needs your yes. Changes nothing |
| `do` | Makes the change if it needs no yes. Otherwise it does nothing and says so |
| `ask` | Shows you the change on your Mac's screen, and makes it if you agree |

Every command here asks for Touch ID, and `ask` once more after your yes. Answers are JSON. Exit codes: `0` done, `1` refused
or answered no, `2` not a valid request. `sealedoff-ask help make-space` lists every setting, and `sealedoff-ask guide` prints
[the whole guide](../crates/ask/GUIDE.md). The same tool serves an assistant over MCP: [Assistants](assistants.md#an-assistant-that-manages-your-spaces).

**Without the app**, `scripts/sealedoff-dev.sh` makes and runs Spaces of its own, for development:
[how](development.md#the-dev-cli).

[← docs](README.md)
