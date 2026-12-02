# SPDX-License-Identifier: MPL-2.0
"""Reuse successful PR validation only for an identical effective main tree.

GitHub owns run/job identity and final success. The final successful step logs
the effective checkout, base and selected profiles; missing/ambiguous evidence
never waives validation. No caches of test results or user-provided input.
"""
import json
import os
import re
import subprocess
import sys

from validation_scope import select, Selection

REPO = "AChWorks/achrix"
WORKFLOW = ".github/workflows/baseline.yml"
MARKER = "ACHRIX_BASELINE_V1 "
SHA = re.compile(r"[0-9a-f]{40}")
STAMP = re.compile(r"\d{4}-\d{2}-\d{2}T[0-9:.]+Z ")


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def api(path, *, raw=False):
    # Logs can contain ANSI escapes; parse privately, never print raw log data.
    output = subprocess.check_output(
        ["gh", "api", "--allow-escape-sequences", "repos/" + REPO + path],
        timeout=20, stderr=subprocess.DEVNULL)
    return output.decode("utf-8", errors="replace") if raw else json.loads(output)


def identity(base, head, run_id, attempt):
    return {
        "base": base, "head": head, "checkout": git("rev-parse", "HEAD"),
        "tree": git("rev-parse", "HEAD^{tree}"), "run_id": run_id,
        "attempt": attempt, "selection": select(base)._asdict(),
    }


def logged_identity(log):
    # GitHub prepends an ISO timestamp to output lines. Do not accept the
    # echoed shell command, embedded substrings or multiple proof records.
    records = []
    for line in log.splitlines():
        stamp = STAMP.match(line)
        if stamp and line[stamp.end():].startswith(MARKER):
            records.append(json.loads(line[stamp.end() + len(MARKER):]))
    return records[0] if len(records) == 1 else None


def reusable_run(base, source):
    if not SHA.fullmatch(base) or not SHA.fullmatch(source):
        return None
    if git("rev-parse", "HEAD^") != base or git("rev-parse", "HEAD") != source:
        return None
    selected = select(base)
    if selected == Selection("docs", "none", False, False, False, False, False):
        return None  # Already no tests.
    prs = api(f"/commits/{source}/pulls?per_page=100")
    matches = [pr for pr in prs if pr.get("merge_commit_sha") == source
               and pr.get("merged_at") and pr.get("base", {}).get("ref") == "main"
               and (pr.get("head", {}).get("repo") or {}).get("full_name") == REPO]
    if len(matches) != 1:
        return None
    pr = matches[0]
    head = pr["head"]["sha"]
    if not SHA.fullmatch(head):
        return None
    expected_tree = git("rev-parse", "HEAD^{tree}")
    runs = api(f"/actions/workflows/baseline.yml/runs?head_sha={head}&event=pull_request&status=success&per_page=10")
    for run in runs["workflow_runs"]:
        if (run["head_sha"] != head or run["event"] != "pull_request"
                or run["path"] != WORKFLOW or run["status"] != "completed"
                or run["conclusion"] != "success"
                or (run.get("head_repository") or {}).get("full_name") != REPO):
            continue
        run_id, attempt = run["id"], run["run_attempt"]
        jobs = api(f"/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100")
        valid = [job for job in jobs["jobs"] if job["name"] == "baseline"
                 and job["status"] == "completed" and job["conclusion"] == "success"
                 and job["run_id"] == run_id and job["head_sha"] == head
                 and any(step.get("name") == "Record completed PR proof identity"
                         and step.get("conclusion") == "success" for step in job.get("steps", []))]
        if len(valid) != 1:
            continue
        record = logged_identity(api(f"/actions/jobs/{valid[0]['id']}/logs", raw=True))
        if not isinstance(record, dict) or not isinstance(record.get("checkout"), str):
            continue
        if not SHA.fullmatch(record["checkout"]):
            continue
        expected = {"base": base, "head": head, "tree": expected_tree,
                    "run_id": run_id, "attempt": attempt,
                    "checkout": record["checkout"], "selection": selected._asdict()}
        if record != expected:
            continue
        checkout = api(f"/git/commits/{record['checkout']}")
        if (checkout["sha"] == record["checkout"] and checkout["tree"]["sha"] == expected_tree
                and [parent["sha"] for parent in checkout["parents"]] == [base, head]):
            return run_id
    return None


def main():
    if len(sys.argv) != 4:
        sys.exit("Usage: validation_reuse.py record|reuse <base SHA> <source head SHA>")
    mode, base, head = sys.argv[1:]
    if mode == "record":
        if os.environ["GITHUB_EVENT_NAME"] != "pull_request":
            sys.exit("PR proof can only be recorded by the PR workflow")
        print(MARKER + json.dumps(identity(base, head, int(os.environ["GITHUB_RUN_ID"]),
                                           int(os.environ["GITHUB_RUN_ATTEMPT"])), sort_keys=True))
    elif mode == "reuse":
        run = None
        try:
            if (os.environ.get("GITHUB_EVENT_NAME") == "push"
                    and os.environ.get("GITHUB_REPOSITORY") == REPO
                    and os.environ.get("GITHUB_REF") == "refs/heads/main"):
                run = reusable_run(base, head)
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
            print("Exact PR evidence unavailable; run selected validation", file=sys.stderr)
        print("reused=" + str(run is not None).lower())
        if run is not None:
            print(f"source_run={run}")
            print(f"Reusing identical successful PR proof: https://github.com/{REPO}/actions/runs/{run}", file=sys.stderr)
    else:
        sys.exit("Unknown mode")


if __name__ == "__main__":
    main()
