#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Keeps Alpine's packages on this Mac, so that development and tests download each of them once.

A template is built in a virtual machine that installs its packages from Alpine. Tests build templates again and again,
and this small web server stands between them and Alpine's servers. It checks nothing it passes on: apk inside the
virtual machine checks the signature of every package.

  scripts/dev-mirror.py --ensure    starts it in the background if it is not running, and prints its port
  scripts/dev-mirror.py             runs it in this terminal

  SEALEDOFF_MIRROR_PORT     the port to listen on (8391)
  SEALEDOFF_MIRROR_DIR      the folder to keep files in (.cache/mirror of the main checkout, so that worktrees share it)
  SEALEDOFF_MIRROR_FRESH    after how many seconds an index or a catalog is asked for again (a day)

How it works:
1. It listens on this Mac only, and takes requests for /<host>/<path> where the host is one of HOSTS.
2. A package never changes under its name, so it is fetched once. Any other file is asked for again when it is a day
   old.
3. A file is sent on while it is being fetched, and kept only if it arrived whole.
4. After an hour without a request the server ends by itself.

Where it fits:
- Started by `ensure_mirror` in scripts/lib.sh, which passes its port on as SEALEDOFF_MIRROR.
- crates/engine/src/templates/reach.rs leads a builder's requests here when that variable is set.
"""
import http.client
import http.server
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

# The port on this Mac. One mirror serves every checkout, so it is always the same port.
PORT = int(os.environ.get("SEALEDOFF_MIRROR_PORT", "8391"))
# The hosts this mirror stands in for: Alpine's packages and app catalog, and Mozilla's downloads.
HOSTS = ("dl-cdn.alpinelinux.org", "appstream.alpinelinux.org",
         "releases.mozilla.org", "archive.mozilla.org")
# After how many seconds a file that can change is asked for again, and after how many without a request the mirror
# ends.
FRESH = int(os.environ.get("SEALEDOFF_MIRROR_FRESH", str(24 * 3600)))
IDLE = 3600
# The answer to a request for `/`, by which `running` tells this mirror from another program on the same port.
HELLO = b"sealedoff dev mirror\n"
# One part of a path. It cannot begin with a dot, so no request leaves the folder or reaches a half-fetched `.part-`
# file.
PART = re.compile(r"[A-Za-z0-9_+~=@%-][A-Za-z0-9._+~=@%:-]*\Z")

# A lock for each file that was ever asked for, and the lock that guards that table.
locks, locks_guard = {}, threading.Lock()
# When the last request came in, for `idle` in `main`.
last_request = time.time()


def folder():
    """Returns the folder for kept files: the one in SEALEDOFF_MIRROR_DIR, or .cache/mirror of the main checkout."""
    named = os.environ.get("SEALEDOFF_MIRROR_DIR")
    if named:
        return pathlib.Path(named)
    here = pathlib.Path(__file__).resolve().parent.parent
    common = subprocess.run(
        ["git", "-C", str(here), "rev-parse", "--path-format=absolute", "--git-common-dir"],
        capture_output=True, text=True,
    ).stdout.strip()
    root = pathlib.Path(common).parent if common else here
    return root / ".cache" / "mirror"


class Handler(http.server.BaseHTTPRequestHandler):
    """One connection from a builder, which can carry several requests."""
    protocol_version = "HTTP/1.1"
    timeout = 120

    def do_HEAD(self):
        """Answers like `do_GET`, which leaves out the body for a HEAD request."""
        self.do_GET()

    def do_GET(self):
        """Sends the file that was asked for, from the folder or from its own server."""
        global last_request
        last_request = time.time()
        if self.path == "/":
            return self.plain(200, HELLO)
        parts = self.path.lstrip("/").split("/")
        if parts[0] not in HOSTS or len(parts) < 2 or not all(PART.match(p) for p in parts):
            return self.plain(404, b"not here\n")
        file = self.server.folder.joinpath(*parts)
        with locks_guard:
            lock = locks.setdefault(str(file), threading.Lock())
        # One request fetches the file. Any other request for the same file waits here and then gets the kept copy.
        with lock:
            if not self.kept(file):
                return self.fetch(parts, file)
        self.send_file(file, "kept")

    def kept(self, file):
        """Returns whether the kept copy of `file` can be used without asking its server."""
        try:
            age = time.time() - file.stat().st_mtime
        except FileNotFoundError:
            return False
        return file.suffix == ".apk" or age < FRESH

    def fetch(self, parts, file):
        """Fetches `file` from its server, keeps it and sends it to the client at the same time.

        `parts` is the address: the host, then the path. The caller holds the lock of this file.
        """
        req = urllib.request.Request("https://" + "/".join(parts), headers={"User-Agent": "apk-cache"})
        # A copy that is only old is fetched again only if it changed.
        if file.exists():
            req.add_header("If-Modified-Since", self.date_time_string(int(file.stat().st_mtime)))
        try:
            r = urllib.request.urlopen(req, timeout=60)
        except urllib.error.HTTPError as e:
            # The kept copy is still the newest: count its age from now.
            if e.code == 304:
                os.utime(file)
                return self.send_file(file, "unchanged")
            if e.code == 404 and file.suffix == ".apk":
                # The package is gone from the repository, so the index that named it is out of date: fetch the index
                # again next time.
                (file.parent / "APKINDEX.tar.gz").unlink(missing_ok=True)
            return self.plain(e.code, b"the repository refused\n")
        except OSError as e:
            # There is no network: an old copy is better than none.
            if file.exists():
                return self.send_file(file, "offline")
            return self.plain(502, f"{e}\n".encode())
        # Send each block on as it arrives and write it to a temporary file, which gets its real name only when it is
        # complete.
        with r:
            length = r.headers.get("Content-Length")
            file.parent.mkdir(parents=True, exist_ok=True)
            fd, part = tempfile.mkstemp(dir=file.parent, prefix=".part-")
            got, client = 0, self.command == "GET"
            try:
                with os.fdopen(fd, "wb") as out:
                    self.send_response(200)
                    if length:
                        self.send_header("Content-Length", length)
                    # The length is not known, so the end of the connection has to mark the end of the file.
                    else:
                        self.send_header("Connection", "close")
                        self.close_connection = True
                    self.end_headers()
                    while chunk := r.read(1 << 16):
                        out.write(chunk)
                        got += len(chunk)
                        if client:
                            try:
                                self.wfile.write(chunk)
                            except OSError:
                                # The client has gone. The download goes on, because the next request will want the
                                # file.
                                client = False
                # A download that ended early is no file.
                if length and got != int(length):
                    raise OSError(f"{got} of {length} bytes")
                os.replace(part, file)
                self.say("fetched", got)
            except (OSError, http.client.HTTPException) as e:
                # The headers have been sent, so an error can only be shown by closing the connection.
                pathlib.Path(part).unlink(missing_ok=True)
                self.close_connection = True
                self.say(f"failed ({e})", got)

    def send_file(self, file, how):
        """Sends a kept file. `how` is the word for the log that says why the copy was used."""
        with open(file, "rb") as f:
            size = os.fstat(f.fileno()).st_size
            self.send_response(200)
            self.send_header("Content-Length", str(size))
            self.end_headers()
            if self.command == "GET":
                while chunk := f.read(1 << 20):
                    self.wfile.write(chunk)
        self.say(how, size)

    def plain(self, code, body):
        """Sends a short answer of plain text with the status `code`."""
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command == "GET":
            self.wfile.write(body)

    def say(self, how, size):
        """Prints a line for the log: the time, what happened, the size and the path."""
        print(f"{time.strftime('%H:%M:%S')} {how} {size} {self.path}", flush=True)

    def log_message(self, *args):
        """Replaces the log lines of Python's own server, which would repeat `say`."""
        pass


def running():
    """Returns whether a mirror answers on the port."""
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{PORT}/", timeout=2) as r:
            return r.read() == HELLO
    except OSError:
        return False


def ensure():
    """Starts a mirror in the background unless one is running, waits until it answers, and prints its port."""
    if not running():
        where = folder()
        where.mkdir(parents=True, exist_ok=True)
        with open(where / "mirror.log", "ab") as log:
            subprocess.Popen(
                [sys.executable, "-I", os.path.abspath(__file__)],
                stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True,
            )
        # Wait up to five seconds for it to answer.
        for _ in range(50):
            if running():
                break
            time.sleep(0.1)
        else:
            sys.exit(f"dev-mirror: did not start on port {PORT}; see {where / 'mirror.log'}")
    print(PORT)


def main():
    """Runs the server until no request has come for an hour."""
    if sys.argv[1:] == ["--ensure"]:
        return ensure()
    if sys.argv[1:]:
        sys.exit(__doc__)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    server.daemon_threads = True
    server.folder = folder()
    server.folder.mkdir(parents=True, exist_ok=True)

    def idle():
        """Stops the server when the last request is IDLE seconds old. Runs in a thread of its own."""
        while time.time() - last_request < IDLE:
            time.sleep(30)
        server.shutdown()

    threading.Thread(target=idle, daemon=True).start()
    print(f"dev-mirror: 127.0.0.1:{PORT}, keeping in {server.folder}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
