#!/usr/bin/env python3
"""Four-way split of two ETSI runs (Scorpio and Antares Core) from the raw Robot outputs.

Reads each run's dryrun.xml (the requested tests) and output.xml (what was executed, with Robot's
own PASS/FAIL/SKIP status). Nothing derived is used for the split: a test is executed when Robot
reports PASS or FAIL for it, and it passes only on PASS. Tests that are requested but not executed
(excluded by tag, or SKIP) are listed apart, with the reason, and are never part of the shared gap.
Tests are keyed by suite path and full name, because a few ids are shared by several test cases.

Each shared gap (failed on both) is listed with the first triage rule (conformance/triage.json)
that covers its Antares Core failure, so every applicable gap both brokers miss has a disposition.

Usage: fourway.py SCORPIO_RUN ANTARES_RUN OUT_JSON [TRIAGE_JSON] > report.md
"""

import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from classify import EXCLUSION_REASONS, tests_of  # noqa: E402


def load(run_dir):
    """(requested: key -> (id, tags), raw: key -> (status, message)) for one run."""
    requested = {
        f"{t['suite']}.{t['name']}": (t["name"].split()[0], t["tags"])
        for t in tests_of(os.path.join(run_dir, "dryrun.xml"))
    }
    raw = {f"{t['suite']}.{t['name']}": (t["status"], t["message"]) for t in tests_of(os.path.join(run_dir, "output.xml"))}
    unknown = set(raw) - set(requested)
    if unknown:
        sys.exit(f"{run_dir}: {len(unknown)} executed tests are not in its dry run, e.g. {sorted(unknown)[0]}")
    return requested, raw


def not_run_reason(tags, raw):
    if raw is not None:
        return f"SKIP: {raw[1][:200]}"
    excluded = [EXCLUSION_REASONS[tag] for tag in tags if tag in EXCLUSION_REASONS]
    return f"excluded: {excluded[0]}" if excluded else "not executed"


def disposition(rules, test_id, message):
    for rule in rules:
        if any(re.match(p, test_id) for p in rule["ids"]) and re.search(rule.get("reason", ""), message or ""):
            return {"verdict": rule["verdict"], "bucket": rule["bucket"], "clause": rule["clause"]}
    return {"verdict": "unreviewed", "bucket": "no rule matched", "clause": ""}


def main():
    scorpio_dir, antares_dir, out = sys.argv[1:4]
    rules = []
    if len(sys.argv) > 4:
        with open(sys.argv[4]) as fh:
            rules = json.load(fh)["rules"]
    s_req, s_raw = load(scorpio_dir)
    a_req, a_raw = load(antares_dir)
    if set(s_req) != set(a_req):
        sys.exit(f"the two dry runs request different tests: {len(set(s_req) ^ set(a_req))} differ")
    executed = lambda raw, k: k in raw and raw[k][0] in ("PASS", "FAIL")  # noqa: E731
    not_run = {}
    for k, (test_id, tags) in sorted(a_req.items()):
        s_ex, a_ex = executed(s_raw, k), executed(a_raw, k)
        if not (s_ex and a_ex):
            not_run[k] = {
                "id": test_id,
                "scorpio": "executed" if s_ex else not_run_reason(tags, s_raw.get(k)),
                "antares": "executed" if a_ex else not_run_reason(tags, a_raw.get(k)),
            }
    groups = {"both pass": [], "scorpio only": [], "antares only": [], "shared gap": []}
    for k in sorted(a_req):
        if k in not_run:
            continue
        s_pass, a_pass = s_raw[k][0] == "PASS", a_raw[k][0] == "PASS"
        name = {(True, True): "both pass", (True, False): "scorpio only", (False, True): "antares only"}.get(
            (s_pass, a_pass), "shared gap"
        )
        groups[name].append(k)
    shared = [
        {
            "test": k,
            "id": a_req[k][0],
            **disposition(rules, a_req[k][0], a_raw[k][1]),
            "antares_message": a_raw[k][1][:300],
            "scorpio_message": s_raw[k][1][:300],
        }
        for k in groups["shared gap"]
    ]
    summary = {
        "scorpio_run": os.path.abspath(scorpio_dir),
        "antares_run": os.path.abspath(antares_dir),
        "requested": len(a_req),
        "executed_by_both": len(a_req) - len(not_run),
        "not_run": len(not_run),
        "counts": {name: len(keys) for name, keys in groups.items()},
        "raw_totals": {
            broker: {status: sum(1 for v in raw.values() if v[0] == status) for status in ("PASS", "FAIL", "SKIP")}
            for broker, raw in (("scorpio", s_raw), ("antares", a_raw))
        },
    }
    with open(out, "w") as fh:
        json.dump({"summary": summary, "groups": groups, "not_run": not_run, "shared_gap": shared}, fh, indent=1)
    print(f"Requested {summary['requested']}, executed by both {summary['executed_by_both']}, not run {summary['not_run']}.\n")
    print("| Split (executed by both) | Tests |\n|---|---:|")
    for name, n in summary["counts"].items():
        print(f"| {name} | {n} |")
    print(f"\nRaw Robot statuses: {json.dumps(summary['raw_totals'])}\n")
    print("Not run (kept out of the split):\n")
    for k, v in not_run.items():
        print(f"- {v['id']}: Scorpio {v['scorpio']}; Antares Core {v['antares']}")
    print("\nScorpio only:\n")
    for k in groups["scorpio only"]:
        print(f"- {a_req[k][0]} ({disposition(rules, a_req[k][0], a_raw[k][1])['verdict']})")
    print("\nShared gap, with the Antares Core triage disposition:\n")
    print("| Test | Verdict | Root cause | Clause |\n|---|---|---|---|")
    for g in shared:
        print(f"| {g['id']} | {g['verdict']} | {g['bucket']} | {g['clause']} |")


if __name__ == "__main__":
    main()
