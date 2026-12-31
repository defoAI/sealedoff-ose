# SealedOff 0.9

## Tools, Docker and PostgreSQL in a Space

- **Tools in *Add an app*.** Commands and libraries such as *ffmpeg* or *libpq-dev*, for one Space or for every Space on its template.
- **Docker, as a kit.** `docker compose up` works in a Space, with image builds, volumes and ports. Nobody in the Space is an administrator for it, and your Mac asks you before Docker is added.
- **PostgreSQL, as a kit.** It starts with the Space and keeps its data there. An update never changes its major version.
- **What they keep is part of the Space.** A snapshot and a clone of everything bring it along. A clone of the apps only, and a Space file, don’t.
- **Apps can’t gain rights any more** by starting a program that has more of them.

## Good to know

- After this update every template is built again once, by itself. That needs the internet and takes a while. A Space gets it when it next starts.
- A Space has to start again after you add a tool or a kit to it. One with a container running or a database in use is never restarted by itself.
- A Space with Docker or PostgreSQL in it can take up to 10 seconds to stop.
- Docker images have to be made for Arm. Those made only for Intel don’t run.
- In a Space with Docker, programs can use more of that Space’s Linux. Your Mac and your other Spaces are behind the same wall as before.
- If you have 0.8.1, this version comes by itself. From 0.7 or 0.8.0, download it once at *sealedoff.app*. Your Spaces stay as they are.
