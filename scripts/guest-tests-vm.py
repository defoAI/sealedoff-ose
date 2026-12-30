#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Runs the virtual machine of scripts/guest-tests.sh: starts it, serves its two disks and judges the results.

It takes the place that the engine has for a Space, and talks to the VM process (sealedoff-vmm) as the engine does: with
lines of JSON over a socket (crates/hypervisor/src/process). The VM process is confined as it is for any Space.

  python3 -I scripts/guest-tests-vm.py <folder> <kernel> <number of test programs>
  The folder holds sealedoff-vmm, initramfs.cpio and home.img.

How it works:
1. Each disk is offered over NBD on a Unix socket, without encryption.
2. The VM process is started with one end of a socket pair, and told to create and start the machine.
3. The machine's console is read until the tests are done, or until it ends early or takes too long.
4. The results on the console are counted. Each program has to have passed all its tests.

Where it fits:
- Called only by scripts/guest-tests.sh, which builds the test programs and packs the machine's first filesystem.
- crates/storage/src/nbd.rs is the real server for a Space's disk.
"""
import json
import os
import pathlib
import re
import secrets
import socket
import struct
import subprocess
import sys
import threading
import time

SILENT = 60  # how long the virtual machine may print nothing, in seconds
LONGEST = 240  # how long the whole run may take, in seconds
# The name the VM process gives the machine, and its console log.
SPACE = "guest-tests"

# The magic number before each option of the NBD handshake, and the options this server knows.
IHAVEOPT = 0x49484156454F5054
GO, INFO, ABORT = 7, 6, 2


def whole(s, n):
    """Reads exactly `n` bytes from the socket. Raises EOFError if the other side closes it before."""
    data = b""
    while len(data) < n:
        more = s.recv(n - len(data))
        if not more:
            raise EOFError
        data += more
    return data


def serve_disk(s, path):
    """Serves the file at `path` to one client over NBD, until the client disconnects."""
    size = path.stat().st_size
    # The handshake: greet the client with "NBDMAGIC" and the flags for the newer handshake without padding, and read
    # its flags.
    s.sendall(struct.pack(">QQH", 0x4E42444D41474943, IHAVEOPT, 3))
    whole(s, 4)
    # The client's options, until it asks to go on with the disk (GO).
    while True:
        _, option, length = struct.unpack(">QII", whole(s, 16))
        whole(s, length)

        def answer(kind, data=b""):
            """Sends one reply to the option that is being handled."""
            s.sendall(struct.pack(">QIII", 0x3E889045565A9, option, kind, len(data)) + data)

        # Tell it the size of the disk, and that it may be flushed and trimmed (the flags 1 << 2 and 1 << 5).
        if option in (GO, INFO):
            answer(3, struct.pack(">HQH", 0, size, 1 | 1 << 2 | 1 << 5))
            answer(1)
            if option == GO:
                break
        elif option == ABORT:
            return answer(1)
        # Refuse every other option as unknown.
        else:
            answer(0x80000001)
    # The requests: 0 reads, 1 writes, 2 ends the connection. Any other, such as a flush or a trim, needs no work here.
    with open(path, "r+b", buffering=0) as disk:
        while True:
            _, _, kind, handle, offset, length = struct.unpack(">IHH8sQI", whole(s, 28))
            data = b""
            if kind == 0:
                data = os.pread(disk.fileno(), length, offset)
            elif kind == 1:
                os.pwrite(disk.fileno(), whole(s, length), offset)
            elif kind == 2:
                return
            s.sendall(struct.pack(">II8s", 0x67446698, 0, handle) + data)


def offer_disk(work, name):
    """Serves the disk `name`.img in `work` on a socket of its own, and returns the address for the VM process.

    The disk is served in the background until this script ends.
    """
    path, at = work / f"{name}.img", work / name
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(str(at))
    listener.listen()

    def client(s):
        """Serves one connection."""
        try:
            serve_disk(s, path)
        except (EOFError, OSError):
            pass  # The virtual machine has ended.

    def clients():
        """Accepts connections and gives each a thread."""
        while True:
            threading.Thread(target=client, args=(listener.accept()[0],), daemon=True).start()

    threading.Thread(target=clients, daemon=True).start()
    return f"nbd+unix:///{secrets.token_hex(8)}?socket={at}"


class Vm:
    """The VM process and the socket it is controlled by. It is killed if it does not end by itself."""
    def __init__(self, work, kernel, disks):
        """Starts the VM process and has it create the machine with the given kernel and disks."""
        self.control, theirs = socket.socketpair()
        self.control.settimeout(30)
        self.lines = self.control.makefile("r")
        fd = theirs.fileno()
        # The shell puts the socket at file descriptor 3, where the VM process looks for it, and then becomes the VM
        # process.
        self.process = subprocess.Popen(
            ["/bin/sh", "-c", f'exec "$0" "$1" 3<&{fd} {fd}<&-', str(work / "sealedoff-vmm"), str(work)],
            env={}, cwd="/", pass_fds=[fd])
        theirs.close()
        # The settings of a Space with everything shut, and a machine with a console, a source of randomness and the
        # disks.
        settings = {"network": "None", "paste_in": "Block", "paste_out": "Block", "files": "Block",
                    "unlock": "withSealedOff", "sound": False, "no_card": True, "clipboard_clears_after": None}
        self.ask({"cmd": "create", "spec": {
            "space": SPACE, "settings": settings, "cpus": 4, "memory_mb": 3072, "kernel": str(kernel),
            "initramfs": str(work / "initramfs.cpio"),
            "devices": ["Console", "Entropy", *({"Disk": {"nbd": d}} for d in disks)]}})

    def ask(self, request):
        """Sends one request and returns the answer. Stops the script if the VM process refuses it or has ended."""
        self.control.sendall(json.dumps(request).encode() + b"\n")
        answer = json.loads(self.lines.readline() or '{"ok": false, "error": "the VM program ended"}')
        if not answer["ok"]:
            sys.exit(f"guest-tests: {request['cmd']}: {answer.get('error')}")
        return answer

    def end(self):
        """Closes the socket, which ends the VM process, and kills the process if it is still there after ten seconds.
        """
        self.control.shutdown(socket.SHUT_RDWR)
        try:
            self.process.wait(10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()


def watch(vm, console):
    """Waits for the tests to end. Returns the console's text, and the reason if the tests did not come to their end.

    The reason is None if they did.
    """
    began = heard = time.monotonic()
    said = ""
    while True:
        ended = vm.ask({"cmd": "state"})["state"] in ("Stopped", "Failed")
        text = console.read_text(errors="replace")
        if "guest-tests: end" in text:
            return text, None
        now = time.monotonic()
        if len(text) != len(said):
            said, heard = text, now
        if ended:
            return text, "the VM ended before its tests did"
        if now - heard > SILENT:
            return text, f"the VM said nothing for {SILENT} s"
        if now - began > LONGEST:
            return text, f"not done after {LONGEST} s"
        time.sleep(0.2)


def judge(text, programs):
    """Prints the result of each test program, and returns a list of what is wrong.

    `programs` is how many should have run. An ignored test is counted and printed, and is no failure.
    """
    # The line that the program inside prints after each test program (scripts/guest-tests.sh).
    bad = []
    ran = re.findall(r"guest-tests: ran (\S+) listed=(\d+) passed=(\d+) ignored=(\d+) code=(\d+)", text)
    for name, listed, passed, ignored, code in ran:
        left_out = f", {ignored} ignored" if ignored != "0" else ""
        print(f"  {name}: {passed} of {listed} passed{left_out}")
        if int(listed) != int(passed) + int(ignored) or code != "0":
            bad.append(f"{name}: {passed} of {listed} passed, exit code {code}")
    # Every program has to have run, and at least one test, so that a run that tested nothing cannot pass.
    if len(ran) != programs:
        bad.append(f"{len(ran)} of {programs} test programs ran")
    if not sum(int(r[2]) for r in ran):
        bad.append("no test ran")
    return bad


def main():
    """Runs the machine with its two disks, and fails if anything in it did."""
    work, kernel, programs = pathlib.Path(sys.argv[1]).resolve(), sys.argv[2], int(sys.argv[3])
    # A Space's home is always its second disk, /dev/vdb. So an empty first disk is added.
    (work / "system.img").write_bytes(bytes(1 << 20))
    vm = Vm(work, kernel, [offer_disk(work, "system"), offer_disk(work, "home")])
    try:
        vm.ask({"cmd": "start"})
        text, early = watch(vm, work / f"{SPACE}.console.log")
    finally:
        vm.end()
    # Print which kernel ran the tests, then the result of each program.
    kernel_line = re.search(r"guest-tests: (kernel .*)", text)
    print(f"  {kernel_line.group(1).strip() if kernel_line else 'the kernel never got to the tests'}")
    bad = judge(text, programs)
    if early:
        bad.insert(0, early)
    # The whole console is only shown when something went wrong.
    if bad:
        print(text)
        sys.exit("guest-tests: " + "; ".join(bad))
    print("guest-tests: passed")


main()
