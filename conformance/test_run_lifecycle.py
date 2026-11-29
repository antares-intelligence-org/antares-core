"""Tests for the terminal status and interruption cleanup of the harness drivers
(conformance/run_lifecycle.sh, used by etsi_final.sh, run_targeted.sh and compare/run_fresh.sh).

Nothing real is started: each test copies the three drivers and the lifecycle library into a
temporary tree whose launch guard, ETSI runner, classifier and compare.py are fakes, and puts
fake `docker` and `curl` first on PATH. The fakes record every call and open no socket. A fake
broker is a `sleep` the fake guard starts and stops by PID, so a test can see whether it was left
running. Run with: python3 -I conformance/test_run_lifecycle.py
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)

FAKE_GUARD = r'''
import json, os, subprocess, sys, tempfile
calls = os.path.join(os.environ["HOME"], "calls.log")
def log(*words):
    with open(calls, "a") as fh:
        fh.write(" ".join(words) + "\n")
cmd = sys.argv[1]
if cmd == "build-id":
    log("guard", "build-id"); print("0" * 64)
elif cmd == "check-compose":
    log("guard", "check-compose", sys.argv[2])
    sys.exit(2 if os.environ.get("FAKE_COMPOSE_REFUSED") else 0)
elif cmd == "start":
    name = sys.argv[sys.argv.index("--name") + 1]
    log("guard", "start", name)
    workdir = tempfile.mkdtemp(prefix=name + "-", dir=os.path.join(os.environ["HOME"], "brokers"))
    broker = subprocess.Popen(["sleep", "300"], start_new_session=True, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    open(os.path.join(workdir, "broker.log"), "w").write("fake broker\n")
    state = os.path.join(workdir, "broker.json")
    json.dump({"pid": broker.pid, "health": {"commit": "fake"}}, open(state, "w"))
    with open(os.path.join(os.environ["HOME"], "brokers.pids"), "a") as fh:
        fh.write(f"{broker.pid}\n")
    print(state)
elif cmd == "stop":
    state = json.load(open(sys.argv[2]))
    log("guard", "stop", os.path.basename(os.path.dirname(sys.argv[2])).split("-")[0])
    if os.environ.get("FAKE_STOP_FAILS"):
        print("launch guard: stop not verified", file=sys.stderr); sys.exit(2)
    os.kill(state["pid"], 15)
    print(f"stopped PID {state['pid']}")
'''

FAKE_RUN_ETSI = r'''#!/usr/bin/env bash
echo "run_etsi $1 $2" >> $HOME/calls.log
mkdir -p "$4"
[ -n "${FAKE_REFUSE:-}" ] && exit 3
echo $$ >> $HOME/runners.pids
if [ -n "${FAKE_RUN_SLEEP:-}" ]; then touch $HOME/runner-started; exec sleep "$FAKE_RUN_SLEEP" > /dev/null 2>&1 < /dev/null; fi
printf '<robot><suite><test name="t1"><status status="PASS"/></test></suite></robot>' > "$4/output.xml"
# A provenance record of the shape conformance/suite_provenance.py writes. FAKE_SCORPIO_DRIFT marks
# the Scorpio side invalid; FAKE_SCORPIO_TESTS gives it another selection.
valid=true; reasons='[]'; tests=TP/NGSI-LD
case "$2" in container:*)
  [ -n "${FAKE_SCORPIO_DRIFT:-}" ] && { valid=false; reasons='["the clone changed during the run"]'; }
  tests=${FAKE_SCORPIO_TESTS:-$tests} ;;
esac
empty=e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
cat > "$4/provenance.json" <<EOF
{"schema": 1, "suite": "$1", "pin": "p1", "pin_override": "", "gate_eligible": true, "head": "p1",
 "tree": "t1", "tag": "", "tag_object": null, "tag_commit": null, "tag_type": null,
 "tag_signature": "not verified by this harness",
 "before": {"status_sha256": "$empty", "clean": true}, "after": {"status_sha256": "$empty", "clean": $valid},
 "selections": {"tests": "$tests", "exclude": "--exclude sub-mqtt-notification"},
 "runner": {"image_id": "sha256:fake", "broker": "$3", "network": "$2"},
 "refused": [], "valid": $valid, "invalid_reasons": $reasons}
EOF
[ "$valid" = true ] || exit 4
'''

FAKE_DOCKER = r'''#!/usr/bin/env python3
"""Fake docker: logs each call; answers listings from $HOME/docker.json, which can make a listing
fail ({"fail": {"containers": [code, "partial output"]}}), print raw text ({"raw": {...}}) or
report resources ({"containers": {project: [ids]}, "networks": ..., "volumes": ..., "names": [...]})."""
import json, os, sys
home = os.environ["HOME"]
cfg = json.load(open(os.path.join(home, "docker.json"))) if os.path.exists(os.path.join(home, "docker.json")) else {}
args = sys.argv[1:]
def log(text):
    with open(os.path.join(home, "calls.log"), "a") as fh:
        fh.write(text + "\n")
def answer(kind, lines):
    code, partial = cfg.get("fail", {}).get(kind, [0, None])
    if code:
        if partial:
            print(partial)
        print(f"fake docker: {kind} listing failed", file=sys.stderr)
        sys.exit(code)
    raw = cfg.get("raw", {}).get(kind)
    print(raw if raw is not None else "\n".join(lines), end="" if raw is not None or not lines else "\n")
    sys.exit(0)
def project(args):
    label = args[args.index("--filter") + 1]
    return label.split("label=com.docker.compose.project=", 1)[1]
if args[0] == "ps":
    p = project(args); log(f"docker ps {p}"); answer("containers", cfg.get("containers", {}).get(p, []))
if args[:2] == ["network", "ls"] and "--filter" in args:
    p = project(args); log(f"docker network ls {p}"); answer("networks", cfg.get("networks", {}).get(p, []))
if args[:2] == ["volume", "ls"]:
    p = project(args); log(f"docker volume ls {p}"); answer("volumes", cfg.get("volumes", {}).get(p, []))
if args[:2] == ["network", "ls"]:
    log("docker network ls names"); answer("names", ["bridge", "host", "none"] + cfg.get("names", []))
words = []
skip = False
for a in args:
    if skip:
        skip = False
    elif a == "-f":
        skip = True
    else:
        words.append(a)
log("docker " + " ".join(words))
'''

FAKE_CURL = '#!/usr/bin/env bash\nprintf 200\n'
FAKE_CLASSIFY = 'import os\nopen(os.path.join(os.environ["HOME"], "calls.log"), "a").write("classify\\n")\n'
FAKE_COMPARE = r'''
import os, sys, time
open(os.path.join(os.environ["HOME"], "calls.log"), "a").write("compare\n")
if os.environ.get("FAKE_RUN_SLEEP"):
    open(os.path.join(os.environ["HOME"], "runner-started"), "w").close()
    time.sleep(float(os.environ["FAKE_RUN_SLEEP"]))
print("Run fake: done")
sys.exit(int(os.environ.get("FAKE_COMPARE_RC", "0")))
'''


def read(path):
    with open(path) as fh:
        return fh.read()


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    # A zombie (exited, not reaped by its parent) is not running.
    state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(state) and not state.startswith("Z")


class Tree:
    """A temporary HOME with ~/antares-core/src holding the real drivers and fake tools."""

    def __init__(self):
        self.home = tempfile.mkdtemp(prefix="lifecycle-")
        self.src = os.path.join(self.home, "antares-core", "src")
        self.results = os.path.join(self.home, "antares-core", "results")
        for d in ["conformance", "compare", "target/release", "bin", "brokers"]:
            os.makedirs(os.path.join(self.src if d != "bin" and d != "brokers" else self.home, d), exist_ok=True)
        for rel in ["conformance/etsi_final.sh", "conformance/run_targeted.sh", "conformance/run_lifecycle.sh",
                    "conformance/suite_provenance.py", "conformance/etsi_pins.sh",
                    "compare/run_fresh.sh", "compare/docker-compose.scorpio.yml"]:
            shutil.copy(os.path.join(REPO, rel), os.path.join(self.src, rel))
        self.write("antares-core/src/conformance/launch_guard.py", FAKE_GUARD)
        self.write("antares-core/src/conformance/classify.py", FAKE_CLASSIFY)
        self.write("antares-core/src/compare/compare.py", FAKE_COMPARE)
        self.write("antares-core/src/conformance/run_etsi.sh", FAKE_RUN_ETSI, True)
        self.write("antares-core/src/target/release/antares-core", "#!/bin/sh\nexit 99\n", True)
        self.write("bin/docker", FAKE_DOCKER, True)
        self.write("source.tar", "synthetic source archive\n")
        self.write("bin/curl", FAKE_CURL, True)
        if not shutil.which("sha256sum"):
            self.write("bin/sha256sum", '#!/bin/sh\nexec shasum -a 256 "$@"\n', True)

    def write(self, rel, text, executable=False):
        path = os.path.join(self.home, rel)
        with open(path, "w") as fh:
            fh.write(text)
        if executable:
            os.chmod(path, 0o755)

    def env(self, **extra):
        env = {"HOME": self.home, "PATH": os.path.join(self.home, "bin") + ":/usr/bin:/bin:/usr/sbin:/sbin",
               "ETSI_SOURCE_ARCHIVE": os.path.join(self.home, "source.tar")}
        python = os.path.dirname(shutil.which("python3"))
        env["PATH"] += ":" + python
        env.update(extra)
        return env

    def start(self, script, *args, **extra):
        return subprocess.Popen(["bash", script, *args], cwd=self.src, env=self.env(**extra),
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True)

    def run(self, script, *args, **extra):
        proc = self.start(script, *args, **extra)
        out, _ = proc.communicate(timeout=60)
        return proc.returncode, out

    def calls(self):
        path = os.path.join(self.home, "calls.log")
        return read(path).splitlines() if os.path.exists(path) else []

    def pids(self, name):
        path = os.path.join(self.home, name)
        return [int(p) for p in read(path).split()] if os.path.exists(path) else []

    def interrupt(self, proc, sig):
        marker = os.path.join(self.home, "runner-started")
        deadline = time.time() + 20
        while not os.path.exists(marker) and time.time() < deadline:
            time.sleep(0.05)
        self.assert_started = os.path.exists(marker)
        time.sleep(0.2)
        os.kill(proc.pid, sig)
        out, _ = proc.communicate(timeout=60)
        return proc.returncode, out

    def cleanup(self):
        for pid in self.pids("brokers.pids") + self.pids("runners.pids"):
            if alive(pid):
                os.kill(pid, 9)
        shutil.rmtree(self.home, ignore_errors=True)


def discovery(project):
    """The listings that establish a compose project is unused, in order."""
    return [f"docker ps {project}", f"docker network ls {project}", f"docker volume ls {project}",
            "docker network ls names"]


def status(path):
    return read(path).strip()


class FinalGate(unittest.TestCase):
    def setUp(self):
        self.t = Tree()
        self.r = os.path.join(self.t.results, "etsi-X-final")

    def tearDown(self):
        self.t.cleanup()

    def test_a_clean_run_completes_and_its_steps_are_unchanged(self):
        rc, out = self.t.run("conformance/etsi_final.sh", "X", "c0ffee0")
        self.assertEqual(rc, 0, out)
        self.assertTrue(out.strip().endswith("ALL-DONE"), out)
        self.assertTrue(status(os.path.join(self.r, "STATUS")).startswith("complete"))
        suite = lambda s, p: discovery(p) + [
                              f"docker compose -p {p} up -d --quiet-pull", f"guard check-compose {p}",
                              f"guard start {s}", f"run_etsi {s} host", f"run_etsi {s} container:{p}-scorpio-1",
                              f"guard stop {s}", f"docker compose -p {p} stop", "classify", "classify"]
        expected = ["guard build-id"] + suite("v1.8.1", "antares-etsi-v181-X") + suite("develop", "antares-etsi-develop-X")
        calls = self.t.calls()
        # The two runners start in parallel; their order is not fixed.
        self.assertEqual(sorted(calls), sorted(expected))
        self.assertEqual([c for c in calls if not c.startswith("run_etsi")],
                         [c for c in expected if not c.startswith("run_etsi")])
        self.assertFalse(any(alive(p) for p in self.t.pids("brokers.pids")))
        for s in ["v1.8.1", "develop"]:
            self.assertTrue(os.path.exists(os.path.join(self.r, f"antares-{s}.log")))
            self.assertTrue(read(os.path.join(self.r, f"{s}-pairing.txt")).strip().endswith("paired"))
        gate = read(os.path.join(self.r, "gate-provenance.txt"))
        self.assertIn("commit=c0ffee0", gate)
        self.assertIn("binary_sha256=" + "0" * 64, gate)
        self.assertIn("tag_signature=not verified by this harness", gate)
        self.assertRegex(gate, r"source_archive=.*source.tar sha256=[0-9a-f]{64}")
        self.assertIn("compose_image=scorpiobroker/all-in-one-runner:java-6.0.2@sha256:", gate)

    def test_a_suite_whose_clone_changed_is_kept_and_not_counted(self):
        rc, out = self.t.run("conformance/etsi_final.sh", "X", "c0ffee0", FAKE_SCORPIO_DRIFT="1")
        self.assertEqual(rc, 4, out)
        self.assertNotIn("ALL-DONE", out)
        st = status(os.path.join(self.r, "STATUS"))
        self.assertTrue(st.startswith("failed: suite v1.8.1 not counted: runner exit antares=0 scorpio=4"), st)
        calls = self.t.calls()
        # Both runs were classified and kept; the broker and stack were stopped; develop never began.
        self.assertEqual(calls.count("classify"), 2)
        self.assertNotIn("guard start develop", calls)
        self.assertIn("docker compose -p antares-etsi-v181-X stop", calls)
        pairing = read(os.path.join(self.r, "v1.8.1-pairing.txt"))
        self.assertIn("unpaired: second run is not valid: the clone changed during the run", pairing)
        self.assertTrue(os.path.exists(os.path.join(self.r, "v1.8.1-scorpio", "output.xml")))

    def test_runs_with_different_selections_do_not_pair(self):
        rc, out = self.t.run("conformance/etsi_final.sh", "X", "c0ffee0", FAKE_SCORPIO_TESTS="TP/NGSI-LD/Other")
        self.assertEqual(rc, 4, out)
        st = status(os.path.join(self.r, "STATUS"))
        self.assertIn("runner exit antares=0 scorpio=0, pairing exit 5", st)
        pairing = read(os.path.join(self.r, "v1.8.1-pairing.txt"))
        self.assertIn("unpaired: selections.tests differs: 'TP/NGSI-LD' != 'TP/NGSI-LD/Other'", pairing)
        self.assertNotIn("guard start develop", self.t.calls())

    def test_a_missing_source_archive_refuses_the_run_before_anything_starts(self):
        rc, out = self.t.run("conformance/etsi_final.sh", "X", "c0ffee0",
                             ETSI_SOURCE_ARCHIVE=os.path.join(self.t.home, "absent.tar"))
        self.assertEqual(rc, 2, out)
        self.assertTrue(status(os.path.join(self.r, "STATUS")).startswith("failed: source archive"))
        self.assertEqual(self.t.calls(), [])

    def test_an_unverified_stop_fails_closed_before_the_next_suite(self):
        rc, out = self.t.run("conformance/etsi_final.sh", "X", "c0ffee0", FAKE_STOP_FAILS="1")
        self.assertEqual(rc, 3, out)
        self.assertNotIn("ALL-DONE", out)
        st = status(os.path.join(self.r, "STATUS"))
        self.assertTrue(st.startswith("failed: launch guard: stop of"), st)
        self.assertIn("broker stop not verified", st)
        calls = self.t.calls()
        self.assertNotIn("guard start develop", calls)
        self.assertNotIn("classify", calls)
        self.assertIn("docker compose -p antares-etsi-v181-X stop", calls)
        # The broker logs are still kept.
        self.assertTrue(os.path.exists(os.path.join(self.r, "antares-v1.8.1.log")))

    def test_cancellation_stops_only_this_runs_jobs_broker_and_stack(self):
        proc = self.t.start("conformance/etsi_final.sh", "X", "c0ffee0", FAKE_RUN_SLEEP="60")
        rc, out = self.t.interrupt(proc, signal.SIGTERM)
        self.assertTrue(self.t.assert_started)
        self.assertEqual(rc, 143, out)
        self.assertNotIn("ALL-DONE", out)
        self.assertEqual(status(os.path.join(self.r, "STATUS")), "interrupted by SIGTERM")
        calls = self.t.calls()
        self.assertEqual(calls[-2:], ["guard stop v1.8.1", "docker compose -p antares-etsi-v181-X stop"])
        self.assertEqual([c for c in calls if " stop" in c and "compose" in c],
                         ["docker compose -p antares-etsi-v181-X stop"])
        time.sleep(0.3)
        self.assertFalse(any(alive(p) for p in self.t.pids("runners.pids")), "runner jobs left running")
        self.assertFalse(any(alive(p) for p in self.t.pids("brokers.pids")), "broker left running")

    def test_a_compose_refusal_stops_the_new_stack_and_starts_no_broker(self):
        rc, out = self.t.run("conformance/etsi_final.sh", "X", "c0ffee0", FAKE_COMPOSE_REFUSED="1")
        self.assertEqual(rc, 2, out)
        self.assertTrue(status(os.path.join(self.r, "STATUS")).startswith("failed: launch guard refused compose"))
        calls = self.t.calls()
        self.assertFalse([c for c in calls if c.startswith("guard start")])
        self.assertEqual(calls[-1], "docker compose -p antares-etsi-v181-X stop")


PROJECT = "antares-etsi-v181-X"
ID = "3f" * 32
# (case, docker.json, expected STATUS text). Every case must end the run as a refusal before any
# compose up or stop, any broker start or any guard call beyond build-id.
DISCOVERY = [
    ("container listing fails", {"fail": {"containers": [1, None]}}, "listing its containers failed (exit 1)"),
    ("container listing fails after partial output", {"fail": {"containers": [125, ID]}},
     "listing its containers failed (exit 125)"),
    ("network listing fails", {"fail": {"networks": [1, None]}}, "listing its networks failed (exit 1)"),
    ("volume listing fails after partial output", {"fail": {"volumes": [2, "antares_pg"]}},
     "listing its volumes failed (exit 2)"),
    ("network name listing fails", {"fail": {"names": [1, "bridge"]}}, "listing network names failed (exit 1)"),
    ("container listing prints an error on stdout", {"raw": {"containers": "Cannot connect to the Docker daemon\n"}},
     "listing its containers printed unrecognised output"),
    ("network names print nothing", {"raw": {"names": ""}}, "listing network names printed nothing"),
    ("network names print garbage", {"raw": {"names": "bridge\nerror: permission denied\n"}},
     "listing network names printed unrecognised output"),
    ("stopped containers exist", {"containers": {PROJECT: [ID, "4a" * 32]}}, "already has containers"),
    ("only the project network is left", {"networks": {PROJECT: [ID]}}, "already has networks"),
    ("only a project volume is left", {"volumes": {PROJECT: ["antares_scorpio_db"]}}, "already has volumes"),
    ("an unlabelled network has the default name", {"names": [PROJECT + "_default"]},
     "a network named " + PROJECT + "_default already exists"),
]


class OwnershipDiscovery(unittest.TestCase):
    """A compose project is recorded as the run's only after its listings show it is unused."""

    def setUp(self):
        self.t = Tree()

    def tearDown(self):
        self.t.cleanup()

    def check(self, script, args, status_file, case, cfg, expected):
        self.t.write("docker.json", json.dumps(cfg))
        open(os.path.join(self.t.home, "calls.log"), "w").close()
        rc, out = self.t.run(script, *args)
        self.assertEqual(rc, 2, f"{case}: {out}")
        st = status(status_file)
        self.assertTrue(st.startswith("failed: compose project"), f"{case}: {st}")
        self.assertIn(expected, st, case)
        calls = self.t.calls()
        self.assertFalse([c for c in calls if c.startswith("docker compose")], f"{case}: {calls}")
        self.assertFalse([c for c in calls if c.startswith(("guard start", "guard stop", "guard check", "run_etsi",
                                                             "compare"))], f"{case}: {calls}")
        self.assertFalse(self.t.pids("brokers.pids"), case)
        self.assertNotIn("ALL-DONE", out)

    def test_the_gate_refuses_an_unknown_or_existing_project_untouched(self):
        status_file = os.path.join(self.t.results, "etsi-X-final", "STATUS")
        for case, cfg, expected in DISCOVERY:
            with self.subTest(case):
                self.check("conformance/etsi_final.sh", ["X", "c0ffee0"], status_file, case, cfg, expected)

    def test_the_fresh_comparison_refuses_an_unknown_or_existing_project_untouched(self):
        out = os.path.join(self.t.home, "fresh")
        for case, cfg, expected in DISCOVERY:
            cfg = json.loads(json.dumps(cfg).replace(PROJECT, "antares-compare-Z"))
            expected = expected.replace(PROJECT, "antares-compare-Z")
            with self.subTest(case):
                self.check("compare/run_fresh.sh", ["Z", "c0ffee0", out], os.path.join(out, "STATUS"), case, cfg,
                           expected)

    def test_other_projects_resources_do_not_block_a_new_one(self):
        other = "antares-etsi-v181-4245939"
        self.t.write("docker.json", json.dumps({"containers": {other: [ID]}, "networks": {other: [ID]},
                                                "names": [other + "_default", PROJECT + "_defaults"]}))
        rc, out = self.t.run("conformance/etsi_final.sh", "X", "c0ffee0")
        self.assertEqual(rc, 0, out)
        self.assertTrue(status(os.path.join(self.t.results, "etsi-X-final", "STATUS")).startswith("complete"))


class Targeted(unittest.TestCase):
    def setUp(self):
        self.t = Tree()
        self.out = os.path.join(self.t.results, "targeted-Y")

    def tearDown(self):
        self.t.cleanup()

    def test_a_clean_check_completes(self):
        rc, out = self.t.run("conformance/run_targeted.sh", "develop", "Y", "c0ffee0", "TP/a.robot", "TP/b.robot")
        self.assertEqual(rc, 0, out)
        self.assertIn("a.robot 1 / 1", out)
        self.assertTrue(status(os.path.join(self.out, "STATUS")).startswith("complete"))
        self.assertEqual(self.t.calls(), ["guard start develop", "run_etsi develop host", "run_etsi develop host",
                                          "guard stop develop"])
        self.assertTrue(os.path.exists(os.path.join(self.out, "SHA256SUMS")))

    def test_an_unverified_stop_fails_closed(self):
        rc, out = self.t.run("conformance/run_targeted.sh", "develop", "Y", "c0ffee0", "TP/a.robot",
                             FAKE_STOP_FAILS="1")
        self.assertEqual(rc, 3, out)
        self.assertTrue(status(os.path.join(self.out, "STATUS")).startswith("failed: launch guard: stop of"))
        # The raw outputs and their manifest are kept.
        self.assertTrue(os.path.exists(os.path.join(self.out, "SHA256SUMS")))

    def test_a_refused_suite_run_fails_the_check_and_stops_the_broker(self):
        rc, out = self.t.run("conformance/run_targeted.sh", "develop", "Y", "c0ffee0", "TP/a.robot", "TP/b.robot",
                             FAKE_REFUSE="1")
        self.assertEqual(rc, 4, out)
        st = status(os.path.join(self.out, "STATUS"))
        self.assertTrue(st.startswith("failed: run_etsi.sh exit 3 for TP/a.robot: suite clone not frozen"), st)
        self.assertEqual(self.t.calls(), ["guard start develop", "run_etsi develop host", "guard stop develop"])

    def test_an_interrupt_stops_the_runner_and_the_broker(self):
        proc = self.t.start("conformance/run_targeted.sh", "develop", "Y", "c0ffee0", "TP/a.robot", "TP/b.robot",
                            FAKE_RUN_SLEEP="60")
        rc, out = self.t.interrupt(proc, signal.SIGINT)
        self.assertEqual(rc, 130, out)
        self.assertEqual(status(os.path.join(self.out, "STATUS")), "interrupted by SIGINT")
        self.assertEqual(self.t.calls(), ["guard start develop", "run_etsi develop host", "guard stop develop"])
        time.sleep(0.3)
        self.assertFalse(any(alive(p) for p in self.t.pids("runners.pids") + self.t.pids("brokers.pids")))

    def test_an_interrupt_whose_stop_fails_says_so(self):
        proc = self.t.start("conformance/run_targeted.sh", "develop", "Y", "c0ffee0", "TP/a.robot",
                            FAKE_RUN_SLEEP="60", FAKE_STOP_FAILS="1")
        rc, out = self.t.interrupt(proc, signal.SIGTERM)
        self.assertEqual(rc, 143, out)
        st = status(os.path.join(self.out, "STATUS"))
        self.assertTrue(st.startswith("interrupted by SIGTERM; broker stop not verified"), st)


class Fresh(unittest.TestCase):
    def setUp(self):
        self.t = Tree()
        self.out = os.path.join(self.t.home, "fresh")

    def tearDown(self):
        self.t.cleanup()

    def test_a_clean_comparison_completes(self):
        rc, out = self.t.run("compare/run_fresh.sh", "Z", "c0ffee0", self.out)
        self.assertEqual(rc, 0, out)
        self.assertTrue(status(os.path.join(self.out, "STATUS")).startswith("complete"))
        self.assertEqual(self.t.calls(), [
            *discovery("antares-compare-Z"),
            "docker compose -p antares-compare-Z up -d --quiet-pull", "guard check-compose antares-compare-Z",
            "guard start compare", "compare", "guard stop compare", "docker compose -p antares-compare-Z stop"])

    def test_an_unverified_stop_or_a_failed_comparison_is_not_complete(self):
        rc, out = self.t.run("compare/run_fresh.sh", "Z", "c0ffee0", self.out, FAKE_STOP_FAILS="1")
        self.assertEqual(rc, 3, out)
        self.assertTrue(status(os.path.join(self.out, "STATUS")).startswith("failed: launch guard: stop of"))
        self.assertEqual(self.t.calls()[-1], "docker compose -p antares-compare-Z stop")
        other = os.path.join(self.t.home, "fresh2")
        rc, out = self.t.run("compare/run_fresh.sh", "W", "c0ffee0", other, FAKE_COMPARE_RC="4")
        self.assertEqual(rc, 4, out)
        self.assertEqual(status(os.path.join(other, "STATUS")), "failed: compare.py exited 4")

    def test_an_interrupt_stops_the_comparison_broker_and_stack(self):
        proc = self.t.start("compare/run_fresh.sh", "Z", "c0ffee0", self.out, FAKE_RUN_SLEEP="60")
        rc, out = self.t.interrupt(proc, signal.SIGTERM)
        self.assertEqual(rc, 143, out)
        self.assertEqual(status(os.path.join(self.out, "STATUS")), "interrupted by SIGTERM")
        self.assertEqual(self.t.calls()[-2:], ["guard stop compare", "docker compose -p antares-compare-Z stop"])
        self.assertFalse(any(alive(p) for p in self.t.pids("brokers.pids")))


if __name__ == "__main__":
    unittest.main(verbosity=2)
