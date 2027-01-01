"""Fail-closed verifier for GitHub Actions CI and Release job/step proof."""
import argparse
import json
from pathlib import Path
import re
import sys

SHA_RE = re.compile(r"^[0-9a-f]{40}$")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")

CI_ALWAYS = {
    "changes": ("Evaluate PR route and changelog",),
    "docs / links": ("Check documentation links",),
    "Secret Scanning (Gitleaks)": ("Run Gitleaks",),
}
CI_FULL = {
    "rust / check-and-test": ("Check formatting", "Run clippy", "Run workspace tests"),
    "rust / dependency-policy": ("Check advisories and licenses",),
    "packaging": (
        "Check packaging scripts",
        "Test smartconnect-share",
        "Test web-install",
        "Run Python unit tests",
    ),
}
CI_INSTALL_SMOKE = {
    f"Install Smoke Test ({distro})": (
        "Assert root execution refusal in install.sh",
        "Setup unprivileged user and run smoke tests",
    )
    for distro in ("archlinux", "fedora-44", "ubuntu-24.04")
}
CI_DOCS_SKIP_NAMES = ("rust", "install-smoke-test", *CI_FULL.keys(), *CI_INSTALL_SMOKE.keys())

RELEASE_REQUIRED = {
    "metadata": ("Verify the release commit", "Test release metadata", "Check release metadata"),
    "quality / check-and-test": ("Check formatting", "Run clippy", "Run workspace tests"),
    "quality / dependency-policy": ("Check advisories and licenses",),
    "Secret Scanning (Gitleaks)": ("Run Gitleaks",),
    "packaging-tests": (
        "Check packaging scripts",
        "Test smartconnect-share",
        "Test web-install",
        "Run Python unit tests",
    ),
    "build-appimage": ("Test web-install", "Build the x86-64 AppImage", "Smoke-test and stage AppImage"),
    "build-arch": ("Build Arch Linux package", "Smoke-test Arch package install"),
    "build-fedora": ("Build Fedora 44 RPM", "Sign and verify Fedora RPM", "Smoke-test Fedora 44 RPM install"),
    "build-debian": ("Build Debian 13 .deb", "Smoke-test Debian 13 .deb install"),
}


def load_jobs(payload):
    pages = [payload] if isinstance(payload, dict) else payload
    if not isinstance(pages, list) or not pages:
        raise ValueError("Jobs payload must be a non-empty JSON page list or object.")
    total, jobs = None, []
    for page in pages:
        if not isinstance(page, dict) or not isinstance(page.get("jobs"), list):
            raise ValueError("Invalid jobs page object.")
        page_total = page.get("total_count")
        if not isinstance(page_total, int) or isinstance(page_total, bool) or page_total < 0:
            raise ValueError("Invalid total_count in jobs page.")
        total = page_total if total is None else total
        if page_total != total:
            raise ValueError("Inconsistent total_count across jobs pages.")
        jobs.extend(page["jobs"])
    if len(jobs) != total:
        raise ValueError(f"Incomplete jobs proof: got {len(jobs)}, expected {total}.")
    by_name, seen_ids = {}, set()
    for job in jobs:
        if not isinstance(job, dict):
            raise ValueError("Job entry is not an object.")
        jid, name = job.get("id"), job.get("name")
        if not isinstance(jid, int) or isinstance(jid, bool) or jid <= 0 or jid in seen_ids:
            raise ValueError("Invalid or duplicate job id.")
        if not isinstance(name, str) or not name or name in by_name:
            raise ValueError("Invalid or duplicate job name.")
        seen_ids.add(jid)
        by_name[name] = job
    return by_name


def check_identity(obj, *, id_field, run_id, run_attempt, expected_head_sha, label):
    if obj.get(id_field) != run_id:
        return f"{label}: {id_field} mismatch"
    if obj.get("run_attempt") != run_attempt:
        return f"{label}: run_attempt mismatch (stale proof)"
    if obj.get("head_sha") != expected_head_sha:
        return f"{label}: head_sha mismatch (stale or wrong commit)"
    return None


def verify(
    mode,
    run,
    jobs_payload,
    *,
    repo,
    run_id,
    run_attempt,
    expected_head_sha,
    context_sha,
    event,
    route=None,
    notes_ok=None,
    install_smoke="true",
    verified_commit=None,
):
    if not REPO_RE.fullmatch(repo or ""):
        raise ValueError(f"Invalid repository: {repo!r}")
    if not isinstance(run_id, int) or isinstance(run_id, bool) or run_id <= 0:
        raise ValueError(f"Invalid run_id: {run_id!r}")
    if not isinstance(run_attempt, int) or isinstance(run_attempt, bool) or run_attempt <= 0:
        raise ValueError(f"Invalid run_attempt: {run_attempt!r}")
    if not SHA_RE.fullmatch(expected_head_sha or "") or not SHA_RE.fullmatch(context_sha or ""):
        raise ValueError("Commit SHAs must be 40-char lowercase hex.")

    run_url = f"https://github.com/{repo}/actions/runs/{run_id}/attempts/{run_attempt}"
    errors, rows = [], []
    if event != "pull_request" and context_sha != expected_head_sha:
        errors.append(f"context_sha must equal head_sha for event {event!r}.")

    if mode == "ci":
        label = "CI docs-only" if route == "docs" else ("CI full" if route == "full" else "CI invalid")
        if route not in ("docs", "full"):
            errors.append(f"Invalid CI route: {route!r}.")
        if notes_ok != "true":
            errors.append("Changelog check did not pass (notes-ok != true).")
        if install_smoke not in ("true", "false"):
            errors.append(f"Invalid install_smoke flag: {install_smoke!r}.")
        extra_full = {**CI_FULL, **(CI_INSTALL_SMOKE if install_smoke == "true" else {})}
        required = {**CI_ALWAYS, **(extra_full if route == "full" else {})}
    elif mode == "release":
        if not SHA_RE.fullmatch(verified_commit or ""):
            raise ValueError("verified_commit must be 40-char lowercase hex.")
        label = (
            "tag-release"
            if event == "push"
            else ("rehearsal (no publish/attestation)" if event == "workflow_dispatch" else "invalid")
        )
        if event not in ("push", "workflow_dispatch"):
            errors.append(f"Unsupported release event: {event!r}.")
        if verified_commit != expected_head_sha:
            errors.append("Verified release commit does not match expected head_sha.")
        required = RELEASE_REQUIRED
    else:
        raise ValueError(f"Unsupported mode: {mode!r}")

    try:
        if not isinstance(run, dict):
            raise ValueError("Run payload must be a JSON object.")
        if (run.get("repository") or {}).get("full_name") != repo:
            raise ValueError("Run repository mismatch.")
        if run.get("event") != event:
            raise ValueError("Run event mismatch.")
        if err := check_identity(run, id_field="id", run_id=run_id, run_attempt=run_attempt, expected_head_sha=expected_head_sha, label="run"):
            raise ValueError(err)
        by_name = load_jobs(jobs_payload)
    except ValueError as error:
        errors.append(str(error))
        by_name = None

    if by_name is not None:
        for job_name, req_steps in required.items():
            job = by_name.get(job_name)
            if job is None:
                rows.append((job_name, "success", "missing", f"0/{len(req_steps)}", "FAIL"))
                errors.append(f"{job_name}: missing job")
                continue
            if err := check_identity(job, id_field="run_id", run_id=run_id, run_attempt=run_attempt, expected_head_sha=expected_head_sha, label=job_name):
                rows.append((job_name, "success", "invalid", f"0/{len(req_steps)}", "FAIL"))
                errors.append(err)
                continue
            state = f"{job.get('status')}/{job.get('conclusion')}"
            if state != "completed/success" or not isinstance(job.get("steps"), list):
                rows.append((job_name, "completed/success", state, f"0/{len(req_steps)}", "FAIL"))
                errors.append(f"{job_name}: job state is {state}")
                continue
            passed, step_errs = 0, []
            for req in req_steps:
                matches = [s for s in job["steps"] if isinstance(s, dict) and s.get("name") == req]
                if len(matches) != 1 or f"{matches[0].get('status')}/{matches[0].get('conclusion')}" != "completed/success":
                    step_errs.append(f"step {req!r} missing/not-success")
                else:
                    passed += 1
            status = "pass" if not step_errs else "FAIL"
            rows.append((job_name, "completed/success", state, f"{passed}/{len(req_steps)}", status))
            errors.extend(f"{job_name}: {e}" for e in step_errs)

        if mode == "ci" and route == "docs":
            for name in CI_DOCS_SKIP_NAMES:
                if name not in by_name:
                    continue
                job = by_name[name]
                if err := check_identity(job, id_field="run_id", run_id=run_id, run_attempt=run_attempt, expected_head_sha=expected_head_sha, label=name):
                    rows.append((name, "completed/skipped", "invalid", "n/a", "FAIL"))
                    errors.append(err)
                    continue
                state = f"{job.get('status')}/{job.get('conclusion')}"
                ok = state == "completed/skipped"
                rows.append((name, "completed/skipped", state, "n/a", "pass" if ok else "FAIL"))
                if not ok:
                    errors.append(f"{name}: expected skipped on docs-only route, got {state}")
            rows.append(("docs-only skips", "via needs", "delegated", "n/a", "info"))

    lines = [
        f"## Verification Proof: {'PASSED' if not errors else 'FAILED'}",
        f"- **Mode:** `{mode}` ({label}) | **Event:** `{event}`",
        f"- **Run:** [{run_id} (attempt {run_attempt})]({run_url})",
        f"- **Head SHA:** [`{expected_head_sha}`](https://github.com/{repo}/commit/{expected_head_sha})",
    ]
    if context_sha != expected_head_sha:
        lines.append(f"- **Context / merge SHA:** [`{context_sha}`](https://github.com/{repo}/commit/{context_sha})")
    if verified_commit:
        lines.append(f"- **Release commit:** [`{verified_commit}`](https://github.com/{repo}/commit/{verified_commit})")
    lines += [
        "",
        "| Job | Expected | Actual | Steps | Status |",
        "|---|---|---|---|---|",
        *[f"| `{j}` | `{e}` | `{a}` | `{s}` | {st} |" for j, e, a, s, st in rows],
    ]
    if errors:
        lines += ["", "### Failures", *[f"- {err}" for err in errors]]
    lines.append("\n> Raw logs are intentionally excluded from this summary.\n")
    return not errors, "\n".join(lines), errors


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="mode", required=True)
    for name in ("ci", "release"):
        p = sub.add_parser(name)
        p.add_argument("--run-json", type=Path, required=True)
        p.add_argument("--jobs-json", type=Path, required=True)
        p.add_argument("--repo", required=True)
        p.add_argument("--run-id", type=int, required=True)
        p.add_argument("--run-attempt", type=int, required=True)
        p.add_argument("--expected-head-sha", required=True)
        p.add_argument("--context-sha")
        p.add_argument("--event", required=True)
        p.add_argument("--summary", type=Path)
        if name == "ci":
            p.add_argument("--route", required=True)
            p.add_argument("--notes-ok", required=True)
            p.add_argument("--install-smoke", default="true")
        else:
            p.add_argument("--verified-commit", required=True)
    args = parser.parse_args(argv)
    try:
        run = json.loads(args.run_json.read_text(encoding="utf-8"))
        jobs = json.loads(args.jobs_json.read_text(encoding="utf-8"))
        ok, summary, errors = verify(
            args.mode,
            run,
            jobs,
            repo=args.repo,
            run_id=args.run_id,
            run_attempt=args.run_attempt,
            expected_head_sha=args.expected_head_sha,
            context_sha=args.context_sha or args.expected_head_sha,
            event=args.event,
            route=getattr(args, "route", None),
            notes_ok=getattr(args, "notes_ok", None),
            install_smoke=getattr(args, "install_smoke", "true"),
            verified_commit=getattr(args, "verified_commit", None),
        )
    except (OSError, UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
        print(f"Proof verification error: {error}", file=sys.stderr)
        return 1
    if args.summary:
        with args.summary.open("a", encoding="utf-8") as stream:
            stream.write(summary)
    print(summary, end="")
    if not ok:
        for err in errors:
            print(f"::error::Proof gate failed: {err}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
