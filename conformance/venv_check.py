"""Checks a prepared ETSI Python environment from inside the runner image, under the mounts of a
run: the frozen suite clone read-only at ROOT (/suite) and the environment read-only at /venv.

prepare_etsi.sh installs the suite's requirements against a disposable staging copy of the clone
mounted at the same ROOT, so the editable installs (`-e ./libraries/...`) record ROOT paths
without writing to the clone. This check proves the environment then resolves those packages from
the frozen clone: every editable distribution has its project directory under ROOT, and each of
its top-level packages imports from inside that directory. It prints one line per package and
exits 1 on any failure or when the number of editable distributions is not EXPECTED.

Usage: /venv/bin/python -I venv_check.py EXPECTED [ROOT]
"""
import importlib
import importlib.metadata
import json
import os
import sys


def editable_location(dist):
    """The project directory of an editable distribution, or None for a regular one."""
    text = dist.read_text("direct_url.json")
    if not text:
        return None
    info = json.loads(text)
    if not info.get("dir_info", {}).get("editable"):
        return None
    url = info.get("url", "")
    return url[len("file://"):] if url.startswith("file://") else url


def inside(path, directory):
    path, directory = os.path.realpath(path), os.path.realpath(directory)
    return os.path.commonpath([path, directory]) == directory


def check(distributions, expected, root):
    """Returns (lines, problems) for the editable distributions among `distributions`."""
    lines, problems, found = [], [], 0
    for dist in distributions:
        location = editable_location(dist)
        if location is None:
            continue
        found += 1
        name = dist.metadata["Name"]
        if not os.path.isdir(location) or not inside(location, root):
            problems.append(f"{name}: project {location} is not a directory under {root}")
            continue
        tops = (dist.read_text("top_level.txt") or "").split()
        if not tops:
            problems.append(f"{name}: no top_level.txt names a package to import")
        for top in tops:
            try:
                module = importlib.import_module(top)
            except Exception as error:  # the import itself is what is checked
                problems.append(f"{name}: import {top} failed: {type(error).__name__}: {error}")
                continue
            origin = getattr(module, "__file__", None) or ""
            if not origin or not inside(origin, location):
                problems.append(f"{name}: {top} resolves to {origin or 'no file'}, outside {location}")
                continue
            lines.append(f"editable {name} {dist.version} {location}: {top} -> {origin}")
    if found != expected:
        problems.append(f"{found} editable distributions installed, requirements name {expected}")
    return lines, problems


def main(argv):
    if len(argv) not in (2, 3) or not argv[1].isdigit():
        print(__doc__.strip().splitlines()[-1], file=sys.stderr)
        return 2
    root = argv[2] if len(argv) == 3 else "/suite"
    lines, problems = check(importlib.metadata.distributions(), int(argv[1]), root)
    for line in lines:
        print(line)
    for problem in problems:
        print(f"venv_check: {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
