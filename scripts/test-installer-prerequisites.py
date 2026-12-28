#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("installer_prerequisites",
                                              Path(__file__).with_name("installer-prerequisites.py"))
prerequisites = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prerequisites)


def fixture(*, missing=(), incompatible=(), failure=(), clusters="17 main 5432 online postgres /var/lib/postgresql/17/main"):
    def observe(argv):
        cmd = argv[0]
        if cmd in missing:
            return "missing", ""
        if cmd in failure:
            return "unknown", "TimeoutExpired"
        if cmd == "pg_lsclusters":
            return "available", clusters
        if cmd == "systemd-run":
            return "available", "help" if cmd in incompatible else "--expand-environment=BOOL"
        return "available", cmd + " working"
    return observe


class DiscoveryTests(unittest.TestCase):
    def test_bus_version_is_internal_and_must_be_installed(self):
        for package in ("dbus-user-session=1.2", "--allow-downgrades", "unrelated"):
            with self.assertRaises(ValueError):
                prerequisites.transaction([package], observer=lambda argv: self.fail(argv))
        for record in ("dbus-daemon install ok installed 1.2/unstable",
                       "dbus-daemon install ok installed 1.2 --option",
                       "dbus-daemon install ok unpacked 1.2",
                       "dbus-user-session install ok installed 1.2"):
            with self.assertRaises(ValueError):
                prerequisites.transaction(["dbus-user-session"],
                                          observer=lambda argv: ("available", record) if argv[0] == "dpkg-query" else self.fail(argv))

    def test_bus_solver_fallback_and_minimum_shared_upgrades(self):
        install = "Inst dbus-user-session (1.2 repo)\n"
        shared = "Inst dbus [1.1] (1.2 repo)\n"
        for exact, default, chosen in (
                (("unusable", ""), install + shared, "dbus-user-session"),
                (("available", install + shared), install, "dbus-user-session"),
                (("available", install + shared), install + shared * 2, "dbus-user-session=1:1.2~rc+3"),
                (("available", install + "Remv shared [1]"), install + shared, "dbus-user-session")):
            def observe(argv):
                if argv[0] == "dpkg-query":
                    return "available", "dbus-daemon install ok installed 1:1.2~rc+3"
                return exact if "=" in argv[-1] else ("available", default)
            self.assertEqual(prerequisites.transaction(["dbus-user-session"], observer=observe)["packages"], [chosen])

    def test_reuse_existing_tools_and_cluster(self):
        result = prerequisites.discover(observer=fixture(), manager=True)
        self.assertEqual(result["install"], [])
        self.assertEqual(result["update_candidates"], [])
        self.assertEqual(result["unresolved"], [])
        self.assertEqual(result["clusters"][0]["port"], 5432)

    def test_clean_host_only_missing_prerequisites(self):
        result = prerequisites.discover("local", "direct", observer=fixture(
            missing=("psql", "pg_dump", "pg_restore", "pg_lsclusters", "nginx")), manager=True)
        self.assertEqual(result["install"], ["libnginx-mod-http-js", "nginx", "postgresql"])
        self.assertEqual(result["update_candidates"], [])

    def test_existing_nginx_does_not_trigger_blind_module_install(self):
        result = prerequisites.discover("local", "direct", observer=fixture(), manager=True)
        self.assertEqual(result["install"], [])

    def test_direct_certificate_tools_are_profile_specific_and_reader_needs_no_new_package(self):
        observed = fixture(missing=("openssl", "flock"))
        direct = prerequisites.discover("remote", "direct", observer=observed, manager=True)
        self.assertEqual(direct["install"], ["openssl"])
        external = prerequisites.discover("remote", "external", observer=observed, manager=True)
        self.assertEqual(external["install"], [])

    def test_missing_native_capture_tool_is_planned(self):
        result = prerequisites.discover(observer=fixture(missing=("tar",)), manager=True)
        self.assertEqual(result["install"], ["tar"])

    def test_remote_does_not_require_local_database_or_proxy(self):
        result = prerequisites.discover("remote", "external", observer=fixture(
            missing=("pg_lsclusters", "nginx")), manager=True)
        self.assertEqual(result["install"], [])
        self.assertEqual(result["clusters"], [])

    def test_update_candidate_is_distinct_from_missing_or_unknown(self):
        result = prerequisites.discover(observer=fixture(
            incompatible=("systemd-run",), failure=("psql",)), manager=True)
        self.assertEqual(result["update_candidates"], ["systemd"])
        self.assertEqual(result["install"], [])
        self.assertIn("psql", result["unresolved"])

    def test_missing_non_apt_reports_actual_gap(self):
        result = prerequisites.discover(observer=fixture(missing=("psql",)), manager=False)
        self.assertIsNone(result["package_manager"])
        self.assertEqual(result["install"], [])
        self.assertIn("psql", result["unresolved"])

    def test_cluster_absence_is_not_a_reason_for_blanket_reinstall(self):
        result = prerequisites.discover(observer=fixture(clusters=""), manager=True)
        self.assertEqual(result["install"], [])
        self.assertIn("local PostgreSQL cluster", result["unresolved"])

    def test_package_plan_distinguishes_upgrades_removal_and_install(self):
        def observe(argv):
            self.assertEqual(argv, ["apt-get", "-s", "install", "--no-install-recommends", "postgresql"])
            return "available", "Inst postgresql (17 repository)\nInst libpq5 [16] (17 repository)\nRemv old-package [1]\n"
        result = prerequisites.transaction(["postgresql"], observer=observe)
        self.assertEqual(result["install"], ["postgresql"])
        self.assertEqual(result["upgrade"], ["libpq5"])
        self.assertEqual(result["remove"], ["old-package"])

    def test_native_solver_uses_its_own_completion_not_probe_deadline(self):
        with patch.object(prerequisites, "observe", return_value=("available", "Inst nginx (1 repository)\n")) as observe:
            result = prerequisites.transaction(["nginx"])
        observe.assert_called_once_with(["apt-get", "-s", "install", "--no-install-recommends", "nginx"], timeout=None)
        self.assertEqual(result["install"], ["nginx"])

    def test_failed_simulation_is_not_empty_success(self):
        with self.assertRaises(prerequisites.PrerequisiteError):
            prerequisites.transaction(["postgresql"], observer=lambda argv: ("unusable", ""))


if __name__ == "__main__":
    unittest.main()
