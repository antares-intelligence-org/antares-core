"""Tests for conformance/etsi_evidence.sh: it describes the suite clones the run used.

The script read the clones from a fixed ~/etsi-ngsi-ld, so evidence for a run prepared and run
with ETSI_WORK elsewhere (frozen clones) described other clones. Nothing real is run: a synthetic
HOME holds a finished run directory, a fake broker binary and the harness scripts; synthetic git
clones stand for the suites, a dirty one at the old fixed path and a clean one under ETSI_WORK;
a fake `docker` answers inspections. Git runs with no global or system configuration.
Run with: python3 -I conformance/test_evidence.py
"""
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
REAL_GIT = shutil.which("git")
SCRIPTS = ["etsi_final.sh", "run_lifecycle.sh", "launch_guard.py", "run_etsi.sh", "classify.py", "triage.json",
           "etsi_pins.sh", "prepare_etsi.sh", "suite_provenance.py", "venv_check.py", "etsi_evidence.sh"]

FAKE_DOCKER = r'''#!/bin/sh
case "$1 $2" in
  "image inspect") echo "sha256:synthetic [\"synthetic@sha256:00\"]" ;;
  *) : ;;
esac
'''


class Evidence(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.mkdtemp(prefix="evidence-")
        self.bin = os.path.join(self.home, "bin")
        os.makedirs(self.bin)
        with open(os.path.join(self.bin, "docker"), "w") as fh:
            fh.write(FAKE_DOCKER)
        os.chmod(os.path.join(self.bin, "docker"), 0o755)
        src = os.path.join(self.home, "antares-core", "src")
        os.makedirs(os.path.join(src, "conformance"))
        os.makedirs(os.path.join(src, "compare"))
        os.makedirs(os.path.join(src, "target", "release"))
        for name in SCRIPTS:
            shutil.copy(os.path.join(HERE, name), os.path.join(src, "conformance", name))
        shutil.copy(os.path.join(REPO, "compare", "docker-compose.scorpio.yml"), os.path.join(src, "compare"))
        with open(os.path.join(src, "target", "release", "antares-core"), "wb") as fh:
            fh.write(b"synthetic broker\n")
        self.run_dir = os.path.join(self.home, "antares-core", "results", "etsi-t1-final")
        os.makedirs(os.path.join(self.run_dir, "v1.8.1-antares"))
        for name, text in {"STATUS": "complete\n", "antares-v1.8.1-health.json": "{}\n",
                           "antares-develop-health.json": "{}\n", "v1.8.1-antares/output.xml": "<robot/>\n"}.items():
            with open(os.path.join(self.run_dir, name), "w") as fh:
                fh.write(text)
        self.archive = os.path.join(self.home, "source.tar")
        with open(self.archive, "wb") as fh:
            fh.write(b"synthetic archive\n")
        self.frozen = os.path.join(self.home, "frozen")
        self.heads = {s: self.clone(os.path.join(self.frozen, s), s, dirty=False) for s in ["v1.8.1", "develop"]}
        self.old = {s: self.clone(os.path.join(self.home, "etsi-ngsi-ld", s), s, dirty=True) for s in ["v1.8.1", "develop"]}

    def tearDown(self):
        shutil.rmtree(self.home, ignore_errors=True)

    def env(self, **extra):
        env = {"HOME": self.home, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
               "GIT_AUTHOR_NAME": "Synthetic", "GIT_AUTHOR_EMAIL": "s@example.invalid",
               "GIT_COMMITTER_NAME": "Synthetic", "GIT_COMMITTER_EMAIL": "s@example.invalid",
               "ETSI_SOURCE_ARCHIVE": self.archive, "PATH": f"{self.bin}:/usr/bin:/bin:/usr/sbin:/sbin"}
        env.update(extra)
        return env

    def git(self, d, *args):
        return subprocess.run([REAL_GIT, "-C", d, *args], env=self.env(), check=True, capture_output=True,
                              text=True).stdout.strip()

    def clone(self, d, suite, dirty):
        """A synthetic suite clone with data/, resources/ and TP/; the old one differs and is dirty."""
        for sub in ["data", "resources", "TP"]:
            os.makedirs(os.path.join(d, sub))
            with open(os.path.join(d, sub, "x.txt"), "w") as fh:
                fh.write(f"{suite} {sub} {'old' if dirty else 'frozen'}\n")
        self.git(d, "init", "--quiet")
        self.git(d, "add", "-A")
        self.git(d, "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", suite)
        if suite == "v1.8.1":
            self.git(d, "-c", "tag.gpgsign=false", "tag", "-a", "v1.8.1", "-m", "synthetic tag")
        if dirty:
            with open(os.path.join(d, "data", "x.txt"), "a") as fh:
                fh.write("local edit\n")
            with open(os.path.join(d, "left-behind.txt"), "w") as fh:
                fh.write("untracked\n")
        return self.git(d, "rev-parse", "HEAD")

    def evidence(self, **extra):
        script = os.path.join(self.home, "antares-core", "src", "conformance", "etsi_evidence.sh")
        proc = subprocess.run(["bash", script, "t1"], env=self.env(**extra), capture_output=True, text=True, timeout=60)
        path = os.path.join(self.run_dir, "evidence.txt")
        text = ""
        if os.path.exists(path):
            with open(path) as fh:
                text = fh.read()
        return proc.returncode, proc.stdout + proc.stderr, text

    def suites(self, text):
        return {m.group(1): (m.group(2), int(n)) for m, n in
                zip(re.finditer(r"^suite=(\S+) head=(\S+)", text, re.M),
                    re.findall(r"status_entries=\s*(\d+)", text))}

    def test_the_clones_under_etsi_work_are_described(self):
        rc, out, text = self.evidence(ETSI_WORK=self.frozen)
        self.assertEqual(rc, 0, out)
        self.assertIn(f"work={self.frozen}\n", text)
        self.assertEqual(self.suites(text), {s: (h, 0) for s, h in self.heads.items()})
        for head in self.old.values():
            self.assertNotIn(head, text)
        self.assertIn("conformance/venv_check.py", text)
        self.assertTrue(os.path.exists(os.path.join(self.run_dir, "SHA256SUMS")))

    def test_without_etsi_work_the_default_work_directory_is_described_and_named(self):
        rc, out, text = self.evidence()
        self.assertEqual(rc, 0, out)
        self.assertIn(f"work={self.home}/etsi-ngsi-ld\n", text)
        described = self.suites(text)
        self.assertEqual({s: h for s, (h, _) in described.items()}, self.old)
        self.assertTrue(all(n > 0 for _, n in described.values()), described)

    def test_existing_evidence_is_never_overwritten(self):
        for name in ["evidence.txt", "SHA256SUMS"]:
            path = os.path.join(self.run_dir, name)
            with open(path, "w") as fh:
                fh.write("recorded earlier\n")
            rc, out, _ = self.evidence(ETSI_WORK=self.frozen)
            self.assertEqual(rc, 3, out)
            self.assertIn("nothing was written", out)
            for kept in ["evidence.txt", "SHA256SUMS"]:
                p = os.path.join(self.run_dir, kept)
                if os.path.exists(p):
                    with open(p) as fh:
                        self.assertEqual(fh.read(), "recorded earlier\n", kept)
            os.remove(path)


if __name__ == "__main__":
    unittest.main(verbosity=2)
