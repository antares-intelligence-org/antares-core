#!/usr/bin/env python3
"""Classifies an ETSI NGSI-LD test suite run into pass, fail, unsupported and not run.

Standard library only. The rules are fixed before looking at results (conformance/README.md):

  pass         Robot Framework reports PASS.
  unsupported  Robot reports FAIL and the broker answered 501 NotImplemented or 422
               OperationNotSupported to at least one request of the test, including its suite
               setup: the broker itself says it does not implement the feature. (The 422 case
               was added on 2026-11-19, when Antares Core moved from 501 to the
               OperationNotSupported answer V1.9.1 prescribes; it needs the error type in the
               logged body, and tests that expect 422 themselves are excluded from it.)
  fail         Robot reports FAIL otherwise.
  not run      the test is in the suite (dry run) but was excluded by tag, skipped, or not
               executed; the reason is kept.

Usage:
  classify.py RUN_DIR                      writes RUN_DIR/results.json from output.xml and dryrun.xml
  classify.py --report NAME=RUN_DIR ...    prints a Markdown comparison of classified runs
  classify.py --failures RUN_DIR           groups failed and unsupported tests by their message
  classify.py --triage RULES RUN_DIR       applies a review (conformance/triage.json) to the failures
  classify.py --movement BEFORE AFTER      prints per-test outcome changes between two runs of a suite
"""

import argparse
import collections
import json
import os
import re
import sys
import xml.etree.ElementTree as ET

OUTCOMES = ("pass", "fail", "unsupported", "not run")
EXCLUSION_REASONS = {"sub-mqtt-notification": "needs an MQTT broker"}
STATUS_501 = re.compile(r'"status_code":\s*501\b')
OPERATION_NOT_SUPPORTED = re.compile(r'"status_code":\s*422\b[\s\S]*errors/OperationNotSupported')
# A 501 that shows only in the failure message: a request in a parent suite's setup, or one the
# suite made with a keyword that raises on error statuses. (A 422 is only counted with its body,
# so a 422 of another type, such as a federation error, is not taken for a missing feature.)
MESSAGE_501 = re.compile(r"!= 501\b|\b501 Server Error")
# Tests that expect 422 OperationNotSupported as their correct answer.
EXPECT_422 = re.compile(r"^(?:051_04|051_09|053_03)")


def says_unsupported(text):
    return bool(text) and (STATUS_501.search(text) is not None or OPERATION_NOT_SUPPORTED.search(text) is not None)


def tests_of(path):
    """Yields (full name, tags, status, message, saw_501) for every test in a Robot output file.
    saw_501 is set when the test, or the setup of a suite enclosing it, logged a 501 or a 422
    OperationNotSupported response."""
    suites = []  # [name, its setup said unsupported]
    test = None
    for event, elem in ET.iterparse(path, events=("start", "end")):
        if event == "start":
            if elem.tag == "suite":
                suites.append([elem.get("name"), False])
            elif elem.tag == "test" and test is None:
                test = {"name": elem.get("name"), "suite": ".".join(n for n, _ in suites), "tags": [], "saw_501": False}
            continue
        if elem.tag == "suite":
            suites.pop()
            elem.clear()
        elif elem.tag == "msg":
            if says_unsupported(elem.text):
                if test is not None:
                    test["saw_501"] = True
                elif suites:
                    suites[-1][1] = True
            elem.clear()
        elif test is not None and elem.tag == "tag":
            test["tags"].append(elem.text)
        elif elem.tag == "test" and test is not None:
            status = elem.find("status")
            test["status"] = status.get("status")
            test["message"] = (status.text or "").strip()[:4000]
            test["saw_501"] = test["saw_501"] or any(flag for _, flag in suites)
            yield test
            test = None
            elem.clear()


def area(suite):
    parts = suite.split(".")
    if "NGSI-LD" in parts:
        parts = parts[parts.index("NGSI-LD") + 1:]
    return ".".join(parts[:2]) or suite


def classify(run_dir):
    executed = {f"{t['suite']}.{t['name']}": t for t in tests_of(os.path.join(run_dir, "output.xml"))}
    results = []
    for t in tests_of(os.path.join(run_dir, "dryrun.xml")):
        key = f"{t['suite']}.{t['name']}"
        run = executed.pop(key, None)
        entry = {"test": key, "id": t["name"].split()[0], "area": area(t["suite"]), "tags": t["tags"]}
        excluded = [EXCLUSION_REASONS[tag] for tag in t["tags"] if tag in EXCLUSION_REASONS]
        if run is None:
            reason = f"excluded: {excluded[0]}" if excluded else "not executed"
            entry.update(outcome="not run", reason=reason)
        elif run["status"] == "PASS":
            entry.update(outcome="pass")
        elif run["status"] == "SKIP":
            entry.update(outcome="not run", reason=f"skipped: {run['message']}")
        elif not EXPECT_422.match(entry["id"]) and (run["saw_501"] or MESSAGE_501.search(run["message"])):
            entry.update(outcome="unsupported", reason=run["message"])
        else:
            entry.update(outcome="fail", reason=run["message"])
        results.append(entry)
    if executed:  # executed but absent from the dry run would mean the two runs used different trees
        sys.exit(f"{len(executed)} executed tests are missing from the dry run, for example {next(iter(executed))}")
    with open(os.path.join(run_dir, "results.json"), "w") as fh:
        json.dump(results, fh, indent=1)
    counts = collections.Counter(r["outcome"] for r in results)
    print(f"{run_dir}: {len(results)} tests: " + ", ".join(f"{counts[o]} {o}" for o in OUTCOMES))


def report(runs):
    loaded = {}
    for spec in runs:
        name, _, run_dir = spec.partition("=")
        with open(os.path.join(run_dir, "results.json")) as fh:
            loaded[name] = {r["test"]: r for r in json.load(fh)}
        with open(os.path.join(run_dir, "run.txt")) as fh:
            loaded[name]["__run__"] = fh.read().strip()
    names = list(loaded)
    lines = ["| Run | Tests | Pass | Fail | Unsupported | Not run |", "|---|---:|---:|---:|---:|---:|"]
    for name in names:
        rs = [r for k, r in loaded[name].items() if k != "__run__"]
        c = collections.Counter(r["outcome"] for r in rs)
        lines.append(f"| {name} | {len(rs)} | " + " | ".join(str(c[o]) for o in OUTCOMES) + " |")
    areas = sorted({r["area"] for n in names for k, r in loaded[n].items() if k != "__run__"})
    lines += ["", "Pass / fail / unsupported / not run by area:", "",
              "| Area | " + " | ".join(names) + " |", "|---|" + "---|" * len(names)]
    for a in areas:
        cells = []
        for n in names:
            c = collections.Counter(r["outcome"] for k, r in loaded[n].items() if k != "__run__" and r["area"] == a)
            cells.append(" / ".join(str(c[o]) for o in OUTCOMES))
        lines.append(f"| {a} | " + " | ".join(cells) + " |")
    lines += ["", "Run details:", ""] + [f"- {n}: " + loaded[n]["__run__"].replace("\n", "; ") for n in names]
    if len(names) == 2:
        a, b = names
        pairs = collections.Counter()
        for key, r in loaded[a].items():
            if key != "__run__" and key in loaded[b]:
                pairs[(r["outcome"], loaded[b][key]["outcome"])] += 1
        lines += ["", f"Outcome pairs ({a} → {b}):", "", f"| {a} | {b} | Tests |", "|---|---|---:|"]
        lines += [f"| {x} | {y} | {n} |" for (x, y), n in sorted(pairs.items())]
    print("\n".join(lines))


def signature(message):
    """A failure message with the parts that vary between tests (ids, numbers, values) blanked."""
    text = message.splitlines()[0] if message else "(no message)"
    text = re.sub(r"urn:ngsi-ld:[^\s'\"]+", "<urn>", text)
    text = re.sub(r"\b\d+\b", "<n>", text)
    return text[:160]


def failures(run_dir):
    with open(os.path.join(run_dir, "results.json")) as fh:
        results = json.load(fh)
    groups = collections.defaultdict(list)
    for r in results:
        if r["outcome"] in ("fail", "unsupported"):
            groups[(r["outcome"], signature(r.get("reason", "")))].append(r["id"])
    for (outcome, sig), ids in sorted(groups.items(), key=lambda kv: -len(kv[1])):
        print(f"{len(ids):4} {outcome:11} {sig}")
        print("       " + " ".join(sorted(ids)[:12]) + (" ..." if len(ids) > 12 else ""))


def triage(rules_path, run_dir):
    with open(rules_path) as fh:
        rules = json.load(fh)["rules"]
    with open(os.path.join(run_dir, "results.json")) as fh:
        failed = [r for r in json.load(fh) if r["outcome"] == "fail"]
    buckets = collections.OrderedDict((rule["bucket"], []) for rule in rules)
    unreviewed = []
    for r in failed:
        for rule in rules:
            if any(re.match(p, r["id"]) for p in rule["ids"]) and re.search(rule.get("reason", ""), r.get("reason", "")):
                buckets[rule["bucket"]].append(r["id"])
                break
        else:
            unreviewed.append(r)
    verdicts = collections.Counter()
    lines = ["| Verdict | Root cause | Clause (V1.9.1) | Tests |", "|---|---|---|---:|"]
    for rule in rules:
        ids = buckets[rule["bucket"]]
        if ids:
            verdicts[rule["verdict"]] += len(ids)
            lines.append(f"| {rule['verdict']} | {rule['bucket']} | {rule['clause']} | {len(ids)} |")
    verdicts["unreviewed"] = len(unreviewed)
    lines.append(f"| unreviewed | no rule matched | | {len(unreviewed)} |")
    print(f"{len(failed)} failed tests: " + ", ".join(f"{n} {v}" for v, n in verdicts.most_common()))
    print()
    print("\n".join(lines))
    if unreviewed:
        print("\nUnreviewed: " + " ".join(sorted(r["id"] for r in unreviewed)))


def movement(before_dir, after_dir):
    def outcomes(run_dir):
        with open(os.path.join(run_dir, "results.json")) as fh:
            # Keyed by the full name: a few ids are shared by several test cases.
            return {r["test"]: (r["id"], r["outcome"]) for r in json.load(fh)}

    before, after = outcomes(before_dir), outcomes(after_dir)
    if set(before) != set(after):
        sys.exit(f"the runs hold different tests: {len(set(before) ^ set(after))} differ; compare runs of one suite")
    moves = collections.defaultdict(list)
    for name in sorted(before):
        (test_id, old), (_, new) = before[name], after[name]
        if old != new:
            moves[(old, new)].append(test_id)
    changed = sum(len(ids) for ids in moves.values())
    print(f"{len(before)} tests, {changed} changed outcome\n")
    print("| Before | After | Tests | Test cases |")
    print("|---|---|---:|---|")
    for (old, new), ids in sorted(moves.items(), key=lambda kv: (-len(kv[1]), kv[0])):
        print(f"| {old} | {new} | {len(ids)} | {' '.join(sorted(ids))} |")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("run_dir", nargs="?")
    ap.add_argument("--report", nargs="+", metavar="NAME=RUN_DIR")
    ap.add_argument("--failures", metavar="RUN_DIR")
    ap.add_argument("--triage", nargs=2, metavar=("RULES", "RUN_DIR"))
    ap.add_argument("--movement", nargs=2, metavar=("BEFORE", "AFTER"))
    args = ap.parse_args()
    if args.report:
        report(args.report)
    elif args.failures:
        failures(args.failures)
    elif args.triage:
        triage(*args.triage)
    elif args.movement:
        movement(*args.movement)
    elif args.run_dir:
        classify(args.run_dir)
    else:
        ap.error("give a run directory or --report")


if __name__ == "__main__":
    main()
