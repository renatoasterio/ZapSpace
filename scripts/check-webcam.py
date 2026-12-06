#!/usr/bin/env python3
"""Runs zapspace-webcam for a few seconds and checks what it writes.

    scripts/check-webcam.py <path to zapspace-webcam> [--pretend]

It counts what the helper says (see crates/zapspace-webcam/src/main.rs) and fails unless
encoded pictures came out, the first of them whole and in Annex-B, with the user's own
small picture beside them. Used by the Linux workflow against a virtual camera, and by
the Linux and Windows workflows with --pretend.
"""
import struct
import subprocess
import sys
import time

MARK = 0x4D41435A


def main() -> int:
    helper, *rest = sys.argv[1:]
    child = subprocess.Popen([helper, *rest], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    seen = {1: 0, 2: 0, 3: 0, 4: 0}
    first = None
    notices = []
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        header = child.stdout.read(20)
        if len(header) < 20:
            break
        mark, kind, a, b, c = struct.unpack("<5I", header)
        if mark != MARK:
            print(f"not the helper's stream: {header!r}")
            return 1
        length = a if kind == 1 else a * b * 4 if kind in (2, 3) else 0
        payload = child.stdout.read(length)
        seen[kind] = seen.get(kind, 0) + 1
        if kind == 1 and first is None:
            first = (b, payload[:4])
        if kind == 4:
            notices.append(a)
    child.stdin.write(b"Q\0\0\0\0")
    child.stdin.close()
    child.wait(timeout=5)
    print(f"encoded {seen[1]}, own pictures {seen[3]}, notices {notices}")
    if notices or seen[1] < 30 or seen[3] < 15:
        return 1
    if first != (1, b"\0\0\0\1"):
        print(f"the first picture was not whole and Annex-B: {first}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
