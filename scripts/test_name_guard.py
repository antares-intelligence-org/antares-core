"""Tests for scripts/name_guard.py. The retired name is assembled at run time, so this file does
not contain it and needs no allow-list entry."""

import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import name_guard  # noqa: E402

OLD = "Antares" + "-" + "LD"


class NameGuard(unittest.TestCase):
    def tree(self, files, allow=None):
        root = tempfile.mkdtemp()
        self.addCleanup(lambda: __import__("shutil").rmtree(root))
        for rel, text in files.items():
            path = os.path.join(root, rel)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="utf-8") as fh:
                fh.write(text)
        if allow is not None:
            path = os.path.join(root, name_guard.ALLOW_FILE)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="utf-8") as fh:
                fh.write(allow)
        return root

    def test_a_clean_tree_passes(self):
        root = self.tree({"README.md": "Antares Core and JSON-LD.\nANTARES_JSONLD_CONCURRENCY\n"})
        self.assertEqual(name_guard.check(root), [])

    def test_every_spelling_of_the_retired_name_is_found(self):
        for spelling in (OLD, OLD.lower(), OLD.upper(), "antares" + "_ld", "Antares" + " LD", "antares" + "ld",
                         "ANTARES" + "_LD_CONCURRENCY", "Antares" + "‑" + "LD"):
            with self.subTest(spelling=spelling):
                root = self.tree({"src/a.rs": f"x\n{spelling}\n"})
                self.assertEqual(len(name_guard.check(root)), 1)

    def test_a_path_with_the_retired_name_fails(self):
        root = self.tree({"bin/" + OLD.lower() + ".sh": "clean\n"})
        self.assertTrue(any("path itself" in p for p in name_guard.check(root)))

    def test_an_allowed_file_must_have_exactly_its_count(self):
        files = {"docs/adr/0039.md": f"{OLD}\nand {OLD}\n"}
        self.assertEqual(name_guard.check(self.tree(files, "docs/adr/0039.md 2\n")), [])
        self.assertEqual(len(name_guard.check(self.tree(files, "docs/adr/0039.md 1\n"))), 1)
        self.assertEqual(len(name_guard.check(self.tree(files, "docs/adr/0039.md 3\n"))), 1)

    def test_a_stale_allow_list_entry_fails(self):
        root = self.tree({"README.md": "clean\n"}, "docs/gone.md 1\n")
        self.assertTrue(any("not in the tree" in p for p in name_guard.check(root)))

    def test_the_guard_finds_nothing_in_its_own_source(self):
        with open(name_guard.__file__, "rb") as fh:
            self.assertEqual(name_guard.matching_lines(fh.read()), [])


if __name__ == "__main__":
    unittest.main()
