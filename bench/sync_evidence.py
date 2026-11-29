#!/usr/bin/env python3
"""Counts the fsync/fdatasync calls Antares Core makes per acknowledged write (Linux only).

Builds a tiny LD_PRELOAD library that counts calls to fsync() and fdatasync() before passing
them on, starts the broker with it in each durability mode, sends N single-entity creates one at
a time, stops the broker cleanly, and reports the calls made during the writes and at shutdown.

This is evidence of what the broker asks the operating system to do. It is not evidence of power
loss safety: whether a synced write survives power loss depends on the kernel, file system and
device honouring the sync, which no process-level test can show.

Usage: python3 bench/sync_evidence.py --binary target/release/antares-core [--writes 200]
Needs a C compiler (cc). Standard library only.
"""
import argparse
import http.client
import json
import os
import subprocess
import sys
import tempfile
import time

SHIM = r"""
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
static atomic_long calls_fsync, calls_fdatasync;
static void publish(void) {
    const char *path = getenv("SYNC_COUNT_FILE");
    if (!path) return;
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) return;
    char line[64];
    int n = snprintf(line, sizeof line, "%ld %ld\n", atomic_load(&calls_fsync), atomic_load(&calls_fdatasync));
    if (n > 0) { ssize_t ignored = write(fd, line, (size_t)n); (void)ignored; }
    close(fd);
}
int fsync(int fd) {
    static int (*real)(int);
    if (!real) real = (int (*)(int))dlsym(RTLD_NEXT, "fsync");
    atomic_fetch_add(&calls_fsync, 1);
    int rc = real(fd);
    publish();
    return rc;
}
int fdatasync(int fd) {
    static int (*real)(int);
    if (!real) real = (int (*)(int))dlsym(RTLD_NEXT, "fdatasync");
    atomic_fetch_add(&calls_fdatasync, 1);
    int rc = real(fd);
    publish();
    return rc;
}
"""

PORT = 21098
MODES = {
    "fsync (memory store)": {"ANTARES_FSYNC": "true", "file": "data.jsonl"},
    "flush (memory store)": {"ANTARES_FSYNC": "false", "file": "data.jsonl"},
    "sqlite-fsync": {"ANTARES_STORE": "sqlite", "ANTARES_FSYNC": "true", "file": "data.db"},
    "sqlite-flush": {"ANTARES_STORE": "sqlite", "ANTARES_FSYNC": "false", "file": "data.db"},
}


def counts(path):
    try:
        with open(path) as f:
            a, b = f.read().split()
            return int(a) + int(b)
    except (OSError, ValueError):
        return 0


def request(method, path, body=None):
    conn = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10)
    conn.request(method, path, json.dumps(body) if body else None, {"Content-Type": "application/json"})
    resp = conn.getresponse()
    resp.read()
    return resp.status


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--binary", default="target/release/antares-core")
    ap.add_argument("--writes", type=int, default=200)
    args = ap.parse_args()
    if not sys.platform.startswith("linux"):
        sys.exit("Linux only (LD_PRELOAD)")
    with tempfile.TemporaryDirectory() as tmp:
        shim = os.path.join(tmp, "synccount.so")
        subprocess.run(["cc", "-shared", "-fPIC", "-O2", "-o", shim, "-x", "c", "-", "-ldl"], input=SHIM.encode(), check=True)
        for label, mode in MODES.items():
            count_file = os.path.join(tmp, f"count-{len(label)}-{mode['file']}")
            data = os.path.join(tmp, label.replace(" ", "_") + "-" + mode["file"])
            env = {k: v for k, v in mode.items() if k != "file"}
            env = dict(os.environ, **env, ANTARES_DATA_FILE=data, ANTARES_BIND=f"127.0.0.1:{PORT}", RUST_LOG="warn",
                       LD_PRELOAD=shim, SYNC_COUNT_FILE=count_file)
            proc = subprocess.Popen([os.path.abspath(args.binary)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            for _ in range(200):
                try:
                    if request("GET", "/health") == 200:
                        break
                except OSError:
                    time.sleep(0.05)
            before = counts(count_file)
            t0 = time.perf_counter()
            for i in range(args.writes):
                status = request("POST", "/ngsi-ld/v1/entities", {"id": f"urn:ngsi-ld:Sync:{i}", "type": "Sync"})
                if status != 201:
                    sys.exit(f"{label}: create answered {status}")
            elapsed = time.perf_counter() - t0
            during = counts(count_file) - before
            proc.terminate()
            proc.wait(timeout=30)
            at_close = counts(count_file) - before - during
            print(f"{label:22s} writes={args.writes} syncs_during_writes={during} per_write={during / args.writes:.2f} "
                  f"syncs_at_clean_stop={at_close} ms_per_write={elapsed / args.writes * 1000:.2f}")


if __name__ == "__main__":
    main()
