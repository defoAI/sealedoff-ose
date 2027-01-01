# SealedOff 0.11.0

## Pause a Space, and find it as you left it

- **Pause** keeps every app in a Space as it is, unsaved work too. **Resume** brings it all back, even after you quit SealedOff or restart your Mac. It is on each running Space’s card, on its page and in the sidebar.
- **It is sealed while it is paused.** What was in the Space’s memory is on your Mac’s disk under that Space’s own key, and your Mac gets the memory back. Resuming asks what opening the Space asks.
- **Paused, a Space leaves more behind than when it is stopped:** its open apps as well as its files, both sealed. Stop is the stronger choice when you don’t need it back as it was.
- An update of macOS, or of SealedOff, can stop a paused Space’s apps from coming back. It then starts fresh, with your saved files. So SealedOff doesn’t update itself while a Space is paused, unless you press *Restart to update*. Before you do, or before you update macOS, resume paused Spaces and save your work.
- **The firewall holds for a resumed Space as it stands now.** What you blocked while the Space was paused is blocked from the moment it is back. A recording of what a Space sends ends when it is paused.
- **Cloning a paused Space** copies its saved files, not its open apps, and leaves it paused.

## Stop always works

- **Stop says what would be lost** when apps are open, a container runs or a database is in use, and offers to pause instead. Otherwise it stops at once.
- **A Space that isn’t closing** is stopped for you after 8 seconds, or 10 with Docker or PostgreSQL in it. **Stop now** ends it sooner.
- **Stop all…** asks once: pause everything, or stop everything. **⌥⌘.** stops everything without asking.
- **Quitting** lets you pause your Spaces, so they are there next time.

## When your Mac locks

- **A Space that asks for Touch ID or its own password is now paused and sealed** when your Mac locks, instead of stopping. A Space that is Locked down still stops.

## Also

- Incognito, throwaways and Mac Spaces can’t be paused.
- Each Space’s page says who can open it, and can ask for Touch ID with one press.
- Your Spaces from earlier versions open as before.
- On a busy Mac, SealedOff could very rarely take a text it had put on the Mac’s clipboard for something you copied there. It no longer does.
- SealedOff itself is in English. Other languages follow once native speakers have checked them.
