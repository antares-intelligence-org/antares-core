"""Tests for the environment step of conformance/prepare_etsi.sh and for conformance/venv_check.py.

The suite's requirements install a vendored library in editable mode, and pip writes into an
editable project (it refreshes the tracked egg-info). With the clone mounted read-only that write
failed ("Cannot update time stamp of directory 'src/...egg-info'"), and the clone must not be
mounted writable. prepare_etsi.sh therefore installs against a disposable staging copy mounted at
the same /suite path, checks the result with the clone mounted read-only, and only then moves the
environment into place.

Nothing real is run. The synthetic clone is built with git in a temporary directory, as in
test_suite_provenance.py, and carries a vendored editable library with a tracked egg-info. The
fake docker behaves like pip on the mounts it is given: it refreshes the egg-info of each editable
project and refuses with pip's message when /suite is read-only, then records where each editable
project is installed. venv_check.py itself is tested in-process against real imports of
synthetic packages. Run with: python3 -I conformance/test_prepare_staging.py
"""
import hashlib
import importlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import venv_check  # noqa: E402
from test_suite_provenance import Sandbox  # noqa: E402

PIP_DOCKER = r'''#!/usr/bin/env python3
import json, os, sys
home = os.environ["HOME"]
args = sys.argv[1:]
with open(os.path.join(home, "docker.log"), "a") as fh:
    fh.write(json.dumps(args) + "\n")
if args[0] != "run":
    sys.exit(0)
mounts = {}
for i, a in enumerate(args):
    if a == "-v":
        parts = args[i + 1].split(":")
        mounts[parts[1]] = (parts[0], parts[2:] == ["ro"])
command = args[args.index("-c") + 1]
suite, suite_ro = mounts["/suite"]
venv, venv_ro = mounts["/venv"]
projects = [line.strip()[3:].strip().strip("/").removeprefix("./")
            for line in open(os.path.join(suite, "requirements.txt")) if line.strip().startswith("-e ")]
if "pip install" in command:
    for rel in projects:
        egg = os.path.join(suite, rel, "src", "synthlib.egg-info")
        if suite_ro:
            print("error: Cannot update time stamp of directory 'src/synthlib.egg-info'", file=sys.stderr)
            sys.exit(1)
        os.utime(egg)
        open(os.path.join(egg, "PKG-INFO"), "a").write("Metadata-Version: rebuilt by pip\n")
        os.makedirs(os.path.join(suite, rel, "build"), exist_ok=True)
    if os.environ.get("FAKE_PIP_FAIL"):
        print("pip: synthetic failure", file=sys.stderr)
        sys.exit(1)
    os.makedirs(os.path.join(venv, "bin"))
    for tool in ["robot", "python"]:
        path = os.path.join(venv, "bin", tool)
        open(path, "w").write("#!/bin/sh\n")
        os.chmod(path, 0o755)
    at = os.environ.get("FAKE_EDITABLE_AT")
    json.dump([at or "/suite/" + rel for rel in projects], open(os.path.join(venv, "editable.json"), "w"))
    sys.exit(0)
if "venv_check.py" in command:
    check = mounts.get("/check/venv_check.py")
    if not (suite_ro and venv_ro and check and check[1]):
        print("check: the suite, environment and check must be mounted read-only", file=sys.stderr)
        sys.exit(1)
    expected = int(command.split()[-2])
    locations = json.load(open(os.path.join(venv, "editable.json")))
    ok = len(locations) == expected
    for loc in locations:
        init = os.path.join(suite, loc.removeprefix("/suite/"), "src", "synthlib", "__init__.py")
        if not loc.startswith("/suite/") or not os.path.isfile(init):
            print(f"venv_check: synthlib: project {loc} is not a directory under /suite", file=sys.stderr)
            ok = False
        else:
            print(f"editable synthlib 1.0 {loc}: synthlib -> {loc}/src/synthlib/__init__.py")
    sys.exit(0 if ok else 1)
sys.exit(2)
'''

LIBRARY = {
    "libraries/synthlib/setup.py": "from setuptools import setup\nsetup(name='synthlib', packages=['synthlib'], "
                                   "package_dir={'': 'src'})\n",
    "libraries/synthlib/src/synthlib/__init__.py": "VALUE = 1\n",
    "libraries/synthlib/src/synthlib.egg-info/PKG-INFO": "Metadata-Version: 2.1\nName: synthlib\n",
    "libraries/synthlib/src/synthlib.egg-info/top_level.txt": "synthlib\n",
}


def snapshot(directory):
    """Every path under `directory` except .git, with its mtime and, for files, its content hash."""
    found = {}
    for top, dirs, files in os.walk(directory):
        dirs[:] = [d for d in dirs if d != ".git"]
        for name in dirs + files:
            path = os.path.join(top, name)
            st = os.lstat(path)
            digest = "dir"
            if name in files:
                with open(path, "rb") as fh:
                    digest = hashlib.sha256(fh.read()).hexdigest()
            found[os.path.relpath(path, directory)] = (digest, st.st_mtime_ns, st.st_mode)
    return found


class Prepare(unittest.TestCase):
    def setUp(self):
        self.s = Sandbox()
        self.s.tool("docker", PIP_DOCKER)
        self.dir, _, second = self.s.suite()
        for rel, text in LIBRARY.items():
            os.makedirs(os.path.dirname(os.path.join(self.dir, rel)), exist_ok=True)
            with open(os.path.join(self.dir, rel), "w") as fh:
                fh.write(text)
        with open(os.path.join(self.dir, "requirements.txt"), "a") as fh:
            fh.write("-e ./libraries/synthlib/\n")
        self.s.git(self.dir, "add", "-A")
        self.s.git(self.dir, "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "vendored editable library")
        self.pin = self.s.git(self.dir, "rev-parse", "HEAD")
        self.s.git(self.dir, "-c", "tag.gpgsign=false", "tag", "-f", "-a", "v1.8.1", "-m", "synthetic tag")
        self.venv = os.path.join(self.s.work, "venv-v1.8.1")
        self.before = snapshot(self.dir)

    def tearDown(self):
        shutil.rmtree(self.s.home, ignore_errors=True)

    def prepare(self, **extra):
        return self.s.run("prepare_etsi.sh", "v1.8.1", ETSI_SUITE_PIN=self.pin, **extra)

    def mounts(self, run):
        return {run[i + 1].split(":")[1]: run[i + 1] for i, a in enumerate(run) if a == "-v"}

    def assert_clone_frozen(self):
        self.assertEqual(self.s.status(self.dir), "")
        self.assertEqual(self.s.git(self.dir, "rev-parse", "HEAD"), self.pin)
        self.assertEqual(snapshot(self.dir), self.before, "a file or directory of the clone changed, mtimes included")

    def assert_no_staging_left(self):
        self.assertEqual([n for n in os.listdir(self.s.work) if n.startswith(".prepare-")], [])

    def test_the_fake_refuses_an_editable_install_on_a_read_only_suite_as_pip_did(self):
        # The failure this repair addresses: the previous step mounted the clone read-only.
        venv = os.path.join(self.s.home, "old-venv")
        os.makedirs(venv)
        proc = subprocess.run(["docker", "run", "--rm", "-v", f"{self.dir}:/suite:ro", "-v", f"{venv}:/venv",
                               "-w", "/suite", "image", "sh", "-c", "python -m venv /venv && /venv/bin/pip install "
                               "--quiet --requirement /suite/requirements.txt"],
                              env=self.s.env(), capture_output=True, text=True)
        self.assertEqual(proc.returncode, 1)
        self.assertIn("Cannot update time stamp of directory 'src/synthlib.egg-info'", proc.stderr)
        self.assert_clone_frozen()

    def test_the_install_runs_on_a_staging_copy_and_the_check_on_the_frozen_clone(self):
        rc, out = self.prepare()
        self.assertEqual(rc, 0, out)
        self.assertIn("editable synthlib 1.0 /suite/libraries/synthlib: synthlib -> ", out)
        self.assert_clone_frozen()
        self.assert_no_staging_left()
        self.assertTrue(os.access(os.path.join(self.venv, "bin", "robot"), os.X_OK))
        with open(os.path.join(self.venv, "editable.json")) as fh:
            self.assertEqual(json.load(fh), ["/suite/libraries/synthlib"])
        install, check = self.s.docker_runs()
        stage = self.mounts(install)["/suite"].split(":")[0]
        self.assertEqual(self.mounts(install)["/suite"], f"{stage}:/suite")
        self.assertTrue(os.path.basename(os.path.dirname(stage)).startswith(".prepare-v1.8.1."), stage)
        self.assertFalse(os.path.commonpath([stage, self.dir]) == self.dir, "staging must be outside the clone")
        self.assertNotIn(self.dir, " ".join(install))
        self.assertEqual(self.mounts(check)["/suite"], f"{self.dir}:/suite:ro")
        self.assertEqual(self.mounts(check)["/venv"], f"{os.path.dirname(stage)}/venv:/venv:ro")
        self.assertTrue(self.mounts(check)["/check/venv_check.py"].endswith("conformance/venv_check.py:"
                                                                            "/check/venv_check.py:ro"))
        self.assertIn("venv_check.py 1 /suite", check[-1])

    def test_an_environment_that_resolves_outside_the_clone_is_not_installed(self):
        rc, out = self.prepare(FAKE_EDITABLE_AT="/stage/libraries/synthlib")
        self.assertEqual(rc, 3, out)
        self.assertIn("does not resolve its editable packages", out)
        self.assertIn("it was not installed", out)
        self.assertFalse(os.path.exists(self.venv))
        self.assert_clone_frozen()
        self.assert_no_staging_left()

    def test_a_failed_install_leaves_no_environment_and_no_staging(self):
        rc, out = self.prepare(FAKE_PIP_FAIL="1")
        self.assertNotEqual(rc, 0, out)
        self.assertIn("synthetic failure", out)
        self.assertFalse(os.path.exists(self.venv))
        self.assertEqual(len(self.s.docker_runs()), 1)
        self.assert_clone_frozen()
        self.assert_no_staging_left()

    def test_an_incomplete_environment_is_refused_and_left_as_it_is(self):
        os.makedirs(os.path.join(self.venv, "lib"))
        with open(os.path.join(self.venv, "pyvenv.cfg"), "w") as fh:
            fh.write("home = /usr/local/bin\n")
        venv_before = snapshot(self.venv)
        rc, out = self.prepare()
        self.assertEqual(rc, 3, out)
        self.assertIn("exists without bin/robot", out)
        self.assertEqual(snapshot(self.venv), venv_before)
        self.assertEqual(self.s.docker_runs(), [])
        self.assert_clone_frozen()
        self.assert_no_staging_left()

    def test_an_existing_environment_is_not_reinstalled_but_is_still_checked(self):
        self.assertEqual(self.prepare()[0], 0)
        rc, out = self.prepare()
        self.assertEqual(rc, 0, out)
        (check,) = self.s.docker_runs()
        self.assertEqual(self.mounts(check)["/venv"], f"{self.venv}:/venv:ro")
        self.assert_clone_frozen()
        self.assert_no_staging_left()
        with open(os.path.join(self.venv, "editable.json"), "w") as fh:
            json.dump(["/elsewhere/synthlib"], fh)
        rc, out = self.prepare()
        self.assertEqual(rc, 3, out)
        self.assertIn("does not resolve its editable packages", out)


class Dist:
    def __init__(self, name, files):
        self.metadata, self.version, self.files = {"Name": name}, "1.0", files

    def read_text(self, name):
        return self.files.get(name)


class VenvCheck(unittest.TestCase):
    """venv_check.check against real imports of synthetic packages placed on sys.path."""

    def setUp(self):
        self.tmp = os.path.realpath(tempfile.mkdtemp(prefix="venv-check-"))
        self.root = os.path.join(self.tmp, "suite")
        self.name = "synth_" + uuid.uuid4().hex[:12]
        self.project = self.package(self.root)
        self.path = list(sys.path)

    def tearDown(self):
        sys.path[:] = self.path
        for key in [k for k in sys.modules if k.startswith(self.name)]:
            del sys.modules[key]
        importlib.invalidate_caches()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def package(self, base):
        project = os.path.join(base, "libraries", "lib")
        os.makedirs(os.path.join(project, "src", self.name))
        with open(os.path.join(project, "src", self.name, "__init__.py"), "w") as fh:
            fh.write("VALUE = 1\n")
        return project

    def dist(self, location, top=True):
        files = {"direct_url.json": json.dumps({"url": "file://" + location, "dir_info": {"editable": True}})}
        if top:
            files["top_level.txt"] = self.name + "\n"
        return Dist("lib", files)

    def regular(self):
        return Dist("plain", {"direct_url.json": json.dumps({"url": "https://example.invalid/p.whl"})})

    def test_a_package_imported_from_its_project_under_the_root_passes(self):
        sys.path.insert(0, os.path.join(self.project, "src"))
        lines, problems = venv_check.check([self.dist(self.project), self.regular(), Dist("bare", {})], 1, self.root)
        self.assertEqual(problems, [])
        (line,) = lines
        self.assertIn(f"{self.name} -> {self.project}/src/{self.name}/__init__.py", line)

    def test_a_copy_earlier_on_the_path_is_caught(self):
        shadow = self.package(os.path.join(self.tmp, "stage"))
        sys.path[:0] = [os.path.join(shadow, "src"), os.path.join(self.project, "src")]
        lines, problems = venv_check.check([self.dist(self.project)], 1, self.root)
        self.assertEqual(lines, [])
        self.assertIn(f"resolves to {shadow}/src/{self.name}/__init__.py, outside {self.project}", problems[0])

    def test_a_project_outside_the_root_or_missing_is_caught(self):
        outside = self.package(os.path.join(self.tmp, "stage"))
        for location in [outside, os.path.join(self.root, "libraries", "gone")]:
            lines, problems = venv_check.check([self.dist(location)], 1, self.root)
            self.assertEqual((lines, len(problems)), ([], 1), location)
            self.assertIn("is not a directory under", problems[0])

    def test_an_import_that_fails_or_names_nothing_is_caught(self):
        lines, problems = venv_check.check([self.dist(self.project)], 1, self.root)  # not on sys.path
        self.assertIn(f"import {self.name} failed: ModuleNotFoundError", problems[0])
        lines, problems = venv_check.check([self.dist(self.project, top=False)], 1, self.root)
        self.assertIn("no top_level.txt", problems[0])

    def test_the_count_must_match_the_requirements(self):
        sys.path.insert(0, os.path.join(self.project, "src"))
        self.assertEqual(venv_check.check([self.dist(self.project)], 2, self.root)[1],
                         ["1 editable distributions installed, requirements name 2"])
        self.assertEqual(venv_check.check([self.regular()], 0, self.root), ([], []))

    def test_usage(self):
        self.assertEqual(venv_check.main(["venv_check.py"]), 2)
        self.assertEqual(venv_check.main(["venv_check.py", "x"]), 2)


if __name__ == "__main__":
    unittest.main(verbosity=2)
