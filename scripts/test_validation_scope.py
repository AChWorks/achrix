# SPDX-License-Identifier: MPL-2.0
"""Regression tests for proof selection against real effective Git trees."""
import pathlib
import subprocess
import tempfile
import unittest

from validation_scope import FULL, Selection, classify, select, DOCUMENTS, COMPONENTS, from_proofs, proofs


def choice(scope="docs", browser="none", postgres=False, routing=False,
           quality=False, packaging=False, metadata=False):
    return Selection(scope, browser, postgres, routing, quality, packaging, metadata)


class SelectionTests(unittest.TestCase):
    def test_all_current_prose_skips_all_tests(self):
        for path in sorted(DOCUMENTS | {"docs/architecture/new.md"}):
            for status in ("A", "M", "D"):
                with self.subTest(path=path, status=status):
                    self.assertEqual(classify([(status, path)]), choice())

    def test_component_and_pinned_consumer_ownership(self):
        for directory, name in COMPONENTS.items():
            for path in ("new.go", "go.mod", "go.sum", "assets/app.js", "migrations/new.sql"):
                with self.subTest(directory=directory, path=path):
                    if name == "oauth":
                        expected = choice("oauth", "oauth", True)
                    else:
                        expected = choice(",".join(sorted({name, "consumer", "notes-unit"})),
                                          "none" if name in {"bridge", "installation", "multisite"} else "notes",
                                          True)
                    self.assertEqual(classify([("M", directory + "/" + path)]), expected)
            expected = choice(name, "oauth" if name == "oauth" else "none",
                              name in {"audit", "identity", "media", "oauth"})
            self.assertEqual(classify([("M", directory + "/nested/test_test.go")]), expected)
        for path in ("achrix.go", "go.mod"):
            self.assertEqual(classify([("M", path)]), choice("consumer,core,notes-unit", "notes", True))
        for path in ("diagnostics_test.go", "new_bench_test.go"):
            self.assertEqual(classify([("M", path)]), choice("core"))

    def test_fixture_ownership_and_unit_only_profile(self):
        for path in ("go.mod", "go.sum"):
            self.assertEqual(classify([("M", "fixtures/notes/" + path)]),
                             choice("consumer,notes-unit", "notes", True))
        self.assertEqual(classify([("M", "media/testdata/sample.png")]), choice("media", postgres=True))
        self.assertEqual(classify([("M", "fixtures/notes/media_test.go")]),
                         choice("consumer", "notes", True))
        self.assertEqual(classify([("M", "fixtures/notes/internal/domain/note.go")]),
                         choice("consumer,notes-unit", postgres=True))
        self.assertEqual(classify([("M", "fixtures/notes/internal/domain/note_test.go")]),
                         choice("notes-unit"))
        self.assertEqual(classify([("M", "oauth/restore_integration_test.go")]),
                         choice("oauth", postgres=True))
        self.assertEqual(classify([("M", "oauth/test_database_test.go")]),
                         choice("oauth", "oauth", True))
        self.assertEqual(classify([("M", "media/media.go"), ("M", "fixtures/notes/go.mod")]),
                         choice("consumer,media,notes-unit", "notes", True))

    def test_mixed_changes_union_all_relevant_profiles(self):
        self.assertEqual(classify([("M", "media/media.go"), ("D", "bridge/old.go"),
                                   ("M", "oauth/storage.go"), ("A", "README.md"),
                                   ("M", "scripts/admin_browser.cjs")]),
                         choice("bridge,consumer,media,notes-unit,oauth", "all", True))
        self.assertEqual(classify([("M", "scripts/oauth_metadata_probe.py"),
                                   ("M", "scripts/prepare_release.py")]),
                         choice(packaging=True, metadata=True))

    def test_proof_projection_roundtrip(self):
        self.assertEqual(from_proofs(proofs(FULL)), FULL)
        self.assertEqual(from_proofs(set()), choice())
        subset = {"backend:core", "backend:notes-unit", "browser:oauth", "metadata_tests"}
        self.assertEqual(proofs(from_proofs(subset)), subset)

    def test_independent_tooling_profiles(self):
        for path, expected in (
            ("scripts/oauth_metadata_probe.py", choice(metadata=True)),
            ("scripts/test_oauth_metadata_probe.py", choice(metadata=True)),
            ("scripts/prepare_release.py", choice(packaging=True)),
            (".github/workflows/release.yml", choice(packaging=True)),
            ("scripts/test_module_packaging.py", choice(packaging=True)),
            ("scripts/test_go_quality.py", choice(quality=True)),
            ("scripts/validation_scope.py", choice(routing=True)),
            ("scripts/validation_reuse.py", choice(routing=True)),
            ("scripts/test_validation_scope.py", choice(routing=True)),
            ("scripts/test_validation_diagnostics.py", choice(routing=True)),
            ("scripts/admin_browser.cjs", choice(browser="notes", postgres=True)),
            ("scripts/oauth_browser.cjs", choice(browser="oauth", postgres=True)),
            ("fixtures/browser-tools/package-lock.json", choice(browser="all", postgres=True)),
        ):
            with self.subTest(path=path):
                self.assertEqual(classify([("M", path)]), expected)

    def test_shared_inputs_and_unknown_paths_fall_back(self):
        for path in ("modules.json", ".github/workflows/baseline.yml", "scripts/validate.sh",
                     "scripts/modules.py", "scripts/setup-quality-tools.sh",
                     "scripts/verify_consumer.py",
                     "scripts/validation_diagnostics.py", "scripts/validate-admin-browser.sh",
                     "new-module/README.md", "new-module/go.mod", "go.work", "new-input",
                     "media/child/go.mod", "media/go.work", "docs/guide.md\nachrix.go"):
            self.assertEqual(classify([("M", path)]), FULL, path)
        for status in ("T", "U", "R100", "X", ""):
            self.assertEqual(classify([(status, "README.md")]), FULL)
        self.assertEqual(classify([]), choice())
        self.assertEqual(classify([("M", "README.md")], False), FULL)


class GitSelectionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="achrix-scope-")
        self.addCleanup(temp.cleanup)
        self.root = pathlib.Path(temp.name)
        self.git("init", "-q")
        self.git("config", "user.name", "Validation fixture")
        self.git("config", "user.email", "validation@example.invalid")
        for name in ("README.md", "achrix.go", "media/README.md", "media/media.go"):
            self.write(name, "baseline\n")
        self.commit()
        self.base = self.git("rev-parse", "HEAD").strip()

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.root), *args],
                                       text=True, stderr=subprocess.PIPE)

    def write(self, name, text="changed\n"):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "Fixture change")

    def test_prose_including_markdown_trailing_spaces(self):
        self.write("README.md", "markdown line break  \n")
        self.write("media/README.md")
        self.commit()
        self.assertEqual(select(self.base, self.root), choice())

    def test_complete_diff_keeps_earlier_source_change_and_deletion(self):
        self.write("media/media.go")
        self.commit()
        self.write("README.md")
        (self.root / "achrix.go").unlink()
        self.commit()
        self.assertEqual(select(self.base, self.root), choice("consumer,core,media,notes-unit", "notes", True))

    def test_rename_runtime_to_document_keeps_old_owner(self):
        (self.root / "media/README.md").unlink()
        (self.root / "media/media.go").rename(self.root / "media/README.md")
        self.commit()
        self.assertEqual(select(self.base, self.root), choice("consumer,media,notes-unit", "notes", True))

    def test_symlink_added_changed_and_deleted_cannot_hide_as_prose(self):
        (self.root / "media/README.md").unlink()
        (self.root / "media/README.md").symlink_to("../achrix.go")
        self.commit()
        self.assertEqual(select(self.base, self.root), FULL)
        base = self.git("rev-parse", "HEAD").strip()
        (self.root / "media/README.md").unlink()
        self.commit()
        self.assertEqual(select(base, self.root), FULL)

    def test_invalid_missing_or_empty_diff_falls_back(self):
        for base in ("", "0" * 40, "f" * 40, "HEAD"):
            self.assertEqual(select(base, self.root), FULL)
        self.assertEqual(select(self.base, self.root), choice())

    def test_real_go_comment_and_catalog_copy_select_no_runtime(self):
        import json
        catalog = {"schema": 1, "locale": "en", "name": "English", "direction": "ltr",
                   "domain": "admin", "messages": {"save": {"other": "Save"}}}
        self.write("achrix.go", "package achrix\n// Earlier prose.\nfunc f() {}\n")
        self.write("admin/locales/en.json", json.dumps(catalog))
        self.commit()
        base = self.git("rev-parse", "HEAD").strip()
        self.write("achrix.go", "package achrix\n// Clarified prose.\nfunc f() {}\n")
        catalog["messages"]["save"]["other"] = "Save changes"
        self.write("admin/locales/en.json", json.dumps(catalog))
        self.commit()
        self.assertEqual(select(base, self.root), choice())
        self.write("achrix.go", "package achrix\n// Clarified prose.\nfunc f() { panic(1) }\n")
        self.commit()
        self.assertEqual(select(base, self.root), choice("consumer,core,notes-unit", "notes", True))

    def test_regular_mode_change_is_not_prose(self):
        (self.root / "README.md").chmod(0o755)
        self.commit()
        self.assertEqual(select(self.base, self.root), FULL)

    def test_literal_path_and_runtime_whitespace_failure(self):
        self.write("media/[name].go")
        self.commit()
        self.assertEqual(select(self.base, self.root), choice("consumer,media,notes-unit", "notes", True))
        self.write("achrix.go", "trailing whitespace \n")
        self.commit()
        with self.assertRaises(subprocess.CalledProcessError):
            select(self.base, self.root)


if __name__ == "__main__":
    unittest.main()
