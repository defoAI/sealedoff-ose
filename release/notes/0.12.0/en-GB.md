# SealedOff 0.12.0

## Pause a Space, and find it as you left it

- **Pause** keeps every app in a Space as it is, unsaved work too. **Resume** brings it all back, even after you quit SealedOff or restart your Mac. It is on each running Space’s card, on its page and in the sidebar.
- **It is sealed while it is paused.** What was in the Space’s memory is on your Mac’s disk under that Space’s own key. Its open apps are in there as well as its files, so Stop is the stronger choice when you don’t need it back as it was.
- **Stop says what would be lost** when apps are open, a container runs or a database is in use, and offers to pause instead. **Stop all…** and quitting SealedOff let you pause everything too.
- **A Space that asks for Touch ID or its own password is now paused and sealed** when your Mac locks, instead of stopping. A Space that is Locked down still stops.
- An update of macOS, or of SealedOff, can stop a paused Space’s apps from coming back. It then starts fresh, with your saved files. Resume paused Spaces and save your work before you update.
- Incognito, throwaways and Mac Spaces can’t be paused.

## A home folder like any other

- **Your files in a Space are now in /home/user**, with Documents, Downloads, Pictures, Music, Videos and Desktop there from the start. Nothing is moved: it is the same disk in another place, and the old path still leads to it.
- A program that remembers folders by their path, such as an editor’s open files for a project, can start without them once. The files are still there.

## A start-up script, for people who write them

- **A Space can have a script that sets it up each time it starts**: names, certificates, servers. Turn on Advanced, and choose its folder on the Space’s page under General. The folder needs a file called run.
- **It has full control of that Space**, and nobody at SealedOff has looked at it. So SealedOff asks you in a window of its own before it runs, and the Space’s card says that it has one. It gets nothing from your Mac or your other Spaces.
- **Apps wait for it**, and the page shows how it ended and what it printed. A clone of the Space has the same script.
- **Names that the script makes the Space’s own** are listed in a file called names in the folder. SealedOff never looks them up on the internet for that Space.
- Turning a script off doesn’t undo what it changed in your files. A Space that may run one is handed no USB device.

## Also

- Your Spaces from earlier versions open as before.
- SealedOff itself is in English. Other languages follow once native speakers have checked them.
