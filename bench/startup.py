#!/usr/bin/env python3
"""Measures how long a broker takes from a start command until it answers a real NGSI-LD query.

Readiness is a 200 from GET /ngsi-ld/v1/entities?type=<probe> (not just a health endpoint), so
the time includes whatever the broker needs before it can serve data: JVM start and database
connection for Scorpio, log replay for Antares Core with a data file.

  python3 bench/startup.py --url http://127.0.0.1:21026 -- ./target/release/antares-core
  python3 bench/startup.py --url http://127.0.0.1:29090 --detach -- docker restart antares-compare-scorpio-1

Without --detach the command is the broker process itself: it is started, measured, and left
running (its pid is printed). With --detach the command starts something in the background and
exits (docker); the clock runs until the URL answers. Standard library only.
"""
import argparse
import os
import subprocess
import time
import urllib.error
import urllib.request


def ready(url):
    req = urllib.request.Request(f"{url}/ngsi-ld/v1/entities?type=StartupProbe&limit=1", headers={"Accept": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=1) as resp:
            return resp.status == 200
    except (urllib.error.URLError, OSError):
        return False


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", required=True)
    ap.add_argument("--detach", action="store_true")
    ap.add_argument("--timeout", type=float, default=300)
    ap.add_argument("command", nargs=argparse.REMAINDER)
    args = ap.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not args.detach and ready(args.url):
        raise SystemExit("something already answers at the URL; stop it first")
    start = time.perf_counter()
    if args.detach:
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
        proc = None
    else:
        proc = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=os.environ)
    while not ready(args.url):
        if time.perf_counter() - start > args.timeout:
            raise SystemExit(f"not ready after {args.timeout} s")
        if proc is not None and proc.poll() is not None:
            raise SystemExit(f"process exited with {proc.returncode}")
        time.sleep(0.01)
    elapsed = time.perf_counter() - start
    print(f"ready_seconds={elapsed:.3f}" + (f" pid={proc.pid}" if proc else ""))


if __name__ == "__main__":
    main()
