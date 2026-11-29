#!/usr/bin/env python3
"""Larger-than-memory test driver for Antares Core (or any NGSI-LD broker). Synthetic data only.

Entities are `urn:ngsi-ld:Big:<9-digit n>` of types BigA..BigD (n mod 4), with a numeric `n`
(n mod 1000), a `temperature`, a `status`, a `location` point in a 10 x 10 degree box, a
relationship, and a `payload` of random base64 text, so the data does not compress much and the
on-disk size is an honest measure of the data set. Everything is derived from n, so a run can be
resumed or verified without keeping the data.

  load     batch-create entities [start, start+count) with W clients; prints progress, appends every
           acknowledged batch to --acked, stops when the broker stops answering
  verify   checks that every id in --acked exists (100 ids per query)
  measure  latency of reads, queries and updates on a loaded broker

Memory is read from /proc/<pid>/status (RSS) and, with --cgroup, from the cgroup's
memory.current/memory.peak, which include the page cache charged to the broker.
Standard library only; shares the HTTP client of bench.py.
"""
import argparse
import base64
import json
import os
import random
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bench import Client, summary  # noqa: E402

TYPES = "ABCD"
STATUS = ["ok", "warning", "fault", "maintenance", "offline"]


def eid(n):
    return f"urn:ngsi-ld:Big:{n:09d}"


def entity(n, payload_bytes):
    r = random.Random(n)
    return {
        "id": eid(n), "type": f"Big{TYPES[n % 4]}",
        "n": {"type": "Property", "value": n % 1000},
        "temperature": {"type": "Property", "value": round(r.uniform(-10, 40), 2), "observedAt": "2026-11-18T00:00:00Z"},
        "status": {"type": "Property", "value": STATUS[n % 5]},
        "location": {"type": "GeoProperty",
                     "value": {"type": "Point", "coordinates": [round(r.uniform(0, 10), 6), round(r.uniform(40, 50), 6)]}},
        "monitors": {"type": "Relationship", "object": eid((n * 7919) % 1_000_000)},
        "payload": {"type": "Property", "value": base64.b64encode(os.urandom(payload_bytes * 3 // 4)).decode()},
    }


def memory(pid, cgroup):
    out = {}
    if pid:
        try:
            with open(f"/proc/{pid}/status") as f:
                for line in f:
                    if line.startswith(("VmRSS", "VmHWM")):
                        k, v = line.split(":")
                        out[k + "_MiB"] = round(int(v.split()[0]) / 1024, 1)
        except OSError:
            out["process"] = "gone"
    if cgroup:
        for name in ("memory.current", "memory.peak"):
            try:
                with open(os.path.join(cgroup, name)) as f:
                    out[name + "_MiB"] = round(int(f.read()) / 2**20, 1)
            except OSError:
                pass
        try:
            with open(os.path.join(cgroup, "memory.stat")) as f:
                stat = dict(line.split() for line in f)
            out["anon_MiB"] = round(int(stat["anon"]) / 2**20, 1)
            out["file_MiB"] = round(int(stat["file"]) / 2**20, 1)
        except (OSError, KeyError):
            pass
    return out


def disk(db):
    if not db:
        return None
    total = sum(os.path.getsize(p) for p in (db, db + "-wal", db + "-shm") if os.path.exists(p))
    return round(total / 2**30, 3)


def load_part(args, part, parts, acked, failed, dead):
    """One loader process: batches part, part+parts, ... with its share of the client threads."""
    batches = [(i, min(i + args.batch, args.start + args.count))
               for i in range(args.start, args.start + args.count, args.batch)][part::parts]
    lock, cursor = threading.Lock(), [0]
    acked_file = open(args.acked, "a") if args.acked else None

    def run():
        c = Client(args.url, timeout=120)
        while True:
            with lock:
                if dead.value or cursor[0] >= len(batches):
                    return
                lo, hi = batches[cursor[0]]
                cursor[0] += 1
            body = [entity(n, args.payload) for n in range(lo, hi)]
            try:
                status, text = c.request("POST", "/ngsi-ld/v1/entityOperations/create", body)
            except OSError:
                dead.value = 1
                return
            if status == 201:
                with lock:
                    if acked_file:  # one short line per write: appends from several processes stay whole
                        acked_file.write(f"{lo} {hi}\n")
                        acked_file.flush()
                with acked.get_lock():
                    acked.value += hi - lo
            else:
                with failed.get_lock():
                    failed.value += 1
                    if failed.value <= 3:
                        print("batch failed", status, text[:200], flush=True)

    threads = [threading.Thread(target=run) for _ in range(max(1, args.workers // parts))]
    for t in threads:
        t.start()
    for t in threads:
        t.join()


def load(args):
    import multiprocessing as mp
    acked, failed, dead = mp.Value("q", 0), mp.Value("q", 0), mp.Value("b", 0)
    parts = max(1, min(args.procs, args.workers))
    procs = [mp.Process(target=load_part, args=(args, i, parts, acked, failed, dead)) for i in range(parts)]
    start = time.perf_counter()
    for p in procs:
        p.start()
    last, last_acked = start, 0
    while any(p.is_alive() for p in procs):
        time.sleep(0.5)
        now = time.perf_counter()
        if now - last >= args.progress:
            done = acked.value
            print(json.dumps({"t": round(now - start), "acked": done, "rate": round((done - last_acked) / (now - last)),
                              "db_GiB": disk(args.db), **memory(args.pid, args.cgroup)}), flush=True)
            last, last_acked = now, done
    elapsed = time.perf_counter() - start
    result = {"phase": "load", "start": args.start, "requested": args.count, "acked": acked.value,
              "failed_batches": failed.value, "broker_died": bool(dead.value), "seconds": round(elapsed, 1),
              "entities_per_s": round(acked.value / elapsed, 1), "db_GiB": disk(args.db), **memory(args.pid, args.cgroup)}
    print(json.dumps(result), flush=True)


def verify(args):
    ids = []
    with open(args.acked) as f:
        for line in f:
            lo, hi = map(int, line.split())
            ids.extend(range(lo, hi))
    c, missing = Client(args.url, timeout=120), []
    for i in range(0, len(ids), 100):
        chunk = ids[i:i + 100]
        status, body = c.request("GET", "/ngsi-ld/v1/entities?limit=100&id=" + ",".join(eid(n) for n in chunk))
        found = {e["id"] for e in json.loads(body)} if status == 200 else set()
        missing.extend(n for n in chunk if eid(n) not in found)
    print(json.dumps({"phase": "verify", "acknowledged": len(ids), "missing": len(missing), "first_missing": missing[:5]}))
    sys.exit(1 if missing else 0)


def timed(c, method, path, body=None):
    t0 = time.perf_counter()
    status, payload = c.request(method, path, body)
    return time.perf_counter() - t0, status, payload


def series(c, label, requests):
    times, statuses = [], {}
    for method, path, body in requests:
        t, status, _ = timed(c, method, path, body)
        times.append(t)
        statuses[status] = statuses.get(status, 0) + 1
    out = summary(times)
    out.update(label=label, statuses=statuses)
    print(json.dumps(out), flush=True)
    return out


def measure(args):
    rnd, c, n, per_type = random.Random(7), Client(args.url, timeout=300), args.total, args.total // 4
    E = "/ngsi-ld/v1/entities"
    results = {"memory_before": memory(args.pid, args.cgroup), "db_GiB": disk(args.db)}
    get = lambda path: ("GET", path, None)  # noqa: E731
    results["by_id_cold"] = series(c, "GET by id, random", [get(f"{E}/{eid(rnd.randrange(n))}") for _ in range(args.samples)])
    results["type_first_page"] = series(c, "type query, limit 100, offset < 10,000",
                                        [get(f"{E}?type=Big{rnd.choice(TYPES)}&limit=100&offset={rnd.randrange(10_000)}")
                                         for _ in range(200)])
    results["type_deep_page"] = series(c, "type query, limit 100, random offset in the type",
                                       [get(f"{E}?type=BigA&limit=100&offset={rnd.randrange(per_type - 100)}") for _ in range(20)])
    results["near"] = series(c, "geo near 2 km, type",
                             [get(f"{E}?type=BigB&geometry=Point&georel=near%3BmaxDistance%3D%3D2000"
                                  f"&coordinates=%5B{rnd.uniform(0, 10):.4f}%2C{rnd.uniform(40, 50):.4f}%5D&limit=100")
                              for _ in range(100)])
    results["within"] = series(c, "geo within 0.05 degree box, any type",
                               [get(f"{E}?attrs=location&geometry=Polygon&georel=within&coordinates="
                                    + urlbox(rnd.uniform(0, 9.9), rnd.uniform(40, 49.9), 0.05) + "&limit=100")
                                for _ in range(100)])
    results["q_common"] = series(c, "q n<500 (half the type matches), limit 100",
                                 [get(f"{E}?type=BigC&q=n%3C500&limit=100&offset={rnd.randrange(1000)}") for _ in range(50)])
    results["q_rare"] = series(c, "q n==<k> (1 in 1000 of the type), limit 10",
                               [get(f"{E}?type=BigC&q=n%3D%3D{rnd.randrange(1000)}&limit=10") for _ in range(5)])
    results["count"] = series(c, "type query with count=true, limit 1",
                              [get(f"{E}?type=BigD&count=true&limit=1") for _ in range(5)])
    results["types"] = series(c, "GET /types", [get("/ngsi-ld/v1/types") for _ in range(20)])
    results["update"] = series(c, "PATCH one attribute, random entity",
                               [("PATCH", f"{E}/{eid(rnd.randrange(n))}/attrs",
                                 {"temperature": {"type": "Property", "value": round(rnd.uniform(-10, 40), 2)}})
                                for _ in range(args.samples // 2)])
    results["memory_after"] = memory(args.pid, args.cgroup)
    print(json.dumps({"memory_after": results["memory_after"]}))
    if args.out:
        with open(args.out, "w") as f:
            json.dump(results, f, indent=1)


def urlbox(x, y, d):
    ring = [[x, y], [x + d, y], [x + d, y + d], [x, y + d], [x, y]]
    return "%5B%5B" + "%2C".join(f"%5B{a:.4f}%2C{b:.4f}%5D" for a, b in ring) + "%5D%5D"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("command", choices=["load", "verify", "measure"])
    ap.add_argument("--url", default="http://127.0.0.1:21027")
    ap.add_argument("--start", type=int, default=0)
    ap.add_argument("--count", type=int, default=1000)
    ap.add_argument("--total", type=int, help="entities loaded (measure)")
    ap.add_argument("--payload", type=int, default=4000, help="bytes of random text per entity")
    ap.add_argument("--batch", type=int, default=100)
    ap.add_argument("--workers", type=int, default=8, help="client threads in total")
    ap.add_argument("--procs", type=int, default=4, help="loader processes the threads are spread over")
    ap.add_argument("--samples", type=int, default=2000)
    ap.add_argument("--progress", type=float, default=30)
    ap.add_argument("--acked")
    ap.add_argument("--db")
    ap.add_argument("--pid", type=int)
    ap.add_argument("--cgroup")
    ap.add_argument("--out")
    args = ap.parse_args()
    {"load": load, "verify": verify, "measure": measure}[args.command](args)


if __name__ == "__main__":
    main()
