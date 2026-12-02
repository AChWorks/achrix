# SPDX-License-Identifier: MPL-2.0
"""Plan fresh proofs and reuse only verified, unaffected successful PR proofs.

Each record identifies *fresh* execution, not inherited results. GitHub owns
run/job/checkout identity. Compare complete effective trees using the same
selector; changed proof owners, image or vulnerability data invalidate reuse.
"""
import json
from datetime import datetime
import os
import re
import subprocess
import sys
import time
import urllib.request

from validation_scope import FULL, NONE, from_proofs, proofs, select

REPO = "AChWorks/achrix"
WORKFLOW = ".github/workflows/baseline.yml"
MARKER = "ACHRIX_BASELINE_V2 "
SHA = re.compile(r"[0-9a-f]{40}")
STAMP = re.compile(r"\d{4}-\d{2}-\d{2}T[0-9:.]+Z ")
RECORD_STEP = "Record fresh PR proof identity"
STEPS = {
    "routing_tests": "Validate changed routing and shell entry points",
    "quality_tests": "Check quality-tool guards and formatter failures",
    "packaging_tests": "Check module packaging and release tooling",
    "metadata_tests": "Verify changed OAuth issuer metadata tooling",
}


def git(*args):
    return subprocess.check_output(["git", *args], text=True, stderr=subprocess.PIPE,
                                   timeout=20).strip()


def api(path, *, raw=False):
    data = subprocess.check_output(
        ["gh", "api", "--allow-escape-sequences", "repos/" + REPO + path],
        timeout=20, stderr=subprocess.DEVNULL
    )
    return data.decode("utf-8", errors="replace") if raw else json.loads(data)


def database_stamp():
    try:
        with urllib.request.urlopen("https://vuln.go.dev/index/db.json", timeout=5) as response:
            value = json.load(response)["modified"]
        return value if isinstance(value, str) and re.fullmatch(r"\d{4}-\d{2}-\d{2}T[0-9:.]+Z", value) else ""
    except (OSError, ValueError, KeyError, TypeError):
        return ""


def runner_image():
    os_name, version = os.environ.get("ImageOS"), os.environ.get("ImageVersion")
    return [os_name, version] if os_name and version else []


def logged_identity(log):
    records = []
    for line in log.splitlines():
        stamp = STAMP.match(line)
        if stamp and line[stamp.end():].startswith(MARKER):
            records.append(json.loads(line[stamp.end() + len(MARKER):]))
    return records[0] if len(records) == 1 else None


def same_pr(run, number, branch, merged_heads=()):
    if (run.get("event") != "pull_request" or run.get("path") != WORKFLOW
            or run.get("status") != "completed" or run.get("conclusion") != "success"
            or run.get("head_branch") != branch
            or (run.get("head_repository") or {}).get("full_name") != REPO
            or not SHA.fullmatch(run.get("head_sha") or "")):
        return False
    # GitHub's PR association may project the *current* head/base SHA even
    # for a completed historical run. Use it only for PR/ref association.
    # Immutable run/job head, recorded base/head and provider merge parents
    # are independently checked by prior_proof.
    associations = run.get("pull_requests")
    # After integration/automatic branch deletion GitHub can return an
    # explicitly empty association list. Only a provider-verified merged PR
    # may substitute its own commit membership; conflicting associations do
    # not qualify. prior_proof still binds the exact PR, base, head and tree.
    if associations == []:
        return run["head_sha"] in merged_heads
    return isinstance(associations, list) and any(
        pr.get("number") == number and
        pr.get("base", {}).get("ref") == "main" and
        pr.get("head", {}).get("ref") == branch
        for pr in associations)


def successful_step(job, name):
    steps = [step for step in job.get("steps", []) if step.get("name") == name]
    return len(steps) == 1 and steps[0].get("conclusion") == "success"


def fresh_proofs(record, job):
    selected = record.get("fresh")
    if not isinstance(selected, list) or any(not isinstance(x, str) for x in selected):
        return set()
    fresh = set(selected)
    if len(fresh) != len(selected) or not fresh <= proofs(FULL):
        return set()
    for name in fresh:
        step = ("Run the selected validation" if name.startswith("backend:") else
                "Run the existing HTTPS browser proof" if name.startswith("browser:") else
                STEPS[name])
        if not successful_step(job, step):
            return set()
    return fresh


def prior_proof(run, base, number, image, db):
    run_id, attempt, head = run["id"], run["run_attempt"], run["head_sha"]
    jobs = api(f"/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100")
    valid = [job for job in jobs["jobs"] if job["name"] == "baseline"
             and job["status"] == "completed" and job["conclusion"] == "success"
             and job["run_id"] == run_id and job["head_sha"] == head
             and successful_step(job, RECORD_STEP)]
    if len(valid) != 1:
        return None
    job = valid[0]
    log = api(f"/actions/jobs/{job['id']}/logs", raw=True)
    record = logged_identity(log)
    if not isinstance(record, dict) or not image or record.get("image") != image:
        return None
    expected = dict(base=base, head=head, pr=number, run_id=run_id, attempt=attempt)
    if any(record.get(key) != value for key, value in expected.items()):
        return None
    checkout, tree = record.get("checkout"), record.get("tree")
    if not all(isinstance(value, str) and SHA.fullmatch(value) for value in (checkout, tree)):
        return None
    actual = api(f"/git/commits/{checkout}")
    if (actual["sha"] != checkout or actual["tree"]["sha"] != tree
            or [parent["sha"] for parent in actual["parents"]] != [base, head]):
        return None
    fresh = fresh_proofs(record, job)
    # Bind security reuse to the database actually reported by the scanner,
    # not solely to its before/after metadata endpoint.
    actual_db = {line.split("DB updated: ", 1)[1] for line in log.splitlines()
                 if STAMP.match(line) and line[STAMP.match(line).end():].startswith("DB updated: ")}
    expected_db = datetime.strptime(db, "%Y-%m-%dT%H:%M:%SZ").strftime("%Y-%m-%d %H:%M:%S +0000 UTC") if db else ""
    if not db or record.get("vulnerability_db") != db or actual_db != {expected_db}:
        fresh = {name for name in fresh if not name.startswith("backend:")}
    return checkout, tree, fresh


def unchanged_proofs(checkout, tree):
    if git("rev-parse", "HEAD^{tree}") == tree:
        return proofs(FULL)
    # GitHub may no longer serve a superseded synthetic merge. Missing objects
    # invalidate reuse; never infer unchanged inputs from just a commit title.
    try:
        git("cat-file", "-e", checkout + "^{commit}")
    except subprocess.CalledProcessError:
        git("fetch", "--no-tags", "--depth=1", "origin", checkout)
    if git("rev-parse", checkout + "^{tree}") != tree:
        return set()
    return proofs(FULL) - proofs(select(checkout, whitespace=False))


def pr_context(base, head):
    event = os.environ.get("GITHUB_EVENT_NAME")
    if os.environ.get("GITHUB_REPOSITORY") != REPO:
        return None
    if event == "pull_request":
        with open(os.environ["GITHUB_EVENT_PATH"], encoding="utf-8") as source:
            pr = json.load(source)["pull_request"]
        if (pr["base"]["ref"] != "main" or pr["base"]["sha"] != base
                or pr["head"]["sha"] != head or pr["head"]["repo"]["full_name"] != REPO
                or git("rev-parse", "HEAD^1") != base or git("rev-parse", "HEAD^2") != head):
            return None
        return pr["number"], pr["head"]["ref"], None
    if (event != "push" or os.environ.get("GITHUB_REF") != "refs/heads/main"
            or git("rev-parse", "HEAD") != head or git("rev-parse", "HEAD^") != base):
        return None
    matches = [pr for pr in api(f"/commits/{head}/pulls?per_page=100")
               if pr.get("merge_commit_sha") == head and pr.get("merged_at")
               and pr.get("base", {}).get("ref") == "main"
               and pr.get("base", {}).get("sha") == base
               and (pr.get("base", {}).get("repo") or {}).get("full_name") == REPO
               and (pr.get("head", {}).get("repo") or {}).get("full_name") == REPO
               and SHA.fullmatch(pr.get("head", {}).get("sha") or "")]
    if len(matches) != 1:
        return None
    return matches[0]["number"], matches[0]["head"]["ref"], matches[0]["head"]["sha"]


def reusable(base, head, needed, image, db):
    context = pr_context(base, head)
    if not context or not image:
        return {}
    number, branch, merged_head = context
    # Bounded API page; absence or older evidence simply runs fresh checks.
    from urllib.parse import urlencode
    query = urlencode(dict(branch=branch, event="pull_request", status="success", per_page=20))
    runs = api("/actions/workflows/baseline.yml/runs?" + query)["workflow_runs"]
    reused = {}
    merged_heads = {merged_head} if merged_head else set()
    looked_up_membership = False
    deadline = time.monotonic() + 20  # optimization budget; never a validation limit
    for run in runs:
        if time.monotonic() >= deadline:
            break
        if (merged_head and run.get("pull_requests") == [] and
                run.get("head_sha") not in merged_heads and not looked_up_membership):
            # A follow-up PR run may itself have reused fresh proofs from an
            # earlier head. Recover only known members of this merged PR.
            # Missing/partial history means fresh checks, never assumed reuse.
            looked_up_membership = True
            try:
                merged_heads.update(item["sha"] for item in
                                    api(f"/pulls/{number}/commits?per_page=100")
                                    if SHA.fullmatch(item.get("sha") or ""))
            except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
                pass
        if not same_pr(run, number, branch, merged_heads):
            continue
        try:
            prior = prior_proof(run, base, number, image, db)
            if not prior:
                continue
            checkout, tree, fresh = prior
            available = (needed - reused.keys()) & fresh
            if not available:
                continue
            for proof in available & unchanged_proofs(checkout, tree):
                reused[proof] = run["id"]
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
            continue
        if needed <= reused.keys():
            break
    return reused


def plan(base, head):
    selected = select(base)
    needed = proofs(selected)
    db = database_stamp() if any(name.startswith("backend:") for name in needed) else ""
    reused = {}
    if needed and SHA.fullmatch(base) and SHA.fullmatch(head):
        try:
            reused = reusable(base, head, needed, runner_image(), db)
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
            print("Prior proof unavailable; run selected validation", file=sys.stderr)
    fresh = needed - reused.keys()
    for name, value in from_proofs(fresh)._asdict().items():
        print(f"{name}={str(value).lower() if isinstance(value, bool) else value}")
    print("planned=" + ",".join(sorted(needed)))
    print("fresh=" + ",".join(sorted(fresh)))
    print("reused=" + ",".join(f"{name}@{run}" for name, run in sorted(reused.items())))
    print("vulnerability_db=" + db)
    print(f"Validation selection: {selected}; fresh: {from_proofs(fresh)}", file=sys.stderr)
    if reused:
        print("Reused verified fresh PR proofs: " + json.dumps(reused, sort_keys=True), file=sys.stderr)


def record(base, head):
    try:
        context = pr_context(base, head)
    except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
        context = None
    if not context:
        # Forks and unexpected checkout shapes can still execute ordinary
        # validation; do not publish an eligible reuse record for them.
        return
    fresh = set(filter(None, os.environ["FRESH_PROOFS"].split(",")))
    if not fresh:
        return
    if not fresh <= proofs(select(base)):
        sys.exit("Recorded fresh proofs differ from the selected scope")
    previous_db = os.environ.get("VALIDATION_DB", "")
    current_db = database_stamp() if previous_db else ""
    if previous_db != current_db:
        current_db = ""
    print(MARKER + json.dumps(dict(
        base=base, head=head, pr=context[0], checkout=git("rev-parse", "HEAD"),
        tree=git("rev-parse", "HEAD^{tree}"), run_id=int(os.environ["GITHUB_RUN_ID"]),
        attempt=int(os.environ["GITHUB_RUN_ATTEMPT"]), image=runner_image(),
        vulnerability_db=current_db, fresh=sorted(fresh)), sort_keys=True))


if __name__ == "__main__":
    if len(sys.argv) != 4 or sys.argv[1] not in {"plan", "record"}:
        sys.exit("Usage: validation_reuse.py plan|record <base SHA> <source head SHA>")
    mode, base, head = sys.argv[1:]
    if mode == "plan":
        plan(base, head)
    elif os.environ.get("GITHUB_EVENT_NAME") == "pull_request":
        record(base, head)
