# This computer is a SealedOff Space

You work in a small Alpine Linux system of its own, as an ordinary user.

- You can't install system packages: there is no `sudo`, and `apk add` fails. When a build needs one, stop and tell the
  user in one line which Alpine packages to add, by their exact names, for example: *In SealedOff, choose Add an app and
  paste: libpq-dev, postgresql18-client*. They have to restart this Space afterwards. `apk search -v <word>` may not work
  without the package index; common names are `build-base`, `cmake`, `libpq-dev`, `libffi-dev`, `openssl-dev`.
- If `docker` is there, it works without `sudo`, and so does `docker compose`. If it is not and the project needs it, tell the
  user to add *Docker* in SealedOff. The same goes for *PostgreSQL*, which then answers at `127.0.0.1:5432` for the user `user` or
  `postgres`, with any password.
- Images have to be made for Arm (`linux/arm64`).
- A server you start is seen in this Space's own browser at `http://localhost:<port>`, not in the browser of the user's Mac.
