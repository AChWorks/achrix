# SPDX-License-Identifier: MPL-2.0
"""Provider-bound fresh proof reuse and actual effective-tree invalidation."""
import copy
import json
import os
import pathlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from validation_reuse import (MARKER, REPO, WORKFLOW, RECORD_STEP, logged_identity,
                              same_pr, prior_proof, pr_context, reusable, unchanged_proofs)
from validation_scope import FULL, proofs

BASE, SOURCE, HEAD, TREE, MERGE = [c * 40 for c in "abcde"]
IMAGE = ["ubuntu24", "20261122.23.1"]
DB = "2026-11-24T15:56:00Z"
FRESH = {"backend:core", "backend:media", "browser:notes", "routing_tests"}


class ReuseTests(unittest.TestCase):
    def setUp(self):
        self.record = dict(base=BASE, head=HEAD, checkout=MERGE, tree=TREE,
                           pr=143, run_id=12, attempt=2, image=IMAGE,
                           vulnerability_db=DB, fresh=sorted(FRESH))
        self.run = dict(id=12, run_attempt=2, head_sha=HEAD, event="pull_request",
                        path=WORKFLOW, status="completed", conclusion="success",
                        head_branch="feature", head_repository={"full_name": REPO},
                        pull_requests=[dict(number=143, base={"ref": "main", "sha": BASE},
                                            head={"ref": "feature", "sha": HEAD})])
        self.job = dict(id=13, name="baseline", run_id=12, head_sha=HEAD,
                        status="completed", conclusion="success",
                        steps=[dict(name=name, conclusion="success") for name in (
                            RECORD_STEP, "Run the selected validation",
                            "Run the existing HTTPS browser proof",
                            "Validate changed routing and shell entry points")])
        self.merge = dict(sha=MERGE, tree={"sha": TREE},
                          parents=[{"sha": BASE}, {"sha": HEAD}])
        self.extra_log = ""
        self.scan_log = "2026-12-02T00:00:00.123Z DB updated: 2026-11-24 15:56:00 +0000 UTC\n"

    def api(self, path, *, raw=False):
        if "/workflows/" in path:
            return {"workflow_runs": [self.run]}
        if "/attempts/" in path:
            self.assertIn("/attempts/2/jobs", path)
            return {"jobs": [self.job]}
        if path.endswith("/logs"):
            self.assertTrue(raw)
            return self.scan_log + "2026-12-02T00:00:00.123Z " + MARKER + json.dumps(self.record) + "\n" + self.extra_log
        if path.startswith("/git/commits/"):
            return self.merge
        raise AssertionError(path)

    def result(self, image=IMAGE, db=DB):
        with patch("validation_reuse.api", side_effect=self.api):
            return prior_proof(self.run, BASE, 143, image, db)

    def test_exact_fresh_proof_and_dynamic_environment(self):
        self.assertEqual(self.result(), (MERGE, TREE, FRESH))
        self.assertEqual(self.result(db="2026-12-02T00:00:00Z"),
                         (MERGE, TREE, {"browser:notes", "routing_tests"}))
        self.assertEqual(self.result(db=""), (MERGE, TREE, {"browser:notes", "routing_tests"}))
        self.assertIsNone(self.result(image=["ubuntu24", "different"]))
        self.assertIsNone(self.result(image=[]))
        self.scan_log = ""
        self.assertEqual(self.result(), (MERGE, TREE, {"browser:notes", "routing_tests"}))

    def test_reject_record_identity_mismatch(self):
        for name, value in (("base", "f"*40), ("head", "f"*40), ("pr", 8),
                            ("run_id", 8), ("attempt", 1), ("image", [])):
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

    def test_provider_pr_association_must_match(self):
        self.assertTrue(same_pr(self.run, 143, "feature"))
        for name, value in (("head_repository", {"full_name": "other/repo"}),
                            ("head_branch", "other"), ("conclusion", "failure"),
                            ("path", ".github/workflows/other.yml"), ("pull_requests", [])):
            with self.subTest(name=name):
                original = copy.deepcopy(self.run)
                self.run[name] = value
                self.assertFalse(same_pr(self.run, 143, "feature"))
                self.run = original
        self.assertFalse(same_pr(self.run, 144, "feature"))
        # GitHub projects current PR SHAs onto old run associations.
        self.run["pull_requests"][0]["head"]["sha"] = SOURCE
        self.run["pull_requests"][0]["base"]["sha"] = SOURCE
        self.assertTrue(same_pr(self.run, 143, "feature"))
        self.assertEqual(self.result(), (MERGE, TREE, FRESH))
        self.record["base"] = SOURCE
        self.assertIsNone(self.result())

    def test_deleted_branch_association_requires_verified_merged_head(self):
        self.run["pull_requests"] = []
        self.assertFalse(same_pr(self.run, 143, "feature"))
        self.assertFalse(same_pr(self.run, 143, "feature", {SOURCE}))
        self.assertTrue(same_pr(self.run, 143, "feature", {HEAD}))
        self.run["head_repository"] = {"full_name": "other/repo"}
        self.assertFalse(same_pr(self.run, 143, "feature", {HEAD}))
        self.run["head_repository"] = {"full_name": REPO}
        self.run["pull_requests"] = [{"number": 144, "base": {"ref": "main"},
                                      "head": {"ref": "feature"}}]
        self.assertFalse(same_pr(self.run, 143, "feature", {HEAD}))
        del self.run["pull_requests"]
        self.assertFalse(same_pr(self.run, 143, "feature", {HEAD}))

    def test_main_context_binds_provider_merge_base_repo_and_source_head(self):
        pr = dict(number=143, merged_at="2026-12-02T00:00:00Z",
                  merge_commit_sha=MERGE,
                  base={"ref": "main", "sha": BASE, "repo": {"full_name": REPO}},
                  head={"ref": "feature", "sha": HEAD, "repo": {"full_name": REPO}})
        with patch.dict(os.environ, {"GITHUB_REPOSITORY": REPO,
                                    "GITHUB_EVENT_NAME": "push",
                                    "GITHUB_REF": "refs/heads/main"}), \
             patch("validation_reuse.git", side_effect=lambda *args: MERGE if args[-1] == "HEAD" else BASE), \
             patch("validation_reuse.api", return_value=[pr]) as provider:
            self.assertEqual(pr_context(BASE, MERGE), (143, "feature", HEAD))
            provider.assert_called_with(f"/commits/{MERGE}/pulls?per_page=100")
            for section, field, wrong in (
                ("base", "sha", SOURCE), ("base", "ref", "other"),
                ("base", "repo", {"full_name": "other/repo"}),
                ("head", "sha", ""), ("head", "repo", {"full_name": "other/repo"}),
            ):
                with self.subTest(section=section, field=field):
                    original = pr[section][field]
                    pr[section][field] = wrong
                    self.assertIsNone(pr_context(BASE, MERGE))
                    pr[section][field] = original
            provider.return_value = [pr, pr]
            self.assertIsNone(pr_context(BASE, MERGE))

    def test_post_merge_reuses_exact_and_prior_heads_only_with_membership(self):
        self.run["pull_requests"] = []
        needed = FRESH
        def provider(path, **kwargs):
            if path.startswith("/pulls/143/commits"):
                return [{"sha": SOURCE}, {"sha": HEAD}]
            return self.api(path, **kwargs)
        with patch("validation_reuse.pr_context", return_value=(143, "feature", HEAD)), \
             patch("validation_reuse.api", side_effect=provider) as api, \
             patch("validation_reuse.unchanged_proofs", return_value=proofs(FULL)):
            self.assertEqual(reusable(BASE, MERGE, needed, IMAGE, DB), {name: 12 for name in needed})
            self.assertFalse(any("/pulls/143/commits" in call.args[0] for call in api.call_args_list))
        with patch("validation_reuse.pr_context", return_value=(143, "feature", SOURCE)), \
             patch("validation_reuse.api", side_effect=provider), \
             patch("validation_reuse.unchanged_proofs", return_value=proofs(FULL)):
            self.assertEqual(reusable(BASE, MERGE, needed, IMAGE, DB), {name: 12 for name in needed})
        def unrelated(path, **kwargs):
            if path.startswith("/pulls/143/commits"):
                return [{"sha": SOURCE}]
            return self.api(path, **kwargs)
        with patch("validation_reuse.pr_context", return_value=(143, "feature", SOURCE)), \
             patch("validation_reuse.api", side_effect=unrelated), \
             patch("validation_reuse.unchanged_proofs", return_value=proofs(FULL)):
            self.assertEqual(reusable(BASE, MERGE, needed, IMAGE, DB), {})
        with patch("validation_reuse.pr_context", return_value=(143, "feature", None)), \
             patch("validation_reuse.api", side_effect=provider), \
             patch("validation_reuse.unchanged_proofs", return_value=proofs(FULL)):
            self.assertEqual(reusable(BASE, SOURCE, needed, IMAGE, DB), {})

    def test_reject_unsuccessful_or_missing_step_and_unknown_proofs(self):
        self.job["conclusion"] = "failure"
        self.assertIsNone(self.result())
        self.job["conclusion"] = "success"
        self.job["steps"][0]["conclusion"] = "skipped"
        self.assertIsNone(self.result())
        self.job["steps"][0]["conclusion"] = "success"
        self.job["steps"][1]["conclusion"] = "skipped"
        self.assertEqual(self.result(), (MERGE, TREE, set()))
        self.job["steps"][1]["conclusion"] = "success"
        self.record["fresh"] = ["backend:unknown"]
        self.assertEqual(self.result(), (MERGE, TREE, set()))

    def test_reject_duplicate_echoed_or_missing_marker(self):
        self.extra_log = "2026-12-02T00:00:01Z " + MARKER + json.dumps(self.record)
        self.assertIsNone(self.result())
        self.assertIsNone(logged_identity("2026-12-02T00:00:00Z echo " + MARKER + "{}"))
        self.assertIsNone(logged_identity(""))

    def test_reuse_only_intersection_of_fresh_unaffected_and_required(self):
        needed = {"backend:core", "backend:media", "browser:oauth", "routing_tests"}
        with patch("validation_reuse.pr_context", return_value=(143, "feature", None)), \
             patch("validation_reuse.api", side_effect=self.api), \
             patch("validation_reuse.unchanged_proofs", return_value={"backend:media", "routing_tests", "browser:oauth"}):
            self.assertEqual(reusable(BASE, SOURCE, needed, IMAGE, DB),
                             {"backend:media": 12, "routing_tests": 12})
        with patch("validation_reuse.pr_context", return_value=None):
            self.assertEqual(reusable(BASE, SOURCE, needed, IMAGE, DB), {})

    def test_reuse_only_fresh_not_inherited_record(self):
        self.record["fresh"] = ["routing_tests"]
        self.record["reused"] = ["backend:core"]
        self.assertEqual(self.result(), (MERGE, TREE, {"routing_tests"}))


class TreeTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="achrix-reuse-tree-")
        self.addCleanup(directory.cleanup)
        self.root = pathlib.Path(directory.name)
        self.git("init", "-q")
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.write("README.md", "before\n")
        self.write("media/media.go", "package media\nfunc f() int {return 1}\n")
        self.write("achrix_test.go", "package achrix\n")
        self.commit()
        self.previous = self.git("rev-parse", "HEAD")
        self.tree = self.git("rev-parse", "HEAD^{tree}")

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.root), *args],
                                       text=True, stderr=subprocess.PIPE).strip()

    def write(self, path, text):
        p = self.root / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "Fixture")

    def remaining(self):
        from validation_scope import select
        with patch("validation_reuse.git", side_effect=self.git), \
             patch("validation_reuse.select", side_effect=lambda base, **kw: select(base, self.root, **kw)):
            return unchanged_proofs(self.previous, self.tree)

    def test_exact_and_document_delta_keep_prior_proofs(self):
        self.assertEqual(self.remaining(), proofs(FULL))
        self.write("README.md", "new prose only\n")
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL))

    def test_runtime_delta_invalidates_owning_and_consumer_proofs(self):
        self.write("media/media.go", "package media\nfunc f() int {return 2}\n")
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL) - {
            "backend:media", "backend:consumer", "backend:notes-unit", "browser:notes"})

    def test_embedded_data_deltas_invalidate_owning_and_consumer_proofs(self):
        path = "admin/assets/example_test.go"
        original = "package asset\n// Ordinary explanation.\n"
        affected = {"backend:admin", "backend:consumer", "backend:notes-unit", "browser:notes"}
        self.write(path, original)
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL) - affected)
        self.previous = self.git("rev-parse", "HEAD")
        self.tree = self.git("rev-parse", "HEAD^{tree}")
        self.write(path, original.replace("Ordinary", "Clarified"))
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL) - affected)
        self.previous = self.git("rev-parse", "HEAD")
        self.tree = self.git("rev-parse", "HEAD^{tree}")
        (self.root / path).unlink()
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL) - affected)

    def test_invalid_comment_bom_invalidates_prior_proofs(self):
        path = "admin/admin.go"
        original = "package admin\n// Ordinary explanation.\nfunc f() {}\n"
        self.write(path, original)
        self.commit()
        self.previous = self.git("rev-parse", "HEAD")
        self.tree = self.git("rev-parse", "HEAD^{tree}")
        self.write(path, original.replace("Ordinary", "Clarified"))
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL))
        self.write(path, original.replace("explanation", "\ufeffexplanation"))
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL) - {
            "backend:admin", "backend:consumer", "backend:notes-unit", "browser:notes"})

    def test_planner_delta_invalidates_only_routing(self):
        self.write("scripts/validation_reuse.py", "changed\n")
        self.write("scripts/validation_scope.py", "changed\n")
        self.commit()
        self.assertEqual(self.remaining(), proofs(FULL) - {"routing_tests"})

    def test_shared_delta_invalidates_every_proof(self):
        self.write("scripts/validate.sh", "changed\n")
        self.commit()
        self.assertEqual(self.remaining(), set())


if __name__ == "__main__":
    unittest.main()
