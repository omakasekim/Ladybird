#!/usr/bin/env bash
# Removes old builds of Ladybird's own crates from target/. Cargo keeps them all: every new version,
# feature or compiler flag leaves the programs of the one before behind, many gigabytes a day.
#
#   scripts/sweep-builds.sh [--wait SECONDS] [HOURS]
#
# What goes, in target/debug and target/release: the folders build/lb_*/*, build/ladybird*/*,
# incremental/lb_* and incremental/ladybird* in which no file is newer than HOURS (default 3). The next
# build makes again what it needs. Other libraries stay, and so does everything outside of target/.
#
# Cargo's locks are held meanwhile, so that no build is in the middle of it. Cargo holds none while it
# runs tests, so programs that run out of these folders are looked for as well. If there is a build or
# a test, this waits for SECONDS (default 45) and then gives up without removing anything.
#
# Exit 0: done; the last line says how much was freed. 1: given up. 2: wrong arguments.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
wait=45 hours=3
number() { case "$1" in '' | . | *[!0-9.]* | *.*.*) echo "\"$1\" is not a number (see --help)" >&2; exit 2 ;; esac; }
while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help) awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$0"; exit 0 ;;
        --wait) number "${2:-}"; wait=$2; shift 2 ;;
        *) number "$1"; hours=$1; shift ;;
    esac
done
exec python3 -I - "$ROOT/target" "$wait" "$hours" <<'PY'
import fcntl
import os
import shutil
import subprocess
import sys
import time

TARGET, WAIT, HOURS = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
OURS = ("lb_", "ladybird")
LOCKS = (".cargo-build-lock", ".cargo-lock")


def amount(size):
    return f"{size / (1 << 30):.1f} GB" if size >= 1 << 30 else f"{size / (1 << 20):.0f} MB"


def folders(path):
    """The folders in `path`. A link to one is none: it leads out of target/."""
    try:
        with os.scandir(path) as entries:
            return [e for e in entries if e.is_dir(follow_symlinks=False)]
    except FileNotFoundError:
        return []


def candidates(profile):
    for package in folders(os.path.join(profile, "build")):
        if package.name.startswith(OURS):
            yield from folders(package.path)
    for crate in folders(os.path.join(profile, "incremental")):
        if crate.name.startswith(OURS):
            yield crate


def look(path):
    """How much is in a folder, and the time of the newest file."""
    size, newest = 0, os.lstat(path).st_mtime
    for top, _, files in os.walk(path):
        for name in files:
            s = os.lstat(os.path.join(top, name))
            size += s.st_blocks * 512
            newest = max(newest, s.st_mtime)
    return size, newest


def lock(profiles):
    """Cargo's locks, all of them, or None. None is kept while another is waited for: a build that
    has the one could be waiting for the other."""
    held = []
    for profile in profiles:
        for name in LOCKS:
            try:
                f = open(os.path.join(profile, name), "r+")
            except FileNotFoundError:
                continue  # not every version of cargo has both
            held.append(f)
            try:
                fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                release(held)
                return None
    return held


def release(held):
    for f in held:
        f.close()


def running(profiles):
    """A program that runs out of these folders, or reads from them, as rustdoc does."""
    parts = [os.path.join(p, d, "") for p in profiles for d in ("build", "incremental")]
    for again in (False, True):
        if again:
            time.sleep(0.3)  # between two test programs there is a moment without any
        said = subprocess.run(["ps", "-axo", "args="], stdout=subprocess.PIPE, check=True).stdout
        for line in said.decode(errors="replace").splitlines():
            if any(p + name in line for p in parts for name in OURS):
                return line.strip()
    return None


profiles = [e.path for e in folders(TARGET) if e.name in ("debug", "release")]
profiles = [p for p in profiles if any(True for _ in candidates(p))]
for p in profiles:
    if not any(os.path.exists(os.path.join(p, name)) for name in LOCKS):
        print(f"{p} has no lock file of cargo: nothing removed")
        sys.exit(1)

end = time.monotonic() + WAIT
while True:
    held = lock(profiles)
    if held is None:
        why = "a build is running"
    else:
        user = running(profiles)
        if user is None:
            break
        release(held)
        why = f"something from there is running ({user[:100]})"
    if time.monotonic() >= end:
        print(f"{why}: nothing removed")
        sys.exit(1)
    time.sleep(0.5)

old = time.time() - HOURS * 3600
total = 0
for p in sorted(profiles):
    gone, freed = 0, 0
    for folder in list(candidates(p)):
        size, newest = look(folder.path)
        if newest < old:
            shutil.rmtree(folder.path)
            gone, freed = gone + 1, freed + size
    # A package of which nothing is left.
    for package in folders(os.path.join(p, "build")):
        if package.name.startswith(OURS) and not os.listdir(package.path):
            os.rmdir(package.path)
    print(f"target/{os.path.basename(p)}: {gone} old builds removed, {amount(freed)}")
    total += freed
print(f"{amount(total)} freed" if total else f"nothing older than {HOURS:g} hours")
PY
