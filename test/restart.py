#!/usr/bin/env python3
"""Run deck on a pseudo terminal, rebuild its binary under it, and check
that it restarts only when no turn runs and the prompt is empty, on the
same session, and keeps what was typed.

    cargo build && test/restart.py

Claude is a stand-in that logs each start and answers each prompt, the
ones with "slow" after two seconds. HOME is a temporary folder, and deck
runs from a copy, so nothing touches a real session or the real binary.
"""

import fcntl
import json
import os
import pty
import select
import shutil
import struct
import sys
import tempfile
import termios
import time

ID = "11111111-2222-4333-8444-555555555555"
CLAUDE = """#!/bin/sh
echo "start $$ $*" >> "$HOME/starts"
while read -r line; do
  echo "$line" >> "$HOME/prompts"
  case "$line" in *slow*) sleep 2 ;; esac
  echo '{"type":"result","subtype":"success","result":"done","is_error":false}'
done
"""


def read(fd: int, seconds: float) -> bytes:
    out, end = b"", time.time() + seconds
    while time.time() < end:
        if select.select([fd], [], [], 0.1)[0]:
            try:
                out += os.read(fd, 65536)
            except OSError:
                break
    return out


def rebuild(src: str, dst: str) -> None:
    """Put a new file where deck runs from, as cargo does."""
    shutil.copy(src, dst + ".new")
    os.rename(dst + ".new", dst)


def main() -> int:
    built = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "debug", "deck")
    tmp = tempfile.mkdtemp()
    work = os.path.join(tmp, "work")
    os.makedirs(work)
    os.makedirs(os.path.join(tmp, ".cc-sessions"))
    with open(os.path.join(tmp, ".cc-sessions", "bookmarks.json"), "w") as fh:
        json.dump({"sessions": {ID: {"path": work, "tags": ["scratch"]}}}, fh)
    proj = os.path.join(tmp, ".claude", "projects", "work")
    os.makedirs(proj)
    with open(os.path.join(proj, ID + ".jsonl"), "w") as fh:
        fh.write(json.dumps({"type": "user", "cwd": work, "message": {"role": "user", "content": "hi"}}) + "\n")
    claude = os.path.join(tmp, "claude")
    with open(claude, "w") as fh:
        fh.write(CLAUDE)
    os.chmod(claude, 0o755)
    deck = os.path.join(tmp, "deck")
    shutil.copy(built, deck)
    starts = os.path.join(tmp, "starts")

    def count() -> int:
        return len(open(starts).read().splitlines()) if os.path.exists(starts) else 0

    pid, fd = pty.fork()
    if pid == 0:
        env = dict(os.environ, HOME=tmp, DECK_CLAUDE=claude, TERM="xterm-256color")
        os.execve(deck, [deck, "scratch"], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    read(fd, 2.0)
    got = {}

    # A turn runs while the binary is rebuilt and text is typed: no restart.
    os.write(fd, b"slow\r")
    read(fd, 0.5)
    rebuild(built, deck)
    read(fd, 1.2)
    os.write(fd, b"draft text")
    screen = read(fd, 3.0)
    got["typed text kept, no restart"] = count() == 1 and b"draft text" in screen

    # Emptied by hand: still no restart, as no turn ended.
    os.write(fd, b"\x7f" * len("draft text"))
    read(fd, 1.0)
    got["emptied prompt alone, no restart"] = count() == 1

    # The next turn ends with the prompt empty: restart, same pid, same session.
    os.write(fd, b"go\r")
    read(fd, 3.0)
    lines = open(starts).read().splitlines() if os.path.exists(starts) else []
    got["restart after the turn"] = count() == 2 and f"--resume {ID}" in lines[-1]
    got["same pid"] = os.path.exists(f"/proc/{pid}") and os.readlink(f"/proc/{pid}/exe") == deck

    # Idle with an empty prompt: the first wake that sees the rebuild restarts it.
    rebuild(built, deck)
    os.write(fd, b"\x1b[I")  # focus in: a wake with no key
    read(fd, 3.0)
    got["restart when idle"] = count() == 3

    # Keys typed while it restarts reach the prompt, before or after.
    rebuild(built, deck)
    os.write(fd, b"\x1b[I")
    time.sleep(0.03)
    os.write(fd, b"abc")
    read(fd, 3.0)
    os.write(fd, b"\r")
    read(fd, 1.0)
    last = open(os.path.join(tmp, "prompts")).read().splitlines()[-1]
    got["keys typed during a restart kept"] = '"abc"' in last and count() == 4

    os.kill(pid, 9)
    os.waitpid(pid, 0)
    for k, v in got.items():
        print(f"{'ok  ' if v else 'FAIL'} {k}")
    shutil.rmtree(tmp, ignore_errors=True)
    return 0 if all(got.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
