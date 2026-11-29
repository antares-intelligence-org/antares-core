#!/usr/bin/env python3
"""Lists the license of every crate in the resolved dependency graph and flags anything that is
not a well-known permissive license. Usage: python3 scripts/license_audit.py [--strict]
(needs cargo). With --strict it exits 1 when a flagged crate is not in REVIEWED, so CI fails on
any new dependency whose license nobody has looked at."""
import collections
import json
import subprocess
import sys

PERMISSIVE = ("MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "0BSD",
              "BSL-1.0", "Unlicense", "CC0-1.0", "LLVM-exception")
REVIEW = ("GPL", "LGPL", "AGPL", "MPL", "EPL", "CDDL", "CDLA", "SSPL", "BUSL", "OpenSSL")
# Flagged crates that were reviewed, with the decision (see docs/LICENSING.md).
REVIEWED = {
    "r-efi": "used under MIT OR Apache-2.0; compiled only for UEFI targets",
}

meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1"], check=True,
                                 capture_output=True, text=True).stdout)
resolved = {n["id"] for n in meta["resolve"]["nodes"]}
counts, review = collections.Counter(), []
for pkg in meta["packages"]:
    if pkg["id"] not in resolved or pkg["name"] == "antares-core":
        continue
    lic = pkg.get("license") or f"license file: {pkg.get('license_file')}"
    counts[lic] += 1
    if any(r in lic for r in REVIEW) or not any(p in lic for p in PERMISSIVE):
        review.append(f"{pkg['name']} {pkg['version']}: {lic}")
for lic, n in counts.most_common():
    print(f"{n:4} {lic}")
print("\nNeeds review (offers a non-permissive option or an unknown license):")
print("\n".join(f"  {r}" for r in review) or "  none")
unreviewed = [r for r in review if r.split(" ")[0] not in REVIEWED]
for name, decision in REVIEWED.items():
    print(f"  reviewed: {name}: {decision}")
if "--strict" in sys.argv and unreviewed:
    print("\nNot yet reviewed:\n" + "\n".join(f"  {r}" for r in unreviewed))
    sys.exit(1)
sys.exit(0)
