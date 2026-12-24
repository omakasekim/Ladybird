#!/usr/bin/env python3
"""Take this computer's name out of a home made by make_home.py.

    scrub_host.py HOME [NAME]

The history keeps the name with every command. It is replaced by a made up one of the same length
in history.db and in its write-ahead log, whose checksums are then written anew, so the log stays as
the old version left it. NAME: the name to look for (this computer's).
"""

import pathlib
import socket
import struct
import sys


def checksum(data, order, s0, s1):
    words = struct.unpack(f"{order}{len(data) // 4}I", data)
    for a, b in zip(words[::2], words[1::2]):
        s0 = (s0 + a + s1) & 0xFFFFFFFF
        s1 = (s1 + b + s0) & 0xFFFFFFFF
    return s0, s1


def scrub(home, name):
    old = name.encode()
    new = (b"computer-" * (len(old) // 9 + 1))[: len(old) - 1] + b"x"
    db, wal = home / "history.db", home / "history.db-wal"
    db.write_bytes(db.read_bytes().replace(old, new))
    if not wal.exists() or not wal.stat().st_size:
        return
    log = bytearray(wal.read_bytes().replace(old, new))
    magic, _, page = struct.unpack(">3I", log[:12])
    order = ">" if magic & 1 else "<"
    salts = bytes(log[16:24])
    s = checksum(log[:24], order, 0, 0)
    assert s == struct.unpack(">2I", log[24:32]), "not a write-ahead log"
    for at in range(32, len(log) - page - 23, 24 + page):
        # Frames of an earlier round of the log are not read any more.
        if log[at + 8 : at + 16] != salts:
            break
        s = checksum(log[at : at + 8] + log[at + 24 : at + 24 + page], order, *s)
        log[at + 16 : at + 24] = struct.pack(">2I", *s)
    wal.write_bytes(log)


if __name__ == "__main__":
    scrub(pathlib.Path(sys.argv[1]), sys.argv[2] if len(sys.argv) > 2 else socket.gethostname())
