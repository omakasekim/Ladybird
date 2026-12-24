#!/usr/bin/env python3
"""Write a home with an old version of Ladybird, for the upgrade tests.

    make_home.py --bin DIR --root /tmp/lbfix [--stop kill|clean] [--keep-running]

DIR holds that version's `ladybirdd` and `lb` (build them from `git archive vX.Y.Z`). The home is
ROOT/home and everything it refers to is under ROOT, with a made up prompt and user. Nothing of the
real user is read: HOME, LADYBIRD_HOME and the shell's start files are all in ROOT. Without
--stop clean the server ends with `kill -9`, the harder case. Files that only matter while a server
runs, and the TLS key, are removed, and the name of this computer is replaced (scrub_host.py). To store a fixture:

    cp -R /tmp/lbfix/home crates/lb-server/tests/fixtures/home-X.Y.Z
"""

import argparse
import json
import os
import pathlib
import signal
import socket
import subprocess
import sys
import time

from scrub_host import scrub

ap = argparse.ArgumentParser()
ap.add_argument("--bin", required=True, type=pathlib.Path)
ap.add_argument("--root", required=True, type=pathlib.Path)
ap.add_argument("--stop", choices=["kill", "clean"], default="kill")
ap.add_argument("--keep-running", action="store_true")
a = ap.parse_args()
root, bins = a.root, a.bin.resolve()
if root.exists():
    sys.exit(f"{root} is there already")
home, user, work, repo = root / "home", root / "user", root / "work", root / "work/repo"
for d in (home, user, repo):
    d.mkdir(parents=True)
os.chmod(home, 0o700)

env = {
    "HOME": str(user),
    "LADYBIRD_HOME": str(home),
    "LADYBIRD_NO_OSASCRIPT": "1",
    "LADYBIRD_NO_NOTIFY": "1",
    "PATH": f"{root}/bin:{bins}:/usr/bin:/bin:/usr/sbin:/sbin",
    "SHELL": "/bin/zsh",
    "LANG": "en_US.UTF-8",
    "USER": "demo",
    "LOGNAME": "demo",
    "GIT_CONFIG_NOSYSTEM": "1",
}
(user / ".zshrc").write_text("PS1='demo %~ $ '\n")
(user / ".gitconfig").write_text("[user]\n name = demo\n email = demo@example.com\n")

(root / "bin").mkdir()
agent = root / "bin/claude"
agent.write_text(
    "#!/bin/sh\n# Stands in for a coding agent: one commit, then it is done.\n"
    'echo "agent says: $*"\necho work >agent.txt\ngit add agent.txt\ngit commit -qm "agent work"\n'
)
agent.chmod(0o755)


def run(*args, cwd=work, ok=True):
    r = subprocess.run(list(map(str, args)), cwd=cwd, env=env, capture_output=True, text=True, timeout=60)
    if ok and r.returncode != 0:
        raise SystemExit(f"{args}: {r.returncode}\n{r.stdout}\n{r.stderr}")
    return r.stdout.strip()


def lb(*args, **kw):
    return run(bins / "lb", *args, **kw)


def call(method, params, **kw):
    return json.loads(lb("--json", "call", method, json.dumps(params), **kw) or "null")


def until(what, f, secs=20):
    end = time.time() + secs
    while not f():
        if time.time() > end:
            raise SystemExit(f"timeout: {what}")
        time.sleep(0.1)


run("git", "init", "-qb", "main", cwd=repo)
(repo / "a.txt").write_text("one\n")
run("git", "add", ".", cwd=repo)
run("git", "commit", "-qm", "first", cwd=repo)

(home / "init.lua").write_text("ladybird.set { scrollback_lines = 5000 }\n")
log = open(root / "server.err", "w")
server = subprocess.Popen(
    [str(bins / "ladybirdd"), "--home", str(home), "--port", "0"],
    cwd=work, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
)
try:
    until("server", lambda: (home / "server.json").exists())
    version = json.loads((home / "server.json").read_text())["version"]
    new = tuple(map(int, version.split("."))) >= (0, 7, 0)

    # Sessions, tabs, splits, labels, statuses, a fork.
    st = call("state.get", {})
    for s in st["sessions"]:
        call("session.kill", {"session": s["id"]}, ok=False)
    call("session.create", {"name": "alpha", "cwd": str(work)})
    call("session.create", {"name": "beta", "cwd": str(repo)})

    def first(name):
        s = next(s for s in call("state.get", {})["sessions"] if s["name"] == name)
        node = s["tabs"][0]["layout"]
        while "pane" not in node:
            node = node["children"][0]
        return node["pane"]

    p = first("alpha")
    text = (
        "printf '\\033[1;31mRED-BOLD\\033[0m 한국어 😀 \\033[4mline\\033[0m\\n'; "
        "for i in $(seq 1 3000); do echo \"scroll line $i\"; done; echo MARK-IN-''SCROLLBACK\r"
    )
    call("pane.input", {"target": p, "data": text})
    until("marker", lambda: "MARK-IN-SCROLLBACK" in lb("capture", p))
    call("pane.label", {"target": p, "label": "main"})
    lb("split", p, "--direction", "right")
    call("tab.create", {"session": "alpha", "title": "second"})
    call("status.set", {"target": p, "state": "waiting", "reason": "upgrade"})
    lb("branch", "main", "--label", "fork")

    # History from the shell integration, with a failure.
    b = first("beta")
    call("pane.label", {"target": b, "label": "worker"})
    for line in ("echo MARK-HISTORY", "false"):
        call("pane.input", {"target": b, "data": line + "\r"})
        time.sleep(1)
    until("history", lambda: "MARK-HISTORY" in lb("history", "MARK-HIST", ok=False))

    # Settings, shares, a layout, a remote server.
    call("config.set", {"key": "font.size", "value": 17})
    call("config.set", {"key": "theme", "value": "Ladybird Day"})
    call("share.create", {"session": "alpha", "read_only": True, "label": "forever"})
    call("share.create", {"session": "beta", "label": "week", "expires_s": 604800})
    lb("layout", "save", "kept", "--session", "alpha")
    info = json.loads((home / "server.json").read_text())
    lb("connect", f"ws://127.0.0.1:{info['port']}/ws", "--name", "far", "--token", info["token"])

    # A plan, a runbook, an agent in a worktree, a fleet.
    (work / "plan.toml").write_text(
        'name = "kept-plan"\n[[task]]\nid = "a"\ncommand = "echo a"\n[[task]]\nid = "b"\ncommand = "echo b"\ndepends_on = ["a"]\n'
    )
    lb("plan", "run", "plan.toml")
    (work / "book.md").write_text("# Book\n\n```sh\necho step one\n```\n")
    lb("runbook", "trust", "--yes", "book.md")
    lb("runbook", "book.md", "--yes", ok=False)
    lb("agent", "spawn", "claude", "--label", "helper", "--worktree", "--prompt", "do it", cwd=repo)
    if new:
        lb("fleet", "run", "-a", "claude*2", "--check", "test -f agent.txt", "--name", "race", "--wait", "add it", cwd=repo)
        # Closed a moment before the end, so it can still be brought back.
        t = call("tab.create", {"session": "beta", "title": "closed"})
        call("tab.close", {"tab": t["tab"]["id"] if isinstance(t.get("tab"), dict) else t["tab"]})
    # Scrollback is written every 2 seconds.
    time.sleep(3)
finally:
    if a.keep_running:
        print(server.pid)
    elif a.stop == "clean" and server.poll() is None:
        lb("kill-server", ok=False)
        server.wait(20)
    else:
        server.send_signal(signal.SIGKILL)
        server.wait()
if not a.keep_running:
    for f in ("server.json", "ladybird.sock", "ladybirdd.lock", "server.log"):
        (home / f).unlink(missing_ok=True)
    subprocess.run(["rm", "-rf", str(home / "tls"), str(home / "logs"), str(home / "shell")], check=True)
    scrub(home, socket.gethostname())
    print(f"{version}: {home}")
