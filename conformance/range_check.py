"""Checks Content-Range of temporal 206 responses against ETSI GS CIM 009 V1.9.1 clause 6.3.10,
from a Robot Framework output.xml. Usage: range_check.py RUN_DIR"""
import json, re, sys, urllib.parse, datetime
import xml.etree.ElementTree as ET

def ts(s):
    return datetime.datetime.fromisoformat(s.replace("Z", "+00:00"))

def instants(body):
    out = []
    def walk(v):
        if isinstance(v, dict):
            if "observedAt" in v and isinstance(v["observedAt"], str): out.append(ts(v["observedAt"]))
            for k, x in v.items():
                if k == "values" and isinstance(x, list):  # temporalValues: [value, time]
                    out.extend(ts(p[1]) for p in x if isinstance(p, list) and len(p) == 2)
                else: walk(x)
        elif isinstance(v, list):
            for x in v: walk(x)
    walk(body); return out

def expected(params, body, temporal_q):
    q = dict(params); q.update(temporal_q)
    times = instants(body)
    lo, hi = min(times), max(times)
    rel = q.get("timerel")
    if "lastN" in q:
        start = {"before": q.get("timeAt"), "between": q.get("endTimeAt")}.get(rel)
        return (ts(start) if start else hi), lo, str(q["lastN"])
    start = q.get("timeAt") if rel in ("after", "between") else None
    return (ts(start) if start else lo), hi, "*"

run = sys.argv[1]
ok = bad = 0
for ev, el in ET.iterparse(run + "/output.xml", events=("end",)):
    if el.tag != "test": continue
    name = el.get("name"); req = None
    for m in el.iter("msg"):
        t = (m.text or "").strip()
        if not t.startswith("{"): continue
        try: d = json.loads(t)
        except Exception: continue
        if "method" in d: req = d
        elif d.get("status_code") == 206 and req:
            u = urllib.parse.urlparse(req["url"]); params = dict(urllib.parse.parse_qsl(u.query))
            tq = (req.get("body") or {}).get("temporalQ", {}) if isinstance(req.get("body"), dict) else {}
            cr = {k.lower(): v for k, v in d["headers"].items()}.get("content-range", "")
            m2 = re.match(r"(\S+) (\S+Z)-(\S+Z)/(\S+)", cr)
            if not m2: print("NO-RANGE", name, cr); bad += 1; continue
            unit, a, b, size = m2.groups()
            ea, eb, es = expected(params, d["body"], tq)
            good = unit == "DateTime" and ts(a) == ea and ts(b) == eb and size == es
            ok += good; bad += not good
            print("ok " if good else "BAD", name.split()[0], cr, "| expected", ea.isoformat(), eb.isoformat(), es)
    el.clear()
print(f"{ok} as V1.9.1 6.3.10 specifies, {bad} not")
