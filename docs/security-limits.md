# What to know before you rely on it

SealedOff keeps Spaces apart. This page says where that ends, and what you can do about it. Read the
[security model](security-model.md) first: it explains how the protection works.

- [Inside a Space](#inside-a-space)
- [What you send out](#what-you-send-out)
- [Internet, Tor and VPNs](#internet-tor-and-vpns)
- [Passwords and keys](#passwords-and-keys)
- [Your Mac and its other apps](#your-mac-and-its-other-apps)
- [AI assistants](#ai-assistants)
- [Apps and updates](#apps-and-updates)
- [Microphone and devices](#microphone-and-devices)
- [Mac Spaces](#mac-spaces)
- [Traces and logs](#traces-and-logs)

## Inside a Space

- **Apps in one Space can reach each other.** Put things that shouldn't meet in different Spaces.
- **Docker doesn't separate a container from its Space.** A container can be given all of the Space's files, and can start again
  each time the Space opens. After something bad ran in one, *Empty Docker* is not enough: use a new Space, or clone the
  apps only.
- **A start-up script is root in its Space.** It runs each time the Space starts, and nobody at SealedOff has looked at it. It
  can read and change everything in that Space, logins and what you send to websites too, and send it wherever the Space can
  reach. Turning it off does not undo what it left in the Space's files. One that comes with a Space file is as good
  as whoever made the file. Give one only to a Space that holds nothing else,
  and hold that Space to the websites it needs.
- **Any program in a Space can use its PostgreSQL,** with any password.
- **An open Space is open.** Its password protects it while it is closed. Whoever sits at your Mac while it is open sees what
  it shows.
- **A bad file stays bad.** SealedOff doesn't scan files. Open what you don't trust in a throwaway.
- **A Space file is a stranger's set-up.** It gets nothing of yours unless you send it, and you see what it asks for before
  you add it. SealedOff can tell that it wasn't changed, not who made it.
- **A template passes on what is in it.** Accounts, passwords, bad
  extensions and files you deleted go into every Space made from it.
- **So does a clone with everything in it.** Both Spaces are signed in to the same accounts, and websites can tell that they
  belong together. For another client, or after something bad got in, clone the apps only.
- **Spaces share your Mac's memory and disk.** Each has a maximum. One Space can fill your Mac until 2 GB are left; Spaces then wait
  until there is room again.

## What you send out

- **Text on your Mac's clipboard can be read by every app on your Mac**, until SealedOff clears it.
- **A file you send to your Mac is outside the wall.** macOS may index it, back it up or sync it.
- **Moving a file is not a secure delete.** Snapshots of the first Space can still hold it.
- **A project you bring in can be read by everything in its Space**, hidden files such as `.env` too. Take out passwords and
  keys first.
- **Cleaning a picture removes where and when it was taken**, not what it shows. Videos can't be cleaned.

## Internet, Tor and VPNs

- **Tor hides your address, not you.** Websites still know you when you sign in, and can recognise your browser. Tor's own
  browser hides more.
- **A VPN moves the trust.** Its company sees what your internet provider would have seen.
- **Websites can learn your language, region and time zone.** Through Tor and in throwaways they get English and UTC.
- **Personas keep accounts apart, not people.** The same phone number, card or writing style can link them. Without Tor or a
  VPN they share your internet address.
- **A website list works by name and address.** Another website at the same address may be reachable too.
- **The firewall decides by name, address and port, never by content.** It doesn't check which website a program asks for inside an
  encrypted connection. A name that you block can still be reached by its bare address, or through another server, where
  everything else is allowed. To hold a Space to a few websites, set its internet access to *Only websites I list*.
- **Where a Space may reach every website, every name can be looked up**, and a program can carry a little data out in the names
  it asks for. The same holds for a rule that allows a port everywhere.
- **The network code is ours**, a small one written in Rust on an open library. That is why it runs shut in, and asks the engine.
  The last appliance before the internet (Tor, a VPN, Pi-hole) still hands its traffic to network code inside the engine, which
  lets it reach only what its kind needs.
- **Before 0.10, a version didn't know exact rules or blocks for every Space.** If you go back to one, they don't hold there.
- **A capture that you save is an ordinary file.** Every program of yours can read it, an assistant too. It holds the names that
  were looked up and, unless you save the headers only, whatever was not encrypted. Of a Space behind Tor or a VPN it shows
  what the Space reached.
- **A Space can't reach your local network**, but may reach your router at its public address. Keep the router's password set.

## Passwords and keys

- **A forgotten Space password can't be recovered**, by us or with the recovery key.
- **Choose a long master password.** Whoever copies SealedOff's folder can try passwords for as long as they like.
- **Keep the recovery key away from your Mac.** With it and a copy of the folder, someone can open every Space without a
  password of its own.
- **Back up SealedOff's folder.** The recovery key opens your Spaces. It can't bring them back.
- **Your Mac's password opens Spaces too**, except those with their own.
- **Lock your Mac.** Spaces that ask every time close then. The others stay open behind the Mac's lock.

## Your Mac and its other apps

- **A Mac that is taken over takes your Spaces with it.** Malware on it can read what you type and see.
- **Another app that runs as you can delete or damage SealedOff's files.** It can't read what is in your Spaces. It can put an
  older copy of a Space's disk back, and SealedOff can't tell (L-02).
- **File names give something away.** They are made from your Spaces' first names (L-28).
- **Any app can imitate a window.** Don't answer a question or a Touch ID prompt that you didn't expect (L-03, L-29).
- **The Mac app around the engine isn't open source** (L-15). It never gets your passwords or keys, and the engine
  [asks you itself](security-model.md#what-you-have-to-trust) about what matters most.
- **Input methods see what you type with them**, such as those for Japanese or Chinese. Password fields turn them off.

## AI assistants

**One inside a Space:**

- It can be misled by what it reads. It can use, change or send out anything in its Space, and any account signed in there.
- Give it one project, and a list of websites. Use access keys that can do little and expire soon.
- Check its work before you run it on your Mac.

**One on your Mac that you connect to SealedOff:**

- It sees your Spaces' names, settings, websites and apps, and sends what it sees to its maker. It doesn't see what is in
  them, nor your personas and throwaways.
- It can make things stricter by itself. Anything looser, and any deletion, takes your yes and your finger.
- The question to connect can't name the program behind it. Say yes only if you just asked for it.
- If it can control your screen, it can press what you can press.

## Apps and updates

- **Apps come from others.** Alpine Linux and each kit's makers sign theirs, and that is checked before they are installed.
  Whether an app is good is up to its maker.
- **What you or an assistant install with npm or pip, or as a Docker image, isn't checked by SealedOff.** It stays in that
  Space.
- **Docker Hub on a Space's list of websites lets files out too.** Anybody can have an account there, and anything in the Space
  can send to it.
- **An open Space keeps its older apps until it restarts.** Its window says so.
- **SealedOff doesn't update itself.** It tells you when there is a new version. Install it soon.

## Microphone and devices

- **A Space that may listen hears the whole room**, and so does every app in it.
- **A device belongs to the Space you give it to.** With a hardware wallet or security key, trust the device's own screen.
- **A drive opens on your Mac as soon as it comes back.** Treat it like a stranger's.
- ***Always use this device* goes by what the device says it is**, which another device can copy.

## Mac Spaces

- They have the same wall, but use more of macOS than a Linux Space does. For what you trust least, use a Linux Space.
- They can't use Tor, a VPN or your devices.
- Signing in to Apple there ties the Space to your Apple account.

## Traces and logs

- **A throwaway leaves nothing in SealedOff.** macOS, websites and your internet provider may still have traces.
- **The Audit log shows changes to it; it can't undo them.** It counts files and never names them, leaves out throwaways, and
  keeps 30 days unless you choose otherwise.

[← docs](README.md)
