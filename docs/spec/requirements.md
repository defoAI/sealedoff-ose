# Requirements

What SealedOff must do, one row each, as built. The IDs are cited by the code and the
tests, and are never given again to something else; a gap in the numbers is a
requirement that was dropped or is not built. Rows about a screen say what the Mac app
shows, whose source is not here.

## Spaces

| ID | Requirement |
| --- | --- |
| SP-1 | Create a Space in two steps, the basics and what's inside, with a preview of its window frame beside both; or from a Space file (SF-9) |
| SP-2 | Start, stop, restart and delete a Space. Stop seals it: its VM stopped, its key dropped, a snapshot taken; one that forgets ends. Stop asks only where an app is open, a container runs, a database is in use or the Space forgets, says what is lost and offers *Pause instead*; it ends a Space from any state, by itself after 8 seconds (10 with Docker or PostgreSQL in it), or at once with *Stop now*, there from 3. Restart boots it from a fresh root with its home kept and no second Touch ID, the key never leaving the engine. Delete works once its name is typed, and destroys its disk, its appliances' disks, its VPN file and its keys |
| SP-2 (where) | Where Start and Stop are: opening something in a Space starts it; each Space's status in the sidebar is a button: a press starts a stopped one, and offers *Pause*, *Resume* and *Stop…* for another; *Pause* and *Resume* are on every card and page that can have them, the other buttons with Advanced; *Stop all…* is always there and asks once, and ⌥⌘. stops everything unasked while SealedOff or a Space's window is in front |
| SP-3 | *Erase its files each time {name} stops*: its home is made at every start under a key held only in memory and deleted when its last window closes; Incognito has it on |
| SP-4 | Change each of a Space's settings on its own while it runs; network rules and crossings follow at once and so does sound; a network device, and a Mac Space's sound, wait for the next start |
| SP-5 | Snapshots at every lock and on request, retention per Space (default every one for 24 h, 7 daily, 4 weekly), pin, restore that keeps the present first |
| SP-9 | A Space's own page opens on Now: its open windows, network and CPU, live, and no setting; Settings holds General (its look, Keep running, erasing, earlier copies, today, Delete), Apps and Protection (Right now, then every setting), and Details with Advanced. *Remove apps* takes an app out of this Space at once, with Undo |
| SP-10 | Throwaways: an app, a file from a Space or a link in a new numbered Space that starts like Incognito and is gone when its last window closes or the app quits; paused, not ended, by a lock; nothing about it recorded |
| SP-11 | Anything that forgets is drawn dashed: window frame, tag, tile, card, pill |
| SP-12 | Keep running (Advanced, a Space that opens with SealedOff and keeps its files): it starts when SealedOff starts, after one Touch ID; SealedOff opens at login and closing its window only hides it while one does (its icon is in the menu bar whenever it runs, UX-5); the Mac does not idle-sleep under it on power; a VM of it that ends unasked starts again, three times in ten minutes at most; Quit asks first, except at logout, restart or shut down |
| SP-13 | Clone a Space, from its card, its page, *New Space* or the search: *Everything* copies its files, sign-ins and settings into a new Space under a key of its own, after the engine has asked; *Apps only* brings its apps and settings and an empty home. A running Space is cloned as it is now, for which it closes and starts again before the copy is made, or as it was when it last stopped, for which it stays open. A clone is never protected less than its Space, and gets no *Always allow*, no VPN file, no password, no device and no leave to use the microphone. An airgapped Space's clone is airgapped. Not for a Space that forgets, a persona or a Mac Space; one with a password of its own only without its files |
| SP-15 | **Pause** keeps a Space as it is, apps and unsaved work too, sealed on the Mac's disk under the Space's own key, gives its memory back and drops its key; **Resume**, or a press on any of its apps, asks what opening it asks and carries on, also after SealedOff was quit or the Mac restarted. A paused Space says who can resume it. A pause is used once; one that can't be used (macOS was updated) starts the Space fresh with its saved files, says so and offers the apps it had open. Not enough room is said before anything changes. A Space that forgets and a Mac Space have no Pause, and say why. While any Space runs, Quit offers *Pause and quit* and *Stop and quit* |

## Apps and windows

| ID | Requirement |
| --- | --- |
| AP-1 | Each app window in a Space is its own native Mac window (shared-memory display) |
| AP-2 | Every window carries a frame and tag in its Space's colour, drawn by the Mac; a Space cannot draw or fake it |
| AP-3 | Keyboard: any layout of the Mac's, one its owner made included, and its own input methods, composing beside the cursor; text composed goes only to the Space whose window has the keyboard, and never in a password field. A layout that can't be matched is said on the Space's windows. Pointer, scroll and pinch, Retina scaling |
| AP-4 | Apps from the repository's catalog (Alpine packages and AppStream), installed once into a template, turned on per Space; no package manager in sight. A kit may bring tools that open in a terminal. *Add an app to {Space}*, from the + on its card or its page, is one window to find and add one; the app is first in the Space at once, with its progress on its icon |
| AP-5 | Sound out per Space, with its own switch and volume, on in every new Space but an airgapped one, which has no sound device. It changes at once, on the Mac, and the Space is not told. A Space that can be heard shows a speaker on its windows and in the panel; when headphones go, open Spaces go quiet until their owner presses *Play on speakers* |
| AP-6 | Each app of each Space is an app of its own in the Dock and ⌘Tab while it is open, named *app – Space*, its icon on its Space's colour |
| AP-9 | Files in every Space: its home in a window of its own, framed like any of its windows. A home has Documents, Downloads, Pictures, Music, Videos and Desktop before its first app opens, under these names in every language, and a list that tells its apps where they are; a folder that was deleted is made again the next time the Space runs, and a list the user changed is kept. A saved Space file holds them only if the Space has run |
| AP-10 | Opening an app animates its icon, and nothing else on the page, from the click until its first window has drawn on the Mac (a ring in the Space's colour following the engine's stages: unlocking, starting, opening), wherever it was opened from; an app already open comes to the front; one app icon in every view |
| AP-14 | A running Space's card shows what is open in it, up to three windows, and clicking one brings the Space's windows forward; a paused Space's shows nothing from inside, only how it was left and who can resume it; a stopped Space's card shows nothing from inside unless its owner lets it remember (off to start with, and never for a Space that forgets, has no internet or goes out through Tor or a VPN); *Hide details* names every item by its app alone. The card always has the +, and an app that is open or on its way is never behind *+N* while there is room |

## The microphone

| ID | Requirement |
| --- | --- |
| AU-1 | A Space hears the microphone only after its owner's yes in the panel the Mac draws, each time; until then, and when blocked or muted, it gets silence made on the Mac |
| AU-2 | *Microphone* is a setting of the Space on its sealed record: *Ask me* or *Block*, never a standing yes; an airgapped Space, a throwaway and a Mac Space never have one |
| AU-3 | One Space listens at a time; while it does, its windows, the menu bar icon and the panel say so, drawn by the Mac; its windows and the panel have a way to stop it |
| AU-4 | Listening ends at *Stop*, when the Space's apps let go, at *Block*, when the Space stops or pauses, when the Mac locks, sleeps or changes user, and when SealedOff quits; it does not begin again without a yes, but for one reconnection within 5 seconds |
| AU-5 | On speakers, other Spaces are silent while one listens, unless its owner keeps them playing. What the Mac's own apps play is not SealedOff's to silence |
| AU-6 | One microphone for all Spaces, chosen on the Mac; when it goes away while in use, its owner is muted, never moved to another one unasked |
| AU-7 | A Space sees one speaker and one microphone with fixed names, and is not told what the Mac has or chose, nor that it is muted or refused; that it hears silence, an app can work out |
| AU-8 | Sound crosses as plain samples in one fixed format, bounded and checked; nothing heard or played is stored or logged |
| AU-9 | That a Space listened, for how many minutes, and that a blocked one tried (once an hour at most) are lines in the feed and the Audit log; never the app, the microphone or the content |

## Templates

| ID | Requirement |
| --- | --- |
| TP-1 | Stock templates Everyday, Browser only, Developer, Empty and Passwords. A Space starts on Everyday unless another is chosen; a persona on Browser only, the Vault on Passwords |
| TP-2 | A Templates page with a card per template, and a template's own page with its apps, its Spaces and its store |
| TP-3 | Duplicate a template instantly, sharing its image until one changes |
| TP-4 | New template from a stock template, with a name, colour and symbol |
| TP-5 | Change a Space's template; its files and settings stay, and apps the new template has stay on |
| TP-6 | Install or remove apps in a template, naming the Spaces affected first; asked while it is busy, the change waits its turn |
| TP-7 | Undo a template's last change, its data with it |
| TP-8 | Templates in use update daily, when the Mac is on power and left alone, or after three days without such a moment, keeping added apps; a template that comes into use with old apps is updated as its Space is made, without making it wait; without the internet the update waits, and that is not a failure |
| TP-9 | Save a Space's apps as a template, or the whole Space, its data included (TP-24) |
| TP-10 | Rename (name, colour, symbol) and delete templates; deleting moves its Spaces to a chosen template |
| TP-11 | Reset a stock template to stock |
| TP-13 | Template cards have the Space card's parts: tile, Stock or Yours, name, line, state, apps, link across, one main action, More |
| TP-14 | Every template has a colour and a symbol |
| TP-15 | "Built on" and "Used by" link Spaces and templates both ways |
| TP-16 | A template's page shows its apps against its Spaces, a switch per Space; an app on its way, then the newest, is in the first row |
| TP-17 | All · Stock · Yours filter; one template to start with (Everyday), the others under New template → Start from until used |
| TP-18 | A template can hold a Space's data: every Space started from it begins with a whole copy of it, under its own key |
| TP-19 | A template is set up in one page (its tools, then its apps opened and made one's own) that can be left and continued, and changes nothing until it is saved |
| TP-20 | Saving says that new Spaces start with a copy of the tools and data, sign-ins included |
| TP-21 | A template's data reaches only Spaces started from it |
| TP-22 | A Space is started from such a template with a name and Return, from its page or the search at the top; a GitHub project can be fetched when Claude Code first opens |
| TP-23 | A changed template's tools reach its Spaces at their next start; its data reaches new Spaces only; both are said before saving |
| TP-24 | A Space's page saves it as a template, data included, except for the kinds of Space that must keep things in |
| TP-25 | A template's data that is not what was saved starts no Space |
| TP-26 | In a Space from such a template, how an assistant asks before acting comes from its owner's own set-up; SealedOff neither sets nor changes it |

## Updates

Built for the apps in Spaces and for SealedOff itself. Not built: the Mac checking every package itself,
and updates through Tor (UP-21, UP-22, UP-24, UP-25).

| ID | Requirement |
| --- | --- |
| UP-3 | An **Updates** page reached from the sidebar and the Mac's app menu. A card for SealedOff itself always says how its version stands: checking, the newest, downloading and how much is here, ready, or that the check failed. A second card is for the apps in Spaces: a heading that says in words whether they are up to date, the last good check, how far updates under way are, and a row for each Space that waits. Then what changed lately, how updates happen, and a report to copy |
| UP-1 | SealedOff looks daily for a newer version of itself, and when its person checks for updates (*Check for Updates…*), which updates no Space; never before the terms are agreed, and not by itself while updates are off or paused |
| UP-2 | That is one request for one small file, the same from every Mac, with nothing in it about the person, the Mac or the version |
| UP-4 | *Restart to update* names the Spaces that will close and those that are paused and might start fresh, in a question the Mac draws. It also asks when the version has new terms, or while updates are off or paused, and when something is being done to a Space. Updates of Spaces never hold it up and are no reason to ask: those their person asked for start again in the new version, the daily ones when they are next due |
| UP-5 | A newer version is put in place by itself only as SealedOff is quit. It never closes a Space, and one with new terms waits for its person. So does every one while a Space is paused, because what is open in it might not come back |
| UP-6 | Only a release note signed with the update key or its spare is believed. Nothing in it is used before that |
| UP-7 | Only a download with the note's size and hash, signed by DefoAI and notarised, with an app of the note's version in it, is put in place, and only if nothing in it changed since it was checked. There is no way round it |
| UP-8 | Never an older version, an older note or one past its end; a note is good for 90 days at most |
| UP-9 | An update that is cut off or refused leaves a working SealedOff: the two apps change places in one step |
| UP-10 | An update of SealedOff, and one that was refused, are lines in the Audit log. A newer version that can't be fetched, or that this Mac or its place can't take, is said on the page |
| UP-11 | Fetching, checking and building never close anything |
| UP-12 | A Space with a window open is never closed for an update without its owner's yes; one with none, and nothing happening in it, no container and no database in use either, starts again on its new apps by itself when the Mac is left alone |
| UP-13 | *Finish updating* asks once in a sheet the Mac draws, with a tick for each Space that closes, closes each once, and opens again what was open. *Tonight* does it when the Mac is locked or left alone on power |
| UP-14 | What was open is held in memory and never written; a Space that goes through Tor or a VPN, has no internet or forgets is never opened by the plan |
| UP-15 | The page never says *up to date* while a check is too old, an update is undone, a Space with windows is on older apps, or updates are off or paused; it says which, by name |
| UP-16 | A Space on older apps says so on its own windows and in its bar; the sidebar, Spaces and the panel say it in words after a set time, and the panel names no Space |
| UP-17 | An update that changed nothing writes no version; what changed is recorded by name, old and new |
| UP-18 | An update that would take away an app that is on asks first |
| UP-19 | An undone update is never put on again by itself; the way back is to what a Space last ran |
| UP-20 | One switch and a pause, in a sealed record; while off or paused SealedOff fetches nothing by itself; a record that does not check out means nothing is fetched until the person has answered |
| UP-23 | Undoing an update, turning updates off and pausing until I say are asked in a sheet the Mac draws, and the menu bar panel says the state |
| UP-26 | Updates turned on, off, paused and resumed, an update that changed something, one undone, and every restart for an update are lines in the Audit log; a line about no Space names none |
| UP-27 | A running Space given an app by its owner starts again for it by itself when nothing in it can be seen, heard or lost; otherwise a sheet the Mac draws names what closes, and after a yes what was open is opened again, then the app. Another Space on the template is not told to restart for it, and an app an assistant installed restarts nothing |
| UP-28 | A yes that does not count is never silent: the button is off until it counts, and the question says what is in the way |
| UP-29 | While the question of *Restart to update* waits, the page, the menu bar panel and the Dock lead back to it; *Not now* and the Mac's lock never make the button dead |
| UP-30 | Only a window in front of a question keeps its yes off, never one behind it; while SealedOff asks nothing after three times no, a press that needs a question says so |

## Look

| ID | Requirement |
| --- | --- |
| LK-1 | Look: Light, Dark, Match my Mac (default), in the sidebar and Settings; kept |
| LK-2 | Eight named Space colours with a light and a dark shade; new Spaces skip used colours and never get Red unless Incognito |
| LK-3 | Sixteen Space symbols to choose from, and two that are the Vault's and a Mac Space's |
| LK-4 | Colour and symbol chosen at creation and changed later; open windows follow at once |
| LK-5 | Colour, symbol and name together wherever a Space appears; the Mac's window tags carry the symbol |
| LK-6 | Apps shown by their catalog icons, decoded in a builder VM and sent as checked pixels; a letter tile otherwise |
| LK-7 | Settings: Appearance, Window frames, Security |
| LK-8 | Keyboard and screen reader: visible focus, arrow keys in radio groups, labelled pickers, reduced motion and higher contrast honoured |
| LK-9 | 4.5:1 for text and 3:1 for control edges and Space colours, in both looks |

## What's running

| ID | Requirement |
| --- | --- |
| MO-1 | Live every second, observe only: open Spaces, locked Spaces, SealedOff's own work |
| MO-2 | Words by default (Quiet, Working, Busy); Advanced adds CPU %, memory, disk, network and VM details |
| MO-3 | Every number measured by the Mac: CPU and memory of each VM's process, disk on its NBD connection, network in the engine |
| MO-4 | A build's steps with live progress; the guest's progress used for nothing else |
| MO-5 | A one-minute graph per VM; nothing kept on disk |
| MO-6 | Builds refuse to start without room on the disk, stop when it fills, and say so |
| MO-7 | The Network view: every open Space's connections as the broker that ends them sees them (the engine's, or its first appliance's), Tor's paths from the gateway's control port; close a connection and block a site (asked, noted in Activity); a connection log for everyone, a packet record of the Space's own link with Advanced (512 MB or an hour at most) |
| MO-8 | The Appliances page: what each Space goes through and what websites see, drawn from what the engine knows (each Space's chain and checks, its gateway's measured memory and traffic, Tor's paths from the gateway's control port), never from what an appliance says of itself |

## What SealedOff is doing

| ID | Requirement |
| --- | --- |
| JB-1 | Under its heading, every page says what is being made, and nothing when nothing is; one click shows the steps, what waits in order and what finished today; Escape closes it and gives the keyboard back |
| JB-2 | Every page takes a job's words from one function; only the job that has its turn has a moving bar; no id, package, template or builder text outside Advanced |
| JB-3 | One job at a time, in the order shown; one a person asked for goes before an automatic one; *Do next* never interrupts the running one |
| JB-4 | Cancel stops the builder's VM, removes what it wrote and keeps the template's last good version; a Space made for a cancelled kit stays and offers the kit again |
| JB-5 | Opening a Space that is not ready shows its progress and opens it once when it is; a kit already on its way asks before a second is made |
| JB-6 | No step or byte moving for a set time is said, with *Try again*; after a longer one the build ends as failed and the next starts |
| JB-7 | A job without internet or room carries on by itself when it is back |
| JB-8 | One notification says what is ready when the window is closed or behind; several together make one; an automatic update makes none |
| JB-9 | Quitting with something unfinished asks; what a person asked for starts again at the next start, once, from a sealed record |
| JB-10 | A change of state is announced once, progress never; no state by colour alone; Reduce Motion honoured |

## Crossings

| ID | Requirement |
| --- | --- |
| PO-1 | The clipboard is per Space; a paste across Spaces is allowed, asked about in the panel (source, target, the text) or refused by both Spaces' settings; text its owner took to the Mac stays that Space's when pasted into another |
| PO-2 | Files and folders cross by *Send to…* (Files in a Space, or Finder), copy or move; the Mac picks the target and asks before reading a byte; no size limit beyond the target's room |
| PO-8 | *Bring a project from your Mac*: one folder, chosen in the Mac's own window, copied into `projects` of one Space with its hidden files, links and which files may be run, after a question with what the engine counted. Refused: the home folder, a disk, folders of keys or settings, and what holds one. The question names files that may hold a secret, at any depth. Left out and named: links that lead out, what can't be read, and folders that can be made again if `.gitignore` names them and Git tracks nothing in them. The yes covers what was counted and a little growth; a repository that changes while it is read is read again. It arrives whole or not at all, never over another, and is noted before the first byte goes. *Send to…* carries no hidden file, either way |
| PO-3 | *Open links in a temporary Space*: a Space's links open in their own throwaway |
| PO-7 | *What SealedOff did for you today*: every crossing in plain words, *Always allow* where it asked; files counted, never named; nothing about throwaways; when the newest line was, behind *More* in the menu bar panel, with the way to the feed |
| PO-8 | An airgapped Space's crossings are its own: paste and files in ask, a copy out pastes into another Space without a question of its own, always asks on the way to the Mac, and is forgotten after 30 s, files out ask |
| PO-9 | Every *Always allow* is listed in Rules and can be taken back; the crossing asks again |
| PO-10 | Text copied in a Space reaches the Mac's clipboard only by its owner's yes to the text shown, in a panel the Mac draws, or a standing yes listed in Rules. *Block* takes nothing. It is marked for this Mac, cleared after 60 s (30 s from an airgapped Space), when the Mac locks and when its Space stops, and only if still ours. Airgapped Spaces, personas and assistants working without asking always ask |

## Network

| ID | Requirement |
| --- | --- |
| NW-1 | A Space's *Internet access* sets its network: any website, only its list, or no internet (offline at once; no network device from its next start) |
| NW-2 | Every frame of every VM goes through the engine; a Space never reaches the Mac's network, the LAN, loopback or link-local |
| NW-3 | The list of a Space that reaches only its list is enforced at names and at addresses: a name that nothing allows does not exist, an address no allowed name gave is refused. It is a part of the firewall's rules (NW-10) |
| NW-5 | How a Space reaches the internet: normal, **Tor**, a **VPN** (WireGuard or OpenVPN) or **Tor, then your VPN**, changed at once while it runs. Tor and the VPN are appliance VMs in front of the Space; every check is made before anything goes out (a VPN's exit, or Pi-hole's stopping, that could not be shown reads *not run*), and a failed check or a dropped connection keeps the Space offline. Tor keeps only its entry guards; a VPN file is sealed under the Space's stored key |
| NW-6 | **Airgapped**: chosen when a Space is made and never changed; its VM never has a network device; the engine refuses every change of its internet or settings. The first run makes the Vault so (KeePassXC) |
| NW-7 | A Space's blocked websites (and their subdomains) are kept on its record and are a part of the firewall's rules (NW-10) |
| NW-9 | **Pi-hole** in a Space's path: ads and trackers stopped by name for every app in it, checked before anything goes out, offline when it stops; a website let through per Space, a pause that ends by itself; no web page, no log |
| NW-10 | **One firewall** decides what every Space may connect to, and nothing else does. A Space's own rules come first: exact rules by name, IPv4 address or range, and port, in their order; then the website on its lists that is named most exactly, a block winning a tie. Then what is blocked for every Space (websites, kinds of traffic, exact rules), which only an exception lifts that names the same website or one under it, or a place and its ports. Then the Space's internet access. A throwaway is held back by the rules of each Space it comes from. A change holds at once and cuts what is no longer allowed |
| NW-11 | A name is looked up only if a rule could allow it on some port. No rule allows what NW-1 and NW-2 refuse |
| NW-12 | What is blocked for every Space is one sealed record. If it can't be read or its seal does not hold, the Spaces that follow it are offline until the user has set it again. What can't be read, a rule about everything and a public suffix are refused with the reason. A change that lets out anything that was stopped, worked out for each Space from the rules before and after, needs the user's yes, and the yes counts only for the rules it was given for |
| NW-13 | A **capture** of what one Space sends and gets, made on the Mac's side of its link: started by the user for a time of at most an hour, shown on the frame of the Space's windows, in memory only (64 MB) until it is saved, gone when it is cleared, when all Spaces are locked and at quit. Each connection says whether it was let out, or which rule stopped it. An assistant can neither start nor read one |
| NW-14 | The network code of a Space without appliances runs in a **process of its own**, which can open no file, connection or program. It asks the engine for each name and connection; the engine decides, and can cut each one. If it ends, the Space is offline until another has started. A Space with Tor, a VPN or Pi-hole, or with *A stronger wall*, has a VM of its own for its firewall instead, nearest the Space |

## Keys and locking

| ID | Requirement |
| --- | --- |
| SP-14 | A Space's home grows at its start, up to 64 GB by what the Mac has free, and never shrinks; it takes room on the Mac only as it fills, and gives back what is deleted. When the Mac has less than 2 GB free, Spaces wait and lose nothing, the user is told, and no Space starts |
| SE-1 | Each Space's disk is encrypted with its own key (AES-256-XTS, by the engine); the key is wrapped by the Mac's Secure Enclave, bound to that Space's id, and unwrapped with Touch ID |
| SE-2 | A master password (12 characters at least, not one a word list finds) opens every Space key when Touch ID can't, on this Mac or on another that has SealedOff's folder: every key is also sealed to a fallback key, itself sealed to the password (Argon2id); except a Space with its own password, which neither it nor the recovery key opens |
| SE-3 | A Space opens in one of three ways: with SealedOff (one Touch ID until SealedOff quits, *Stop all* or, if chosen, the Mac's lock), with Touch ID every time, or with its own password. One made on the Locked down or No internet preset starts on Touch ID every time |
| SE-4 | When the Mac locks, sleeps or switches user, a Space that asks before it opens closes, its key dropped before the Mac sleeps: it is paused and sealed where there is room and time, or stopped, as one on Locked down always is. One that forgets is paused in memory. Every other Space keeps running, protected by the Mac's lock. Nothing closes because the Mac is idle |
| SE-5 | A recovery key (nine groups of four) opens the same fallback key, on this Mac or another; never stored by SealedOff; no cloud, no escrow; kept in a password manager, on paper or as a PDF; a new one can be made with the master password, and the old one opens nothing once the new one is confirmed kept |
| SE-7 | A Space can have its own password, its key sealed under that password alone (Argon2id 256 MiB, 4 passes; AES-256-GCM); forgotten means gone; refused when a word list finds it in one guess; wrong tries slow down (5 free, then 30 s, 1 min, 5 min) and never lock out; the activity feed records it being set, changed, taken off, and failed tries, never the password or hint |
| SE-8 | After a Space's password is typed, Touch ID (the fingerprints enrolled then, never the Mac's password) opens it for 1 day, 1 week, 2 weeks or never, until the time runs out, the Mac restarts, a fingerprint changes or the person asks again |
| SE-9 | The records that decide trust (Spaces and their protection, always-allow rules, templates, image hashes, the keyring, snapshot indexes) are sealed under an integrity key the Secure Enclave computes behind the same Touch ID key and nothing keeps; a changed, planted or missing record is not trusted and its Spaces come back safest |
| SE-10 | The Audit log: every feed line, each sealed onto the one before under the integrity key, with its count and last seal in a sealed record, so a line changed, removed, added or cut off shows; kept 30 days by default (7, 90, 365 or always); a forgetting Space's lines only in memory while it runs, a throwaway's never |
| SE-11 | On a chip that did not seal the records nothing in the folder is used or changed until the master password or recovery key opens the keyring; it and every Space key it opens are then sealed for the new chip, and Spaces come back at their safest |
| SE-12 | After getting in with the recovery key a new master password is set; the recovery key goes on working. On a Mac that still opens the Spaces, Touch ID sets a new password and makes a new key |
| SE-13 | Touch ID cancelled as SealedOff opens changes nothing: no record is read or written, nothing starts, and *Try again* opens everything as it was |

## The first run

| ID | Requirement |
| --- | --- |
| OB-1 | The first open of a state folder shows the first run, not Spaces, until *Open my Spaces* (or the ready notification's click); it starts with Welcome and the terms (LG-1); the step reached is kept, no secret is |
| OB-2 | Keys before Spaces, one question per screen: Touch ID (or the Mac's password), a master password, a recovery key. The recovery key may be put off; the app then says so until it is kept. Nothing is kept of a first run left before *Your Spaces* |
| OB-3 | The Vault is always made (airgapped, Passwords), with the Spaces picked |
| OB-4 | The first Spaces from a checklist, made as records with their kind's defaults; Private is *Something else* named Private, through Tor |
| OB-5 | Their templates are built in the first run, in the order listed, each row showing its build's real steps; it can be closed while it builds, and one notification says when the Spaces are ready |
| OB-6 | The recovery key is hidden until asked for, and says that nobody from SealedOff will ask for it |

## Mac Spaces

| ID | Requirement |
| --- | --- |
| MS-1 | A Mac Space: macOS from Apple (downloaded once over HTTPS, its hash sealed, reused only while unchanged) installed onto its own disk encrypted by the engine, its desktop in one window framed and tagged by the Mac, the same start, stop, lock (a clean shutdown, then a hard stop), snapshots, settings and network as any Space; made from *Something else* → *A Mac*, its setup's steps on its card |
| MS-2 | At most two Mac Spaces run or install at once; starting a third names the two and offers to stop one; Linux Spaces are not counted |
| MS-3 | Nothing crosses a Mac Space's boundary but keyboard, pointer and sound until it has an agent; its window and card say so. No Tor or VPN for it yet |

## Kits

| ID | Requirement |
| --- | --- |
| KT-1 | Kits: a page of ready sets of apps and tools (Python, Web development, Coding assistant, Development, Docker, PostgreSQL, Photos & drawing), each added to a Space in one step, installed once in its template and turned on in that Space only, with the build's real steps on screen and Remove that works after any update |
| KT-2 | The list of kits is part of the signed app; a kit is part of its template's record and is applied at every build (first, change, update, new base, Reset, duplicate) |
| KT-3 | A kit may bring a package from a second repository whose key the engine holds by its hash, tagged so only that package comes from it, or a download held by its size and hash; such a kit reaches only the Spaces that chose it, each on a template of its own; the builder reaches that repository's exact host only for such a template. Starting a Space from a template that holds data (TP-18) is choosing the kits in it |
| KT-4 | A kit offers the exact websites it needs to a Locked down Space as named switches that say what they open, GitHub as another; it is not offered to a Space that can never go online if it needs to, nor to a Mac Space or a throwaway |
| KT-5 | Coding assistant: it runs Claude Code, from Anthropic, with a terminal, Git and Firefox; it signs in inside the Space (its browser, whatever the link rule), offers to bring a project in from the Mac (PO-8) or from GitHub, updates with its template, and its own updater is off; the kit never takes Anthropic's names |
| KT-6 | Working without asking: one switch per Space in its sealed record, handed to the kit when it opens; on to start with in a Space made for the kit, off in one that was there before; a snapshot as such a Space starts, and *Go back to before Claude started* restores it. Not in a Space from a template that holds data, where its owner's set-up decides (TP-26) |
| KT-7 | A kit added or taken out, a kit's websites added, and the switch turned on or off are lines in the activity feed and the Audit log |
| KT-8 | Development: VSCodium (VS Code built from its open code, from VSCodium's release, the file held by its size and SHA-256 in the signed app) and the coding assistant, opened as *VSCodium* and *Claude Code*; the editor runs inside the Space, in a window of its own, with Claude in its terminal; extensions from Open VSX |
| KT-9 | Tools: Alpine's packages without a window (commands, libraries, `-dev` packages) are found in *Add an app* by name, command or a pasted list, and installed by the builder. A tool belongs to the template: before it is added the user sees which other Spaces get it, and can give this one a template of its own. A running Space says that it has to start again |
| KT-10 | A service (Docker, PostgreSQL) runs in the background of a Space whose own record and whose template both have its kit. It starts with the Space, is started again if it ends, and after three failures is left alone, with the reason on the Space's page. Not in a Space that forgets, a persona, the Vault, a throwaway or a Mac Space |
| KT-11 | What a service keeps is in the Space's home: snapshots, *Go back*, a clone with everything and a template with data hold it too; a clone of the apps and a Space file don't. *Empty* deletes it, after a question of the engine's |
| KT-12 | Docker runs without root. A container's administrator is the Space's ordinary user outside it, so what it writes into a project is the user's to change and delete. What another account of a container writes is not: a container deletes it. The kernel modules it needs are loaded only in a Space that runs it |
| KT-13 | PostgreSQL listens inside the Space only. An update never changes its major version, and it doesn't start on data that another version made |
| KT-14 | When a Space stops, containers and databases are asked to end with its apps. A container that hasn't after 5 seconds is ended, as Docker does it; a service that hasn't after 8 is cut off, or after 5 when the Mac locks or sleeps. If one was cut off, that is a line in the activity feed, and the snapshot is marked |

## Social

| ID | Requirement |
| --- | --- |
| SO-1 | Social: a kind of Space that is a group and never a Space itself; each persona in it is a Space of its own, shown under Social, which is always in the sidebar and on one card in Spaces |
| SO-2 | New persona: one sheet (who it is, its name, its colour, its sites, how it goes online) that makes a persona on the Browser only template at Ask first, with its window frame shown before it is made; reached from Social, the sidebar's **+**, and Social among New Space's purposes |
| SO-3 | A persona is told apart by a round badge with its initial, its colour and *{name} · Social* on every window's label |
| SO-4 | A persona's page: its sites as buttons that open in its own browser, *Kept apart from your other personas* (five lines, the last saying when it shares an internet address with another persona), how it goes online, what SealedOff cannot keep apart, and its Space page behind *Protection and more* |
| SO-5 | A paste from one persona into another always asks, with the reason; no rule allows it for good |
| SO-6 | A picture sent to a persona has its place, time and camera removed on the host unless the switch on the sheet is turned off; one that cannot be cleaned is not sent while it is on; both outcomes are counted in the feed |
| SO-7 | SealedOff makes no account, reads no sign-in and automates nothing in a persona; a site is a name and an `https` address, with no logo |
| SO-8 | A persona made for a VPN has no internet until its VPN's file is chosen; a private name starts behind Tor |

## Terms

| ID | Requirement |
| --- | --- |
| LG-1 | Before any key, Space, download or build, *Get started* on Welcome turns into *Before you start*: three points, an unticked box agreeing to the Terms and the Privacy notice, each readable in full in the app; *Agree and continue* waits for the box; *Quit* writes nothing |
| LG-2 | The engine refuses to prove the key store, set up the master password, make a Space, persona, throwaway or Mac Space, start or unlock a Space that is not running, build a template, fetch the list of apps or set up a Mac until the current terms are agreed; Spaces that keep running wait too |
| LG-3 | What was agreed is a sealed record (version, both texts' SHA-256, the app's version, the language they were shown in, the time), said in Settings › Terms, shown with Advanced in Engine & keys, and a line in the Audit log; a record that doesn't check out asks again; nothing of it leaves the Mac |
| LG-4 | A change that matters (a new gate) is asked before Spaces at the next open, with the date agreed to before; a small one is a line on Spaces, once; *Quit* changes nothing |
| LG-5 | The terms, privacy notice and third-party notices are files in the signed app; the notices are generated from what is built, carry every licence text and an offer of the GPL software's source, and are checked in the gate; that source is collected with every release; a signed release refuses a stand-in text |
| LG-6 | Where another maker's terms apply (macOS, Claude Code), the screen says so; SealedOff agrees to none for the person |
| LG-7 | The developer's CLI asks for the same terms before any command but `help`, `terms` and what `file` answers without an engine: in a terminal by typing *agree*, in a script by `terms agree`, once for each state folder, with the same sealed record; it says that the GPL allows commercial use of the engine and the CLI, and that the terms take away no right it gives |
| LG-8 | An engine that runs before its app connects goes by the terms the app last handed to the same version of the engine, kept as a sealed record; after an update, or without that record, nothing is made or started until the app has connected |

## Languages

Built.

| ID | Requirement |
| --- | --- |
| LA-1 | SealedOff follows the Mac's language, and the Mac's choice for SealedOff alone, among the languages it has (English, German, French, Spanish, Italian, Portuguese of Brazil, Dutch, Japanese, Korean, Chinese simplified and traditional, Arabic), else English; no screen mixes languages except a line not yet translated. It has no switch of its own |
| LA-2 | Every word SealedOff shows, on every surface (app, menu bar panel, the Mac's sheets, notifications and questions, window frames, Files in a Space, the recovery key's page), comes from one set of tables in the signed app; none is fetched, and none is written in code |
| LA-3 | Counts, lists, dates, times, sizes and durations follow the language's and the Mac's own rules |
| LA-4 | A language that runs from right to left turns every screen round; a name that runs the other way than its sentence reads correctly |
| LA-5 | Text in any script in daily use, and emoji, can be read in every Space, in its apps and in Files, from fonts in the signed image; a file's name that hides or turns its own letters is shown as what it is |
| LA-6 | Every keyboard layout of the Mac types the same characters in a Space, and the Mac's input methods compose text for one (AP-3); a layout that can't be matched is said, never silently replaced |
| LA-7 | A Space has a language: SealedOff's, or one chosen in its settings. A Space that goes through Tor, and every throwaway, starts in English with no region and in UTC, and its page says why |
| LA-8 | Names in any script work everywhere a name is shown; lists sort, and search matches, by the language's rules |
| LA-9 | A password in any script opens on any Mac, however its keyboard spells it; none set before stops opening; every field that asks for one can show it |
| LA-10 | The feed, the Audit log and the terms record hold keys and values and read in the language SealedOff has now; the terms record holds the language the terms were really shown in |
| LA-11 | SealedOff speaks a language once a reviewer has read it and its safety wording was read twice; until then it is not offered, and the Mac's next language, or English, is used. A signed release is refused while a language it speaks lacks a line, a placeholder, two readings of its safety wording as it is now, or its release notes ([release.md](../release.md#the-languages)) |

## Devices

Built, and checked in a signed development build with a real security key.

| ID | Requirement |
| --- | --- |
| DV-1 | A Space may use one device plugged into the Mac, handed to it by its owner in SealedOff's menu bar panel, drawn by the Mac, while it is open; the Mac gives the device to that Space's VM alone |
| DV-2 | *Devices* is a setting of the Space, off for every new Space, on its sealed record, in two kinds: security keys and hardware wallets, and drives; a Space without it has no device socket, and gains one at its next start; an airgapped Space and a Mac Space never have one; a Space that forgets may be handed a drive, never a key or wallet |
| DV-3 | The keys and wallets SealedOff knows are a list in the signed app; a drive is a drive whoever made it; a key not on the list only with Advanced on |
| DV-4 | No Space is ever handed a network device, a keyboard or pointer, a camera, a microphone, a sound device, a hub or a display, nor a device that says it is one kind and carries another; the Mac refuses by what the device says it is, and in the Space nothing of a device is switched on but what its kind has (of a key's or wallet's input parts only those stay on whose every page is the key's own or its maker's), with no driver in the image for a network card, camera or sound |
| DV-5 | A drive follows *Files in and out*: *Block* means no drive; it is closed on the side that has it before it changes hands, with a limit and never by force; it is opened for the Space's user at a folder in the home; there is no *look only* |
| DV-6 | SealedOff listens for devices only while a Space is using one or being handed one, and only for those, by maker and model; a device the Mac is kept from meanwhile is listed in the panel with the reason |
| DV-7 | A device goes back to the Mac when it is unplugged or given back, when its Space stops, pauses or is deleted, when its VM ends, when the Mac locks, sleeps or switches user, and when SealedOff quits; giving back takes it out of the VM and then stops listening for it; at a lock this is done whether or not any Space closes |
| DV-8 | The first hand-over of a device is finished in the Mac's own menu; the panel says where and what to press, waits with no limit, offers *Not now*, and carries on by itself |
| DV-9 | *Always use this device in this Space* is made only by its owner in the panel, kept on a sealed record, gone with its Space, and never offered for, nor acted on in, a persona or a Space behind Tor or a VPN; it acts when the device is plugged in or the Space opens, and never hands back a device that was given back until it is plugged in afresh |
| DV-10 | Nothing in the control protocol can ask for a device or learn that one is plugged in; what a device says about itself can refuse it, name it in the panel and match an *Always use* rule its owner made, and nothing more |
| DV-11 | Handed over, given back and not found are lines in the feed and the Audit log, naming the kind of device, never its maker |
| DV-12 | A copy of the app signed without the Mac's leave to take devices says so in the panel and offers nothing |

## Memory and processors

| ID | Requirement |
|---|---|
| ME-1 | A Space's memory and processors follow its kind, its kits and the Mac, unless its owner chose; none is asked for when it is made |
| ME-2 | With Advanced on, Settings › General shows and changes both; a size the Mac can't give is not offered |
| ME-3 | A Space on *Automatic* that is short of memory gets more by itself, up to a most set before it started, while the Mac has it to spare |
| ME-4 | With nothing more to give, one program is closed, never the whole Space; it still answers; its page and one notification say so |
| ME-5 | What is compressed never reaches a disk |
| ME-6 | Nothing a Space sends takes it past its most, or changes another Space's size or the Mac's share |
| ME-7 | *Memory* shows what a Space's programs use of its size, and *CPU* what its VM really takes |

## Space files

The numbers missing here belong to parts not built yet. The bytes are in [space-file-format.md](../space-file-format.md).

| ID | Requirement |
|---|---|
| SF-1 | A Space is saved as one Space file (`.sealedoff`), without its files or with everything in its home, from its page |
| SF-2 | A Mac, a throwaway, a persona, the Vault, a template being set up and a Space whose template holds data are not saved as a Space file |
| SF-3 | A saved Space file holds the files that are in the home and none that were deleted |
| SF-4 | A Space file holds only what one may ask for; saving counts what it left out. Earlier copies, a VPN's file, a Space's own password, rules and devices never travel |
| SF-6 | A Space file with files is offered a password first; its owner can save without one in a second step and is told what that means. A locked one shows nothing until it opens |
| SF-7 | A Space file's password cost is one of a named list; a wrong password is told from damage |
| SF-9 | A Space file is added only by a person pressing *Add this Space* on one sheet that says who made it, what it asks for and what it brings; the file added is the file shown |
| SF-11 | Every Space from a Space file has a key made on this Mac, wrapped, bound and recorded as a Space made by hand |
| SF-12 | The Mac opens nothing in a Space file but the card; files are unpacked in a VM with no network, by the agent's own unpacker |
| SF-13 | A Space file's apps are named and built on this Mac; it never changes a template another Space uses |
| SF-14 | A Space file may ask only from one list, whoever made it and however it was opened; anything else refuses it |
| SF-15 | A website's name from a Space file or an answer has two parts or more, is not a whole public ending and is plain ASCII |
| SF-16 | A refusal, a quit or a crash while a Space file is added leaves no Space, key, home or template; a Space file being saved is never half there |
| SF-17 | Every refusal is one sentence and a code, the same in the app and every tool |
| SF-20 | A Space file asks questions of fixed kinds, held to their bounds; one that asks a secret is refused until makers can be checked |
| SF-23 | An app the Space has opens at an address made of fixed text and website answers, from the Space's sealed record |
| SF-24 | The sheet says a marked Space file *says it is from* a website, or that SealedOff can't tell who made it; never a maker's name as SealedOff's own word |
| SF-31 | The maker's tool makes, packs, marks, shows and explains a Space file with no engine, VM, account or network, from the app's own reader |
| SF-32 | Packing is reproducible: one folder gives the same bytes |
| SF-34 | The developer's CLI adds a Space file by the app's own function, plans without making, and writes the gate's bad Space files |
| SF-35 | `file proof` shows that every bad Space file is refused by its code and leaves nothing, on the fake backend and inside real Spaces |
| SF-37 | A Space file added or saved is in the feed and the Audit log, without a file's name, a maker's words or an answer |
| SF-38 | A Space file's words are plain, bounded text, never drawn as SealedOff's own |
| SF-39 | A Space file can bring a start-up script (VM-5). The Add sheet says so in a place of its own, with the names it makes the Space's own. It arrives off and packed, is opened by nothing on the Mac, and is unpacked only in its Space after a yes. The engine asks once the Space is added; after a no the Space's card has the way back to the question. Saving a Space takes its script along, and it is off again for whoever adds the file |
| SF-40 | A Space from a Space file that reaches only a list reaches what its kits need too, and the sheet names those websites with the others |

## Assistants

| ID | Requirement |
|---|---|
| AS-1 | A program on the Mac works SealedOff through `sealedoff-ask` and in no other way |
| AS-2 | Assistants are off until their person turns them on in *Settings › Assistants* with Touch ID; while off nothing listens |
| AS-3 | Every connection asks for Touch ID, also only to look; no password stands in for it |
| AS-4 | A connection is good for itself alone and leaves nothing that could be used again |
| AS-5 | A connection ends with the tool, when the Mac locks, sleeps or switches user, on *Disconnect*, on *Stop everything*, after 15 minutes unused and after 8 hours |
| AS-6 | The menu bar shows each connection while it lasts, with *Disconnect* |
| AS-7 | A change that is plainly stricter needs no yes; anything else is asked in one question the Mac draws, answered with a press and Touch ID |
| AS-8 | A question says everything that will happen, in SealedOff's words; what is no longer so when the yes comes is not done |
| AS-9 | A no stands for an hour for that Space and effect; three in a row rest assistants for five minutes |
| AS-10 | A Space's settings in one change are all made or none is |
| AS-11 | An assistant never sees or changes a password, the recovery key, a crossing's answer, a persona, a throwaway or what is on a Space's screen |
| AS-12 | A Space an assistant made is shown to its person before it first starts, and its name can't be taken for another Space's |
| AS-13 | An assistant offers a Space file; its person adds it on the usual sheet, with Touch ID |
| AS-14 | Every connection and every change through one leaves a line in the Audit log |
| AS-15 | Every refusal has a code, a sentence and a next step; the tool explains itself with no other document |

## VM isolation

| ID | Requirement |
| --- | --- |
| VM-1 | One VM process (`sealedoff-vmm`) per VM, under a sandbox profile and the hardened runtime, holding no keys: it reaches only its own disk sockets (served to it alone, under a secret name per start), network link and vsock; a VM process that stops answering is killed and its Space locked. Only the lookup of the newest macOS, which makes no VM, runs outside the sandbox. The VM's processors and devices run in Apple's own per-VM process |
| VM-2 | A minimal device set: virtio console, entropy, vsock, balloon, block, network, and for Spaces with windows display, input and sound. No legacy hardware, no shared folders, no GPU, and no USB but the one socket of a Space whose owner allows devices (DV-2). An airgapped Space has no network and no sound device. A Mac Space's devices are in  |
| VM-3 | One versioned protocol over vsock: every message size-limited, validated and rate-limited, its decoder tested in the gate with random and altered messages; the Mac never trusts a guest's names, colours or titles |
| VM-4 | Apps in a Space, Docker and PostgreSQL among them, run as an ordinary user (uid 1000), never root, and an app can't gain rights from a program that has more; the one exception is a start-up script (VM-5); once a Space has started, no module can be loaded into its kernel; the home is that user's, at `/home/user`, handed over once if it was made for root; `/root`, where it was before, leads to it in every Space, so a path that an app wrote down then still opens the same file; the agent, builders and appliances stay root |
| VM-5 | A Space can have a start-up script: a folder of at most 256 files and 16 MiB, kept in a sealed record on the Mac and handed to the Space at each start, whose file `run` runs as root before the first app is started, after the kernel takes no more modules, for a limited time, in a group that counts in the Space's memory. It runs only while its owner's yes stands, which is for that folder by its hash and is lost by another folder and by a record that can't be trusted. A clone, with files or without, gets a copy of the folder, its names and the yes; what the runs printed is not copied. Its names are names of the Space's own, which the firewall never looks up or lets out to for that Space, with the script on or off. A Space whose script may run is handed no device. A Mac Space, a throwaway, a Space that forgets, a persona and a Vault have none. What a run printed is kept for the last 5 runs, up to 1 MiB each. The folder may list the names in a file `names`. The engine has the user choose the folder in a chooser of its own and asks for the yes in its own window; an assistant can do neither. When the app opens a Space, its apps wait for the script, for 180 seconds at most, and open all the same if it failed; a Space resumed from a pause does not run it again. No device is handed to the Space until it stops, also if the script is turned off meanwhile |

## Everyday

| ID | Requirement |
| --- | --- |
| UX-3 | ⌘K search opens an app in any Space, a Space, or a Space's Files |
| UX-4 | The Advanced switch shows technical detail on every screen, and the Advanced screens (Rules, Snapshots, Audit log, Engine & keys); off by default |
| UX-5 | While SealedOff runs, its mark is in the Mac's menu bar, and a click opens one panel drawn by the Mac, short every time: what is open, *Start a Space*, a copy or a question while there is one, Sound, USB while something is plugged in, then *More*. It shows no more of a Space than its card may, stops no single Space, and changes no setting but sound and volume |

[← Specification](../product-requirements.md)
