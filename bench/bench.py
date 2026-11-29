#!/usr/bin/env python3
"""Load and latency benchmark for any NGSI-LD broker (Antares Core or Scorpio), synthetic data only.

Phases, all against one broker URL and one tenant-free type name:
  load      batch-create N entities with W concurrent clients, report entities/s
  by-id     sequential GET /entities/{id} on random ids, report p50/p95/p99
  by-type   sequential GET /entities?type=T&limit=L, report p50/p95/p99 and response bytes
  mixed     C concurrent clients doing by-id and by-type for D seconds, report req/s and p95
  memory    optional: RSS of a local process (--pid) and/or containers (--containers, via docker stats)

Entity sizes: "small" has 5 attributes (about 0.6 KB normalized); "large" has 60 attributes with text
values (about 25 KB normalized). Nothing here is tuned for either broker; every request is plain
NGSI-LD over HTTP/1.1 with keep-alive.

Usage:
  python3 bench/bench.py --url http://127.0.0.1:1026 --entities 100000 --size small --out result.json
Standard library only.
"""
import argparse
import http.client
import json
import random
import statistics
import subprocess
import threading
import time
import urllib.parse

TEXT = "The quick synthetic fleet record carries enough prose to make attributes realistic. " * 4


def entity(etype, n, size):
    e = {"id": f"urn:ngsi-ld:{etype}:{n:07d}", "type": etype,
         "speed": {"type": "Property", "value": n % 130},
         "brandName": {"type": "Property", "value": f"Brand{n % 17}"},
         "fuelLevel": {"type": "Property", "value": round((n % 100) / 100, 2), "observedAt": "2026-01-01T00:00:00Z"},
         "location": {"type": "GeoProperty", "value": {"type": "Point", "coordinates": [13.0 + (n % 1000) / 1000, 52.0]}},
         "parkedIn": {"type": "Relationship", "object": f"urn:ngsi-ld:Garage:{n % 50}"}}
    if size == "large":
        for k in range(55):
            e[f"note{k:02d}"] = {"type": "Property", "value": f"{k}:{n}:{TEXT}"}
    return e


class Client:
    def __init__(self, url, timeout=60):
        u = urllib.parse.urlsplit(url)
        self.host, self.port = u.hostname, u.port or 80
        self.timeout = timeout
        self.conn = None

    def request(self, method, path, body=None):
        headers = {"Accept": "application/json"}
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        for attempt in (1, 2):
            if self.conn is None:
                self.conn = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
            try:
                self.conn.request(method, path, data, headers)
                resp = self.conn.getresponse()
                payload = resp.read()
                return resp.status, payload
            except (OSError, http.client.HTTPException):
                self.conn.close()
                self.conn = None
                if attempt == 2:
                    raise


def pct(samples, p):
    s = sorted(samples)
    return round(s[min(len(s) - 1, int(len(s) * p / 100))] * 1000, 2)


def summary(samples):
    return {"n": len(samples), "p50_ms": pct(samples, 50), "p95_ms": pct(samples, 95), "p99_ms": pct(samples, 99),
            "mean_ms": round(statistics.fmean(samples) * 1000, 2)}


def load(url, etype, total, size, batch, workers):
    chunks = [range(i, min(i + batch, total)) for i in range(0, total, batch)]
    lock, errors, idx = threading.Lock(), [], [0]

    def run():
        c = Client(url)
        while True:
            with lock:
                if idx[0] >= len(chunks):
                    return
                chunk = chunks[idx[0]]
                idx[0] += 1
            status, body = c.request("POST", "/ngsi-ld/v1/entityOperations/create", [entity(etype, n, size) for n in chunk])
            if status not in (201, 204):
                with lock:
                    errors.append((status, body[:300].decode(errors="replace")))

    start = time.perf_counter()
    threads = [threading.Thread(target=run) for _ in range(workers)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    elapsed = time.perf_counter() - start
    return {"entities": total, "batch": batch, "workers": workers, "seconds": round(elapsed, 2),
            "entities_per_s": round(total / elapsed, 1), "failed_batches": len(errors), "first_errors": errors[:3]}


def sequential(url, paths, label):
    c = Client(url)
    times, sizes, statuses = [], [], {}
    for p in paths:
        t0 = time.perf_counter()
        status, body = c.request("GET", p)
        times.append(time.perf_counter() - t0)
        sizes.append(len(body))
        statuses[status] = statuses.get(status, 0) + 1
    out = summary(times)
    out.update(label=label, statuses=statuses, mean_response_bytes=round(statistics.fmean(sizes)))
    return out


def mixed(url, etype, total, limit, clients, seconds):
    stop = time.time() + seconds
    lock, times, statuses = threading.Lock(), [], {}

    def run(seed):
        rnd, c, local, local_status = random.Random(seed), Client(url), [], {}
        while time.time() < stop:
            if rnd.random() < 0.8:
                p = f"/ngsi-ld/v1/entities/urn:ngsi-ld:{etype}:{rnd.randrange(total):07d}"
            else:
                p = f"/ngsi-ld/v1/entities?type={etype}&limit={limit}&offset={rnd.randrange(max(1, total - limit))}"
            t0 = time.perf_counter()
            status, _ = c.request("GET", p)
            local.append(time.perf_counter() - t0)
            local_status[status] = local_status.get(status, 0) + 1
        with lock:
            times.extend(local)
            for k, v in local_status.items():
                statuses[k] = statuses.get(k, 0) + v

    threads = [threading.Thread(target=run, args=(i,)) for i in range(clients)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    out = summary(times)
    out.update(clients=clients, seconds=seconds, requests_per_s=round(len(times) / seconds, 1), statuses=statuses)
    return out


def memory(pid, containers, docker_host):
    out = {}
    if pid:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith(("VmRSS", "VmHWM")):
                    k, v = line.split(":")
                    out[k] = round(int(v.split()[0]) / 1024, 1)  # MiB
    if containers:
        env = None
        if docker_host:
            import os
            env = dict(os.environ, DOCKER_HOST=docker_host)
        res = subprocess.run(["docker", "stats", "--no-stream", "--format", "{{.Name}}\t{{.MemUsage}}", *containers],
                             capture_output=True, text=True, env=env, check=True)
        for line in res.stdout.strip().splitlines():
            name, usage = line.split("\t")
            out[name] = usage.split("/")[0].strip()
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", required=True)
    ap.add_argument("--label", default="")
    ap.add_argument("--type", default="BenchVehicle")
    ap.add_argument("--entities", type=int, default=100000)
    ap.add_argument("--size", choices=("small", "large"), default="small")
    ap.add_argument("--batch", type=int, default=500)
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--samples", type=int, default=2000)
    ap.add_argument("--limit", type=int, default=100)
    ap.add_argument("--clients", type=int, default=16)
    ap.add_argument("--seconds", type=int, default=20)
    ap.add_argument("--skip-load", action="store_true", help="measure an already loaded type")
    ap.add_argument("--pid", type=int)
    ap.add_argument("--containers", nargs="*")
    ap.add_argument("--docker-host")
    ap.add_argument("--out")
    args = ap.parse_args()

    result = {"label": args.label, "url": args.url, "size": args.size, "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
    result["memory_before"] = memory(args.pid, args.containers, args.docker_host)
    if not args.skip_load:
        result["load"] = load(args.url, args.type, args.entities, args.size, args.batch, args.workers)
        print("load", json.dumps(result["load"]))
        time.sleep(5)  # let background work (indexes, GC) settle before reading memory
    result["memory_loaded"] = memory(args.pid, args.containers, args.docker_host)
    rnd = random.Random(7)
    by_id = [f"/ngsi-ld/v1/entities/urn:ngsi-ld:{args.type}:{rnd.randrange(args.entities):07d}" for _ in range(args.samples)]
    result["by_id"] = sequential(args.url, by_id, "GET /entities/{id}")
    print("by-id", json.dumps(result["by_id"]))
    by_type = [f"/ngsi-ld/v1/entities?type={args.type}&limit={args.limit}&offset={rnd.randrange(max(1, args.entities - args.limit))}"
               for _ in range(max(1, args.samples // 4))]
    result["by_type"] = sequential(args.url, by_type, f"GET /entities?type&limit={args.limit}&offset=random")
    print("by-type", json.dumps(result["by_type"]))
    result["mixed"] = mixed(args.url, args.type, args.entities, args.limit, args.clients, args.seconds)
    print("mixed", json.dumps(result["mixed"]))
    result["memory_after"] = memory(args.pid, args.containers, args.docker_host)
    print("memory", json.dumps(result["memory_after"]))
    if args.out:
        with open(args.out, "w") as f:
            json.dump(result, f, indent=1)


if __name__ == "__main__":
    main()
