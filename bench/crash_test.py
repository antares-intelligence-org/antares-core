#!/usr/bin/env python3
"""Crash-recovery test for Antares Core's data log or SQLite database.

Starts the broker with a data file, writes entities from several client threads, kills the
broker with SIGKILL in the middle of the load, restarts it on the same file and checks that
every write the clients saw acknowledged (201/204) is present after recovery. With
--store sqlite it also runs SQLite's integrity check on the recovered database.

This tests process crashes only. Power loss or a kernel crash cannot be simulated here; that is
what ANTARES_FSYNC=true is for, and it is not verified by this script.

Usage: python3 bench/crash_test.py --binary target/release/antares-core [--fsync] [--store sqlite] [--rounds 3]
Standard library only.
"""
import argparse
import http.client
import json
import os
import random
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

PORT = 21099


def wait_up(port, timeout=20.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
            conn.request("GET", "/health")
            if conn.getresponse().status == 200:
                return True
        except OSError:
            time.sleep(0.05)
    return False


def start(binary, data_file, fsync, store):
    env = dict(os.environ, ANTARES_BIND=f"127.0.0.1:{PORT}", ANTARES_DATA_FILE=data_file,
               ANTARES_FSYNC="true" if fsync else "false", ANTARES_STORE=store, RUST_LOG="warn")
    proc = subprocess.Popen([binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if not wait_up(PORT):
        proc.kill()
        raise SystemExit("broker did not start: " + proc.stderr.read().decode()[-2000:])
    return proc


def writer(worker, acked, stop, lock):
    conn = http.client.HTTPConnection("127.0.0.1", PORT, timeout=5)
    n = 0
    while not stop.is_set():
        n += 1
        if n % 5 == 0:  # batches of 20
            ids = [f"urn:ngsi-ld:Crash:w{worker}-{n}-{k}" for k in range(20)]
            body = [{"id": i, "type": "Crash", "seq": {"type": "Property", "value": n}} for i in ids]
            path = "/ngsi-ld/v1/entityOperations/create"
        else:
            ids = [f"urn:ngsi-ld:Crash:w{worker}-{n}"]
            body = {"id": ids[0], "type": "Crash", "seq": {"type": "Property", "value": n}}
            path = "/ngsi-ld/v1/entities"
        try:
            conn.request("POST", path, json.dumps(body), {"Content-Type": "application/json"})
            resp = conn.getresponse()
            resp.read()
            if resp.status in (201, 204):
                with lock:
                    acked.update(ids)
        except (OSError, http.client.HTTPException):
            return  # broker died mid-request: this write was never acknowledged


def count_present(ids):
    conn = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10)
    missing = []
    for i in ids:
        conn.request("GET", f"/ngsi-ld/v1/entities/{i}", headers={"Accept": "application/json"})
        resp = conn.getresponse()
        resp.read()
        if resp.status != 200:
            missing.append(i)
    return missing


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--binary", default="target/release/antares-core")
    ap.add_argument("--fsync", action="store_true")
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--store", choices=["memory", "sqlite"], default="memory")
    args = ap.parse_args()

    ok = True
    for rnd in range(1, args.rounds + 1):
        with tempfile.TemporaryDirectory() as tmp:
            data = os.path.join(tmp, "antares.db" if args.store == "sqlite" else "antares.jsonl")
            proc = start(args.binary, data, args.fsync, args.store)
            acked, stop, lock = set(), threading.Event(), threading.Lock()
            threads = [threading.Thread(target=writer, args=(w, acked, stop, lock)) for w in range(args.workers)]
            for t in threads:
                t.start()
            time.sleep(random.uniform(1.0, 3.0))
            proc.send_signal(signal.SIGKILL)  # crash while writes are in flight
            proc.wait()
            stop.set()
            for t in threads:
                t.join()
            size = sum(os.path.getsize(f) for f in (data, data + "-wal") if os.path.exists(f))
            # A non-empty log at the kill means recovery has to replay it, not open a clean file.
            wal_at_kill = os.path.getsize(data + "-wal") if os.path.exists(data + "-wal") else 0
            proc = start(args.binary, data, args.fsync, args.store)
            missing = count_present(sorted(acked))
            integrity = "n/a"
            if args.store == "sqlite":
                with sqlite3.connect(f"file:{data}?mode=ro", uri=True) as db:
                    integrity = db.execute("PRAGMA integrity_check").fetchone()[0]
            proc.terminate()
            proc.wait()
            healthy = not missing and integrity in ("ok", "n/a")
            status = "PASS" if healthy else "FAIL"
            ok &= healthy
            mode = ("sqlite-" if args.store == "sqlite" else "") + ("fsync" if args.fsync else "flush")
            wal = f" wal_bytes_at_kill={wal_at_kill}" if args.store == "sqlite" else ""
            print(f"round {rnd}: mode={mode} acknowledged={len(acked)} data_bytes={size}{wal} "
                  f"missing_after_restart={len(missing)} integrity={integrity} {status}")
            if missing:
                print("  first missing:", missing[:5])
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
