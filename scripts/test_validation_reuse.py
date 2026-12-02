# SPDX-License-Identifier: MPL-2.0
"""Exact-tree PR proof reuse; never trust a success status alone."""
import copy
import json
import unittest
from unittest.mock import patch

from validation_reuse import MARKER, REPO, WORKFLOW, logged_identity, reusable_run
from validation_scope import Selection

BASE, SOURCE, HEAD, TREE, MERGE = [c * 40 for c in "abcde"]
SELECTED = Selection("media", "none", True, False, False, False, False)


class ReuseTests(unittest.TestCase):
    def setUp(self):
        self.record = dict(base=BASE, head=HEAD, checkout=MERGE, tree=TREE,
                           run_id=12, attempt=2, selection=SELECTED._asdict())
        self.pr = dict(merge_commit_sha=SOURCE, merged_at="2026-12-02",
                       base={"ref": "main"}, head={"sha": HEAD, "repo": {"full_name": REPO}})
        self.run = dict(id=12, run_attempt=2, head_sha=HEAD, event="pull_request",
                        path=WORKFLOW, status="completed", conclusion="success",
                        head_repository={"full_name": REPO})
        self.job = dict(id=13, name="baseline", run_id=12, head_sha=HEAD,
                        status="completed", conclusion="success",
                        steps=[dict(name="Record completed PR proof identity", conclusion="success")])
        self.merge = dict(sha=MERGE, tree={"sha": TREE},
                          parents=[{"sha": BASE}, {"sha": HEAD}])
        self.parents = BASE
        self.extra_log = ""
        self.docs = False

    def api(self, path, *, raw=False):
        if path.startswith("/commits/"):
            return [self.pr]
        if "/workflows/" in path:
            return {"workflow_runs": [self.run]}
        if "/attempts/" in path:
            self.assertIn("/attempts/2/jobs", path)
            return {"jobs": [self.job]}
        if path.endswith("/logs"):
            self.assertTrue(raw)
            return "2026-12-02T00:00:00.123Z " + MARKER + json.dumps(self.record) + "\n" + self.extra_log
        if path.startswith("/git/commits/"):
            return self.merge
        raise AssertionError(path)

    def result(self):
        with patch("validation_reuse.git", side_effect=lambda *args: {
            "HEAD^": self.parents, "HEAD": SOURCE, "HEAD^{tree}": TREE}[args[-1]]), \
             patch("validation_reuse.api", side_effect=self.api), \
             patch("validation_reuse.select", return_value=Selection(
                 "docs", "none", False, False, False, False, False) if self.docs else SELECTED):
            return reusable_run(BASE, SOURCE)

    def test_exact_successful_effective_tree(self):
        self.assertEqual(self.result(), 12)

    def test_reject_record_mismatch(self):
        for name, value in (("base", "f"*40), ("head", "f"*40), ("tree", "f"*40),
                            ("run_id", 8), ("attempt", 1), ("selection", {})):
            with self.subTest(name=name):
                original = copy.deepcopy(self.record)
                self.record[name] = value
                self.assertIsNone(self.result())
                self.record = original

    def test_reject_wrong_commit_parents_tree_or_identity(self):
        for name, value in (("parents", [{"sha": HEAD}]), ("tree", {"sha": BASE}),
                            ("sha", HEAD)):
            with self.subTest(name=name):
                original = copy.deepcopy(self.merge)
                self.merge[name] = value
                self.assertIsNone(self.result())
                self.merge = original

    def test_reject_untrusted_pr_and_unsuccessful_job(self):
        self.pr["head"]["repo"]["full_name"] = "other/achrix"
        self.assertIsNone(self.result())
        self.pr["head"]["repo"]["full_name"] = REPO
        self.run["conclusion"] = "failure"
        self.assertIsNone(self.result())
        self.run["conclusion"] = "success"
        self.job["conclusion"] = "failure"
        self.assertIsNone(self.result())
        self.job["conclusion"] = "success"
        self.job["steps"][0]["conclusion"] = "skipped"
        self.assertIsNone(self.result())

    def test_reject_multicommit_push_and_no_need_for_docs(self):
        self.parents = "f"*40
        self.assertIsNone(self.result())
        self.parents = BASE
        self.docs = True
        self.assertIsNone(self.result())

    def test_reject_duplicate_or_echoed_marker(self):
        self.extra_log = "2026-12-02T00:00:01Z " + MARKER + json.dumps(self.record)
        self.assertIsNone(self.result())
        self.assertIsNone(logged_identity("2026-12-02T00:00:00Z echo " + MARKER + "{}"))
        self.assertIsNone(logged_identity(""))

    def test_missing_record_does_not_pass(self):
        self.record = {}
        self.assertIsNone(self.result())


if __name__ == "__main__":
    unittest.main()
