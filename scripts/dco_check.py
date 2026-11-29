#!/usr/bin/env python3
"""Check that every commit of a pull request is signed off under the Developer Certificate of Origin.

A commit passes if its message has a `Signed-off-by: Name <email>` trailer line whose email matches
the commit's author email, ignoring case. Merge commits are skipped. This is the rule
CONTRIBUTING.md states; ADR 0003 (addendum of 2026-11-29) records why.

Usage: python3 scripts/dco_check.py BASE HEAD [--repo DIR]
BASE and HEAD are commits; the commits checked are those reachable from HEAD and not from BASE.
Exits 0 when every commit passes, 1 when one does not, and 2 on a usage or git error.
"""

import argparse
import re
import subprocess
import sys

SIGNOFF = re.compile(r"^Signed-off-by:\s*(?P<name>[^<\n]*?)\s*<(?P<email>[^>\n]+)>\s*$", re.MULTILINE)
SEP = "\x1f"


def git(repo, *args):
    return subprocess.run(["git", "-C", repo, *args], capture_output=True, check=True, text=True).stdout


def commits(repo, base, head):
    """(sha, author email, parent count, message) for each non-empty commit in base..head, oldest first."""
    shas = git(repo, "rev-list", "--reverse", f"{base}..{head}").split()
    out = []
    for sha in shas:
        meta = git(repo, "show", "-s", f"--format=%ae{SEP}%P{SEP}%B", sha)
        email, parents, message = meta.split(SEP, 2)
        out.append((sha, email.strip(), len(parents.split()), message))
    return out


def problem(email, parents, message):
    """None if the commit passes, otherwise the reason it does not."""
    if parents > 1:
        return None
    signoffs = [m.group("email").strip() for m in SIGNOFF.finditer(message)]
    if not signoffs:
        return "no Signed-off-by line"
    if email.lower() not in (s.lower() for s in signoffs):
        return f"no Signed-off-by line for the author email {email} (found: {', '.join(signoffs)})"
    return None


def check(repo, base, head):
    """The problems found, one string each; an empty list means every commit passes."""
    problems = []
    for sha, email, parents, message in commits(repo, base, head):
        reason = problem(email, parents, message)
        if reason:
            subject = message.strip().splitlines()[0] if message.strip() else ""
            problems.append(f"{sha[:12]} {subject!r}: {reason}")
    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("base")
    parser.add_argument("head")
    parser.add_argument("--repo", default=".")
    args = parser.parse_args()
    try:
        problems = check(args.repo, args.base, args.head)
    except subprocess.CalledProcessError as e:
        print(f"dco check: git failed: {e.stderr.strip()}", file=sys.stderr)
        return 2
    if problems:
        print(f"dco check: FAIL, {len(problems)} commit(s) not signed off; see CONTRIBUTING.md")
        for p in problems:
            print("  " + p)
        return 1
    print("dco check: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
