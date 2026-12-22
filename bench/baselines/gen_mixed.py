#!/usr/bin/env python3
"""Generate the reproducible 100 MiB mixed terminal-throughput corpus.

Content per line (seeded PRNG, seed 1337 by default): ASCII words, SGR 16/256/truecolor
foreground/background runs with bold/italic/underline, and CJK (Hangul/Han/Kana) runs.
Approx. byte mix: ~70% ASCII, ~15% escape sequences, ~15% UTF-8 CJK. Lines <= ~120 cols.

usage: gen_mixed.py OUT [SIZE_BYTES] [SEED]
The output is byte-identical for the same SIZE and SEED (sha256 is printed).
"""
import hashlib, random, sys

def main():
    out = sys.argv[1]
    size = int(sys.argv[2]) if len(sys.argv) > 2 else 100 * 1024 * 1024
    seed = int(sys.argv[3]) if len(sys.argv) > 3 else 1337
    rng = random.Random(seed)
    words = ("the quick brown fox jumps over lazy dog terminal render glyph cursor scroll "
             "buffer parser escape sequence latency throughput memory pane split tab window "
             "session ladybird compile error warning info debug trace 0 1 2 3 42 1024 0xdeadbeef").split()
    cjk = [chr(c) for c in list(range(0xAC00, 0xAC00 + 400)) + list(range(0x4E00, 0x4E00 + 400)) + list(range(0x3041, 0x3094))]
    def sgr():
        k = rng.random()
        if k < 0.4:
            return "\x1b[%d;%dm" % (rng.choice((0, 1, 3, 4)), rng.randint(30, 37))
        if k < 0.7:
            return "\x1b[38;5;%dm" % rng.randint(0, 255)
        if k < 0.9:
            return "\x1b[38;2;%d;%d;%dm" % (rng.randint(0, 255), rng.randint(0, 255), rng.randint(0, 255))
        return "\x1b[48;5;%d;1m" % rng.randint(0, 255)
    h = hashlib.sha256()
    written = 0
    chunk = []
    with open(out, "wb") as f:
        while written < size:
            parts = []
            cols = 0
            while cols < 100:
                r = rng.random()
                if r < 0.15:
                    s = sgr(); parts.append(s)
                elif r < 0.27:
                    n = rng.randint(2, 8); parts.append("".join(rng.choice(cjk) for _ in range(n)) + " "); cols += 2 * n + 1
                else:
                    w = rng.choice(words); parts.append(w + " "); cols += len(w) + 1
            parts.append("\x1b[0m\n")
            b = "".join(parts).encode("utf-8")
            if written + len(b) > size:
                b = b[: size - written - 1] + b"\n"  # still exactly `size` bytes; final line may be cut mid-glyph
            chunk.append(b); written += len(b)
            if len(chunk) >= 4096:
                data = b"".join(chunk); f.write(data); h.update(data); chunk = []
        data = b"".join(chunk); f.write(data); h.update(data)
    # Reset attributes at the end so the terminal is left clean.
    print(f"{out}\t{written} bytes\tsha256={h.hexdigest()}")

if __name__ == "__main__":
    main()
