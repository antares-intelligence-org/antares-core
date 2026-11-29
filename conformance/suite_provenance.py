"""Frozen-worktree checks and provenance for ETSI suite runs (docs/PARITY_AUDIT_56.md).

run_etsi.sh calls `before` ahead of a run, `note` while it runs and `after` once it ends.
etsi_final.sh calls `pair` on the two runs of a suite. Every result is written to
OUT/provenance.json, and the raw `git status` and `git diff` output to separate files in OUT, so a
refused or invalid run keeps its evidence.

  before  The suite clone must be a git worktree at the pinned commit; if a tag is named, the tag
          must point to that commit. `git status --porcelain=v1 --untracked-files=all --ignored`
          must print nothing: no tracked change, no untracked file, no ignored file. OUT and the
          Python environment must lie outside the clone. Any failure refuses the run (exit 3).
  note    Adds facts about the runner (key=value, or key=path for a file's SHA-256).
  after   Repeats the status and diff. A run is valid only when it was not refused, HEAD and its
          tree are unchanged, and the status is still empty. Otherwise it is marked invalid (exit 4)
          and its outputs are kept.
  pair    Two runs pair when both are valid, neither overrides the pin, and suite, pin, head, tree,
          tag, selections and runner facts agree. Only the broker address, the network and the
          broker's own variables may differ. Anything else is listed (exit 5).

The tag's signature is never checked here, and the record says so instead of claiming anything.
Nothing in this file runs a test, reads a verdict or changes the clone: git is called with
--no-optional-locks and only to read.
"""
import argparse
import hashlib
import json
import os
import subprocess
import sys

SIGNATURE = "not verified by this harness"
STATUS = ["status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignored"]
PER_BROKER = {"broker", "network", "broker_variables"}
SAME_IN_A_PAIR = ["suite", "pin", "head", "tree", "tag", "tag_object", "tag_commit", "tag_type"]
REFUSED, INVALID, UNPAIRED = 3, 4, 5


def git(suite_dir, *args):
    proc = subprocess.run(["git", "-C", suite_dir, "--no-optional-locks", *args], capture_output=True)
    return proc.returncode, proc.stdout, proc.stderr.decode(errors="replace").strip()


def rev(suite_dir, name):
    rc, out, _ = git(suite_dir, "rev-parse", "--verify", "--quiet", name)
    return out.decode().strip() if rc == 0 else None


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def inside(path, directory):
    path, directory = os.path.realpath(path), os.path.realpath(directory)
    return path == directory or path.startswith(directory + os.sep)


def snapshot(suite_dir, out, phase):
    """Writes the raw status and diff of the clone for PHASE and returns what was seen."""
    rc, status, err = git(suite_dir, *STATUS)
    drc, diff, derr = git(suite_dir, "diff", "--binary", "HEAD")
    status_file, diff_file = f"suite-status-{phase}.txt", f"suite-diff-{phase}.patch"
    with open(os.path.join(out, status_file), "wb") as fh:
        fh.write(status)
    with open(os.path.join(out, diff_file), "wb") as fh:
        fh.write(diff)
    entries = [e for e in status.decode(errors="replace").split("\0") if e]
    problems = []
    if rc != 0:
        problems.append(f"git status failed ({err})")
    if drc != 0:
        problems.append(f"git diff failed ({derr})")
    return {
        "head": rev(suite_dir, "HEAD"),
        "tree": rev(suite_dir, "HEAD^{tree}"),
        "status_file": status_file,
        "status_sha256": sha256(status),
        "status_entries": entries,
        "diff_file": diff_file,
        "diff_sha256": sha256(diff),
        "clean": rc == 0 and drc == 0 and not status and not diff,
    }, problems


def pairs(items):
    result = {}
    for item in items or []:
        key, sep, value = item.partition("=")
        if not sep or not key:
            raise SystemExit(f"suite_provenance: expected key=value, got {item!r}")
        result[key] = value
    return result


def load(out):
    with open(os.path.join(out, "provenance.json")) as fh:
        return json.load(fh)


def save(out, record):
    path = os.path.join(out, "provenance.json")
    with open(path + ".tmp", "w") as fh:
        json.dump(record, fh, indent=1, sort_keys=True)
        fh.write("\n")
    os.replace(path + ".tmp", path)


def before(args):
    suite_dir, out = os.path.abspath(args.suite_dir), os.path.abspath(args.out)
    problems = []
    if not os.path.isdir(os.path.join(suite_dir, ".git")):
        problems.append(f"{suite_dir} is not a suite clone; prepare it with conformance/prepare_etsi.sh")
    elif os.path.realpath(git(suite_dir, "rev-parse", "--show-toplevel")[1].decode().strip()) != os.path.realpath(suite_dir):
        problems.append(f"{suite_dir} is not the top of its git worktree")
    for name, path in [("the output directory", out), ("the Python environment", args.venv)]:
        if inside(path, suite_dir):
            problems.append(f"{name} {path} is inside the suite clone; it must be outside it")
    if not os.access(os.path.join(args.venv, "bin", "robot"), os.X_OK):
        problems.append(f"no Robot Framework in {args.venv}; prepare it with conformance/prepare_etsi.sh")
    record = {
        "schema": 1, "suite": args.suite, "suite_dir": suite_dir, "pin": args.pin,
        "pin_override": args.pin_override or "", "gate_eligible": not args.pin_override,
        "tag": args.tag or "", "tag_object": None, "tag_commit": None, "tag_type": None,
        "tag_signature": SIGNATURE, "selections": pairs(args.select), "runner": pairs(args.instrument),
    }
    if not problems:
        seen, failed = snapshot(suite_dir, out, "before")
        problems += failed
        record.update(head=seen["head"], tree=seen["tree"], before=seen)
        if seen["head"] != args.pin:
            problems.append(f"the clone is at {seen['head']}, not at the pinned {args.pin}; this runner does not check out")
        if args.tag:
            record["tag_object"] = rev(suite_dir, f"refs/tags/{args.tag}")
            record["tag_commit"] = rev(suite_dir, f"refs/tags/{args.tag}^{{commit}}")
            rc, kind, _ = git(suite_dir, "cat-file", "-t", f"refs/tags/{args.tag}")
            record["tag_type"] = kind.decode().strip() if rc == 0 else None
            if record["tag_commit"] != args.pin:
                problems.append(f"tag {args.tag} points to {record['tag_commit']}, not to the pinned {args.pin}")
        if not seen["clean"]:
            problems.append(f"the clone is not clean before the run ({len(seen['status_entries'])} status entries, "
                            f"diff sha256 {seen['diff_sha256']}); see {seen['status_file']} and {seen['diff_file']}")
    record.update(refused=problems, valid=False, invalid_reasons=["refused before the run"] if problems else [])
    save(out, record)
    for problem in problems:
        print(f"suite_provenance: refused: {problem}", file=sys.stderr)
    return REFUSED if problems else 0


def note(args):
    record = load(args.out)
    record["runner"].update(pairs(args.value))
    for key, path in pairs(args.file).items():
        try:
            with open(path, "rb") as fh:
                record["runner"][f"{key}_sha256"] = sha256(fh.read())
        except OSError as err:
            record["runner"][f"{key}_sha256"] = f"unreadable: {err.strerror}"
    save(args.out, record)
    return 0


def after(args):
    record = load(args.out)
    reasons = []
    if record.get("refused"):
        reasons.append("refused before the run")
    else:
        seen, failed = snapshot(record["suite_dir"], args.out, "after")
        record["after"] = seen
        reasons += failed
        if seen["head"] != record["head"] or seen["tree"] != record["tree"]:
            reasons.append(f"the clone moved during the run (head {record['head']} -> {seen['head']}, "
                           f"tree {record['tree']} -> {seen['tree']})")
        if not seen["clean"]:
            reasons.append(f"the clone changed during the run ({len(seen['status_entries'])} status entries, "
                           f"diff sha256 {seen['diff_sha256']}); see {seen['status_file']} and {seen['diff_file']}")
    record.update(valid=not reasons, invalid_reasons=reasons)
    save(args.out, record)
    for reason in reasons:
        print(f"suite_provenance: run marked invalid: {reason}", file=sys.stderr)
    return INVALID if reasons else 0


def compare(a, b):
    issues = []
    for name, r in [("first", a), ("second", b)]:
        if not r.get("valid"):
            issues.append(f"{name} run is not valid: {'; '.join(r.get('invalid_reasons') or ['no verdict recorded'])}")
        if not r.get("gate_eligible"):
            issues.append(f"{name} run overrides the pin ({r.get('pin_override')}): not a gate run")
    for key in SAME_IN_A_PAIR:
        if a.get(key) != b.get(key):
            issues.append(f"{key} differs: {a.get(key)!r} != {b.get(key)!r}")
    for phase in ["before", "after"]:
        if (a.get(phase) or {}).get("status_sha256") != (b.get(phase) or {}).get("status_sha256"):
            issues.append(f"suite status {phase} the run differs")
    for group, skip in [("selections", set()), ("runner", PER_BROKER)]:
        ga, gb = a.get(group) or {}, b.get(group) or {}
        for key in sorted((set(ga) | set(gb)) - skip):
            if ga.get(key) != gb.get(key):
                issues.append(f"{group}.{key} differs: {ga.get(key)!r} != {gb.get(key)!r}")
    return issues


def pair(args):
    try:
        a, b = load(args.first), load(args.second)
    except (OSError, ValueError) as err:
        print(f"unpaired: provenance missing or unreadable ({err})")
        return UNPAIRED
    issues = compare(a, b)
    print(f"pair {args.first} {args.second}")
    print("tag_signature=" + SIGNATURE)
    for issue in issues:
        print("unpaired: " + issue)
    print("paired" if not issues else f"not paired ({len(issues)} issues)")
    return UNPAIRED if issues else 0


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("before")
    p.add_argument("--suite", required=True)
    p.add_argument("--suite-dir", required=True)
    p.add_argument("--pin", required=True)
    p.add_argument("--pin-override", default="")
    p.add_argument("--tag", default="")
    p.add_argument("--venv", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--select", action="append")
    p.add_argument("--instrument", action="append")
    p = sub.add_parser("note")
    p.add_argument("--out", required=True)
    p.add_argument("--value", action="append")
    p.add_argument("--file", action="append")
    p = sub.add_parser("after")
    p.add_argument("--out", required=True)
    p = sub.add_parser("pair")
    p.add_argument("first")
    p.add_argument("second")
    args = parser.parse_args(argv)
    return {"before": before, "note": note, "after": after, "pair": pair}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
