#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Exercise the shell bridge without host packages, elevation or network."""
from pathlib import Path
import signal
import subprocess
import tempfile
import unittest


class BootstrapTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.script = self.root / "install.sh"
        source = Path(__file__).with_name("install.sh").read_text()
        # Substitute only host boundaries. Never expose the real package manager.
        self.assertIn("PATH=/usr/sbin:/usr/bin:/sbin:/bin", source)
        self.script.write_text(source.replace("PATH=/usr/sbin:/usr/bin:/sbin:/bin",
                                              'PATH="$PWD"')
                               .replace("[ -t 0 ] && [ -t 1 ]", "test x = x")
                               .replace("/tmp", "./stage"))
        (self.root / "stage").mkdir()
        self.stub("stat", 'case "$2" in %u) echo "${OWNER:-0}";; %a) echo "${MODE:-700}";; esac')
        for tool in ("rm", "rmdir", "mktemp"):
            (self.root / tool).symlink_to("/usr/bin/" + tool)
        self.stub("id", 'echo "${UID_TEST:-0}"')
        self.stub("curl", 'echo launcher > "$7"; exit "${FETCH_RC:-0}"')
        self.stub("wget", 'echo launcher > "$5"')
        self.stub("python3", """
if [ "$2" = -c ]; then test -f ready; else test -s "$2"; fi""")
        self.stub("apt-get", """
case "$1" in
 -s) test -f indexes ;;
 update) : > indexes ;;
 install) test -z "${BROKEN:-}" && : > ready; exit 0 ;;
 *) exit 2 ;;
esac""")

    def stub(self, name, body):
        path = self.root / name
        path.write_text('#!/bin/sh\necho "' + name + ' $*" >> calls\n' + body + '\n')
        path.chmod(0o700)

    def invoke(self, answers="", success=False, **env):
        result = subprocess.run(["/bin/sh", self.script, "--tag", "v-test"],
                                cwd=self.root, env=env, input=answers, text=True,
                                capture_output=True, timeout=5)
        self.assertEqual(result.returncode == 0, success, result)
        self.assertFalse(list(self.root.glob("stage/achrix-launch.*")))
        calls = (self.root / "calls").read_text()
        self.assertEqual(" install --channel development --tag v-test" in calls, success)
        self.result = result
        return calls

    def test_unsafe_parent(self):
        for options in (dict(OWNER="1000"), dict(MODE="777")):
            self.assertNotIn("curl", self.invoke(**options))
        (self.root / "stage").rmdir()
        (self.root / "stage").symlink_to(self.root)
        self.assertNotIn("curl", self.invoke())

    def test_interrupt(self):
        self.stub("apt-get", 'kill -INT "$PPID"')
        self.assertNotIn("apt-get install", self.invoke("y\\n"))
        self.assertIn("Cancelled", self.result.stderr)

    def test_handoff_keeps_pid_and_terminal_input(self):
        self.stub("python3", """
[ "$2" = -c ] && exit 0
test -s "$2" || exit 3
echo "$$"
read -r answer && echo applied >> calls""")
        with subprocess.Popen(["/bin/sh", self.script], cwd=self.root, env={},
                              text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
            try:
                self.assertEqual(child.stdout.readline().strip(), str(child.pid))
                self.assertFalse(list(self.root.glob("stage/achrix-launch.*")))
                child.terminate()
                self.assertEqual(child.wait(timeout=5), -signal.SIGTERM)
                self.assertNotIn("applied", (self.root / "calls").read_text())
            finally:
                child.stdin.close()

    def test_existing(self):
        (self.root / "ready").touch()
        calls = self.invoke(success=True, MODE="755")
        self.assertIn("curl -qfsSL --proto =https --proto-redir =https", calls)
        self.assertNotIn("wget", calls)
        self.assertNotIn("apt-get", calls)

    def test_wget_refresh_review_recheck(self):
        (self.root / "curl").unlink()
        calls = self.invoke("yes\ntypo\ny\n", success=True)
        self.assertIn("wget --no-config --https-only --max-redirect=0", calls)
        self.assertEqual(calls.count("apt-get -s"), 2)
        self.assertEqual(calls.count("apt-get update"), 1)
        self.assertEqual(calls.count("apt-get install --no-install-recommends --no-remove python3"), 1)
        self.assertEqual(calls.count("python3 -I -c"), 2)

    def test_decline(self):
        (self.root / "indexes").touch()
        self.assertNotIn("apt-get install", self.invoke("n\n"))

    def test_eof(self):
        self.assertNotIn("apt-get update", self.invoke())

    def test_unresolved(self):
        (self.root / "indexes").touch()
        self.assertEqual(self.invoke("y\n", BROKEN="1").count("python3 -I -c"), 2)

    def test_download_failure(self):
        self.assertNotIn("python3 -I", self.invoke(FETCH_RC="22"))

    def test_unprivileged(self):
        self.assertNotIn("curl", self.invoke(UID_TEST="1000"))


if __name__ == "__main__":
    unittest.main()
