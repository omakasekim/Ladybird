#!/usr/bin/env python3
"""The text of a release on GitHub: its section of CHANGELOG.md, and which file is for which computer.

  packaging/release-text.py            for the version in Cargo.toml
  packaging/release-text.py v1.2.3     the same, and an error if Cargo.toml has another version

GitHub shows every line break of such a text. The changelog is wrapped, so its lines are joined first. Its links to other
files of this repository lead nowhere from the page of a release, so they get their whole address.
Exit 1: the versions differ, or the changelog has no dated section with something in it.
"""

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
URL = "https://github.com/omakasekim/Ladybird"
# What begins a line of its own: a heading, an item of a list, a table, a quotation.
BEGINS = re.compile(r"\s*([-*+]\s|\d+[.)]\s|#{1,6}\s|\||>)")
# The start of a link to a file of this repository: no address with a scheme, and no place on the same page.
RELATIVE = re.compile(r"(\]\()(?![a-z][a-z0-9+.-]*:|[#/])", re.I)


def version():
    m = re.search(r'^version = "([^"]+)"$', (REPO / "Cargo.toml").read_text(encoding="utf-8"), re.M)
    if not m:
        sys.exit("Cargo.toml has no version")
    return m[1]


def section(changelog, v):
    """What stands between `## v (date)` and the next heading of that level."""
    lines, inside = [], False
    for line in changelog.split("\n"):
        if line.startswith("## "):
            inside = re.fullmatch(rf"## {re.escape(v)} \(\d{{4}}-\d\d-\d\d\)", line) is not None
        elif inside:
            lines.append(line)
    return lines


def joined(lines):
    """Wrapped lines made whole. Code between ``` stays as it is."""
    out, code = [], False
    for line in lines:
        fence = line.lstrip().startswith("```")
        goes_on = out and out[-1].strip() and line.strip() and not (code or fence or BEGINS.match(line))
        if goes_on and not out[-1].lstrip().startswith(("#", "```")):
            out[-1] += " " + line.strip()
        else:
            out.append(line.rstrip())
        code ^= fence
    return "\n".join(out).strip()


def text(v):
    changes = joined(section((REPO / "CHANGELOG.md").read_text(encoding="utf-8"), v))
    if len(changes) < 40:
        sys.exit(f'CHANGELOG.md has no section "## {v} (year-month-day)", or nothing is in it')
    return "\n".join([
        RELATIVE.sub(rf"\1{URL}/blob/v{v}/", changes),
        "",
        "## Downloads",
        "",
        "| Computer | File |",
        "|---|---|",
        f"| Mac with Apple silicon, macOS 13 or newer | `Ladybird-{v}-macos-arm64.zip` |",
        f"| Linux x86_64, glibc 2.28 or newer | `ladybird-{v}-x86_64-linux.tar.gz` |",
        f"| Linux arm64, glibc 2.28 or newer | `ladybird-{v}-aarch64-linux.tar.gz` |",
        "",
        f"[How to install them]({URL}/blob/v{v}/README.md#install). The app is not notarised by Apple, "
        "so macOS refuses the first start until you allow it. `SHA256SUMS` has the checksums; "
        "`shasum -a 256 -c SHA256SUMS --ignore-missing` compares them.",
    ])


def main(args):
    if len(args) > 1 or args[:1] in (["-h"], ["--help"]):
        print(__doc__.strip())
        return 0 if len(args) == 1 else 2
    v = version()
    if args and args[0].removeprefix("v") != v:
        sys.exit(f"Cargo.toml has version {v}, not {args[0].removeprefix('v')}")
    print(text(v))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
