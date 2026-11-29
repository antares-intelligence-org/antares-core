#!/usr/bin/env python3
"""Send the same NGSI-LD requests to Scorpio and Antares Core and compare the responses.

Standard library only. Usage (see compare/README.md):

  python3 compare/compare.py \\
      --scorpio http://127.0.0.1:9090 --antares http://127.0.0.1:1026 \\
      --scorpio-sink http://host.docker.internal:9999 --antares-sink http://127.0.0.1:9999 \\
      --sink-read http://127.0.0.1:9999 --out compare/results \\
      --scorpio-label "scorpiobroker/all-in-one-runner:java-6.0.2@sha256:...; PostGIS 16-3.4" \\
      --scorpio-durability "PostgreSQL, default synchronous_commit=on"

Writes <out>/report.md (human readable) and <out>/raw.json (every request with the raw status,
all header values and the raw payload from both brokers).
"""
import argparse
import datetime
import difflib
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from cases import CASES, CATEGORIES  # noqa: E402

TIMESTAMP_KEYS = {"createdAt", "modifiedAt", "notifiedAt", "lastNotification", "lastSuccess", "lastFailure", "deletedAt"}
GENERATED_ID_TYPES = {"EntityTypeList", "AttributeList", "Notification"}
ERROR_PREFIX = "https://uri.etsi.org/ngsi-ld/errors/"
COMPARED_HEADERS = ["content-type", "link", "ngsild-results-count", "location"]
SERVED_CONTEXT = re.compile(r"https?://[^\s\"<>]*/jsonldContexts/[^\s\"<>]*")
NEXT_LINK = re.compile(r'<(.+?)>\s*;\s*rel="?next"?')
LINK_SPLIT = re.compile(r",\s*(?=<)")


def link_values(headers):
    """Every link-value from every Link header (values may hold several, comma-separated)."""
    return [part for v in headers.get("link", []) for part in LINK_SPLIT.split(v) if part.strip()]


def fill(value, env):
    if isinstance(value, str):
        for key, sub in env.items():
            value = value.replace("{" + key + "}", sub)
        return value
    if isinstance(value, list):
        return [fill(v, env) for v in value]
    if isinstance(value, dict):
        return {fill(k, env): fill(v, env) for k, v in value.items()}
    return value


def all_headers(message):
    out = {}
    for name in set(k.lower() for k in message.keys()):
        out[name] = message.get_all(name) or []
    return out


def http(method, url, data=None, headers=None):
    req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    started = time.perf_counter()
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            status, hdrs, raw = resp.status, all_headers(resp.headers), resp.read()
    except urllib.error.HTTPError as err:
        status, hdrs, raw = err.code, all_headers(err.headers), err.read()
    except (urllib.error.URLError, TimeoutError, ConnectionError) as err:
        return {"status": None, "headers": {}, "body": None, "raw": None, "error": str(err), "ms": None}
    text = raw.decode("utf-8", "replace")
    try:
        body = json.loads(text) if text.strip() else None
    except ValueError:
        body = {"unparsable": text[:500]}
    return {"status": status, "headers": hdrs, "body": body, "raw": text[:20000],
            "ms": round((time.perf_counter() - started) * 1000, 2)}


def request_for(step, env):
    headers = {"Accept": "application/json"}
    headers.update({k: fill(v, env) for k, v in step.headers.items()})
    headers = {k: v for k, v in headers.items() if v is not None}
    data = None
    if step.raw is not None:
        data = step.raw.encode()
    elif step.body is not None:
        data = json.dumps(fill(step.body, env)).encode()
    if data is not None:
        headers.setdefault("Content-Type", step.ctype)
    return headers, data


def send(base, step, env):
    headers, data = request_for(step, env)
    return http(step.method, base + fill(step.path, env), data, headers)


def traverse(base, step, env, max_pages=200):
    """Follows rel=next links from the first page; reports every id seen, in order."""
    headers, _ = request_for(step, env)
    url = base + fill(step.path, env)
    ids, pages, statuses, repaired = [], 0, [], []
    while url and pages < max_pages:
        resp = http("GET", url, None, headers)
        statuses.append(resp["status"])
        pages += 1
        if resp["status"] != 200 or not isinstance(resp["body"], list):
            break
        ids += [e.get("id") for e in resp["body"]]
        nxt = None
        for part in link_values(resp["headers"]):
            m = NEXT_LINK.search(part)
            if m:
                nxt = m.group(1)
        if nxt:
            # Leniency: a raw '>' or space in the target is not a valid URI-reference (RFC 3986);
            # encode it rather than give up, and record that we had to.
            fixed = urllib.parse.quote(nxt, safe=":/?&=%,;+[]@!$'()*~.-_")
            if fixed != nxt:
                repaired.append(nxt)
            nxt = fixed
        url = (nxt if nxt.startswith("http") else base + nxt) if nxt else None
    duplicates = sorted({i for i in ids if ids.count(i) > 1})
    return {"status": statuses[0] if statuses else None, "headers": {},
            "body": {"pages": pages, "statuses": statuses, "ids": ids, "duplicates": duplicates,
                     "invalid_next_links": len(repaired)}}


def wait_until(base, step, env):
    """Polls GET step.path until step.ready(response); returns the seconds it took, None on timeout."""
    headers, _ = request_for(step, env)
    url = base + fill(step.path, env)
    start = time.monotonic()
    while True:
        if step.ready(http("GET", url, None, headers)):
            return round(time.monotonic() - start, 2)
        if time.monotonic() - start > step.timeout:
            return None
        time.sleep(0.25)


def fetch_notifications(sink_read, path, expected, timeout=8.0):
    deadline = time.time() + timeout
    received = []
    while time.time() < deadline:
        with urllib.request.urlopen(f"{sink_read}/{path}", timeout=10) as resp:
            received = json.loads(resp.read() or b"[]")
        if len(received) >= expected:
            time.sleep(0.5)  # catch late extras
            with urllib.request.urlopen(f"{sink_read}/{path}", timeout=10) as resp:
                received = json.loads(resp.read() or b"[]")
            break
        time.sleep(0.25)
    return {"status": len(received), "headers": {},
            "body": {"count": len(received), "payloads": [r["body"] for r in received]},
            "delivery_headers": [r["headers"] for r in received]}


def normalize(value, env):
    """Replaces what legitimately differs between two brokers: timestamps (key kept), generated
    ids of lists and notifications, host-specific URLs. Error bodies keep type and status."""
    if isinstance(value, dict):
        if isinstance(value.get("type"), str) and value["type"].strip().startswith(ERROR_PREFIX) and "status" in value:
            return {"error": value["type"].strip()[len(ERROR_PREFIX):], "status": value["status"]}
        out = {}
        for key, item in value.items():
            if key == "id" and value.get("type") in GENERATED_ID_TYPES:
                out[key] = "<generated>"
            elif key == "instanceId":
                out[key] = "<instanceId>"
            elif key in TIMESTAMP_KEYS:
                out[key] = "<timestamp>"
            else:
                out[key] = normalize(item, env)
        return out
    if isinstance(value, list):
        return [normalize(v, env) for v in value]
    if isinstance(value, float) and value.is_integer():
        return int(value)
    if isinstance(value, str):
        value = SERVED_CONTEXT.sub("{served-context}", value)
        for key in ("CTX", "SINK"):
            if env.get(key):
                value = value.replace(env[key], "{" + key + "}")
        return value
    return value


def normalize_headers(headers, env):
    out = {}
    for name in COMPARED_HEADERS:
        values = headers.get(name)
        if not values:
            continue
        if name == "content-type":
            out[name] = values[0].split(";")[0].strip()
        elif name == "link":
            parts = []
            for p in link_values(headers):
                p = re.sub(r"\s+", "", p).replace(env["CTX"], "{CTX}")
                parts.append(SERVED_CONTEXT.sub("{served-context}", p))
            out[name] = " , ".join(sorted(parts))
        else:
            out[name] = values[0]
    return out


def sort_string_lists(value):
    """Sorts lists of strings (type lists, attribute lists, id lists) and lists of objects, never
    lists of numbers (coordinates). Used only to detect order-only differences."""
    if isinstance(value, dict):
        return {k: sort_string_lists(v) for k, v in value.items()}
    if isinstance(value, list):
        items = [sort_string_lists(v) for v in value]
        if items and all(isinstance(i, str) for i in items):
            return sorted(items)
        if items and all(isinstance(i, dict) for i in items):
            return sorted(items, key=pretty)
        return items
    return value


def pretty(value):
    return json.dumps(value, indent=1, sort_keys=True, ensure_ascii=False)


def compare_step(s_resp, a_resp, s_env, a_env):
    s_body, a_body = normalize(s_resp["body"], s_env), normalize(a_resp["body"], a_env)
    problems, order_only = [], False
    if s_resp["status"] != a_resp["status"]:
        problems.append(f"status {s_resp['status']} vs {a_resp['status']}")
    s_h, a_h = normalize_headers(s_resp["headers"], s_env), normalize_headers(a_resp["headers"], a_env)
    for name in COMPARED_HEADERS:
        if s_h.get(name) != a_h.get(name):
            problems.append(f"header {name}: {s_h.get(name)!r} vs {a_h.get(name)!r}")
    diff = ""
    if s_body != a_body:
        same = sort_string_lists(s_body) == sort_string_lists(a_body)
        order_only = same and not problems
        problems.append("body: same items, different order" if same else "body differs")
        diff = "\n".join(difflib.unified_diff(pretty(s_body).splitlines(), pretty(a_body).splitlines(),
                                              "scorpio", "antares", lineterm="", n=2))
    return problems, diff, order_only


def antares_health(base):
    try:
        with urllib.request.urlopen(f"{base}/health", timeout=10) as resp:
            return json.loads(resp.read())
    except (urllib.error.URLError, ValueError):
        return {}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--scorpio", required=True)
    ap.add_argument("--antares", required=True)
    ap.add_argument("--scorpio-sink", required=True, help="sink base URL as reachable from Scorpio")
    ap.add_argument("--antares-sink", required=True, help="sink base URL as reachable from Antares Core")
    ap.add_argument("--sink-read", required=True, help="sink base URL as reachable from this script")
    ap.add_argument("--scorpio-label", default="unspecified", help="image, tag and digest of the Scorpio under test")
    ap.add_argument("--scorpio-durability", default="unspecified", help="how Scorpio acknowledges writes")
    ap.add_argument("--host-label", default="unspecified", help="where the run happened")
    ap.add_argument("--out", default="compare/results")
    ap.add_argument("--only", help="run only cases whose name matches this regular expression")
    args = ap.parse_args()

    run = uuid.uuid4().hex[:6]
    os.makedirs(args.out, exist_ok=True)
    health = antares_health(args.antares)
    records, rows, waited = [], [], []
    temporal = (health.get("store") or {}).get("kind") == "sqlite"
    if not temporal:
        print("Antares Core runs without a temporal store (ANTARES_STORE=sqlite enables it): temporal cases skipped")
    for index, case in enumerate(CASES):
        if args.only and not re.search(args.only, case.name):
            continue
        if case.area == "temporal" and not temporal:
            continue
        prefix = f"r{run}c{index}"
        envs = {name: {"P": prefix, "SINK": f"{sink}/{name}", "CTX": f"{sink}/ctx/test-context.jsonld",
                       "TENANT": f"t{run}"}
                for name, sink in (("scorpio", args.scorpio_sink), ("antares", args.antares_sink))}
        for step in case.steps:
            if step.method == "WAIT":  # lets a broker that records asynchronously catch up
                waits = {name: wait_until(base, step, envs[name])
                         for name, base in (("scorpio", args.scorpio), ("antares", args.antares))}
                waited.append({"case": case.name, "path": step.path, "fence": "Fence:" in step.path,
                               "timeout": step.timeout, **waits})
                print(f"[wait] {case.area:14} {case.name[:36]:36} | "
                      + "  ".join(f"{n}={'%.1f s' % w if w is not None else 'NOT READY'}"
                                  for n, w in waits.items()))
                continue
            if step.notifications:
                path = fill(step.notifications[0], envs["scorpio"])
                s_resp = fetch_notifications(args.sink_read, f"scorpio/{path}", step.notifications[1])
                a_resp = fetch_notifications(args.sink_read, f"antares/{path}", step.notifications[1])
            elif step.method == "PAGES":
                s_resp = traverse(args.scorpio, step, envs["scorpio"])
                a_resp = traverse(args.antares, step, envs["antares"])
            else:
                s_resp = send(args.scorpio, step, envs["scorpio"])
                a_resp = send(args.antares, step, envs["antares"])
            if step.capture:
                name, pick = step.capture
                for broker, resp in (("scorpio", s_resp), ("antares", a_resp)):
                    try:
                        envs[broker][name] = str(pick(resp["body"]))
                    except (KeyError, IndexError, TypeError):
                        envs[broker][name] = "urn:ngsi-ld:not-captured"
            record = {"case": case.name, "area": case.area, "step": step.label, "method": step.method,
                      "path": fill(step.path, envs["antares"]), "request": fill(step.body, envs["antares"]),
                      "request_headers": request_for(step, envs["antares"])[0] if step.method not in ("NOTIFY",) else {},
                      "scorpio": s_resp, "antares": a_resp}
            if step.compare:
                problems, diff, order_only = compare_step(s_resp, a_resp, envs["scorpio"], envs["antares"])
                if not problems:
                    verdict = "match"
                elif order_only:
                    verdict = "order"
                elif step.known:
                    verdict = "known"
                else:
                    verdict = "diff"
                record.update(verdict=verdict, problems=problems, diff=diff, known=step.known)
                rows.append(record)
                mark = {"match": "ok  ", "known": "KNWN", "order": "ORDR", "diff": "DIFF"}[verdict]
                print(f"[{mark}] {case.area:14} {case.name[:36]:36} | {step.label[:62]:62} "
                      f"S={s_resp['status']} A={a_resp['status']}")
            records.append(record)

    meta = {"run": run, "generated": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d %H:%M UTC"),
            "host": args.host_label, "scorpio": {"url": args.scorpio, "label": args.scorpio_label,
                                                 "durability": args.scorpio_durability},
            "antares": {"url": args.antares, "health": health},
            # seconds until a core API write showed in each broker's temporal API (None: not within the timeout)
            "temporal_waits": waited}
    with open(os.path.join(args.out, "raw.json"), "w") as fh:
        json.dump({"meta": meta, "records": records}, fh, indent=1, ensure_ascii=False)
    with open(os.path.join(args.out, "report.md"), "w") as fh:
        fh.write(write_report(meta, rows))
    counts = {v: sum(1 for r in rows if r["verdict"] == v) for v in ("match", "known", "order", "diff")}
    if waited:
        lost = {b: sum(1 for w in waited if w[b] is None) for b in ("scorpio", "antares")}
        print(f"history waits: {len(waited)}; not visible within the timeout: Scorpio {lost['scorpio']} "
              f"(fences {sum(1 for w in waited if w['fence'] and w['scorpio'] is None)}), "
              f"Antares Core {lost['antares']}")
    print(f"\n{len(rows)} compared steps: {counts['match']} match, {counts['known']} known differences, "
          f"{counts['order']} order-only, {counts['diff']} unexpected. Report: {os.path.join(args.out, 'report.md')}")


def write_report(meta, rows):
    h = meta["antares"]["health"]
    areas = list(dict.fromkeys(r["area"] for r in rows))
    verdicts = ("match", "known", "order", "diff")
    lines = [
        "# Antares Core vs Scorpio: comparison report",
        "",
        f"Run `{meta['run']}`, generated {meta['generated']} on {meta['host']} by `compare/compare.py`.",
        "",
        "| | Scorpio | Antares Core |",
        "|---|---|---|",
        f"| Build | {meta['scorpio']['label']} | {h.get('broker', '?')} {h.get('version', '?')} (commit {h.get('commit', '?')}) |",
        f"| Durability / acknowledgement | {meta['scorpio']['durability']} | {h.get('durability', '?')} |",
        f"| Page size default / max | Scorpio settings (see docs/COMPATIBILITY.md) | "
        f"{h.get('limits', {}).get('defaultLimit', '?')} / {h.get('limits', {}).get('maxLimit', '?')} |",
        f"| Endpoint | `{meta['scorpio']['url']}` | `{meta['antares']['url']}` |",
        "",
        "Each step sends the same request to both brokers (only the URLs each broker needs to reach the "
        "notification sink and the test @context differ). Before comparing: timestamps become `<timestamp>` "
        "(the key must still be present), generated ids of type/attribute lists and notifications become "
        "`<generated>`, host-specific URLs become placeholders, integral floats equal integers, and error "
        "bodies are compared by error type and status (titles and details are free text). Compared headers: "
        "Content-Type, every Link value, NGSILD-Results-Count, Location. `raw.json` keeps every raw status, "
        "header value and payload.",
        "",
        "Verdicts: **match**; **known** (an understood difference, categorized below); **order** (same items in "
        "a different order where the specification does not define one); **diff** (unexpected, needs work).",
        "",
        "Categories of known differences: " + "; ".join(f"**{k}**: {v}" for k, v in CATEGORIES.items()) + ".",
        "",
        "| Area | Steps | " + " | ".join(v.capitalize() for v in verdicts) + " |",
        "|---|---:|" + "---:|" * len(verdicts),
    ]
    for area in areas + ["**total**"]:
        sel = rows if area == "**total**" else [r for r in rows if r["area"] == area]
        lines.append(f"| {area} | {len(sel)} | " + " | ".join(str(sum(r['verdict'] == v for r in sel)) for v in verdicts) + " |")
    waits = meta.get("temporal_waits") or []
    if waits:
        lost = {b: sum(1 for w in waits if w[b] is None) for b in ("scorpio", "antares")}
        lines += ["", "## History visibility", "",
                  "Before a temporal step reads what the core API wrote, the harness polls each broker until the "
                  "write is visible. A fence is a throwaway write at the start of a case; when a broker never "
                  "shows it, a history batch was lost there, even though the case's own steps may then match. "
                  f"Writes not visible within the timeout: Scorpio {lost['scorpio']} of {len(waits)}, "
                  f"Antares Core {lost['antares']} of {len(waits)}.", "",
                  "| Case | Wait | Scorpio | Antares Core |", "|---|---|---:|---:|"]
        for w in waits:
            shown = {b: "not visible" if w[b] is None else f"{w[b]} s" for b in ("scorpio", "antares")}
            kind = "fence" if w["fence"] else "case write"
            lines.append(f"| {w['case']} | {kind}: `{w['path']}` | {shown['scorpio']} | {shown['antares']} |")
    lines += ["", "## Every step", "", "| Verdict | Case | Step | Scorpio | Antares Core | Note |",
              "|---|---|---|---:|---:|---|"]
    for r in rows:
        note = f"{r['known'][0]}: {r['known'][1]}" if r["verdict"] == "known" else "; ".join(r["problems"])
        lines.append(f"| {r['verdict']} | {r['case']} | {r['step']} | {r['scorpio']['status']} | "
                     f"{r['antares']['status']} | {note.replace('|', '/')} |")
    lines += ["", "## Differences in detail", ""]
    for r in rows:
        if r["verdict"] == "match":
            continue
        lines += [f"### {r['case']}: {r['step']} ({r['verdict']})", "", f"`{r['method']} {r['path']}`", ""]
        if r["known"]:
            lines += [f"Known, **{r['known'][0]}**: {r['known'][1]}", ""]
        lines += ["Problems: " + "; ".join(r["problems"]), ""]
        if r["diff"]:
            lines += ["```diff", r["diff"][:4000], "```", ""]
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    main()
