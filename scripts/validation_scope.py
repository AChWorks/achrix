# SPDX-License-Identifier: MPL-2.0
"""Route complete effective Git diffs to independent, pinned proof owners."""
import re
import subprocess
import sys
from pathlib import PurePosixPath
from typing import NamedTuple

from modules import inventory

COMPONENTS = {m["directory"]: m["name"] for m in inventory() if m["directory"] != "."}
DATABASE = {"audit", "identity", "media", "oauth", "consumer"}
DOCUMENTS = {
    "README.md", "AGENTS.md", "CONTRIBUTING.md", "GOVERNANCE.md",
    "SECURITY.md", "TRADEMARKS.md", "THIRD_PARTY_NOTICES.md",
    "fixtures/notes/README.md", "fixtures/notes/THIRD_PARTY_NOTICES.md",
    "identity/README.md", "identity/admin/README.md", "identity/remote/README.md",
    "audit/README.md", "audit/remote/README.md", "admin/README.md",
    "media/README.md", "media/admin/README.md", "media/remote/README.md",
    "media/testdata/README.md", "installation/README.md", "multisite/README.md",
    "multisite/remote/README.md", "bridge/README.md", "oauth/README.md",
}
# Shared execution/inventory changes need end-to-end proof. Changes to the
# focused regression tests themselves do not require an unrelated Go suite.
SHARED = {
    ".github/workflows/baseline.yml", "scripts/validation_scope.py",
    "scripts/validate.sh", "scripts/validation_diagnostics.py",
    "scripts/setup-validation-postgres.sh", "scripts/setup-quality-tools.sh",
    "scripts/validation-go-version",
    "scripts/check-gofmt.sh", "scripts/modules.py", "modules.json",
    "scripts/validate-admin-browser.sh", "scripts/verify_consumer.py", "scripts/validation_reuse.py",
}
PACKAGING = {".github/workflows/release.yml", "scripts/prepare_release.py",
             "scripts/test_module_packaging.py"}
METADATA = {"scripts/oauth_metadata_probe.py", "scripts/test_oauth_metadata_probe.py"}
BROWSER = {"scripts/admin_browser.cjs": "notes", "scripts/oauth_browser.cjs": "oauth"}
# Existing backend-only tests do not supply browser fixture helpers.
# New/unknown tests conservatively select browser until ownership is clear.
OAUTH_BACKEND_TESTS = {
    "oauth/cimd_enrollment_test.go", "oauth/concurrency_integration_test.go",
    "oauth/enrolled_cimd_unit_test.go", "oauth/expiry_migration_test.go",
    "oauth/identity_bridge_test.go", "oauth/integration_test.go",
    "oauth/issuer_storage_isolation_test.go", "oauth/issuer_unit_test.go",
    "oauth/live_profile_integration_test.go", "oauth/prune_integration_test.go",
    "oauth/restore_integration_test.go", "oauth/revocation_integration_test.go",
    "oauth/sdk_boundary_integration_test.go", "oauth/slow_ingress_integration_test.go",
    "oauth/zitadel_adapter_test.go",
}
BROWSER_TOOLS = {"fixtures/browser-tools/package.json", "fixtures/browser-tools/package-lock.json"}


class Selection(NamedTuple):
    scope: str
    browser: str
    postgres: bool
    routing_tests: bool
    quality_tests: bool
    packaging_tests: bool
    metadata_tests: bool


FULL = Selection("full", "all", True, True, True, True, True)


def classify(changes, changed_files_are_regular=True):
    if not changes or not changed_files_are_regular:
        return FULL
    scopes, browsers = set(), set()
    routing = quality = packaging = metadata = False
    for status, path in changes:
        if status not in {"A", "M", "D"} or "\n" in path or "\r" in path:
            return FULL
        if path in DOCUMENTS or (path.startswith("docs/") and path.endswith(".md")):
            continue
        if path in SHARED:
            return FULL
        if path in PACKAGING:
            packaging = True
        elif path in METADATA:
            metadata = True
        elif path in {"scripts/test_validation_scope.py", "scripts/test_validation_diagnostics.py", "scripts/test_validation_reuse.py"}:
            routing = True
        elif path == "scripts/test_go_quality.py":
            quality = True
        elif path in BROWSER:
            browsers.add(BROWSER[path])
        elif path in BROWSER_TOOLS:
            browsers.update(("notes", "oauth"))
        elif path.startswith("fixtures/notes/"):
            # Notes consumes released/pseudo-versioned SDKs, not this checkout.
            # Its own inputs (including pins and shared test helpers) drive its
            # consumer and browser proofs, independently of the OAuth fixture.
            if PurePosixPath(path).name in {"go.mod", "go.work"} and path != "fixtures/notes/go.mod":
                return FULL
            scopes.add("consumer")
            if not path.startswith(("fixtures/notes/internal/", "fixtures/notes/cmd/")):
                browsers.add("notes")
        elif path.split("/")[0] in COMPONENTS:
            if PurePosixPath(path).name in {"go.mod", "go.work"} and path != path.split("/")[0] + "/go.mod":
                return FULL
            owner = COMPONENTS[path.split("/")[0]]
            scopes.add(owner)
            # Unlike Notes, the OAuth browser fixture compiles local OAuth.
            # Its test-only helpers can affect the fixture too.
            if owner == "oauth" and path not in OAUTH_BACKEND_TESTS:
                browsers.add("oauth")
        elif "/" not in path and (path.endswith(".go") or path in {"go.mod", "go.sum"}):
            scopes.add("core")
        else:
            return FULL
    browser = "all" if len(browsers) == 2 else next(iter(browsers), "none")
    return Selection(",".join(sorted(scopes)) or "docs", browser,
                     bool(scopes & DATABASE or browsers), routing, quality, packaging, metadata)


def select(base, directory=None):
    if not re.fullmatch(r"[0-9a-f]{40}", base) or base == "0" * 40:
        return FULL
    git = ["git", "-C", str(directory)] if directory else ["git"]
    try:
        diff = subprocess.check_output(
            git + ["diff", "--no-ext-diff", "--no-textconv", "--no-renames",
                   "--name-status", "-z", base, "HEAD"], stderr=subprocess.PIPE)
    except subprocess.CalledProcessError:
        return FULL
    fields = diff.split(b"\0")
    if not diff:
        return Selection("docs", "none", False, False, False, False, False)
    if fields[-1] != b"" or len(fields[:-1]) % 2:
        return FULL
    try:
        changes = [(status.decode("ascii"), path.decode("utf-8", "surrogateescape"))
                   for status, path in zip(fields[:-1:2], fields[1:-1:2])]
    except UnicodeDecodeError:
        return FULL
    # Inspect both trees: a deleted or replaced symlink is not a docs exception.
    for revision, absent in ((base, "A"), ("HEAD", "D")):
        present = {path for status, path in changes if status != absent}
        if not present:
            continue
        try:
            tree = subprocess.check_output(
                git + ["--literal-pathspecs", "ls-tree", "-z", revision, "--", *sorted(present)],
                stderr=subprocess.PIPE)
        except (subprocess.CalledProcessError, OSError):
            return FULL
        regular = {entry.split(b"\t", 1)[1].decode("utf-8", "surrogateescape")
                   for entry in tree.split(b"\0")
                   if entry.startswith((b"100644 blob ", b"100755 blob ")) and b"\t" in entry}
        if not present <= regular:
            return FULL
    result = classify(changes)
    # A pure prose change does not require a whitespace lint gate.
    if result != Selection("docs", "none", False, False, False, False, False):
        subprocess.run(git + ["diff", "--no-ext-diff", "--no-textconv", "--check", base, "HEAD"],
                       check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    return result


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: python3 scripts/validation_scope.py <base SHA>")
    try:
        selection = select(sys.argv[1])
    except subprocess.CalledProcessError as error:
        sys.stderr.buffer.write(error.stdout or error.stderr or b"Diff check failed\n")
        sys.exit(error.returncode)
    for name, value in selection._asdict().items():
        print(f"{name}={str(value).lower() if isinstance(value, bool) else value}")
    print(f"Validation selection: {selection}", file=sys.stderr)
