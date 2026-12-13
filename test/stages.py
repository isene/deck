#!/usr/bin/env python3
"""Run deck on a pseudo terminal and check that its bar says where a turn
has got to: sending, asking Anthropic, a failed call tried again (in red,
with a line in the tool log), thinking, writing. The tool log says when the
prompt went to Anthropic and when Anthropic took it.

    cargo build && test/stages.py

Claude is a stand-in that walks through the stages Claude Code reports,
1.5 seconds each. HOME is a temporary folder, so nothing touches a real
session.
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
STEPS = [
    '{"type":"system","subtype":"status","status":"requesting"}',
    '{"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":1200,"error_status":null,"error":"unknown"}',
    '{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant"}},"parent_tool_use_id":null}',
    '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}},"parent_tool_use_id":null}',
    '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}},"parent_tool_use_id":null}',
    '{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}',
]
CLAUDE = "#!/bin/sh\nwhile read -r line; do\n  sleep 1.5\n" + "".join(
    f"  echo '{s}'\n  sleep 1.5\n" for s in STEPS
) + """  echo '{"type":"result","subtype":"success","result":"done","is_error":false}'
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

    pid, fd = pty.fork()
    if pid == 0:
        env = dict(os.environ, HOME=tmp, DECK_CLAUDE=claude, TERM="xterm-256color")
        os.execve(built, [built, "scratch"], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
    read(fd, 2.0)
    os.write(fd, b"go\r")
    got = {}
    got["sending at once"] = b"sending 0:0" in read(fd, 1.3)
    seen = read(fd, 1.5)
    got["asking Anthropic"] = b"asking Anthropic" in seen
    got["sent to Anthropic in the log"] = b"sent to Anthropic" in seen
    seen = read(fd, 1.5)
    got["a failed call in the log"] = b"Anthropic: no connection, try 1 of 10" in seen
    got["retrying in red"] = b"203m" in seen and b"retrying" in seen
    got["Anthropic has it in the log"] = b"Anthropic has it (" in read(fd, 1.5)
    got["thinking"] = b"thinking 0:0" in read(fd, 3.0)
    got["writing"] = b"writing 0:0" in read(fd, 1.5)
    got["the answer"] = b"done" in read(fd, 2.0)

    os.kill(pid, 9)
    os.waitpid(pid, 0)
    for k, v in got.items():
        print(f"{'ok  ' if v else 'FAIL'} {k}")
    shutil.rmtree(tmp, ignore_errors=True)
    return 0 if all(got.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
