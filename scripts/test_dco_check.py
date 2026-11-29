#!/usr/bin/env python3
"""Tests of scripts/dco_check.py against throwaway git repositories."""

import os
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import dco_check  # noqa: E402

AUTHOR = ("Ada Example", "ada@example.com")


class DcoCheck(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = self.tmp.name
        self.git("init", "-q", "-b", "main")
        self.base = self.commit("base\n\nSigned-off-by: Ada Example <ada@example.com>\n")

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *args, author=AUTHOR):
        env = dict(os.environ, GIT_AUTHOR_NAME=author[0], GIT_AUTHOR_EMAIL=author[1],
                   GIT_COMMITTER_NAME=author[0], GIT_COMMITTER_EMAIL=author[1],
                   GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        return subprocess.run(["git", "-C", self.repo, *args], capture_output=True, check=True, text=True,
                              env=env).stdout.strip()

    def commit(self, message, author=AUTHOR):
        self.git("commit", "-q", "--allow-empty", "-m", message, author=author)
        return self.git("rev-parse", "HEAD")

    def test_a_signed_off_commit_passes(self):
        head = self.commit("change\n\nSigned-off-by: Ada Example <ada@example.com>\n")
        self.assertEqual(dco_check.check(self.repo, self.base, head), [])

    def test_a_commit_without_sign_off_fails(self):
        head = self.commit("change without sign-off\n")
        problems = dco_check.check(self.repo, self.base, head)
        self.assertEqual(len(problems), 1)
        self.assertIn("no Signed-off-by line", problems[0])

    def test_the_sign_off_must_match_the_author_email(self):
        head = self.commit("change\n\nSigned-off-by: Someone Else <else@example.com>\n")
        problems = dco_check.check(self.repo, self.base, head)
        self.assertEqual(len(problems), 1)
        self.assertIn("author email ada@example.com", problems[0])

    def test_the_email_match_ignores_case(self):
        head = self.commit("change\n\nSigned-off-by: Ada Example <Ada@Example.COM>\n")
        self.assertEqual(dco_check.check(self.repo, self.base, head), [])

    def test_a_sign_off_in_the_middle_of_a_line_does_not_count(self):
        head = self.commit("change mentions Signed-off-by: Ada Example <ada@example.com> inline\n")
        self.assertEqual(len(dco_check.check(self.repo, self.base, head)), 1)

    def test_every_commit_is_checked_and_only_bad_ones_are_reported(self):
        self.commit("one\n\nSigned-off-by: Ada Example <ada@example.com>\n")
        self.commit("two, unsigned\n")
        head = self.commit("three\n\nSigned-off-by: Ada Example <ada@example.com>\n")
        problems = dco_check.check(self.repo, self.base, head)
        self.assertEqual(len(problems), 1)
        self.assertIn("two, unsigned", problems[0])

    def test_merge_commits_are_skipped(self):
        self.git("checkout", "-q", "-b", "side")
        self.commit("side\n\nSigned-off-by: Ada Example <ada@example.com>\n")
        self.git("checkout", "-q", "main")
        self.commit("main\n\nSigned-off-by: Ada Example <ada@example.com>\n")
        self.git("merge", "-q", "--no-ff", "--no-edit", "side")
        head = self.git("rev-parse", "HEAD")
        self.assertEqual(dco_check.check(self.repo, self.base, head), [])

    def test_an_empty_range_passes(self):
        self.assertEqual(dco_check.check(self.repo, self.base, self.base), [])


if __name__ == "__main__":
    unittest.main()
