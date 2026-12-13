#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Deterministic official-source protocol and exact local admission checks."""
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from contextlib import redirect_stdout
from types import SimpleNamespace
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("release_source", Path(__file__).with_name("release-source.py"))
release_source = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_source)
host_spec = importlib.util.spec_from_file_location("host", Path(__file__).with_name("host-lifecycle.py"))
host = importlib.util.module_from_spec(host_spec)
host_spec.loader.exec_module(host)

SOURCE = "a" * 40
TARGET = "x86_64-unknown-linux-gnu"
VERSION = "0.1.0"
NAME = f"achrix-{VERSION}-{SOURCE[:12]}-{TARGET}-release.tar.gz"
FILES = {name: name.encode() for name in (
    "achrix", "LICENSE", "notices/inventory.json", "notices/NOTICES.txt",
    "public/build/.vite/manifest.json", "resources/views/app.html",
    "resources/lang/en.ftl", "profiles/nginx/publication.js",
    "scripts/check-artifact.py", "scripts/host-lifecycle.py", "scripts/release-source.py",
)}


def archive_bytes(**changes):
    build = {"product": "achrix", "source_commit": SOURCE, "profile": "release",
             "target": TARGET, "version": VERSION, **changes}
    manifest = {"format": "achrix-install-artifact-v1", "build": build,
                "files": {name: {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)}
                          for name, data in FILES.items()}}
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w:gz") as archive:
        for name, data in {"artifact.json": json.dumps(manifest).encode(), **FILES}.items():
            info = tarfile.TarInfo(name)
            info.mode = 0o755 if name == "achrix" else 0o644
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return stream.getvalue()


class FixtureGitHub:
    def __init__(self, data=None):
        self.timeout = release_source.DEFAULT_NETWORK_TIMEOUT
        self.data = archive_bytes() if data is None else data
        self.items = [
            {"draft": False, "prerelease": False, "tag_name": "v0.1.0",
             "id": 1, "published_at": "2026-12-01T00:00:00Z"},
            {"draft": False, "prerelease": True, "tag_name": "development-old",
             "id": 2, "published_at": "2026-12-03T00:00:00Z"},
            {"draft": True, "prerelease": True, "tag_name": "draft",
             "id": 3, "published_at": "2026-12-05T00:00:00Z"},
            {"draft": False, "prerelease": True, "tag_name": "development-current",
             "id": 4, "published_at": "2026-12-04T00:00:00Z"},
        ]
        self.source = SOURCE
        self.downloads = 0
        self.resolve_count = 0
        self.asset = {"id": 81, "name": NAME, "state": "uploaded", "size": len(self.data),
                      "digest": "sha256:" + hashlib.sha256(self.data).hexdigest()}
        self.asset_list = [self.asset]

    def releases(self, channel, tag):
        self.resolve_count += 1
        return [item for item in self.items if tag is None or item["tag_name"] == tag]

    def commit(self, tag):
        return self.source

    def assets(self, release_id):
        return iter(self.asset_list)

    def download(self, asset_id):
        assert asset_id == self.asset["id"]
        self.downloads += 1
        return io.BytesIO(self.data)


class ReleaseTests(unittest.TestCase):
    def test_retained_install_selection_does_not_switch_to_new_latest(self):
        api = FixtureGitHub()
        old = release_source.resolve(api, "development", "development-old", TARGET)
        state = {"selection": old.record()}
        self.assertEqual(release_source.installer_selection(api, "development", None, TARGET, state), old)
        with self.assertRaisesRegex(ValueError, "Retained installation uses"):
            release_source.installer_selection(api, "development", "development-current", TARGET, state)
        with self.assertRaisesRegex(ValueError, "Retained installation uses"):
            release_source.installer_selection(api, "stable", None, TARGET, state)
        api.asset = {**api.asset, "id": 82}
        api.asset_list = [api.asset]
        with self.assertRaisesRegex(ValueError, "identity has changed"):
            release_source.installer_selection(api, "development", None, TARGET, state)

    def test_installer_launcher_refuses_implicit_elevation_and_unadmitted_release(self):
        api = FixtureGitHub()
        with patch.object(release_source.os, "geteuid", return_value=1000), \
                patch.object(release_source.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "authorized root operator"):
                release_source.launch_install(api, "development", None)
            run.assert_not_called()
        # Exercise only the launcher decision/dispatch contract using mock
        # process execution; do not run any privileged coordinator.
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=None), \
                patch.object(release_source, "protected_root_directory"), \
                patch.object(release_source, "bootstrap", side_effect=ValueError("bad inventory")), \
                patch.object(release_source.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "bad inventory"):
                release_source.launch_install(api, "development", None)
            run.assert_not_called()

    def test_prepared_installation_is_managed_offline(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"installation": state["installation"], "service_state": "inactive"}
        api.resolve_count = 0
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source, "bootstrap") as bootstrap, \
                patch.object(release_source.subprocess, "run", side_effect=[
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0)]) as run, \
                patch("builtins.input", return_value="yes"), redirect_stdout(io.StringIO()):
            result = release_source.launch_install(api, "development", None)
        self.assertEqual(result["state"], "existing-installation")
        self.assertTrue(result["menu_opened"])
        self.assertFalse(result["release_downloaded"])
        self.assertEqual(api.resolve_count, 0)
        self.assertEqual(api.downloads, 0)
        bootstrap.assert_not_called()
        self.assertEqual([call.args[0][-1] for call in run.call_args_list], ["status", "menu"])
        for call in run.call_args_list:
            self.assertEqual(call.args[0][:4], ["runuser", "-u", "achrix", "--"])
            self.assertIn("-I", call.args[0])
            self.assertEqual(call.kwargs["env"]["XDG_RUNTIME_DIR"], "/run/user/1234")

    def test_existing_management_selects_active_helper_after_update(self):
        api = FixtureGitHub()
        initial = release_source.resolve(api, "development", None, TARGET)
        active = "b" * 64
        state = {"selection": initial.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"installation": state["installation"], "service_state": "active", "artifact": active}
        api.resolve_count = 0
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source, "bootstrap") as bootstrap, \
                patch.object(release_source.subprocess, "run", side_effect=[
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0)]) as run, \
                patch("builtins.input", return_value="yes"), redirect_stdout(io.StringIO()):
            result = release_source.launch_install(api, "stable", None)
        self.assertTrue(result["menu_opened"])
        self.assertFalse(result["release_downloaded"])
        self.assertEqual(api.resolve_count, 0)
        bootstrap.assert_not_called()
        helper = str(release_source.RUNTIME_HOME / "runtime" / "releases" / active / "tree" / "scripts" / "host-lifecycle.py")
        self.assertNotIn(helper, run.call_args_list[0].args[0])
        for call in run.call_args_list[1:]:
            self.assertIn(helper, call.args[0])
            self.assertEqual(call.args[0][:4], ["runuser", "-u", "achrix", "--"])

    def test_existing_preparation_rechecks_management_after_ingress_recovery(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True,
                 "installation": "fixture-installation", "ingress": "external",
                 "management_url": "https://site.test/management"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        status = {"installation": state["installation"], "service_state": "active",
                  "artifact": "a" * 64, "running_exact_artifact": True,
                  "owned_loopback_listener": True}
        first = release_source.unobserved_management("unreachable")
        second = {"state": "guest-management-verified", "http_status": 200,
                  "tls_verified": True, "administrator_login_verified": False}
        helper = Path("/fixture/active/host-lifecycle.py")
        api.resolve_count = 0
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "observe_runtime", return_value=(account, helper, helper, status)), \
                patch.object(release_source, "probe_runtime_management", side_effect=[first, second]) as probe, \
                patch.object(release_source, "run_verified_coordinator") as coordinator, \
                patch("builtins.input", return_value="no"), redirect_stdout(io.StringIO()):
            result = release_source.launch_install(api, "development", None)
            again = release_source.launch_install(api, "development", None)
        self.assertEqual(result["management_endpoint"], first)
        self.assertEqual(again["management_endpoint"], second)
        self.assertEqual(again["state"], "existing-installation")
        self.assertEqual(probe.call_count, 2)
        self.assertEqual(api.resolve_count, 0)
        coordinator.assert_not_called()

    def test_existing_management_reobserves_exact_active_identity(self):
        selection = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        state = {"selection": selection.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"installation": state["installation"], "service_state": "active", "artifact": "b" * 64}
        with patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source.subprocess, "run", side_effect=[
                    SimpleNamespace(returncode=0, stdout=json.dumps(observed).encode()),
                    SimpleNamespace(returncode=0, stdout=json.dumps({**observed, "artifact": "c" * 64}).encode())]), \
                patch("builtins.input") as prompt:
            with self.assertRaisesRegex(ValueError, "changed while selecting"):
                release_source.existing_management(state)
        prompt.assert_not_called()

    def test_host_environment_retains_terminal_not_unrelated_caller_values(self):
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        with patch.dict(release_source.os.environ, {"TERM": "xterm-256color", "TERMINFO": "/fixture",
                                                    "UNRELATED": "fixture"}, clear=True):
            host = release_source.host_environment()
            runtime = release_source.runtime_environment(account)
        self.assertEqual(host["TERM"], "xterm-256color")
        self.assertEqual(runtime["TERM"], host["TERM"])
        self.assertNotIn("TERMINFO", host)
        self.assertNotIn("UNRELATED", runtime)

    def test_active_profile_hashes_are_diagnostic_only(self):
        selected = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        state = {"selection": selected.record(), "ingress": "direct"}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            profile = root / "ingress-profiles" / selected.sha256
            profile.mkdir(parents=True)
            files = {}
            for name in release_source.DIRECT_INGRESS_FILES:
                raw = name.encode()
                (profile / Path(name).name).write_bytes(raw)
                files[name] = hashlib.sha256(raw).hexdigest()
            # These unit tests do not provision or modify privileged host files.
            status = {"artifact": selected.sha256, "direct_profile_files": files}
            with patch.object(release_source, "INSTALLER_STATE", root / "installation.json"), \
                    patch.object(release_source, "protected_root_directory"), \
                    patch.object(release_source, "protected_root_artifact", side_effect=lambda path: path), \
                    patch.object(release_source.subprocess, "run") as run:
                self.assertEqual(release_source.observe_direct_profile(state, status)["state"], "profile-bytes-match")
                self.assertEqual(release_source.observe_direct_profile(state, {**status, "artifact": "c" * 64})["state"],
                                 "profile-bytes-match")
                updated = {**status, "artifact": "c" * 64,
                           "direct_profile_files": {name: "d" * 64 for name in files}}
                self.assertEqual(release_source.observe_direct_profile(state, updated)["state"], "profile-refresh-needed")
                self.assertEqual(release_source.observe_direct_profile(state, {"artifact": "c" * 64})["state"],
                                 "active-profile-unverified")
                self.assertEqual(release_source.observe_direct_profile(state, {"artifact": None})["state"],
                                 "no-active-artifact")
                (profile / "publication.js").unlink()
                self.assertEqual(release_source.observe_direct_profile(state, status)["state"], "protected-profile-unverified")
                run.assert_not_called()

    def test_release_locator_survives_unrelated_native_operation(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / NAME
            archive.write_bytes(api.data)
            install = host.Installation(root)
            install.releases.mkdir()
            install.storage.mkdir()
            with patch.object(host.release_module(), "native_build_info"):
                # Local admission remains valid, then an exact official
                # receipt can enrich the existing slot without restaging.
                _, build = install.stage(archive, selected.sha256)
                self.assertIsNone(install.active_release_locator(selected.sha256, build))
                install.stage(archive, selected.sha256, selected)
            host.write_json(install.last, {"kind": "capture", "candidate": selected.sha256})
            self.assertEqual(install.active_release_locator(selected.sha256, build), selected.record())
            self.assertIsNone(install.active_release_locator(selected.sha256, {**build, "version": "other"}))

    def test_exact_active_release_is_independently_resolved_not_latest(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", "development-old", TARGET)
        state = {"selection": selected.record()}
        status = {"artifact": selected.sha256, "operation_lock": "idle", "active_release": selected.record(),
                  "build": {"product": "achrix", "version": VERSION, "profile": "release",
                            "source_commit": SOURCE, "target": TARGET}}
        with patch.object(release_source, "host_target", return_value=TARGET):
            self.assertEqual(release_source.active_official_selection(api, state, status, "stable", None), selected)
            with self.assertRaisesRegex(ValueError, "settled"):
                release_source.active_official_selection(api, state, {**status, "operation_lock": "busy"}, "stable", None)
            with self.assertRaisesRegex(ValueError, "settled"):
                release_source.active_official_selection(api, state, {**status, "pending_transition": {"kind": "apply"}}, "stable", None)
            with self.assertRaisesRegex(ValueError, "differs"):
                release_source.active_official_selection(api, state, {**status, "artifact": "b" * 64}, "stable", None)
            api.asset = {**api.asset, "id": 82}
            api.asset_list = [api.asset]
            with self.assertRaisesRegex(ValueError, "identity changed"):
                release_source.active_official_selection(api, state, status, "stable", None)
        self.assertEqual(api.downloads, 0)

    def test_matching_direct_adapter_reopens_menu_without_network(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True, "ingress": "direct",
                 "direct_ingress_verified": True, "installation": "fixture"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        observed = {"service_state": "active", "artifact": selected.sha256}
        helper = Path("/fixture/helper")
        with patch.object(release_source, "observe_runtime", return_value=(account, helper, helper, observed)), \
                patch.object(release_source, "observe_direct_profile", return_value={"state": "profile-bytes-match",
                                                                                     "profile_bytes_match": True}), \
                patch.object(release_source, "run_verified_coordinator") as refresh, \
                patch.object(release_source, "runtime_action") as menu, \
                patch("builtins.input", return_value="yes") as prompt, redirect_stdout(io.StringIO()):
            result = release_source.existing_management(state, api, "development", None)
        prompt.assert_called_once()
        refresh.assert_not_called()
        menu.assert_called_once_with(account, helper, "menu")
        self.assertTrue(result["menu_opened"])
        self.assertFalse(result["release_downloaded"])

    def test_pending_refresh_recovery_precedes_native_observation(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": True, "ingress": "direct",
                 "direct_ingress_verified": True, "installation": "fixture",
                 "direct_activation": {"previous": {"phase": "configured"}}}
        recovered = {**state, "direct_activation": {"phase": "configured"}}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        helper = Path("/fixture/helper")
        events = []
        def resume(state):
            events.append("recover")
        def observe(state):
            events.append("native")
            self.assertEqual(state, recovered)
            return account, helper, helper, {"service_state": "active", "artifact": selected.sha256}
        with patch.object(release_source, "resume_ingress_refresh", side_effect=resume), \
                patch.object(release_source, "read_installer_state", return_value=recovered), \
                patch.object(release_source, "observe_runtime", side_effect=observe), \
                patch.object(release_source, "observe_direct_profile", return_value={"state": "profile-refresh-needed",
                                                                                     "profile_bytes_match": False}), \
                patch.object(release_source, "run_verified_coordinator") as refresh, \
                patch.object(release_source, "runtime_action"), \
                patch("builtins.input", side_effect=["yes", "no"]), redirect_stdout(io.StringIO()):
            result = release_source.existing_management(state, api, "development", None)
        self.assertEqual(events, ["recover", "native"])
        refresh.assert_not_called()
        self.assertFalse(result["release_downloaded"])

    def test_pending_resume_verifies_exact_root_tools_before_dispatch(self):
        selected = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        hashes = {name: "a" * 64 for name in release_source.INSTALLER_TOOLS}
        state = {"direct_activation": {"previous": {"phase": "configured"},
                                       "refresh_selection": selected.record(), "refresh_tools": hashes}}
        tools = Path("/protected/installer-tools-" + selected.sha256)
        with patch.object(release_source, "refresh_tools_path", return_value=tools), \
                patch.object(release_source, "protected_component_hashes", return_value=hashes) as verify, \
                patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
            release_source.resume_ingress_refresh(state)
            verify.assert_called_once_with(tools, release_source.INSTALLER_TOOLS)
            self.assertEqual(run.call_args.args[0], [sys.executable, "-I", tools / "install-host.py", "--resume-ingress"])
            verify.return_value = {**hashes, "scripts/install-host.py": "b" * 64}
            run.reset_mock()
            with self.assertRaisesRegex(ValueError, "tools changed"):
                release_source.resume_ingress_refresh(state)
            run.assert_not_called()

    def test_native_profile_observation_checks_actual_manifest_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp)
            records = {}
            for name in release_source.DIRECT_INGRESS_FILES:
                path = tree / name
                path.parent.mkdir(parents=True, exist_ok=True)
                data = name.encode()
                path.write_bytes(data)
                records[name] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
            (tree / "artifact.json").write_text(json.dumps({"files": records}))
            observed = host.Installation(tree).direct_profile_files(tree)
            self.assertEqual(observed, {name: record["sha256"] for name, record in records.items()})
            (tree / "profiles/nginx/publication.js").write_bytes(b"different fixture bytes")
            self.assertIsNone(host.Installation(tree).direct_profile_files(tree))

    def test_launcher_preserves_terminal_to_verified_coordinator(self):
        api = FixtureGitHub()
        api.timeout = 125.5
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.dict(release_source.os.environ, {"TERM": "xterm-256color", "TERMINFO": "/fixture"}, clear=True), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=None), \
                patch.object(release_source, "protected_root_directory"), \
                patch.object(release_source, "bootstrap", return_value={
                    "installer_helper": "/fixture/install-host.py", "receipt": "/fixture/receipt"}), \
                patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(returncode=0)) as run:
            release_source.launch_install(api, "development", None)
        self.assertEqual(run.call_args.kwargs["env"]["TERM"], "xterm-256color")
        self.assertNotIn("TERMINFO", run.call_args.kwargs["env"])
        argv = run.call_args.args[0]
        self.assertEqual(argv[argv.index("--timeout") + 1], "125.5")

    def test_partial_installation_still_requires_exact_official_selection(self):
        api = FixtureGitHub()
        selected = release_source.resolve(api, "development", None, TARGET)
        state = {"selection": selected.record(), "native_prepared": False,
                 "installation": "fixture-installation"}
        api.resolve_count = 0
        api.asset = {**api.asset, "id": 82}
        api.asset_list = [api.asset]
        with patch.object(release_source.os, "geteuid", return_value=0), \
                patch.object(release_source, "host_target", return_value=TARGET), \
                patch.object(release_source, "read_installer_state", return_value=state), \
                patch.object(release_source, "existing_management") as management, \
                patch.object(release_source, "bootstrap") as bootstrap:
            with self.assertRaisesRegex(ValueError, "identity has changed"):
                release_source.launch_install(api, "development", None)
        self.assertEqual(api.resolve_count, 1)
        management.assert_not_called()
        bootstrap.assert_not_called()

    def test_existing_management_refuses_different_native_identity(self):
        selection = release_source.resolve(FixtureGitHub(), "development", None, TARGET)
        state = {"selection": selection.record(), "native_prepared": True,
                 "installation": "fixture-installation"}
        account = SimpleNamespace(pw_name="achrix", pw_uid=1234, pw_dir="/var/lib/achrix")
        with patch.object(release_source, "existing_runtime_account", return_value=account), \
                patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(
                    returncode=0, stdout=b'{"installation":"different","service_state":"active"}')) as run, \
                patch("builtins.input") as prompt:
            with self.assertRaisesRegex(ValueError, "does not match"):
                release_source.existing_management(state)
        run.assert_called_once()
        prompt.assert_not_called()

    def test_launch_reports_observed_preparation_not_process_success(self):
        api = FixtureGitHub()
        selection = release_source.resolve(api, "development", None, TARGET)
        for retained, expected in ((None, "no-retained-preparation"),
                ({"selection": selection.record()}, "preparation-incomplete"),
                ({"selection": selection.record(), "native_prepared": True}, "native-prepared"),
                ({"selection": selection.record(), "native_prepared": True, "ingress": "direct"}, "direct-ingress-pending"),
                ({"selection": selection.record(), "native_prepared": True, "ingress": "direct",
                  "direct_ingress_verified": True}, "direct-ingress-observed")):
            with self.subTest(expected=expected), \
                    patch.object(release_source.os, "geteuid", return_value=0), \
                    patch.object(release_source, "host_target", return_value=TARGET), \
                    patch.object(release_source, "read_installer_state", side_effect=[None, retained]), \
                    patch.object(release_source, "protected_root_directory"), \
                    patch.object(release_source, "bootstrap", return_value={
                        "installer_helper": "/fixture/install-host.py", "receipt": "/fixture/receipt"}), \
                    patch.object(release_source.subprocess, "run", return_value=SimpleNamespace(returncode=0)):
                result = release_source.launch_install(api, "development", None)
            self.assertEqual(result["state"], expected)
            self.assertIn("not proof", result["note"])

    def test_ingress_profile_exact_admission_and_retained_drift(self):
        extra = {name: name.encode() for name in release_source.DIRECT_INGRESS_FILES - FILES.keys()}
        with patch.dict(FILES, extra):
            api = FixtureGitHub()
            selection = release_source.resolve(api, "development", None, TARGET)
            with tempfile.TemporaryDirectory() as d:
                root = Path(d)
                archive = root / selection.name
                archive.write_bytes(api.data)
                # Component integrity tests use the actual current test UID.
                # The separate root-boundary test covers protected ancestors.
                with patch.object(release_source.os, "geteuid", return_value=0), \
                        patch.object(release_source, "protected_root_directory") as protected, \
                        patch.object(release_source, "protected_root_artifact", return_value=archive):
                    profile = release_source.admit_ingress_profile(archive, selection, root)
                    self.assertEqual(profile, root / "ingress-profiles" / selection.sha256)
                    expected = {Path(name).name: FILES[name] for name in release_source.DIRECT_INGRESS_FILES}
                    self.assertEqual({p.name: p.read_bytes() for p in profile.iterdir()}, expected)
                    inodes = {p.name: p.stat().st_ino for p in profile.iterdir()}
                    self.assertEqual(release_source.admit_ingress_profile(archive, selection, root), profile)
                    self.assertEqual({p.name: p.stat().st_ino for p in profile.iterdir()}, inodes)
                    missing = profile / "static-location.conf"
                    missing.unlink()
                    adapter = profile / "publication.js"
                    adapter.write_bytes(b"changed")
                    with self.assertRaisesRegex(ValueError, "ingress adapter differs"):
                        release_source.admit_ingress_profile(archive, selection, root)
                    self.assertFalse(missing.exists())
                    adapter.write_bytes(expected[adapter.name])
                    release_source.admit_ingress_profile(archive, selection, root)
                    self.assertEqual(missing.read_bytes(), expected[missing.name])
                    self.assertEqual(adapter.stat().st_ino, inodes[adapter.name])
                    protected.assert_any_call(root)
                    protected.assert_any_call(profile)

    def test_privileged_archive_cannot_be_a_link_or_writable(self):
        import os
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            real = root / "archive"
            real.write_bytes(b"fixture")
            real.chmod(0o600)
            alias = root / "alias"
            alias.symlink_to(real)
            with patch.object(release_source, "protected_root_directory"):
                with self.assertRaisesRegex(ValueError, "root-owned regular file"):
                    release_source.protected_root_artifact(alias)
                real.chmod(0o666)
                with self.assertRaisesRegex(ValueError, "root-owned regular file"):
                    release_source.protected_root_artifact(real)
                real.chmod(0o600)
                if os.getuid() != 0:
                    with self.assertRaisesRegex(ValueError, "root-owned regular file"):
                        release_source.protected_root_artifact(real)
                else:
                    self.assertEqual(release_source.protected_root_artifact(real), real)

    def test_ingress_profile_preserves_privileged_boundary(self):
        api = FixtureGitHub()
        selection = release_source.resolve(api, "development", None, TARGET)
        with patch.object(release_source.os, "geteuid", return_value=1000), \
                patch.object(release_source, "materialize_verified_files") as publish:
            with self.assertRaisesRegex(ValueError, "authorized root operator"):
                release_source.admit_ingress_profile(Path("/unused"), selection, Path("/unused"))
            publish.assert_not_called()
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            # A symlinked protected parent is never followed; this condition
            # is independent of the test process's UID.
            alias = root / "alias"
            target = root / "real"
            target.mkdir()
            alias.symlink_to(target)
            with patch.object(release_source.os, "geteuid", return_value=0), \
                    patch.object(release_source, "protected_root_artifact", return_value=Path("/unused")), \
                    patch.object(release_source, "materialize_verified_files") as publish:
                with self.assertRaisesRegex(ValueError, "canonical protected"):
                    release_source.admit_ingress_profile(Path("/unused"), selection, alias)
                publish.assert_not_called()

    def test_stable_development_and_explicit_tag(self):
        api = FixtureGitHub()
        stable = release_source.resolve(api, "stable", None, TARGET)
        self.assertEqual((stable.tag, stable.source_commit, stable.target), ("v0.1.0", SOURCE, TARGET))
        self.assertEqual(release_source.resolve(api, "development", None, TARGET).tag, "development-current")
        self.assertEqual(release_source.resolve(api, "development", "development-old", TARGET).release_id, 2)
        for channel, tag in (("stable", "development-old"), ("development", "v0.1.0"), ("development", "draft")):
            with self.assertRaisesRegex(ValueError, "No published"):
                release_source.resolve(api, channel, tag, TARGET)

    def test_no_fallback_on_missing_or_ambiguous_exact_candidate(self):
        api = FixtureGitHub()
        for target in ("aarch64-unknown-linux-gnu", TARGET):
            with self.subTest(target=target):
                api.asset_list = [] if target == TARGET else [api.asset]
                with self.assertRaisesRegex(ValueError, "found 0"):
                    release_source.resolve(api, "stable", None, target)
        api.asset_list = [api.asset, {**api.asset, "id": 82}]
        with self.assertRaisesRegex(ValueError, "found 2"):
            release_source.resolve(api, "stable", None, TARGET)
        api.asset_list = [api.asset]
        api.source = "b" * 40
        with self.assertRaisesRegex(ValueError, "found 0"):
            release_source.resolve(api, "stable", None, TARGET)

    def test_missing_digest_and_debug_build(self):
        api = FixtureGitHub()
        api.asset["digest"] = None
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            release_source.resolve(api, "stable", None, TARGET)
        api = FixtureGitHub(archive_bytes(profile="debug"))
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaisesRegex(ValueError, "profile differs"):
                release_source.fetch(api, choice, Path(d))
            self.assertFalse((Path(d) / NAME).exists())

    def test_exact_download_and_idempotent_receipt(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            path = Path(d)
            result = release_source.fetch(api, choice, path)
            self.assertEqual(Path(result["artifact"]).read_bytes(), api.data)
            self.assertEqual(json.loads(Path(result["receipt"]).read_text()), choice.record())
            self.assertEqual(api.downloads, 1)
            Path(result["receipt"]).unlink()
            self.assertEqual(release_source.fetch(api, choice, path), result)
            self.assertEqual(api.downloads, 1)
            self.assertEqual(release_source.fetch(api, choice, path), result)
            self.assertEqual(api.downloads, 1)
            Path(result["artifact"]).write_bytes(b"other")
            with self.assertRaisesRegex(ValueError, "byte count"):
                release_source.fetch(api, choice, path)
            self.assertEqual(Path(result["artifact"]).read_bytes(), b"other")

    def test_failed_transport_never_admits_file(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        for payload in (api.data[:-1], api.data + b"x", b"x" * len(api.data)):
            api.data = payload
            with tempfile.TemporaryDirectory() as d:
                path = Path(d)
                with self.assertRaisesRegex(ValueError, "official asset"):
                    release_source.fetch(api, choice, path)
                self.assertFalse((path / NAME).exists())
                self.assertEqual(list(path.iterdir()), [])

    def test_manifest_identity_not_just_filename(self):
        for field, value in (("source_commit", SOURCE[:12] + "b" * 28), ("target", "other"), ("version", "0.2.0")):
            api = FixtureGitHub(archive_bytes(**{field: value}))
            choice = release_source.resolve(api, "stable", None, TARGET)
            with self.subTest(field=field), tempfile.TemporaryDirectory() as d:
                with self.assertRaisesRegex(ValueError, "manifest"):
                    release_source.fetch(api, choice, Path(d))
                self.assertFalse((Path(d) / NAME).exists())

    def test_reobserve_exact_release_after_download(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        original = api.download

        def changed(asset_id):
            stream = original(asset_id)
            api.asset["id"] = 82
            return stream

        api.download = changed
        with tempfile.TemporaryDirectory() as d:
            path = Path(d)
            with self.assertRaisesRegex(ValueError, "identity changed"):
                release_source.fetch(api, choice, path)
            self.assertFalse((path / (NAME + ".release.json")).exists())
            self.assertFalse((path / NAME).exists())

    def test_pagination_and_tag_resolution_transport(self):
        api = release_source.GitHub(1)
        with patch.object(api, "metadata", side_effect=[list(range(100)), [100]]) as metadata:
            self.assertEqual(list(api.assets(1)), list(range(101)))
            self.assertEqual(metadata.call_args_list[-1].args[0], "/releases/1/assets?per_page=100&page=2")
        tag_object = "b" * 40
        with patch.object(api, "metadata", side_effect=[
            {"ref": "refs/tags/development/test", "object": {"sha": tag_object, "type": "tag"}},
            {"sha": tag_object, "object": {"sha": SOURCE, "type": "commit"}}
        ]) as metadata:
            self.assertEqual(api.commit("development/test"), SOURCE)
            self.assertEqual(metadata.call_args_list[0].args[0], "/git/ref/tags/development/test")
            self.assertEqual(metadata.call_args_list[1].args[0], "/git/tags/" + tag_object)
        with patch.object(api, "metadata", return_value={
            "ref": "refs/heads/development/test", "object": {"sha": SOURCE, "type": "commit"}
        }):
            with self.assertRaisesRegex(ValueError, "tag reference differs"):
                api.commit("development/test")
        with patch.object(api, "metadata", return_value={
            "ref": "refs/tags/v0.1.0", "object": {"sha": SOURCE, "type": "commit"}
        }):
            self.assertEqual(api.commit("v0.1.0"), SOURCE)
        with patch.object(api, "metadata", side_effect=[
            [{"prerelease": False}] * 100,
            [{"prerelease": True, "draft": False}]
        ]) as metadata:
            self.assertEqual(len(api.releases("development", None)), 1)
            self.assertEqual(metadata.call_count, 2)

    def test_local_receipt_handoff_and_existing_local_workflow(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.fetch(api, choice, root)
            receipt = Path(result["receipt"])
            archive, sha, selected = host.selected_artifact(None, None, receipt)
            self.assertEqual(archive, Path(result["artifact"]))
            self.assertEqual(sha, choice.sha256)
            self.assertEqual(selected.record(), choice.record())
            self.assertEqual(host.selected_artifact(archive, sha, None), (archive, sha, None))
            self.assertEqual(host.selected_artifact(root / "moved.tar.gz", None, receipt)[0],
                             root / "moved.tar.gz")
            with self.assertRaisesRegex(host.HostError, "Choose either"):
                host.selected_artifact(archive, sha, receipt)
            with self.assertRaisesRegex(host.HostError, "Choose --artifact"):
                host.selected_artifact(None, sha, None)
            record = choice.record()
            receipt.write_text(json.dumps({**record, "repository": "other/repo"}))
            with self.assertRaisesRegex(ValueError, "Unrecognized"):
                host.selected_artifact(None, None, receipt)
            receipt.write_text(json.dumps({**record, "name": "../other.tar.gz"}))
            with self.assertRaisesRegex(ValueError, "inconsistent"):
                host.selected_artifact(None, None, receipt)

    def test_receipt_build_mismatch_before_native_execution(self):
        api = FixtureGitHub(archive_bytes(profile="debug"))
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            archive = root / NAME
            archive.write_bytes(api.data)
            install = host.Installation(root)
            install.releases.mkdir()
            install.storage.mkdir()
            with patch.object(host, "run") as run:
                with self.assertRaisesRegex(ValueError, "profile differs"):
                    install.stage(archive, choice.sha256, choice)
                run.assert_not_called()
            self.assertEqual(list(install.releases.iterdir()), [])

    def test_probe_reports_absent_tools_without_mutation(self):
        with patch.object(host.shutil, "which", return_value=None), patch.object(host.subprocess, "run") as run:
            result = host.probe_host(1)
            self.assertTrue(all(item["state"] == "missing" for item in result["tools"].values()))
            self.assertEqual(result["user_manager"]["state"], "missing")
            self.assertEqual(result["linger"]["state"], "missing")
            run.assert_not_called()

    def test_standalone_bootstrap_entry_has_no_sibling_dependency(self):
        with tempfile.TemporaryDirectory() as d:
            standalone = Path(d) / "achrix-install.py"
            standalone.write_bytes(Path(release_source.__file__).read_bytes())
            output = subprocess.run([sys.executable, "-I", standalone, "bootstrap", "--help"],
                                    cwd=d, text=True, capture_output=True, check=True).stdout
            self.assertIn("--output-dir", output)
            self.assertIn("--channel", output)
            self.assertEqual(list(Path(d).iterdir()), [standalone])

    def test_bootstrap_exact_tools_and_partial_reentry(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.bootstrap(api, choice, root)
            self.assertFalse(result["host_effects"])
            tools = Path(result["tools"])
            self.assertEqual(tools.parent, root)
            self.assertEqual(Path(result["host_helper"]), tools / "host-lifecycle.py")
            expected = {Path(name).name: FILES[name] for name in release_source.BOOTSTRAP_TOOLS}
            self.assertEqual({p.name: p.read_bytes() for p in tools.iterdir()}, expected)
            self.assertFalse((tools / "achrix").exists())
            self.assertEqual(api.downloads, 1)
            inodes = {p.name: p.stat().st_ino for p in tools.iterdir()}
            self.assertEqual(release_source.bootstrap(api, choice, root), result)
            self.assertEqual({p.name: p.stat().st_ino for p in tools.iterdir()}, inodes)
            # A lost acknowledgement after partial materialization recovers
            # the exact missing file without downloading or replacing others.
            missing = tools / "host-lifecycle.py"
            missing.unlink()
            self.assertEqual(release_source.bootstrap(api, choice, root), result)
            self.assertEqual(api.downloads, 1)
            for name in expected:
                self.assertEqual((tools / name).read_bytes(), expected[name])
                if name != missing.name:
                    self.assertEqual((tools / name).stat().st_ino, inodes[name])

    def test_installer_preparation_is_exact_and_nonexecuting(self):
        extra = {name: name.encode() for name in release_source.INSTALLER_TOOLS - release_source.BOOTSTRAP_TOOLS}
        with patch.dict(FILES, extra):
            api = FixtureGitHub()
            choice = release_source.resolve(api, "stable", None, TARGET)
            with tempfile.TemporaryDirectory() as d:
                root = Path(d)
                with patch.object(subprocess, "run") as run:
                    result = release_source.bootstrap(api, choice, root, installer=True)
                    run.assert_not_called()
                self.assertFalse(result["host_effects"])
                tools = Path(result["tools"])
                self.assertEqual(Path(result["installer_helper"]), tools / "install-host.py")
                self.assertEqual({p.name: p.read_bytes() for p in tools.iterdir()},
                                 {Path(name).name: FILES[name] for name in release_source.INSTALLER_TOOLS})
                self.assertEqual(release_source.bootstrap(api, choice, root, installer=True), result)
                plain = release_source.bootstrap(api, choice, root)
                self.assertNotEqual(plain["tools"], result["tools"])
                self.assertEqual(api.downloads, 1)
                (tools / "install-host.py").write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "tool differs"):
                    release_source.bootstrap(api, choice, root, installer=True)

    def test_existing_release_bootstrap_remains_usable_without_installer(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.assertFalse(release_source.bootstrap(api, choice, root)["host_effects"])
            with self.assertRaisesRegex(ValueError, "Required bootstrap tools missing"):
                release_source.bootstrap(api, choice, root, installer=True)
            self.assertFalse((root / ("installer-tools-" + choice.sha256)).exists())

    def test_bootstrap_retained_drift_and_unknown_inventory(self):
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.bootstrap(api, choice, root)
            tools = Path(result["tools"])
            helper = tools / "host-lifecycle.py"
            missing = tools / "release-source.py"
            missing.unlink()
            helper.write_bytes(b"unrelated retained content")
            with self.assertRaisesRegex(ValueError, "tool differs"):
                release_source.bootstrap(api, choice, root)
            self.assertFalse(missing.exists())
            self.assertEqual(helper.read_bytes(), b"unrelated retained content")
            helper.write_bytes(FILES["scripts/host-lifecycle.py"])
            (tools / "unrelated").write_text("keep")
            with self.assertRaisesRegex(ValueError, "inventory"):
                release_source.bootstrap(api, choice, root)
            self.assertEqual((tools / "unrelated").read_text(), "keep")
            self.assertFalse(missing.exists())
            (tools / "unrelated").unlink()
            missing.symlink_to(helper)
            with self.assertRaisesRegex(ValueError, "Unexpected retained bootstrap tool"):
                release_source.bootstrap(api, choice, root)
            self.assertTrue(missing.is_symlink())

    def test_bootstrap_missing_tool_and_non_tool_component_verification(self):
        # A valid legacy inventory without a bootstrap helper can still be
        # inspected locally, but cannot produce the claimed operator tools.
        old = FILES.pop("scripts/host-lifecycle.py")
        try:
            api = FixtureGitHub()
        finally:
            FILES["scripts/host-lifecycle.py"] = old
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            with self.assertRaisesRegex(ValueError, "Required bootstrap tools missing"):
                release_source.bootstrap(api, choice, root)
            self.assertFalse((root / ("tools-" + choice.sha256)).exists())
        api = FixtureGitHub()
        choice = release_source.resolve(api, "stable", None, TARGET)
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            result = release_source.fetch(api, choice, root)
            archive = Path(result["artifact"])
            archive.write_bytes(b"changed artifact")
            with self.assertRaisesRegex(ValueError, "byte count"):
                release_source.bootstrap(api, choice, root)
            self.assertFalse((root / ("tools-" + choice.sha256)).exists())

    def test_https_redirect_policy(self):
        handler = release_source.HttpsRedirect()
        with self.assertRaisesRegex(ValueError, "outside HTTPS"):
            handler.redirect_request(None, None, 302, "", {}, "http://example.test/")


if __name__ == "__main__":
    unittest.main()
