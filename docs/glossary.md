# Glossary

The project's own words. The app uses the plain ones; the code uses both. How each is said in other
languages is in [`words/lang/GLOSSARY.md`](../words/lang/GLOSSARY.md).

| Word | What it is | In older records |
| --- | --- | --- |
| **Space** | A sealed area with a name, colour, symbol, apps and files of its own: one Linux VM | compartment, qube |
| **Mac Space** | A Space that is a whole Mac in one window: one macOS VM | |
| **airgapped** | Said of a Space that never has a network device, chosen when it is made and never changed | |
| **Vault** | The airgapped Space for passwords (KeePassXC) that the first run makes | |
| **Incognito** | The Space for links and files you don't trust; it forgets everything when it closes | Risky |
| **throwaway** | A numbered Space for one job that starts like Incognito, is gone with its last window, and leaves no record | disposable |
| **forgets** | Said of a Space whose files are erased each time it stops (*Erase its files each time it stops*) | disposable, *Forget everything when closed* |
| **persona**, **Social** | One side of you online, as a Space of the kind *Social* | |
| **kind**, **purpose** | What a new Space is for (Work, Money, Coding…). It fills in what the Space starts with | |
| **preset** | One of four sets of settings a new Space starts with: Everyday, Ask first, Locked down, No internet | *level*, *protection level*: Relaxed, Standard, Strict, Offline |
| **settings** | What a Space may do, each changed by itself, in its sealed record | level |
| **template** | A set of apps Spaces are built on. *Stock* ones come with SealedOff | system, *Light* |
| **template that holds data**, **set-up** | A template with a whole copy of a Space's files in it; the VM it is prepared in | |
| **kit** | A ready set of apps and tools added to one Space in one step | |
| **tool** | A package without a window, such as a command or a library. It belongs to a template | |
| **service** | What a Space runs in the background: Docker or PostgreSQL | |
| **start-up script** | A folder whose file `run` is run as root in a Space each time it starts, before its apps open, if the Space's owner let it. Its **check** is a file `check` that is run as the ordinary user, to see that what the script set up works | init, boot script |
| **a name of its own** | A website's name that a start-up script makes mean its Space. The firewall never looks it up or lets out to it for that Space | |
| **base** | The signed Alpine image every template is built on | |
| **root**, **home** | A Space's two disks: the system, thrown away at every start, and its files, kept | |
| **builder** | The VM a template is built in | |
| **appliance** | A small VM with no windows between a Space and the internet: a firewall, Pi-hole, Tor or a VPN | net qube, gateway, relay |
| **firewall** | What decides where every Space may connect to. There is one; its rules belong to a Space or to every Space | policy, ACL |
| **exact rule** | A rule for a place (website, address, range or anywhere) and its ports | |
| **a stronger wall** | A small VM of its own in front of a Space that enforces its rules, in place of a process on the Mac | |
| **capture** | What a Space sends and gets, kept because the user asked for it, for a time | sniff, trace |
| **path**, **chain** | A Space's appliances in order | |
| **gate** | What holds a Space's traffic back until every network check has passed | |
| **broker** | The network stack in the engine (and in appliances) that ends a VM's connections and makes them again | |
| **crossing** | Anything that moves between Spaces, or between a Space and the Mac | |
| **the feed**, **activity**, **Audit log** | What SealedOff did for you today; the same, kept and sealed | |
| **activity** (under a page's heading) | What SealedOff is making now: a line of **jobs** | |
| **start**, **stop**, **restart** | What a person does with a Space. Stopping seals it | open and lock; *Lock all* is *Stop all* |
| **pause**, **resume** | Keep a Space's apps as they are, sealed on the disk; bring them back, once. In the code a paused Space is put `aside`; `paused` there is one that forgets, hidden behind the Mac's lock with its key in memory | suspend, hibernate, freeze |
| **lock** | What happens by itself: a stopped Space's key is gone from memory. In the code, `lock` is the stop | |
| **with SealedOff**, **Touch ID every time**, **its own password** | The three ways a Space opens | |
| **Touch ID period** | How long a finger opens a Space after its own password was typed | |
| **master password** | Opens every Space but those with their own password, when Touch ID can't | master passphrase |
| **recovery key** | Nine groups of four characters that do the same | |
| **keyring** | The record that holds what the master password and the recovery key open | |
| **sealed record**, **the sealed root** | A record with a check under a key only the Secure Enclave computes; the one record that lists them all | |
| **safest** | What a Space becomes when its record can't be trusted: Locked down, no internet, Touch ID every time | |
| **wrap** | A key encrypted for another key | |
| **Space file**, **card**, **part**, **mark**, **maker** | A Space as one file; its description; what follows it; its maker's signature; who made it ([format](space-file-format.md)) | |
| **hand over** | Give a plugged-in device to a Space. In a Space file: an old maker's key naming a new one | |
| **assistant** | A program on the Mac, such as Claude Code, that works SealedOff through `sealedoff-ask` | |
| **Advanced** | The switch that shows technical detail everywhere | |
| **journey** | A test that clicks through the Mac app on real VMs. They are kept with the app; the engine has commands for them (`crates/host/src/journeys/`) | |
| **the app** | SealedOff for Mac: the program around the engine that shows the main window. Not open source | |
| **the gate** | `scripts/ci.sh`: everything that must pass before a commit. Not the network's gate, above | |
| **agent**, **compositor** | SealedOff's two programs inside a Space: one runs it, one draws its windows | |
| **the engine** | What decides and keeps everything: the program this repository makes, and the library at its heart (`crates/engine`) | `sealedoffd` |
| **the maintainer** | Who decides what the product does | the owner |
| **owner** (of a Space, a device, a password) | The person using SealedOff | |

## Requirement IDs

Two letters and a number, such as `SP-2`, name a row in the [requirements](spec/requirements.md).

| | | | |
| --- | --- | --- | --- |
| **AP** apps and windows | **AS** assistants | **AU** the microphone | **DV** devices |
| **JB** jobs | **KT** kits | **LA** languages | **LG** terms |
| **LK** look | **ME** memory | **MO** what's running | **MS** Mac Spaces |
| **NW** network | **OB** first run | **PO** crossings | **SE** keys and locking |
| **SF** Space files | **SO** Social | **SP** Spaces | **TP** templates |
| **UP** updates | **UX** everyday | **VM** isolation | **L** a [known limit](security-model.md#known-limits) |

Codes some comments still use, from the project's first weeks:

| Code | Meaning |
| --- | --- |
| **PL-1** | Portable crates reach the platform only through traits, and build for Linux |
| **PL-2** | An encrypted disk has one format on every platform |
| **G1** | The check that an escape from one VM process reads no other Space's disk (`scripts/g1-escape-test.sh`) |

`SF-1xx` to `SF-5xx` with three digits and `AS-…` with three digits are refusal codes a person can look up
(`sealedoff explain`, `sealedoff-ask explain`), not requirements.

[← docs](README.md)
