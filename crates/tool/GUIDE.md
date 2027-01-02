# Making a Space file

A **Space** in SealedOff is a sealed Linux computer of its own on a person's Mac. A **Space
file** (`Name.sealedoff`) is one file that describes a Space: its name, the apps it starts
from, what it may reach, what it asks the person, and optionally files for its home. A person
opens the file; SealedOff shows a sheet that says what the Space asks for; nothing is made until
they press *Add this Space*.

`sealedoff` makes and checks Space files. It needs no Mac and no SealedOff, opens no network
connection, and never runs anything from a Space file.

This guide is the whole of it. `sealedoff help <command>` has each command's switches.

## The loop

```
sealedoff new my-space --id com.example.my-space --name "My Space"
# edit my-space/space.toml; put files into my-space/files/
sealedoff check my-space                       # every broken rule, or the sheet a person reads
sealedoff pack my-space -o My.sealedoff --replace
sealedoff show My.sealedoff --list             # what is really in the packed file
```

- **Exit codes.** 0 done. 1 a rule is broken, or the answer to what was asked is no. 2 the
  command could not be run as given (a mistyped command, a file that is not there).
- **`--json`** on any command prints exactly one JSON document on standard output, for success
  (`{"ok": true, …}`) and for failure (`{"ok": false, "refused": […]}` or
  `{"ok": false, "error": {"kind", "says"}}`), and nothing on standard error. `guide`, `help`
  and `schema` print the same with or without it.
- **Nothing is written over** unless a command has `--replace` and it was given; `sign` alone
  writes over the file it marks, or the one named with `-o`. A secret key is never written over.
- **A password or a secret key is never an argument.** `--password-stdin` reads the password
  from the first line of standard input (4,096 bytes at most): `printf '%s\n' "$PASSWORD" | sealedoff pack … --password-stdin`.

## The folder

```
my-space/
  space.toml     the card: every field is explained beside it by `sealedoff new`
  files/         what goes into the Space's home folder, exactly as it is here
  startup/       a script that sets the Space up each time it starts, if it has one
```

`files/` keeps folders, file contents, whether a file can be run, and links. It does not keep
owners or times: the same folder packs to the same bytes with the same release of the tool, on
any computer. (Another release may compress them differently: the file is as good, and its hash
another.) Anything else in the folder is not packed. A link is packed as a link, never as what it
points at: `check` names each one that points out of `files/`, and `show --list` prints where each
points. `sealedoff schema` lists every field with its kind, values and limits.

## A Space that sets itself up

A Space that needs servers, names or certificates brings a **start-up script**: a file `startup/run`, which SealedOff runs as
the Space's administrator each time it starts, before its apps open. The system is new at every start, so `run` does all of it
each time.

```
my-space/
  startup/
    run          the script, or a program for Alpine on Arm; it must be executable (chmod +x)
    names        the websites' names it makes the Space's own, one to a line, if there are any
    check        says whether it all works; only a developer's tool runs it
    ...          whatever they need beside them
```

- **The person is asked.** The sheet says that the Space brings a script with full control of it. After *Add this Space*
  SealedOff asks once whether it may run. After a no the Space is there without it, and its card offers it again.
- **What it has:** root in that Space and nothing else. No internet beyond what the card asks for, no USB devices, and no new
  parts of the kernel. `HOME` is a folder in memory; `SEALEDOFF_HOME` and `SEALEDOFF_USER` name the person's own.
- **Names.** A line `files.example.org` in `names` makes that name the Space's own: SealedOff never looks it up for the
  Space. The script writes it into `/etc/hosts` and answers for it, and `[[open]]` may open `https://files.example.org/`.
- **Time.** Apps wait for it, for three minutes at most. Then it is ended with all it started. What it leaves running before
  that goes on until the Space stops.
- **Packages** go into `apps.packages`, so that they are built in and not fetched at each start.
- **Limits:** 256 files and folders, 16 MiB, no links. Such a file needs SealedOff 0.13.0 or newer.

## Three Space files

**One website.** The browser opens at an address and can reach that website only.
`sealedoff new wiki --id org.example.wiki --name "Team wiki" --open https://wiki.example.org/`
starts it; with its words, look and second website filled in it is this:

```toml
id      = "org.example.wiki"
version = "1.0.0"
name    = "Team wiki"
about   = "The team's wiki, in a Space of its own."
color   = "teal"
symbol  = "book"

[apps]
template = "browser"

[[open]]
app     = "firefox"
address = "https://wiki.example.org/"

[asks]
internet    = "listed"
websites    = ["wiki.example.org", "cdn.example.net"]
copying-out = "ask"
files       = "ask"
```

A name in `websites` covers everything under it: `example.org` covers `wiki.example.org`.
**List every website the page needs.** Pictures, fonts, sign-in and video often come from other
websites, and whatever is not listed does not load. To find them, open the site in any browser
with its network panel open and note each website's name that is asked for. A name is a
website alone: no `https://`, no port, no path, and more than an ending (`co.uk` is refused).

**Files, and no internet.** Nothing leaves it, and it starts with your files in its home.

```toml
id      = "com.example.field-notes"
version = "1.0.0"
name    = "Field notes"
about   = "Notes that never go online."

[apps]
template = "everyday"

[asks]
internet    = "none"
copying-out = "block"
files       = "ask"
```

Put the files into `files/` (`files/Documents/plan.txt` arrives as `Documents/plan.txt` in the
Space's home). A Space file with files in it is best locked with a password:
`printf '%s\n' "$PASSWORD" | sealedoff pack field-notes -o Notes.sealedoff --password-stdin`.
The password is the file's own; give it to the person another way.

**Questions.** Asked on the sheet, before the Space is made.

```toml
id      = "com.example.desk"
version = "1.0.0"
name    = "Help desk"

[apps]
template = "browser"

[[open]]
app     = "firefox"
address = "https://{server}/inbox"

[asks]
internet = "listed"

[[questions]]
id    = "server"
kind  = "website"
label = "Your help desk's website"
help  = "For example desk.example.org"

[[questions]]
id      = "tone"
kind    = "choice"
label   = "How should replies sound?"
choices = ["Friendly", "Formal"]
default = "Friendly"

[[questions]]
id       = "newsletter"
kind     = "yes-no"
label    = "Show the newsletter folder?"
optional = true
```

A question's `kind` is `text`, `choice` (with `choices`), `yes-no` (answered `yes` or `no`),
`website` or `secret`. A `website` answer can stand in an address as `{id}`, and with
`internet = "listed"` the Space may then reach that website as well as those listed.

## What it may ask for

Everything under `[asks]` is a request the person reads on the sheet. Anything not in this list
refuses the file; nothing is narrowed quietly.

| Field | Takes | A person reads |
|---|---|---|
| `internet` | `any` (when left out), `listed`, `none` | *Can reach any website* / *Can reach only these websites, and everything under them: …* / *Never goes online* |
| `websites` | a list of websites, with `internet = "listed"` | the list |
| `connection` | `normal`, `tor`, `pihole`, `vpn` | *Connects through Tor…* / *…an ad blocker of its own* / *Has no internet until you give it your VPN’s file* |
| `airgapped` | `true`, `false` | *Never goes online: it was made without a connection*; only with `internet = "none"` |
| `copying-out` | `ask`, `block` | *Asks you before text is copied out* / *Never lets text be copied out* |
| `files` | `ask`, `block` | *Asks you before a file goes in or out* / *Never lets files in or out* |
| `erase-each-time` | `true`, `false` | *Erases its files each time it stops…* (it can then carry no files) |
| `unlock` | `touch-id-once`, `touch-id-every-time` | *Asks for Touch ID every time it opens* |

`apps.template` is `everyday`, `browser`, `developer`, `empty` or `passwords`; `apps.packages`
adds Alpine packages by name, `apps.kits` adds kits from SealedOff's list. `sealedoff check`
prints the exact sheet, so read it: it is what the person decides by.

## Changing one

Change the folder, raise `version` (three numbers, `1.0.0` to `1.1.0`), pack again, and compare:

```
sealedoff diff Wiki-1.0.0.sealedoff Wiki-1.1.0.sealedoff
```

It prints each field that changed with its old and new value, whether the sheet a person reads
changed, and whether the second is an update of the first: the same `id`, a higher `version`,
and both marked by the same maker's key. Keep the `id` for good: it is what makes a later file
the same Space. (SealedOff does not update a Space from a Space file yet: see the end.)

**Only the packed file is there?** `sealedoff unpack Old.sealedoff my-space` makes a maker's
folder of it again: `space.toml`, `files/`, and `card.json` (the card as it was packed). Change
it and pack it, with a password or without. The mark does not come along.

## Your mark

```
sealedoff key new -o maker.key                         # once; keep it secret, keep a copy
sealedoff pack my-space -o My.sealedoff --key-file maker.key
sealedoff verify My.sealedoff --key "$(sealedoff key show --key-file maker.key)"
```

A mark ties a Space file to your key, so that a newer file from the same key can be told from
anyone else's. `verify --key` exits 1 for a file that key did not mark, and for one that is not
marked at all. `sealedoff sign` marks a file that is already packed. The key can also be in the
variable `SEALEDOFF_MAKER_KEY`, for a build machine with no file to keep it in; other programs of
the same user can read it there. A file that asks a `secret`
question, brings programs or names `updates.address` must be marked; `check` says when.

With `[maker]` and `website = "example.org"` in the card the sheet says *This Space file says
it is from example.org. SealedOff has not checked.* Without it: *SealedOff can’t tell who made
this Space file. Anyone could have.* `sealedoff key website <your public key>` prints the file
to serve on that website, for the day SealedOff does check.

## When something is refused

Every refusal has a code, the place, the rule, and what to do. For a folder, all of them are
listed in one run, each with its line in `space.toml`:

```
space.toml:8: SF-202 colour
    There is no `colour` here. Did you mean `color`? The names here: format, id, version, name, …
space.toml:20: SF-209 asks.connection
    `connection` takes one of: normal, tor, pihole, vpn.
```

With `--json` each entry of `refused` has `code`, `part`, `at`, `file`, `line`, `rule`, `hint`,
`do` and `person_reads` (the sentence SealedOff shows a person who is given such a file).
`sealedoff explain SF-202` says the same about any code; `sealedoff explain` lists every code.

| Codes | What they are about | What to do |
|---|---|---|
| SF-1xx | the file itself: not a Space file, cut short, changed on its way, too large | get or pack the file again; a damaged file cannot be mended |
| SF-2xx | the card: a field, a word, a version, a request outside the list | fix `space.toml` at the line named, then `check` again |
| SF-3xx | the lock and the mark: a password needed or wrong, a mark that does not fit | give the password; sign again with the right key |
| SF-4xx | what it carries: a path that climbs out, too many entries, a part that is not as the card says | fix `files/`, pack again |
| SF-5xx | adding or saving it in SealedOff | what the sentence says |

- **A packed file is never edited by hand.** Its card names the size and SHA-256 of what it
  carries. Change the folder and pack again; without the folder, `sealedoff unpack` makes one.
- **A damaged or cut-short file cannot be mended** (SF-1xx, or SF-201 on a packed file): get it
  again, or pack it again from its folder.
- **A locked file** says SF-301 without its password and SF-302 with a wrong one. Nothing in it
  can be read without the password, the card included.
- **`check` on a folder and on the packed file** are both worth running: the first names lines,
  the second reads the file as SealedOff will.

## What only SealedOff can tell

`check` holds a card to the format. Whether a kit, a package or an app of that name exists is
known to SealedOff alone: a kit that is not in its list is refused when the file is added
(SF-502), and a package that does not exist fails when the Space's apps are built. A developer's
`file plan`, at the end, finds a wrong kit without adding anything.

## Trying it in SealedOff

A person double-clicks the file, drops it on SealedOff's window, or picks *From a Space file…*
in the New Space sheet. The sheet shows what `sealedoff check` printed. After *Add this Space*
its apps are fetched and built if that template was never built on this Mac (minutes, the first
time), and then *Open* opens what the card's `[[open]]` names.

## What SealedOff does not do yet

This guide comes with the tool, and the tool with SealedOff: this is true of the release they came in.

`sealedoff check` says so as a note when a card uses one of these.

- **A maker's programs** (`programs/`): such a file is refused as one for a newer SealedOff.
- **A `secret` question**: refused the same way, because no maker's website is checked yet.
- **Answers inside the Space**: a `website` answer goes into an address and what the Space may
  reach; other answers are asked for and kept with the Space, and nothing inside it reads them.
- **Who made it**: SealedOff checks no maker's website yet, so a mark changes nothing a person
  reads: the sheet says *SealedOff has not checked*, or that it can't tell who made it.
- **Updates**: a newer Space file is added as another Space; it does not update the one a
  person has.
- **The link** (`sealedoff link`) is made and read by the tool; the app does not open it yet.

## Without the app

**For developers, from SealedOff's source tree only** (the tool by itself does not have these), without
the app's window:

```
scripts/sealedoff-dev.sh --state /tmp/so file plan My.sealedoff --json   # what SealedOff would say and do; makes nothing
scripts/sealedoff-dev.sh --state /tmp/so file add My.sealedoff --answer server=desk.example.org
scripts/sealedoff-dev.sh --state /tmp/so file help                       # the rest
```
