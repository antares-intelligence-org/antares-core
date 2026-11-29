"""Tests for the frozen-suite checks of the ETSI runner (conformance/run_etsi.sh,
conformance/prepare_etsi.sh and conformance/suite_provenance.py; docs/PARITY_AUDIT_56.md).

Nothing real is run. Each test builds a synthetic suite clone with git in a temporary
directory, pins it through ETSI_SUITE_PIN, and puts a fake `docker` and a logging `git` shim
first on PATH. The fake docker writes Robot-like outputs into the mounted output directory and can
change the mounted suite to simulate drift during a run. The git shim refuses any command that
could reach a network. Git runs with no global or system configuration, so nothing is signed.
Run with: python3 -I conformance/test_suite_provenance.py
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import suite_provenance  # noqa: E402

REAL_GIT = shutil.which("git")
EMPTY = hashlib.sha256(b"").hexdigest()

FAKE_DOCKER = r'''#!/usr/bin/env python3
import json, os, sys
home = os.environ["HOME"]
args = sys.argv[1:]
with open(os.path.join(home, "docker.log"), "a") as fh:
    fh.write(json.dumps(args) + "\n")
if args[:2] == ["image", "inspect"]:
    print("sha256:" + "ab" * 32); sys.exit(0)
if args[0] != "run":
    sys.exit(0)
mounts = {}
for i, a in enumerate(args):
    if a == "-v":
        host, target = args[i + 1].split(":")[:2]
        mounts[target] = host
command = args[args.index("-c") + 1]
if "venv_check.py" in command:
    sys.exit(0)
if "python -m venv" in command:
    os.makedirs(os.path.join(mounts["/venv"], "bin"), exist_ok=True)
    for tool in ["robot", "python"]:
        path = os.path.join(mounts["/venv"], "bin", tool)
        open(path, "w").write("#!/bin/sh\n"); os.chmod(path, 0o755)
    sys.exit(0)
out, suite = mounts["/out"], mounts["/suite"]
open(os.path.join(out, "robot-version.txt"), "w").write("Robot Framework 7.4.1 (fake)\n")
open(os.path.join(out, "pip-freeze.txt"), "w").write("robotframework==7.4.1\n")
open(os.path.join(out, "dryrun.xml"), "w").write("<robot/>")
open(os.path.join(out, "output.xml"), "w").write('<robot><suite><test name="t1"><status status="PASS"/></test></suite></robot>')
open(os.path.join(out, "console.log"), "w").write("t1 | PASS |\n")
drift = os.environ.get("FAKE_DRIFT")
if drift == "tracked":
    open(os.path.join(suite, "data", "x.json"), "a").write("written by a test\n")
elif drift == "untracked":
    open(os.path.join(suite, "results.txt"), "w").write("left behind\n")
elif drift == "ignored":
    os.makedirs(os.path.join(suite, "libraries", "__pycache__"), exist_ok=True)
    open(os.path.join(suite, "libraries", "__pycache__", "x.pyc"), "w").write("cache")
'''

GIT_SHIM = r'''#!/bin/sh
printf '%s\n' "$*" >> "$HOME/git.log"
for word in "$@"; do
  case "$word" in clone|fetch|pull|push|ls-remote|remote) echo "git shim: refused network command $word" >&2; exit 97 ;; esac
done
exec REAL_GIT "$@"
'''

WRITING = {"checkout", "reset", "clean", "stash", "add", "commit", "rm", "mv", "restore", "switch", "tag",
           "update-index", "apply", "merge", "rebase"}


class Sandbox:
    def __init__(self):
        self.home = tempfile.mkdtemp(prefix="suite-prov-")
        self.work = os.path.join(self.home, "work")
        self.bin = os.path.join(self.home, "bin")
        self.src = os.path.join(self.home, "src")
        os.makedirs(self.bin)
        os.makedirs(os.path.join(self.src, "conformance"))
        for name in ["run_etsi.sh", "prepare_etsi.sh", "etsi_pins.sh", "suite_provenance.py", "venv_check.py"]:
            shutil.copy(os.path.join(HERE, name), os.path.join(self.src, "conformance", name))
        self.tool("docker", FAKE_DOCKER)
        self.tool("git", GIT_SHIM.replace("REAL_GIT", REAL_GIT))

    def tool(self, name, text):
        path = os.path.join(self.bin, name)
        with open(path, "w") as fh:
            fh.write(text)
        os.chmod(path, 0o755)

    def env(self, **extra):
        env = {"HOME": self.home, "ETSI_WORK": self.work, "GIT_CONFIG_GLOBAL": os.devnull,
               "GIT_CONFIG_NOSYSTEM": "1", "GIT_AUTHOR_NAME": "Synthetic", "GIT_AUTHOR_EMAIL": "s@example.invalid",
               "GIT_COMMITTER_NAME": "Synthetic", "GIT_COMMITTER_EMAIL": "s@example.invalid",
               "PATH": f"{self.bin}:/usr/bin:/bin:/usr/sbin:/sbin:{os.path.dirname(shutil.which('python3'))}"}
        env.update(extra)
        return env

    def git(self, suite_dir, *args):
        return subprocess.run([REAL_GIT, "-C", suite_dir, *args], env=self.env(), check=True,
                              capture_output=True, text=True).stdout.strip()

    def suite(self, name="v1.8.1", tag=True):
        """A synthetic clone with two commits; HEAD and the tag at the second. Returns its commits."""
        d = os.path.join(self.work, name)
        os.makedirs(os.path.join(d, "data"))
        os.makedirs(os.path.join(d, "TP", "NGSI-LD"))
        os.makedirs(os.path.join(d, "libraries"))
        self.git(d, "init", "--quiet")
        files = {"requirements.txt": "robotframework==7.4.1\n", "data/x.json": "{}\n",
                 "TP/NGSI-LD/a.robot": "*** Test Cases ***\nt1\n    No Operation\n", ".gitignore": "__pycache__/\n",
                 "libraries/logUtils.py": "def output():\n    pass\n"}
        for rel, text in files.items():
            with open(os.path.join(d, rel), "w") as fh:
                fh.write(text)
        self.git(d, "add", "-A")
        self.git(d, "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "first")
        first = self.git(d, "rev-parse", "HEAD")
        with open(os.path.join(d, "data", "x.json"), "w") as fh:
            fh.write('{"v": 2}\n')
        self.git(d, "-c", "commit.gpgsign=false", "commit", "--quiet", "-am", "second")
        second = self.git(d, "rev-parse", "HEAD")
        if tag:
            self.git(d, "-c", "tag.gpgsign=false", "tag", "-a", name, "-m", "synthetic tag")
        return d, first, second

    def venv(self, name="v1.8.1"):
        os.makedirs(os.path.join(self.work, f"venv-{name}", "bin"))
        path = os.path.join(self.work, f"venv-{name}", "bin", "robot")
        with open(path, "w") as fh:
            fh.write("#!/bin/sh\n")
        os.chmod(path, 0o755)

    def run(self, script, *args, **extra):
        for log in ["git.log", "docker.log"]:
            if os.path.exists(os.path.join(self.home, log)):
                os.remove(os.path.join(self.home, log))
        proc = subprocess.run(["bash", os.path.join(self.src, "conformance", script), *args], cwd=self.src,
                              env=self.env(**extra), capture_output=True, text=True, timeout=60)
        return proc.returncode, proc.stdout + proc.stderr

    def lines(self, name):
        path = os.path.join(self.home, name)
        return open(path).read().splitlines() if os.path.exists(path) else []

    def docker_runs(self):
        return [json.loads(line) for line in self.lines("docker.log") if json.loads(line)[0] == "run"]

    def status(self, suite_dir):
        return self.git(suite_dir, "status", "--porcelain=v1", "--untracked-files=all", "--ignored")


def provenance(out):
    with open(os.path.join(out, "provenance.json")) as fh:
        return json.load(fh)


def raw(out, name):
    with open(os.path.join(out, name), "rb") as fh:
        return fh.read()


class Runner(unittest.TestCase):
    def setUp(self):
        self.s = Sandbox()
        self.dir, self.first, self.pin = self.s.suite()
        self.s.venv()
        self.out = os.path.join(self.s.home, "results", "v1.8.1-antares")

    def tearDown(self):
        shutil.rmtree(self.s.home, ignore_errors=True)

    def etsi(self, out=None, *more, **extra):
        extra.setdefault("ETSI_SUITE_PIN", self.pin)
        return self.s.run("run_etsi.sh", "v1.8.1", "host", "http://127.0.0.1:21027", out or self.out, *more, **extra)

    def assert_suite_untouched_by_the_runner(self):
        for line in self.s.lines("git.log"):
            words = set(line.split())
            self.assertFalse(words & WRITING, f"the runner ran a writing git command: {line}")
            if " status " in f" {line} " or " diff " in f" {line} " or " rev-parse " in f" {line} ":
                self.assertIn("--no-optional-locks", line)

    def test_a_clean_frozen_clone_runs_and_records_its_provenance(self):
        rc, out = self.etsi()
        self.assertEqual(rc, 0, out)
        p = provenance(self.out)
        self.assertTrue(p["valid"], p)
        self.assertEqual(p["refused"], [])
        self.assertEqual((p["head"], p["pin"]), (self.pin, self.pin))
        self.assertEqual(p["tree"], self.s.git(self.dir, "rev-parse", "HEAD^{tree}"))
        self.assertEqual(p["tag_object"], self.s.git(self.dir, "rev-parse", "refs/tags/v1.8.1"))
        self.assertEqual((p["tag_commit"], p["tag_type"]), (self.pin, "tag"))
        self.assertEqual(p["tag_signature"], "not verified by this harness")
        self.assertNotIn("verified", json.dumps(p).replace("not verified by this harness", ""))
        # An overridden pin is recorded and is not a gate run.
        self.assertEqual((p["pin_override"], p["gate_eligible"]), (self.pin, False))
        self.assertEqual(p["selections"]["tests"], "TP/NGSI-LD")
        self.assertEqual(p["selections"]["exclude"], "--exclude sub-mqtt-notification")
        self.assertNotIn("url:", p["selections"]["variables"])
        self.assertEqual(p["runner"]["image_id"], "sha256:" + "ab" * 32)
        self.assertEqual(p["runner"]["robot"], "Robot Framework 7.4.1 (fake)")
        self.assertEqual(p["runner"]["pip_freeze_sha256"], hashlib.sha256(b"robotframework==7.4.1\n").hexdigest())
        self.assertEqual(p["runner"]["docker_exit"], "0")
        for phase in ["before", "after"]:
            self.assertTrue(p[phase]["clean"])
            self.assertEqual((p[phase]["status_sha256"], p[phase]["diff_sha256"]), (EMPTY, EMPTY))
            self.assertEqual(raw(self.out, f"suite-status-{phase}.txt"), b"")
            self.assertEqual(raw(self.out, f"suite-diff-{phase}.patch"), b"")
        # The clone is mounted read-only, and nothing the run writes lies inside it.
        run = self.s.docker_runs()
        self.assertEqual(len(run), 1)
        mounts = [run[0][i + 1] for i, a in enumerate(run[0]) if a == "-v"]
        self.assertIn(f"{self.dir}:/suite:ro", mounts)
        self.assertIn(f"{os.path.join(self.s.work, 'venv-v1.8.1')}:/venv:ro", mounts)
        for m in mounts:
            if not m.endswith(":/suite:ro"):
                self.assertFalse(m.split(":")[0].startswith(self.dir + os.sep), m)
        self.assertEqual(self.s.status(self.dir), "")
        self.assert_suite_untouched_by_the_runner()
        self.assertTrue(os.path.exists(os.path.join(self.out, "output.xml")))

    def refused(self, rc, out, text):
        self.assertEqual(rc, 3, out)
        self.assertEqual(self.s.docker_runs(), [], "nothing may run after a refusal")
        p = provenance(self.out)
        self.assertFalse(p["valid"])
        self.assertTrue(any(text in r for r in p["refused"]), p["refused"])
        self.assertFalse(os.path.exists(os.path.join(self.out, "output.xml")))
        self.assert_suite_untouched_by_the_runner()
        return p

    def test_a_tracked_change_is_refused_and_its_raw_status_and_diff_are_kept(self):
        with open(os.path.join(self.dir, "data", "x.json"), "a") as fh:
            fh.write("local edit\n")
        rc, out = self.etsi()
        p = self.refused(rc, out, "not clean before the run (1 status entries")
        self.assertEqual(raw(self.out, "suite-status-before.txt"), b" M data/x.json\0")
        diff = raw(self.out, "suite-diff-before.patch")
        self.assertIn(b"+local edit", diff)
        self.assertEqual(p["before"]["diff_sha256"], hashlib.sha256(diff).hexdigest())
        # The runner neither reverted nor otherwise touched the edit.
        self.assertEqual(self.s.status(self.dir), "M data/x.json")

    def test_untracked_material_in_the_clone_is_refused(self):
        os.makedirs(os.path.join(self.dir, ".venv-docker", "bin"))
        with open(os.path.join(self.dir, ".venv-docker", "bin", "robot"), "w") as fh:
            fh.write("")
        rc, out = self.etsi()
        self.refused(rc, out, "not clean before the run")
        self.assertEqual(raw(self.out, "suite-status-before.txt"), b"?? .venv-docker/bin/robot\0")

    def test_an_ignored_file_in_the_clone_is_refused(self):
        os.makedirs(os.path.join(self.dir, "libraries", "__pycache__"))
        with open(os.path.join(self.dir, "libraries", "__pycache__", "logUtils.pyc"), "w") as fh:
            fh.write("")
        rc, out = self.etsi()
        self.refused(rc, out, "not clean before the run")
        self.assertIn(b"!! libraries/__pycache__/logUtils.pyc", raw(self.out, "suite-status-before.txt"))

    def test_a_clone_off_the_pin_is_refused_not_checked_out(self):
        rc, out = self.etsi(ETSI_SUITE_PIN=self.first)
        self.refused(rc, out, "this runner does not check out")
        self.assertEqual(self.s.git(self.dir, "rev-parse", "HEAD"), self.pin)

    def test_a_tag_that_points_elsewhere_is_refused(self):
        self.s.git(self.dir, "-c", "tag.gpgsign=false", "tag", "-f", "-a", "v1.8.1", self.first, "-m", "moved")
        rc, out = self.etsi()
        self.refused(rc, out, "tag v1.8.1 points to " + self.first)

    def test_a_missing_environment_is_refused(self):
        shutil.rmtree(os.path.join(self.s.work, "venv-v1.8.1"))
        rc, out = self.etsi()
        self.refused(rc, out, "no Robot Framework in")

    def test_an_output_directory_inside_the_clone_is_refused_before_it_is_created(self):
        inner = os.path.join(self.dir, "results")
        rc, out = self.etsi(inner)
        self.assertEqual(rc, 3, out)
        self.assertIn("is inside the suite clone", out)
        self.assertFalse(os.path.exists(inner))
        self.assertEqual(self.s.docker_runs(), [])
        self.assertEqual(self.s.status(self.dir), "")

    def drifted(self, kind, entry):
        rc, out = self.etsi(FAKE_DRIFT=kind)
        self.assertEqual(rc, 4, out)
        p = provenance(self.out)
        self.assertFalse(p["valid"])
        self.assertTrue(p["before"]["clean"])
        self.assertFalse(p["after"]["clean"])
        self.assertTrue(any("changed during the run" in r for r in p["invalid_reasons"]), p)
        self.assertEqual(raw(self.out, "suite-status-before.txt"), b"")
        self.assertIn(entry, raw(self.out, "suite-status-after.txt"))
        self.assertEqual(p["after"]["status_sha256"], hashlib.sha256(raw(self.out, "suite-status-after.txt")).hexdigest())
        # The raw outputs of the run are kept.
        self.assertTrue(os.path.exists(os.path.join(self.out, "output.xml")))
        self.assertIn("invalid=suite clone changed during the run", open(os.path.join(self.out, "run.txt")).read())
        self.assert_suite_untouched_by_the_runner()
        return p

    def test_a_tracked_change_during_the_run_marks_it_invalid(self):
        p = self.drifted("tracked", b" M data/x.json")
        self.assertIn(b"+written by a test", raw(self.out, "suite-diff-after.patch"))
        self.assertNotEqual(p["after"]["diff_sha256"], p["before"]["diff_sha256"])

    def test_an_untracked_file_left_by_the_run_marks_it_invalid(self):
        self.drifted("untracked", b"?? results.txt")

    def test_an_ignored_file_left_by_the_run_marks_it_invalid(self):
        self.drifted("ignored", b"!! libraries/__pycache__/x.pyc")


class Pairing(unittest.TestCase):
    def setUp(self):
        self.s = Sandbox()
        self.dir, self.first, self.pin = self.s.suite()
        self.s.venv()
        self.results = os.path.join(self.s.home, "results")

    def tearDown(self):
        shutil.rmtree(self.s.home, ignore_errors=True)

    def two_runs(self, scorpio_tests=None, **scorpio_env):
        a, b = os.path.join(self.results, "a"), os.path.join(self.results, "b")
        self.assertEqual(self.s.run("run_etsi.sh", "v1.8.1", "host", "http://127.0.0.1:21027", a,
                                    ETSI_SUITE_PIN=self.pin)[0], 0)
        more = [scorpio_tests] if scorpio_tests else []
        rc, out = self.s.run("run_etsi.sh", "v1.8.1", "container:s-1", "http://127.0.0.1:9090", b, *more,
                             **{"ETSI_SUITE_PIN": self.pin, **scorpio_env})
        return a, b, rc

    def pair(self, a, b):
        return subprocess.run([sys.executable, "-I", os.path.join(HERE, "suite_provenance.py"), "pair", a, b],
                              capture_output=True, text=True)

    def as_gate(self, *dirs):
        """Clears the pin override in copies of the records, to test the comparison itself."""
        for d in dirs:
            p = provenance(d)
            p.update(pin_override="", gate_eligible=True)
            with open(os.path.join(d, "provenance.json"), "w") as fh:
                json.dump(p, fh)

    def test_two_frozen_runs_pair_except_for_the_broker_they_test(self):
        a, b, rc = self.two_runs()
        self.assertEqual(rc, 0)
        self.as_gate(a, b)
        proc = self.pair(a, b)
        self.assertEqual(proc.returncode, 0, proc.stdout)
        self.assertTrue(proc.stdout.strip().endswith("paired"))
        self.assertIn("tag_signature=not verified by this harness", proc.stdout)

    def test_runs_that_override_the_pin_never_pair_as_a_gate(self):
        a, b, _ = self.two_runs()
        proc = self.pair(a, b)
        self.assertEqual(proc.returncode, 5)
        self.assertIn("first run overrides the pin", proc.stdout)
        self.assertIn("second run overrides the pin", proc.stdout)

    def test_different_selections_are_surfaced(self):
        a, b, _ = self.two_runs("TP/NGSI-LD/a.robot")
        self.as_gate(a, b)
        proc = self.pair(a, b)
        self.assertEqual(proc.returncode, 5)
        self.assertIn("unpaired: selections.tests differs: 'TP/NGSI-LD' != 'TP/NGSI-LD/a.robot'", proc.stdout)

    def test_different_pins_are_surfaced(self):
        a, b, rc = self.two_runs()
        # The second run on another clone state: the earlier commit, pinned as such.
        self.s.git(self.dir, "checkout", "--quiet", "--detach", self.first)
        self.s.git(self.dir, "-c", "tag.gpgsign=false", "tag", "-f", "-a", "v1.8.1", self.first, "-m", "moved")
        shutil.rmtree(b)
        rc, out = self.s.run("run_etsi.sh", "v1.8.1", "container:s-1", "http://127.0.0.1:9090", b,
                             ETSI_SUITE_PIN=self.first)
        self.assertEqual(rc, 0, out)
        self.as_gate(a, b)
        proc = self.pair(a, b)
        self.assertEqual(proc.returncode, 5)
        for key in ["pin", "head", "tree", "tag_object", "tag_commit"]:
            self.assertIn(f"unpaired: {key} differs", proc.stdout)

    def test_an_invalid_run_does_not_pair(self):
        a, b, rc = self.two_runs(FAKE_DRIFT="tracked")
        self.assertEqual(rc, 4)
        self.as_gate(a, b)
        proc = self.pair(a, b)
        self.assertEqual(proc.returncode, 5)
        self.assertIn("unpaired: second run is not valid: the clone changed during the run", proc.stdout)
        self.assertIn("unpaired: suite status after the run differs", proc.stdout)

    def test_a_missing_record_does_not_pair(self):
        os.makedirs(os.path.join(self.results, "x"))
        os.makedirs(os.path.join(self.results, "y"))
        proc = self.pair(os.path.join(self.results, "x"), os.path.join(self.results, "y"))
        self.assertEqual(proc.returncode, 5)
        self.assertIn("unpaired: provenance missing or unreadable", proc.stdout)

    def test_the_comparison_ignores_only_per_broker_runner_facts(self):
        base = {"valid": True, "gate_eligible": True, "suite": "v1.8.1", "pin": "p", "selections": {"tests": "T"},
                "runner": {"image_id": "i", "broker": "x", "network": "host", "broker_variables": "url:x"}}
        other = json.loads(json.dumps(base))
        other["runner"].update(broker="y", network="container:s", broker_variables="url:y")
        self.assertEqual(suite_provenance.compare(base, other), [])
        other["runner"]["image_id"] = "j"
        self.assertEqual(suite_provenance.compare(base, other), ["runner.image_id differs: 'i' != 'j'"])


class Prepare(unittest.TestCase):
    def setUp(self):
        self.s = Sandbox()
        self.dir, self.first, self.pin = self.s.suite()

    def tearDown(self):
        shutil.rmtree(self.s.home, ignore_errors=True)

    def test_a_clean_clone_is_checked_out_at_the_pin_with_its_environment_outside(self):
        self.s.git(self.dir, "checkout", "--quiet", "--detach", self.first)
        rc, out = self.s.run("prepare_etsi.sh", "v1.8.1", ETSI_SUITE_PIN=self.pin)
        self.assertEqual(rc, 0, out)
        self.assertIn("pin overridden: not for a gate", out)
        self.assertIn("tag signature: not verified by this harness", out)
        self.assertEqual(self.s.git(self.dir, "rev-parse", "HEAD"), self.pin)
        self.assertEqual(self.s.status(self.dir), "")
        venv = os.path.join(self.s.work, "venv-v1.8.1")
        self.assertTrue(os.access(os.path.join(venv, "bin", "robot"), os.X_OK))
        run = self.s.docker_runs()
        self.assertEqual(len(run), 2)  # the install on a staging copy, then the check (test_prepare_staging.py)
        self.assertNotIn(f"{self.dir}:/suite", run[0])
        self.assertIn(f"{self.dir}:/suite:ro", run[1])
        self.assertFalse(any("clone" in line or "fetch" in line for line in self.s.lines("git.log")))
        # The prepared clone then runs.
        out_dir = os.path.join(self.s.home, "results", "r")
        rc, out = self.s.run("run_etsi.sh", "v1.8.1", "host", "http://127.0.0.1:21027", out_dir, ETSI_SUITE_PIN=self.pin)
        self.assertEqual(rc, 0, out)

    def test_a_dirty_clone_is_refused_and_left_as_it_is(self):
        self.s.git(self.dir, "checkout", "--quiet", "--detach", self.first)
        os.makedirs(os.path.join(self.dir, ".venv-docker"))
        with open(os.path.join(self.dir, ".venv-docker", "marker"), "w") as fh:
            fh.write("")
        with open(os.path.join(self.dir, "data", "x.json"), "a") as fh:
            fh.write("local edit\n")
        before = self.s.status(self.dir)
        rc, out = self.s.run("prepare_etsi.sh", "v1.8.1", ETSI_SUITE_PIN=self.pin)
        self.assertEqual(rc, 3, out)
        self.assertIn("nothing was changed", out)
        self.assertEqual(self.s.git(self.dir, "rev-parse", "HEAD"), self.first)
        self.assertEqual(self.s.status(self.dir), before)
        self.assertEqual(self.s.docker_runs(), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
