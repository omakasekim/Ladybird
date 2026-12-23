#!/usr/bin/env python3
"""Resident memory of ladybirdd, and a pane open/close soak.

    python3 -I bench/footprint.py mem  [--bin DIR] [--runs N] [--panes 0,1,20,100] [--size 80x24]
                                       [--lines 11000] [--fill empty,full] [--set KEY=LUA] [--close]
    python3 -I bench/footprint.py soak [--bin DIR] [--rounds N] [--batch N] [--image]

`mem` starts a fresh server per run in a temporary HOME and LADYBIRD_HOME, opens the panes, fills
their histories (`full`) or leaves them empty, waits until memory has stopped changing and prints
RSS and physical footprint (what Activity Monitor shows) with the spread over the runs, plus the
server's CPU seconds. With `--close` it then closes the panes and measures once more. `soak` opens and closes batches of full panes and prints memory after each.
Servers are stopped by the pid they wrote to server.json. On Linux the figures are RSS and PSS from
/proc/PID/smaps_rollup, and "footprint" in the output means PSS.

Neither figure is exact once memory has been freed: RSS still counts freed pages until the system
wants them back, and the footprint can leave out such a page after the process uses it again. In
`soak` the footprint of the panes open in later rounds is therefore too low; compare `closed`.
"""
import argparse
import ctypes
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LINUX = sys.platform.startswith("linux")
LIBPROC = None if LINUX else ctypes.CDLL("/usr/lib/libproc.dylib")


class RUsageV2(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [
        (n, ctypes.c_uint64)
        for n in (
            "user_time system_time pkg_idle_wkups interrupt_wkups pageins wired_size "
            "resident_size phys_footprint proc_start_abstime proc_exit_abstime child_user_time "
            "child_system_time child_pkg_idle_wkups child_interrupt_wkups child_pageins "
            "child_elapsed_abstime diskio_bytesread diskio_byteswritten"
        ).split()
    ]


def usage(pid):
    """(rss MiB, footprint MiB) of a process; PSS for the footprint on Linux."""
    if LINUX:
        with open(f"/proc/{pid}/smaps_rollup") as f:
            kb = {w[0]: int(w[1]) for w in (line.split() for line in f) if len(w) == 3 and w[2] == "kB"}
        return kb["Rss:"] / 1024, kb["Pss:"] / 1024
    r = RUsageV2()
    if LIBPROC.proc_pid_rusage(pid, 2, ctypes.byref(r)) != 0:
        raise OSError(f"proc_pid_rusage({pid}) failed")
    return r.resident_size / 1048576, r.phys_footprint / 1048576


def cpu_seconds(pid):
    if LINUX:
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rpartition(")")[2].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True)
    s = 0.0
    for part in out.stdout.strip().split(":"):
        s = s * 60 + float(part)
    return s


# Coloured build/log output of varying width, then a program that waits: one line in twenty wraps.
FILL = r"""
LC_ALL=C awk -v n=%d 'BEGIN {
  split("Compiling Checking Fresh Running Finished warning error info", w, " ");
  for (i = 1; i <= n; i++) {
    r = (i * 7919) %% 1000;
    if (r < 50) printf "\033[31m%%7d\033[0m %%s: src/module_%%d/handler_%%d.rs:%%d:%%d expected `Result<(), Error>`, found `Option<%%d>` while checking crate number %%d\n", i, w[7], r, i %% 97, i %% 1311, r %% 80, r, i;
    else if (r < 400) printf "\033[32m%%12s\033[0m crate_%%d v0.%%d.%%d (/work/crates/crate_%%d)\n", w[1 + i %% 5], r, i %% 40, i %% 9, r;
    else printf "%%7d  %%s  request id=%%08x status=%%d time=%%d.%%03dms\n", i, w[8], i * 2654435, 200 + r %% 5, r %% 60, r;
  }
  printf "filled\n"
}'
exec sleep 1000000
"""


class Server:
    def __init__(self, bindir, settings=()):
        self.home = tempfile.mkdtemp(prefix="lbmem.", dir=os.environ.get("TMPDIR", "/tmp"))
        # The socket path must stay short.
        self.lbhome = tempfile.mkdtemp(prefix="lbm.", dir="/tmp")
        os.chmod(self.lbhome, 0o700)
        self.lb = os.path.join(bindir, "lb")
        self.env = {
            "PATH": bindir + ":/usr/bin:/bin:/usr/sbin:/sbin",
            "HOME": self.home,
            "LADYBIRD_HOME": self.lbhome,
            "SHELL": "/bin/sh",
            "TERM": "xterm-256color",
            "LANG": "en_US.UTF-8",
            "LADYBIRD_NO_OSASCRIPT": "1",
        }
        if settings:
            with open(os.path.join(self.lbhome, "init.lua"), "w") as f:
                f.write("ladybird.set { " + ", ".join(settings) + " }\n")
        self.pid = None
        self.run("server", "start", "--no-restore")
        with open(os.path.join(self.lbhome, "server.json")) as f:
            self.pid = json.load(f)["pid"]

    def run(self, *args):
        p = subprocess.run([self.lb, *args], env=self.env, cwd=self.home, capture_output=True, text=True)
        if p.returncode != 0:
            raise RuntimeError(f"lb {' '.join(args[:3])}: {p.returncode}: {p.stderr.strip()}")
        return p.stdout

    def open(self, label, script, size):
        self.run("run", "--label", label, "--", "/bin/sh", "-c", script)
        self.run("call", "pane.resize", json.dumps({"target": label, "cols": size[0], "rows": size[1]}))

    def wait_filled(self, label, timeout=120):
        end = time.time() + timeout
        while time.time() < end:
            if "filled" in self.run("capture", label):
                return
            time.sleep(0.1)
        raise RuntimeError(f"{label}: output did not finish")

    def settle(self, quiet=6.0, limit=90.0):
        """Wait until the footprint has not moved by more than 0.3 MiB for `quiet` seconds."""
        start = last_change = time.time()
        ref = usage(self.pid)
        while time.time() - start < limit:
            time.sleep(0.5)
            u = usage(self.pid)
            if abs(u[1] - ref[1]) > 0.3 or abs(u[0] - ref[0]) > 0.3:
                ref, last_change = u, time.time()
            if time.time() - last_change >= quiet:
                break
        return usage(self.pid)

    def stop(self):
        if self.pid:
            try:
                self.run("kill-server")
            except RuntimeError:
                pass
            for _ in range(100):
                try:
                    os.kill(self.pid, 0)
                except ProcessLookupError:
                    break
                time.sleep(0.05)
            else:
                os.kill(self.pid, 15)
        shutil.rmtree(self.home, ignore_errors=True)
        shutil.rmtree(self.lbhome, ignore_errors=True)


def spread(v):
    return f"{statistics.median(v):8.1f} ({min(v):.1f}-{max(v):.1f})"


def mem(a):
    size = tuple(int(x) for x in a.size.split("x"))
    print(f"bin={a.bin} set={a.set} size={a.size} lines={a.lines} runs={a.runs} load={os.getloadavg()[0]:.1f}")
    print("panes\tfill\tRSS MiB median (min-max)\tfootprint MiB\tserver CPU s")
    for fill in a.fill.split(","):
        for n in (int(x) for x in a.panes.split(",")):
            if n == 0 and fill == "full":
                continue
            rss, fp, cpu, closed = [], [], [], []
            for _ in range(a.runs):
                s = Server(a.bin, a.set)
                try:
                    script = FILL % a.lines if fill == "full" else "exec sleep 1000000"
                    for i in range(n):
                        s.open(f"m{i}", script, size)
                    if fill == "full":
                        for i in range(n):
                            s.wait_filled(f"m{i}")
                    u = s.settle()
                    rss.append(u[0])
                    fp.append(u[1])
                    cpu.append(cpu_seconds(s.pid))
                    if a.close:
                        for i in range(n):
                            s.run("close", f"m{i}")
                        closed.append(s.settle())
                finally:
                    s.stop()
            print(f"{n}\t{fill}\t{spread(rss)}\t{spread(fp)}\t{statistics.median(cpu):.2f}", flush=True)
            if a.close:
                rss, fp = zip(*closed)
                print(f"{n}\t{fill}, closed\t{spread(rss)}\t{spread(fp)}", flush=True)


# A 256x256 RGBA image (kitty graphics), different per pane so nothing is shared.
IMAGE = r"""
LC_ALL=C awk -v s=%d 'BEGIN {
  n = 256 * 256 * 4 / 3; line = sprintf("%%04d", s %% 10000);
  for (i = 0; i < 1024; i++) chunk = chunk line;
  total = int(n / 4) * 4 + 4;
  first = 1;
  for (sent = 0; sent < 349528; sent += 4096) {
    left = 349528 - sent; part = left < 4096 ? substr(chunk, 1, left) : chunk;
    if (left <= 4096) part = substr(part, 1, length(part) - 2) "==";
    if (first) printf "\033_Ga=T,f=32,s=256,v=256,m=%%d;%%s\033\\", (left > 4096), part;
    else printf "\033_Gm=%%d;%%s\033\\", (left > 4096), part;
    first = 0
  }
  printf "\n"
}'
"""


def soak(a):
    size = tuple(int(x) for x in a.size.split("x"))
    print(f"bin={a.bin} set={a.set} size={a.size} lines={a.lines} batch={a.batch} image={a.image} load={os.getloadavg()[0]:.1f}")
    s = Server(a.bin, a.set)
    try:
        s.open("keep", "exec sleep 1000000", size)
        u = s.settle(quiet=3)
        print(f"round 0 (1 idle pane): rss {u[0]:.1f} footprint {u[1]:.1f}", flush=True)
        for r in range(1, a.rounds + 1):
            for i in range(a.batch):
                pre = IMAGE % (r * 100 + i) if a.image else ""
                s.open(f"s{i}", pre + FILL % a.lines, size)
            for i in range(a.batch):
                s.wait_filled(f"s{i}")
            full = usage(s.pid)
            for i in range(a.batch):
                s.run("close", f"s{i}")
            u = s.settle(quiet=3, limit=30)
            print(
                f"round {r}: open rss {full[0]:.1f} footprint {full[1]:.1f}; "
                f"closed rss {u[0]:.1f} footprint {u[1]:.1f}",
                flush=True,
            )
    finally:
        s.stop()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("what", choices=["mem", "soak"])
    p.add_argument("--bin", default=os.path.join(ROOT, "target/release"))
    p.add_argument("--runs", type=int, default=3)
    p.add_argument("--panes", default="0,1,20,100")
    p.add_argument("--size", default="80x24")
    p.add_argument("--lines", type=int, default=11000)
    p.add_argument("--fill", default="empty,full")
    p.add_argument("--rounds", type=int, default=10)
    p.add_argument("--batch", type=int, default=10)
    p.add_argument("--image", action="store_true")
    p.add_argument("--set", action="append", default=[], metavar="KEY=LUA", help="a setting, e.g. scrollback_compress=false")
    p.add_argument("--close", action="store_true", help="mem: also measure after closing the panes")
    a = p.parse_args()
    if not LINUX and sys.platform != "darwin":
        sys.exit("footprint.py knows macOS and Linux only")
    a.bin = os.path.abspath(a.bin)
    (mem if a.what == "mem" else soak)(a)


if __name__ == "__main__":
    main()
