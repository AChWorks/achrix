# SPDX-License-Identifier: MPL-2.0
"""Route complete effective Git diffs to independent, pinned proof owners."""
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath
from typing import NamedTuple

from modules import inventory
from validation_content import CATALOGS, content_only

COMPONENTS = {m["directory"]: m["name"] for m in inventory() if m["directory"] != "."}
DATABASE = {"audit", "identity", "media", "oauth", "consumer"}
NOTES_NON_BROWSER_MODULES = {"bridge", "installation", "multisite"}
# Notes consumes every non-preview module, and verifies its exact behavioral
# source and manifests before exercising the composition. Module tests alone
# cannot establish that compatibility; test-only edits do not affect pins.
NOTES_MANIFEST = (Path(__file__).resolve().parents[1] / "fixtures/notes/go.mod").read_text()
NOTES_MODULES = {m["name"] for m in inventory()
                 if m.get("status") not in {"candidate", "preview"}
                 or m["path"] in NOTES_MANIFEST}
BACKENDS = set(COMPONENTS.values()) | {"core", "consumer", "notes-unit"}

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
# Shared execution/inventory changes need end-to-end proof. Selection and
# evidence-planning changes affect routing proof, not previously executed
# runtime inputs. Recompute cumulative selection and validate routing itself.
SHARED = {
    ".github/workflows/baseline.yml",
    "scripts/validate.sh", "scripts/validation_diagnostics.py",
    "scripts/setup-validation-postgres.sh", "scripts/setup-quality-tools.sh",
    "scripts/validation-go-version", "scripts/validation_content.py",
    "scripts/check-gofmt.sh", "scripts/modules.py", "modules.json",
    "scripts/validate-admin-browser.sh", "scripts/verify_consumer.py",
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
NONE = Selection("docs", "none", False, False, False, False, False)
TOOLS = ("routing_tests", "quality_tests", "packaging_tests", "metadata_tests")


def proofs(selection):
    scopes = BACKENDS if selection.scope == "full" else set(selection.scope.split(",")) - {"docs"}
    browsers = {"notes", "oauth"} if selection.browser == "all" else {selection.browser} - {"none"}
    return ({"backend:" + name for name in scopes} |
            {"browser:" + name for name in browsers} |
            {name for name in TOOLS if getattr(selection, name)})


def from_proofs(selected):
    if not selected <= proofs(FULL):
        raise ValueError("unknown validation proof")
    scopes = {name.removeprefix("backend:") for name in selected if name.startswith("backend:")}
    browsers = {name.removeprefix("browser:") for name in selected if name.startswith("browser:")}
    scope = "full" if scopes == BACKENDS else ",".join(sorted(scopes)) or "docs"
    browser = "all" if len(browsers) == 2 else next(iter(browsers), "none")
    return Selection(scope, browser, bool(scopes & DATABASE or browsers),
                     *(name in selected for name in TOOLS))


def component_proofs(scopes, browsers, owner, path):
    scopes.add(owner)
    if owner == "oauth":
        if path not in OAUTH_BACKEND_TESTS:
            browsers.add("oauth")
    if owner in NOTES_MODULES and not (path.endswith("_test.go") or path.startswith("media/testdata/")):
        scopes.update(("consumer", "notes-unit"))
        if owner not in NOTES_NON_BROWSER_MODULES:
            browsers.add("notes")



def classify(changes, changed_files_are_regular=True):
    if not changed_files_are_regular:
        return FULL
    if not changes:
        return NONE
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
        elif path in {"scripts/validation_scope.py", "scripts/validation_reuse.py", "scripts/test_validation_scope.py", "scripts/test_validation_diagnostics.py", "scripts/test_validation_reuse.py", "scripts/test_validation_content.py"}:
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
            independent = path.startswith(("fixtures/notes/internal/", "fixtures/notes/cmd/"))
            if independent and status != "A" and path.endswith("_test.go"):
                scopes.add("notes-unit")
                continue
            scopes.add("consumer")
            if independent or not path.endswith("_test.go"):
                scopes.add("notes-unit")
            if not independent:
                browsers.add("notes")
        elif path.split("/")[0] in COMPONENTS:
            if PurePosixPath(path).name in {"go.mod", "go.work"} and path != path.split("/")[0] + "/go.mod":
                return FULL
            component_proofs(scopes, browsers, COMPONENTS[path.split("/")[0]], path)
        elif "/" not in path and (path.endswith(".go") or path in {"go.mod", "go.sum"}):
            component_proofs(scopes, browsers, "core", path)
        else:
            return FULL
    return from_proofs({"backend:" + name for name in scopes} |
                       {"browser:" + name for name in browsers} |
                       {name for name, enabled in zip(TOOLS, (routing, quality, packaging, metadata)) if enabled})


def select(base, directory=None, head="HEAD", *, whitespace=True):
    if not re.fullmatch(r"[0-9a-f]{40}", base) or base == "0" * 40:
        return FULL
    git = ["git", "-C", str(directory)] if directory else ["git"]
    try:
        diff = subprocess.check_output(
            git + ["diff", "--no-ext-diff", "--no-textconv", "--no-renames",
                   "--name-status", "-z", base, head], stderr=subprocess.PIPE)
    except subprocess.CalledProcessError:
        return FULL
    fields = diff.split(b"\0")
    if not diff:
        return NONE
    if fields[-1] != b"" or len(fields[:-1]) % 2:
        return FULL
    try:
        changes = [(status.decode("ascii"), path.decode("utf-8", "surrogateescape"))
                   for status, path in zip(fields[:-1:2], fields[1:-1:2])]
    except UnicodeDecodeError:
        return FULL
    # Inspect both trees: a deleted or replaced symlink is not a docs exception.
    modes = {}
    for revision, absent in ((base, "A"), (head, "D")):
        present = {path for status, path in changes if status != absent}
        if not present:
            continue
        try:
            tree = subprocess.check_output(
                git + ["--literal-pathspecs", "ls-tree", "-z", revision, "--", *sorted(present)],
                stderr=subprocess.PIPE)
        except (subprocess.CalledProcessError, OSError):
            return FULL
        regular = {entry.split(b"\t", 1)[1].decode("utf-8", "surrogateescape"): entry.split(b" ", 1)[0]
                   for entry in tree.split(b"\0")
                   if entry.startswith((b"100644 blob ", b"100755 blob ")) and b"\t" in entry}
        if not present <= regular.keys():
            return FULL
        modes[revision] = regular
    filtered = []
    for status, path in changes:
        if status == "M":
            if modes[base][path] != modes[head][path]:
                return FULL
            # Only the existing Go/catalog paths can use byte-equivalence;
            # additions/deletions and unsafe mode changes remain functional.
            if path.endswith(".go") or path in CATALOGS:
                try:
                    before, after = (subprocess.check_output(
                        git + ["show", revision + ":" + path], stderr=subprocess.PIPE)
                        for revision in (base, head))
                except subprocess.CalledProcessError:
                    return FULL
                if content_only(path, before, after):
                    continue
        filtered.append((status, path))
    result = classify(filtered)
    # A pure prose change does not require a whitespace lint gate.
    if whitespace and result != NONE:
        subprocess.run(git + ["diff", "--no-ext-diff", "--no-textconv", "--check", base, head],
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
