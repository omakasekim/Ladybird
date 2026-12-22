#!/usr/bin/env python3
"""pty_tui.py: cold start, RSS and idle CPU of a TUI program inside a pseudo-terminal.

usage: pty_tui.py [--marker REGEX] [--idle SECS] [--cols 120 --rows 40] [--dump FILE] -- CMD ARGS...

Spawns CMD on a new pty (its own session/process group), drains output, and reports:
  first_byte_s : spawn -> first byte written to the pty
  marker_s     : spawn -> first time the accumulated output (ANSI-stripped) matches --marker
                 (e.g. the prompt/editor footer), i.e. "first prompt render"
  settled_s    : spawn -> last output before 1.0 s of silence (TUI finished drawing)
then, with the TUI idle and untouched for --idle seconds:
  rss_mib      : summed RSS of the whole process tree (ps), sampled at the end of the idle window
  idle_cpu_pct : CPU seconds used by the tree during the idle window / window length * 100
Finally the process group is sent SIGTERM (then SIGKILL). Nothing is ever typed.
"""
import argparse, os, pty, re, select, signal, struct, subprocess, sys, termios, fcntl, time

def tree(pid):
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True).stdout
    kids = {}
    for line in out.split("\n"):
        p = line.split()
        if len(p) == 2:
            kids.setdefault(int(p[1]), []).append(int(p[0]))
    res, stack = [], [pid]
    while stack:
        p = stack.pop(); res.append(p); stack.extend(kids.get(p, []))
    return res

def ps_sum(pids):
    out = subprocess.run(["ps", "-o", "rss=,time=", "-p", ",".join(map(str, pids))], capture_output=True, text=True).stdout
    rss = cpu = 0.0
    for line in out.split("\n"):
        f = line.split()
        if len(f) != 2: continue
        rss += float(f[0])
        s = 0.0
        for part in f[1].split(":"): s = s * 60 + float(part)
        cpu += s
    return rss / 1024.0, cpu

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--marker", default=None)
    ap.add_argument("--idle", type=float, default=30)
    ap.add_argument("--cols", type=int, default=120)
    ap.add_argument("--rows", type=int, default=40)
    ap.add_argument("--timeout", type=float, default=30)
    ap.add_argument("--dump", default=None)
    ap.add_argument("cmd", nargs=argparse.REMAINDER)
    a = ap.parse_args()
    cmd = a.cmd[1:] if a.cmd and a.cmd[0] == "--" else a.cmd
    if not cmd: ap.error("missing command")
    marker = re.compile(a.marker) if a.marker else None
    ansi = re.compile(rb"\x1b\[[0-9;?<>=]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[()][0-9A-Za-z]|\x1b[=>78DEHMNOc]")
    t0 = time.time()
    pid, fd = pty.fork()
    if pid == 0:
        try:
            os.execvp(cmd[0], cmd)
        finally:
            os._exit(127)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", a.rows, a.cols, 0, 0))
    buf = bytearray(); first = mark = last = None
    def drain(deadline, stop_on_quiet):
        nonlocal first, mark, last
        while time.time() < deadline:
            r, _, _ = select.select([fd], [], [], 0.05)
            now = time.time()
            if r:
                try: data = os.read(fd, 65536)
                except OSError: return False
                if not data: return False
                buf.extend(data); last = now
                if first is None: first = now
                if marker and mark is None and marker.search(ansi.sub(b"", bytes(buf)).decode("utf-8", "replace")):
                    mark = now
                # Answer cursor-position / device-attribute queries like a terminal would.
                if b"\x1b[6n" in data: os.write(fd, b"\x1b[%d;1R" % a.rows)
                if b"\x1b[c" in data or b"\x1b[0c" in data: os.write(fd, b"\x1b[?62;22c")
            elif stop_on_quiet and last is not None and now - last >= 1.0 and (marker is None or mark is not None):
                return True
        return True
    alive = drain(t0 + a.timeout, True)
    res = {"first_byte_s": first and first - t0, "marker_s": mark and mark - t0, "settled_s": last and last - t0}
    if alive:
        pids = tree(pid)
        _, c0 = ps_sum(pids); s0 = time.time()
        drain(s0 + a.idle, False)  # keep draining (a quiet TUI writes nothing)
        pids = tree(pid)
        rss, c1 = ps_sum(pids); s1 = time.time()
        res.update(rss_mib=rss, idle_cpu_pct=(c1 - c0) / (s1 - s0) * 100, idle_secs=s1 - s0, procs=len(pids),
                   idle_bytes=len(buf))
    if a.dump:
        with open(a.dump, "wb") as f: f.write(bytes(buf))
    # Stop it. Keep draining the pty meanwhile: a process exiting with unread tty output
    # blocks in close() until the output is consumed.
    for sig, wait in ((signal.SIGTERM, 2.0), (signal.SIGKILL, 2.0)):
        try: os.killpg(pid, sig)
        except ProcessLookupError: break
        end = time.time() + wait
        done = False
        while time.time() < end:
            r, _, _ = select.select([fd], [], [], 0.05)
            if r:
                try: os.read(fd, 65536)
                except OSError: pass
            try:
                if os.waitpid(pid, os.WNOHANG)[0] == pid: done = True; break
            except ChildProcessError: done = True; break
        if done: break
    os.close(fd)
    print("\t".join(f"{k}={v:.4f}" if isinstance(v, float) else f"{k}={v}" for k, v in res.items()))

if __name__ == "__main__":
    main()
