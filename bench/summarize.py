#!/usr/bin/env python3
"""Turns a bench/run_suite.sh output directory into Markdown tables (stdout).

  python3 bench/summarize.py bench/results/<host>-<timestamp>

Reads the per-run JSON files written by bench.py and the startup and memory lines of suite.log.
Standard library only.
"""
import json
import pathlib
import re
import sys

RUNS = [("scorpio", "Scorpio 6.0.2 + PostgreSQL"), ("antares-volatile", "Antares Core volatile"),
        ("antares-flush", "Antares Core flush"), ("antares-fsync", "Antares Core fsync"),
        ("antares-sqlite-flush", "Antares Core SQLite flush"), ("antares-sqlite-fsync", "Antares Core SQLite fsync")]


def load(directory, run, size):
    path = directory / f"{run}-{size}.json"
    return json.loads(path.read_text()) if path.exists() else None


def memory_mib(mem):
    if not mem:
        return "n/a"
    if "VmRSS" in mem:
        return f"{mem['VmRSS']:.0f}"
    total = 0.0
    for value in mem.values():
        number, unit = re.match(r"([\d.]+)\s*([KMG]i?B)", value).groups()
        total += float(number) * {"KiB": 1 / 1024, "MiB": 1, "GiB": 1024, "KB": 1 / 1024, "MB": 1, "GB": 1024}[unit]
    return f"{total:.0f}"


def table(directory, size):
    rows = ["| Broker | Load (entities/s) | GET by id p50 / p95 (ms) | Type query, 100 per page, p50 / p95 (ms) "
            "| Mixed, 16 clients (req/s, p95 ms) | Memory after load (MiB) |",
            "|---|---:|---:|---:|---:|---:|"]
    for run, label in RUNS:
        r = load(directory, run, size)
        if not r:
            continue
        rows.append(f"| {label} | {r['load']['entities_per_s']:,.0f} | {r['by_id']['p50_ms']} / {r['by_id']['p95_ms']} "
                    f"| {r['by_type']['p50_ms']} / {r['by_type']['p95_ms']} "
                    f"| {r['mixed']['requests_per_s']:,.0f}, {r['mixed']['p95_ms']} | {memory_mib(r['memory_after'])} |")
    return "\n".join(rows)


def startup(directory):
    log = (directory / "suite.log").read_text()
    lines = ["| Event | Seconds until a query is answered |", "|---|---:|"]
    section = None
    for line in log.splitlines():
        if line.startswith("== "):
            section = line[3:]
        match = re.match(r"ready_seconds=([\d.]+)", line)
        if match and section:
            lines.append(f"| {section} | {float(match.group(1)):.2f} |")
    return "\n".join(lines)


def main():
    directory = pathlib.Path(sys.argv[1])
    print("### Startup\n\n" + startup(directory) + "\n")
    print("### 100,000 small entities (about 0.4 KB normalized)\n\n" + table(directory, "small") + "\n")
    print("### 10,000 large entities (about 21 KB normalized), loaded on top\n\n" + table(directory, "large") + "\n")
    print("Memory for Scorpio is the sum of the broker and PostgreSQL containers (docker stats); for Antares Core it "
          "is the process RSS. 'Memory after load' is measured after the latency phases.")


if __name__ == "__main__":
    main()
