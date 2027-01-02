# The Space file format

A Space file (`.sealedoff`) is a Space someone can save, send or make by hand: a **card** that says how the
Space looks and what it asks for, and, if it has them, its maker's **mark**, the maker's **programs**, a
**start-up script** and the Space's **files**. This page is the format, numbers **1** and **2**, in enough detail to write a reader or a writer from
it. To make one, use the tool:
[`crates/tool/GUIDE.md`](../crates/tool/GUIDE.md).

The code is [`crates/spacefile`](../crates/spacefile) (Apache-2.0). Where this page and the code differ, the code
is what SealedOff does, and the difference is a bug worth reporting. The strings of the format that carry the
product's name (the first line, the labels of the seal and the mark, how keys and links begin) are fixed.

**Format 2 is format 1 with a start-up script.** A file that has one is of format 2, and a file that has none is of
format 1, so that every SealedOff reads what it can. A writer never uses 2 for anything else, and a reader refuses it.

- [Rules for a reader](#rules-for-a-reader)
- [The file](#the-file): [head](#the-head), [body](#the-body)
- [The card](#the-card): [one spelling](#one-spelling), [fields](#fields), [words](#words), [websites and addresses](#websites-and-addresses)
- [Packed files](#packed-files)
- [The seal](#the-seal), when it has a password
- [The mark](#the-mark), when it has a maker's
- [A Space file in a link](#a-space-file-in-a-link)
- [Refusals](#refusals)
- [Test vectors](#test-vectors)

## Rules for a reader

1. **Refuse the whole file at the first thing that is not as written here.** Nothing is skipped, narrowed or
   repaired, and nothing read is used before all of it has checked out.
2. **Know a length before reading it**, and hold it to its limit.
3. **Compare the card with its own spelling** ([below](#one-spelling)).
4. **Never unpack where it matters.** SealedOff reads the card on the Mac, and unpacks files only in a VM with
   no network. A start-up script stays packed on the Mac. It is unpacked only in its Space, and only once its
   person let it run.

Numbers are little-endian unless this page says big-endian. `u8`, `u16`, `u64` are unsigned, `i64` is signed.
SHA-256 values in the card are 64 lower-case hex digits. *base64url* is RFC 4648's URL alphabet without `=`.

## The file

```text
first line   67 characters and a line feed   "SealedOff Space file. Open it with SealedOff: https://sealedoff.app\n"
magic        4 bytes                         "SOSF"
format       u16                             1, or 2 with a start-up script
lock         u8                              0 not locked, 1 locked with a password
  cost       u8        only when locked      1 standard, 2 strong
  salt       16 bytes  only when locked      random, fresh for every file
  check      32 bytes  only when locked      tells a wrong password from a damaged file
body         to the end of the file          the parts; when locked, sealed as one stream
```

### The head

Everything before the body is the head: 75 bytes when not locked, 124 when locked. A format of 0 is not a Space
file; a higher one is *made for a newer SealedOff*. Any other value of `lock` or `cost` refuses the file.

### The body

One part after another, to the end of the file (of the opened stream, when locked):

```text
kind     u8     1 card   2 mark   3 programs   4 files   6 start-up script (format 2)
length   u64    the bytes that follow
bytes
```

- The card is first, once, 1 byte to 64 KiB.
- The mark comes straight after it, or is not there: at most 4 KiB.
- Then exactly the parts the card lists, in its order: `programs`, `startup`, `files`, each at most once.
- Each of those has the length and the SHA-256 the card gives for it. The hash is of the bytes as they are in
  the body: packed, and opened if the file is locked.
- Nothing follows the last part. Kinds 5 and 7 to 31 are kept for later formats: a reader says the file is for a newer
  SealedOff. Any other kind, or a part out of its place, is damage.

## The card

UTF-8 JSON, at most 64 KiB, with every field below and no other.

### One spelling

A card is refused unless its bytes are exactly what a writer of this format would write for the same values. A
reader parses it, writes it again and compares. The spelling:

- One object, no spaces or line breaks between anything.
- Fields in the order of the tables below, at every level. `lang` and `lang.<tag>.questions` are the exceptions:
  their keys are sorted by their bytes.
- A field marked **always** is written even with its default value. An optional field that has no value, an
  empty list and an empty map are not written. There is no `null`.
- Numbers are plain decimal integers.
- In strings only these are escaped: `"` as `\"`, `\` as `\\`, and control characters as `\b`, `\t`, `\n`,
  `\f`, `\r` or `\u00xx` in lower case. `/` and everything outside ASCII are written as they are. (The rules for
  [words](#words) leave no control character to escape.)

The smallest kept card (377 bytes, on one line in the file):

```json
{"format":1,"contract":1,"id":"test.sealedoff.fixture","version":"1.0.0","name":"Fixture","about":"A Space file for the tests.","color":"violet","symbol":"flask","base":"alpine-3.24","needs":"0.4.0","apps":{"template":"empty"},"asks":{"internet":"none","connection":"normal","airgapped":false,"copying_out":"ask","files":"ask","erase_each_time":false,"unlock":"touch-id-once"}}
```

### Fields

| Field | | What it is |
| --- | --- | --- |
| `format` | always | `1`, or `2` exactly when there is a `startup`; the same as in the head |
| `contract` | always | `1`: what a maker's program may count on inside a Space. Not written down yet, as SealedOff refuses a file with programs for now |
| `id` | always | 3 to 64 of `a-z`, `0-9`, `.` and `-`, beginning and ending with a letter or digit. The maker's, kept for good |
| `version` | always | `1.2.0` or `1.2.0-rc.1`: three numbers of at most 6 digits, no leading zeros; a pre-release of at most 4 parts of 1 to 16 letters, digits and hyphens. Ordered as SemVer orders them |
| `name` | always | The Space's name, a [name](#words) of at most 40 characters |
| `about` | | One line, at most 120 characters |
| `color` | | `blue`, `teal`, `magenta`, `amber`, `green`, `violet`, `graphite` |
| `symbol` | | `briefcase`, `house`, `bank`, `code`, `flask`, `spark`, `heart`, `school`, `cart`, `people`, `travel`, `globe`, `games`, `leaf`, `book`, `camera` |
| `maker` | | `{"website": …}`: the [website](#websites-and-addresses) whose key the mark is said to be. A claim, until checked |
| `base` | always | `alpine-3.24` |
| `needs` | always | The oldest SealedOff that can add it: a version with no pre-release, `0.4.0` or later |
| `apps` | always | [What is installed](#apps-open-and-programs) |
| `open` | | [What opens](#apps-open-and-programs), at most 8 |
| `programs` | | [The maker's programs](#apps-open-and-programs). There exactly when a `programs` part is; only in a marked file |
| `asks` | always | [What it asks for](#asks) |
| `questions` | | [What it asks the person](#questions), at most 12 |
| `start` | | `{"github": "owner/name"}`: a project a kit is started for |
| `updates` | | `{"address": …}`: where a newer file is; a fixed address (no answers in it), only in a marked file |
| `lang` | | The card's words in other languages: `{"<tag>": {"name", "about", "questions": {"<id>": {"label", "help"}}}}`, every field optional, at most 40 tags such as `de`, `pt-BR`, `zh-Hans`. The same rules for words |
| `parts` | | [The parts that follow](#parts) |

#### Asks

The one list of what a Space file may ask for. Every field but `websites` is written always. **A field that is not
here, or a value that is not here, refuses the file**: nothing is narrowed to something allowed.

| Field | Values (the default first) |
| --- | --- |
| `internet` | `any`, `listed`, `none` |
| `websites` | At most 32 websites, none twice. Only with `internet` `listed` |
| `connection` | `normal`, `tor`, `pihole`, `vpn`. Not `none` internet with anything but `normal` |
| `airgapped` | `false`, `true`. `true` only with `internet` `none` and `connection` `normal` |
| `copying_out` | `ask`, `block` |
| `files` | `ask`, `block` |
| `erase_each_time` | `false`, `true`. `true` only without a `files` part |
| `unlock` | `touch-id-once`, `touch-id-every-time` |

#### Apps, open and programs

| Field | | What it is |
| --- | --- | --- |
| `apps.template` | always | `everyday`, `browser`, `developer`, `empty` or `passwords` |
| `apps.packages` | | At most 24 Alpine package names, none twice: 1 to 64 of `a-z`, `0-9`, `+._-`, beginning with a letter or digit |
| `apps.kits` | | At most 8 ids of SealedOff's kits, none twice: 1 to 32 of `a-z`, `0-9`, `-` |
| `open[].app` | always | An installed app's id: 1 to 96 of letters, digits, `._-`, beginning with a letter or digit |
| `open[].address` | | An [address](#websites-and-addresses). A website written in it is one the Space may reach; the answers in it are to questions of the kind `website`; not with `internet` `none` |
| `open[].window` | always | `tabs`, or `app` (a window of its own, only with an address) |
| `programs.first_start`, `.check`, `.after_update` | | A [program path](#websites-and-addresses) |
| `programs.open[].name` | always | A name of at most 40 characters, none twice; at most 8 entries |
| `programs.open[].run` | always | A program path, never a command line |
| `programs.open[].icon` | | A program path |
| `programs.open[].terminal` | always | `false`, `true` |
| `startup` | | The [start-up script](#the-start-up-script). There exactly when a `startup` part is |
| `startup.names` | | At most 16 [websites' names](#websites-and-addresses), none twice, none under or over one in `asks.websites`. In the Space they mean the Space itself |

#### Questions

| Field | | What it is |
| --- | --- | --- |
| `id` | always | 1 to 32 of `a-z`, `0-9`, `-`, beginning with a letter; none twice |
| `kind` | always | `text`, `choice`, `yes-no`, `website`, `secret`. `secret` only in a marked file |
| `label` | always | At most 80 characters |
| `help` | | At most 160 characters |
| `default` | | An answer this question would take. Never for a `secret` |
| `choices` | | 2 to 12 of at most 40 characters, none twice; for `choice` and no other kind |
| `optional` | always | `false`, `true` |

An answer is one line of at most 256 characters: plain [words](#words) for `text`, one of the choices, `yes` or `no`, a
website's name, or, for a `secret`, anything without control characters.

#### Parts

| Field | | What it is |
| --- | --- | --- |
| `kind` | always | `programs`, `startup` or `files`, in that order |
| `size` | always | Its bytes in the body: 1 to 512 MiB for programs, 1 to 16 MiB for a start-up script, 1 to 8 GiB for files |
| `sha256` | always | Of those bytes |
| `entries` | always | How many folders, files and links it unpacks to: at most 20,000 and 524,288 |
| `bytes` | always | How many bytes its files and its links' targets come to, unpacked: the same most as `size` |

### Words

`name`, `about`, labels, help, choices and text answers are put in front of a person, so they are **plain text**:

- One line, not empty, no space at either end, no two spaces together, no space but U+0020.
- In Unicode NFC. Lengths count what a person sees (extended grapheme clusters), and code points come to no more
  than five times the limit.
- No control character, nothing invisible, nothing that changes direction, no private-use or unassigned end-of-plane
  character; joiners and variation selectors only where they do something. The exact set is `sneaky` and `idle` in
  [`words.rs`](../crates/spacefile/src/words.rs).
- No `://`, no `www.`, and nothing that reads *sealedoff* when case, width, spaces, `-`, `_` and `.` are ignored.
- A **name** is also none of SealedOff's own things, compared the same way: vault, incognito, mac, yourmac, thismac,
  yourspaces, settings, advanced, touchid, masterpassword, recoverykey.

### Websites and addresses

A **website** is a name of at most 253 characters: two labels or more of 1 to 63 of `a-z`, `0-9` and `-`, none
beginning or ending with `-` or beginning `xn--`, the last not all digits, and more than a whole public ending
(`co.uk` is refused, `acme.co.uk` is a website). The endings are
[`endings.txt`](../crates/spacefile/src/endings.txt), from the Public Suffix List. No port, no path.

An **address** is at most 512 characters: `https://`, then a website or one `{answer}`, then nothing or a path that
begins `/` and is made of letters, digits, `/-._~` and `{answer}`s, where `answer` is a question's id. No port,
login, query or fragment.

A **program path** is at most 255 characters: relative, its parts of letters, digits, `._-+`, none empty, `.` or `..`.

### The start-up script

The part `startup` is a folder whose file `run`, which must be executable, SealedOff runs **as root** in the Space each
time it starts, before its apps open. It arrives off: the person is asked once the Space is added, and it runs only after
a yes for that very part. It may hold a file `check`, which a developer's tool runs as the Space's ordinary user, and a file
`names`, from which the maker's tool takes `startup.names`.

It needs no mark. Anybody can make a mark and SealedOff checks nobody's yet, so a mark would say nothing about a
script; the person's yes is what stands before it.

The names in `startup.names` are never looked up for the Space and nothing goes out to them, from the moment it is added and
whether the script runs or not. The script makes them mean the Space, and an `open` address may use them with any
`internet`. A Space that erases its files each time has no start-up script.

## Packed files

A `programs` or `files` part is a raw deflate stream (RFC 1951, no zlib or gzip wrapper) of:

```text
magic    6 bytes   "SOFA1\n"
entries            one after another
end      u8        0
```

An entry:

```text
what     u8        1 folder   2 file   3 link
mode     u16       permission bits, 0 to 0o777 and no other bit
time     i64       modified, seconds since 1970-01-01 UTC
length   u16       of the path, 1 to 1024
path               UTF-8
size     u64       file and link only: of what follows
bytes              a file's bytes, or a link's target (1 to 4096 bytes, no zero byte)
```

- A **path** is relative, its parts joined by `/`: none empty, `.` or `..`, each at most 255 bytes, at most 64 of
  them, no control character.
- A **folder comes before what is in it**, and no path is there twice.
- `programs` and `startup` hold folders and files, no links. `startup` has at most 256 entries.
- There are as many entries as the card's `entries`, and file sizes and link lengths add up to its `bytes`. The
  stream ends at the end entry, and the part ends where the stream does.

**Unpacking** makes every entry anew under the folder it was given, opening each folder on the way without following
a link (`O_NOFOLLOW`) and each file with `O_CREAT | O_EXCL`. A path that passes through a link, or through something
that is not a folder, refuses the part. A link is made as it is and never followed. Files keep their mode and time;
programs become `0555` (folders, and files with any bit that lets them run) and `0444` (the rest). On a refusal the whole folder is
thrown away.

**Packing** walks each folder in the order of its names' bytes, a folder's contents straight after it. The maker's
tool writes the same bytes for the same folder on any computer: time 0, mode `0755` for folders and for files with any bit
that lets them run, `0644` for the rest, deflate at level 6 as `flate2` 1 writes it. Another deflate gives other bytes, and so
another hash in the card; both are valid. A Space being saved keeps its files' own modes and times, and leaves out
sockets, pipes, devices and names that are not text.

## The seal

With a password, everything after the head is sealed as one stream. The head itself is in the clear.

1. **The password's one spelling.** U+00A0, U+1680, U+2000 to U+200A, U+202F, U+205F and U+3000 become a space; then
   Unicode NFKC; then UTF-8. Nothing is trimmed.
2. **Stretch.** `s` = Argon2id version 0x13, 1 lane, 32 bytes out, over that and the head's `salt`:

   | `cost` | Memory | Passes |
   | --- | --- | --- |
   | 1, *standard* | 256 MiB | 4 |
   | 2, *strong* | 1 GiB | 4 |

3. **Two values** from HKDF-SHA256 with `salt` as its salt and `s` as its input, 32 bytes each:
   `check` with the info `SealedOff Space file v1: check`, and the key with `SealedOff Space file v1: body`.
   `check` is compared with the head's, in constant time: if it differs the password is wrong.
4. **The body in pieces.** The body is cut into pieces of 65,536 bytes; the last is 0 to 65,536 bytes (0 only for an
   empty body). Piece `i`, from 0, is AES-256-GCM:
   - nonce: `SOSF`, then `i` as a big-endian `u64`;
   - additional data: the head's 124 bytes, then `i` as a big-endian `u64`, then one byte, 1 for the last piece and
     0 for any other;
   - written as its ciphertext, then its 16-byte tag.

A piece is the last when the file ends after it. So a piece moved, dropped, cut off or taken from another file does
not open. Nothing of a piece is used before its tag has checked out.

## The mark

A maker's Ed25519 signature: who made it, never whether it is good. At most 4 KiB of JSON in one spelling, as the
card's:

```json
{"key":"sealedoff-maker-v1:…","signature":"…","hand_overs":[{"key":"sealedoff-maker-v1:…","signature":"…"}]}
```

`key` is `sealedoff-maker-v1:` and the 32-byte public key in base64url; `signature` is 64 bytes in base64url;
`hand_overs`, at most 8, is left out when empty.

- **The signature is over** `SealedOff Space file mark v1`, a zero byte, the format's number as a `u16`, and the
  card's exact bytes. The card names every other part's hash, so this covers the file.
- **A hand-over** is an old key's statement that a new one takes over for this Space file. Oldest first: each is
  signed by its own `key`, over `SealedOff Space file key handed on v1`, a zero byte, the card's `id`, a zero byte,
  and the 32 bytes of the next key (the next hand-over's, and for the last the mark's own). No key is in the chain
  twice.
- **Verification is strict**: no key of small order, one form of each signature (`verify_strict` in
  `ed25519-dalek`).

A maker says which keys are theirs at `https://<website>/.well-known/sealedoff-maker.json`: `{"keys": […],
"retired": […]}`, at most 16 of each and 16 KiB. **SealedOff does not check it yet**; the tool does when it is handed the file
(`sealedoff verify --website-file`).

As text, a secret key is `sealedoff-maker-key-v1:` and the 32-byte seed in base64url, and a hand-over is
`sealedoff-hand-over-v1:<old key>:<signature>`, both in base64url.

## A Space file in a link

A Space file with no programs and no files can be a link: `https://sealedoff.app/add#z1.` (or `sealedoff://add#z1.`),
then the whole file, deflated (raw), in base64url. At most 4,096 characters, and it opens to no more than a card, a
mark and a head hold. What it opens to is read as any other Space file. SealedOff does not open such a link by itself
yet; the tool makes and reads them.

## Refusals

Every refusal has a code; `sealedoff explain SF-210` says the rule and what to do. A reader that gives the same codes
can be held to the kept files below.

| Codes | About |
| --- | --- |
| **SF-1xx** | **The file** |
| SF-101 | A Space file begins with its first line of text and the letters SOSF. |
| SF-102 | A Space file ends exactly where its last part ends. |
| SF-103 | This SealedOff reads Space files of formats 1 and 2. The head and the card name the same one. |
| SF-104 | Every part is as long as the card says and has the hash the card names. |
| SF-105 | A Space file holds only parts this SealedOff understands; none is ever skipped. |
| SF-106 | A card is at most 64 KiB, the maker's programs 512 MiB, a start-up script 16 MiB, a Space's files 8 GiB. |
| SF-107 | A Space file is one ordinary file. |
| SF-108 | The card comes first, then the mark, the programs, the start-up script, the files: each once, in that order, and nothing after. |
| **SF-2xx** | **The card** |
| SF-201 | The card is JSON in the one form the tool writes: no field twice, none unknown, nothing between. |
| SF-202 | Every field of the card is one this format knows, of the kind it should be. |
| SF-203 | Every text and every list in a card has a length it may not pass. |
| SF-204 | A Space file's words are plain text: no hidden or direction-changing characters, no line breaks, no links, never SealedOff's own names. |
| SF-205 | An id is 3 to 64 of a-z, 0-9, dot and hyphen, and begins and ends with a letter or a digit. |
| SF-206 | A version is three numbers with dots, as 1.2.0, optionally with a pre-release as 1.2.0-rc.1. |
| SF-207 | A colour is one of seven (red is Incognito's) and a symbol one of sixteen (the key and the laptop are SealedOff's). |
| SF-208 | A website's name has two parts or more, is not a whole ending such as com or co.uk, is plain lower-case ASCII without xn--, and has no port. |
| SF-209 | A Space file asks only from the one list: internet, websites, connection, airgapped, copying-out, files, erase-each-time, unlock. |
| SF-210 | What a Space file asks for fits together: websites only with internet = "listed", airgapped only with no internet. |
| SF-211 | An app is an Alpine package's name; a Space file names at most 24. |
| SF-212 | A kit is named by its id in SealedOff's list; a Space file names at most 8. |
| SF-213 | A Space file starts from one of SealedOff's stock templates: everyday, browser, developer, empty or passwords. |
| SF-214 | A question has an id of its own, a kind (text, choice, yes-no, website, secret) and a label; a choice has 2 to 12 choices; a Space file asks at most 12. |
| SF-215 | What opens names an app and, if it has an address, one that begins https:// and is made of fixed text and website answers. |
| SF-216 | A card that names programs comes with the programs, and every program it names is a file among them. |
| SF-217 | Only a marked Space file brings programs or asks a secret. |
| SF-218 | This SealedOff runs programs under contract 1, on the base alpine-3.24. |
| SF-219 | Words in another language are under a language tag such as de or pt-BR, and follow the rules of the words they stand for. |
| SF-220 | The card lists its parts: programs, the start-up script, files, each once and in that order, with its size, hash, entries and bytes. |
| SF-221 | A GitHub project is owner/name in GitHub's own characters. |
| SF-222 | A Space file says the oldest SealedOff that can add it; this SealedOff is older. (Kept for this and not given: SealedOff says SF-103.) |
| SF-223 | A start-up script comes with what the card says of it: at most 16 websites' names, each once, none that the Space file asks to reach. It has a file `run` that can be run. |
| **SF-3xx** | **The seal and the mark** |
| SF-301 | A locked Space file opens only with its own password. |
| SF-302 | The password must be the one the Space file was locked with. |
| SF-303 | A password's cost is one of a short list of named costs. |
| SF-304 | Every piece of a locked Space file is whole, in its place, and from this file. |
| SF-311 | A mark fits the card it was made over and the key it names. |
| SF-312 | A mark is a key, a signature and at most 8 hand-overs, in the form the tool writes. |
| SF-313 | A key that takes over from another carries the old key's own statement saying so. |
| **SF-4xx** | **What is packed** |
| SF-401 | Packed files are a stream the tool writes: a known beginning, whole entries, an end. |
| SF-402 | A packed path stays inside its folder: not absolute, no `..`, no empty part. |
| SF-403 | Packed files are plain files and folders (and links, among a Space's files): no devices, no pipes, no sockets. A maker's programs and a start-up script have no links either. |
| SF-404 | Packed files are as many as the card says, and no more than the format allows. |
| SF-405 | Packed files are as large as each entry says and as the card says in all. |
| SF-406 | A packed path is at most 1024 bytes, each part at most 255, 64 folders deep. |
| SF-407 | Each packed path is there once, inside folders that came before it, and never through a link. |
| SF-408 | A packed file's name is text (UTF-8) without control characters. |
| **SF-5xx** | **This Mac (not the file)** |
| SF-501 | Every app a Space file names is one this SealedOff can get. |
| SF-502 | Every kit a Space file names is in this SealedOff's list. |
| SF-503 | Adding a Space file needs room for the file's size, its files unpacked and a build. |
| SF-504 | No Space file is added while SealedOff's own records are not trusted. |
| SF-505 | A Space file is read to its end, and what is made of it is written to its end. |
| SF-506 | A Space file stays the same from its first check to the end of adding it. |
| SF-507 | Nothing is added before SealedOff's terms are agreed. |
| SF-508 | A Mac keeps at most 64 templates. |
| SF-509 | A Mac, a throwaway, a persona, the Vault, a template being set up and a Space whose template holds data are not saved as a Space file. |

## Test vectors

| Where | What |
| --- | --- |
| [`tests/corpus/v1/good`](../crates/spacefile/tests/corpus/v1/good) | 8 Space files every reader of format 1 must read: a card alone, with files, with programs, marked, marked with a hand-over, locked |
| [`tests/corpus/v1/bad`](../crates/spacefile/tests/corpus/v1/bad) | 120 of the 129 that must be refused; the larger ones are kept by hash alone |
| [`tests/corpus/v2`](../crates/spacefile/tests/corpus/v2) | The same for format 2: 3 that every reader of it must read, and 16 that must be refused |
| [`tests/corpus/v1/expected.json`](../crates/spacefile/tests/corpus/v1/expected.json) | For each: `ok` or its code, whether it is found out on reading (`read`) or only on unpacking (`unpack`), its size and SHA-256 |
| [`tests/kat`](../crates/spacefile/tests/kat) | Known answers for the stretch, the check and key, a sealed body and a mark, and the hash of a known folder packed |

The locked ones open with the password `test password for Space files`. The kept set is never written over: a later
SealedOff must still read every good one and refuse every bad one with the same code. A change that an older reader
would misread takes a new format number.

[← docs](README.md)
