#!/usr/bin/env python3
"""Fail if the retired product name appears anywhere in the public tree (ADR 0039).

Every file the repository tracks is read as bytes, and its path is checked too. A match is the
word "antares", then up to three characters that are not letters or digits (a hyphen, an
underscore, a space, a dot), then "ld", in any case. That catches the retired name in prose, as an
identifier, and as a crate, binary or environment-variable name.

The only files allowed to match are the ones in scripts/name-guard-allow.txt, each with the exact
number of matching lines it is expected to have. A count that is higher or lower than listed fails
too, so an allowed file cannot quietly collect new mentions and a stale entry cannot linger. The
list is empty: ADR 0039 allows no exception.

Usage: python3 scripts/name_guard.py [--root DIR]
With a git checkout the tracked files are checked; otherwise (for example in an unpacked
`git archive`) every file under DIR is.
"""

import argparse
import os
import re
import subprocess
import sys

PATTERN = re.compile(rb"antares[\W_]{0,3}ld", re.IGNORECASE)
ALLOW_FILE = "scripts/name-guard-allow.txt"


def tracked_files(root):
    """Paths relative to root: git's tracked files when root is a checkout, otherwise every file."""
    try:
        out = subprocess.run(["git", "-C", root, "ls-files", "-z"], capture_output=True, check=True).stdout
        if out:
            return sorted(p.decode() for p in out.split(b"\0") if p)
    except (OSError, subprocess.CalledProcessError):
        pass
    found = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = [d for d in dirnames if d not in (".git", "target")]
        for name in filenames:
            found.append(os.path.relpath(os.path.join(dirpath, name), root).replace(os.sep, "/"))
    return sorted(found)


def read_allow_list(root):
    """{path: expected matching lines}. A missing allow-list means nothing is allowed."""
    allowed = {}
    path = os.path.join(root, ALLOW_FILE)
    if not os.path.exists(path):
        return allowed
    with open(path, encoding="utf-8") as fh:
        for number, line in enumerate(fh, 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split()
            if len(parts) != 2 or not parts[1].isdigit():
                raise SystemExit(f"{ALLOW_FILE}:{number}: expected '<path> <count>', got {line!r}")
            allowed[parts[0]] = int(parts[1])
    return allowed


def matching_lines(data):
    return [(n, line) for n, line in enumerate(data.split(b"\n"), 1) if PATTERN.search(line)]


def check(root):
    """Returns the problems found, one string each; an empty list means the tree is clean."""
    allowed = read_allow_list(root)
    problems = []
    seen = set()
    for rel in tracked_files(root):
        if PATTERN.search(rel.encode()):
            problems.append(f"{rel}: the path itself contains the retired name")
        full = os.path.join(root, rel)
        if os.path.islink(full) or not os.path.isfile(full):
            continue
        with open(full, "rb") as fh:
            hits = matching_lines(fh.read())
        expected = allowed.get(rel, 0)
        if rel in allowed:
            seen.add(rel)
        if len(hits) != expected:
            shown = "; ".join(f"line {n}: {line.decode('utf-8', 'replace').strip()[:120]}" for n, line in hits[:5])
            problems.append(f"{rel}: {len(hits)} matching lines, {expected} allowed" + (f" ({shown})" if shown else ""))
    for rel in sorted(set(allowed) - seen):
        problems.append(f"{ALLOW_FILE}: {rel} is listed but is not in the tree")
    return problems


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--root", default=".", help="repository or unpacked tree to check")
    args = ap.parse_args()
    problems = check(args.root)
    for p in problems:
        print(p)
    if problems:
        print(f"name guard: FAIL, {len(problems)} problem(s); see ADR 0039")
        return 1
    print("name guard: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
