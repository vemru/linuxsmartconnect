import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
import verify_proof as proof

REPO = "vemru/linuxsmartconnect"
RUN_ID = 42
ATTEMPT = 2
HEAD = "a" * 40
MERGE = "b" * 40


def make_run(event="pull_request", head=HEAD, run_id=RUN_ID, attempt=ATTEMPT, repo=REPO):
    return {
        "id": run_id,
        "run_attempt": attempt,
        "head_sha": head,
        "event": event,
        "repository": {"full_name": repo},
        "html_url": "https://evil.example/not-trusted",
    }


def make_job(jid, name, steps, conclusion="success", status="completed", head=HEAD, run_id=RUN_ID, attempt=ATTEMPT):
    return {
        "id": jid,
        "name": name,
        "run_id": run_id,
        "run_attempt": attempt,
        "head_sha": head,
        "status": status,
        "conclusion": conclusion,
        "steps": [{"name": s, "status": "completed", "conclusion": "success"} for s in steps],
    }


def ci_full_jobs(install_smoke=True):
    specs = {**proof.CI_ALWAYS, **proof.CI_FULL, **(proof.CI_INSTALL_SMOKE if install_smoke else {})}
    return [make_job(i + 1, name, steps) for i, (name, steps) in enumerate(specs.items())]


def release_jobs():
    return [make_job(i + 1, name, steps) for i, (name, steps) in enumerate(proof.RELEASE_REQUIRED.items())]


def pages(jobs, total=None):
    return [{"total_count": len(jobs) if total is None else total, "jobs": jobs}]


class VerifyProofTests(unittest.TestCase):
    def check_ci(self, jobs, *, route="full", notes_ok="true", install_smoke="true",
                 event="pull_request", context_sha=MERGE, run=None, expected_head_sha=HEAD):
        return proof.verify(
            "ci", run or make_run(event=event), pages(jobs),
            repo=REPO, run_id=RUN_ID, run_attempt=ATTEMPT,
            expected_head_sha=expected_head_sha, context_sha=context_sha,
            event=event, route=route, notes_ok=notes_ok, install_smoke=install_smoke,
        )

    def check_release(self, jobs, *, event="push", verified_commit=HEAD, context_sha=HEAD, run=None):
        return proof.verify(
            "release", run or make_run(event=event), pages(jobs),
            repo=REPO, run_id=RUN_ID, run_attempt=ATTEMPT,
            expected_head_sha=HEAD, context_sha=context_sha,
            event=event, verified_commit=verified_commit,
        )

    def test_ci_full_pr_passes_and_reports_both_shas_and_safe_url(self):
        jobs = ci_full_jobs()
        jobs[0]["logs"] = "SECRET_RAW_LOG_SHOULD_NOT_APPEAR"
        ok, summary, errors = self.check_ci(jobs)
        self.assertTrue(ok, errors)
        self.assertIn(HEAD, summary)
        self.assertIn(MERGE, summary)
        self.assertIn(f"https://github.com/{REPO}/actions/runs/{RUN_ID}/attempts/{ATTEMPT}", summary)
        self.assertNotIn("evil.example", summary)
        self.assertNotIn("SECRET_RAW_LOG", summary)

    def test_ci_full_without_install_smoke_passes(self):
        ok, _, errors = self.check_ci(ci_full_jobs(install_smoke=False), install_smoke="false")
        self.assertTrue(ok, errors)

    def test_ci_docs_route_passes_with_missing_or_skipped_jobs(self):
        docs_jobs = [make_job(i + 1, name, steps) for i, (name, steps) in enumerate(proof.CI_ALWAYS.items())]
        ok, summary, errors = self.check_ci(docs_jobs, route="docs", event="push", context_sha=HEAD)
        self.assertTrue(ok, errors)
        self.assertIn("CI docs-only", summary)
        docs_jobs.append(make_job(99, "rust", [], conclusion="skipped"))
        docs_jobs.append(make_job(100, "packaging", [], conclusion="skipped"))
        ok, _, errors = self.check_ci(docs_jobs, route="docs", event="push", context_sha=HEAD)
        self.assertTrue(ok, errors)

    def test_release_distinguishes_tag_and_rehearsal(self):
        ok, tag_summary, errors = self.check_release(release_jobs(), event="push")
        self.assertTrue(ok, errors)
        self.assertIn("tag-release", tag_summary)
        ok, reh_summary, errors = self.check_release(release_jobs(), event="workflow_dispatch")
        self.assertTrue(ok, errors)
        self.assertIn("rehearsal", reh_summary)

    def test_negative_missing_skipped_failed_and_incomplete(self):
        # Missing required job
        ok, _, _ = self.check_ci(ci_full_jobs()[:-1])
        self.assertFalse(ok)
        # Skipped required job on full route
        jobs = ci_full_jobs()
        jobs[0]["conclusion"] = "skipped"
        self.assertFalse(self.check_ci(jobs)[0])
        # Failed required step inside otherwise passing job
        jobs = ci_full_jobs()
        for job in jobs:
            if job["name"] == "rust / check-and-test":
                job["steps"][1]["conclusion"] = "skipped"
        self.assertFalse(self.check_ci(jobs)[0])
        # Missing required step
        jobs = release_jobs()
        for job in jobs:
            if job["name"] == "Secret Scanning (Gitleaks)":
                job["steps"] = []
        self.assertFalse(self.check_release(jobs)[0])
        # Incomplete job status
        jobs = ci_full_jobs()
        jobs[0]["status"] = "in_progress"
        self.assertFalse(self.check_ci(jobs)[0])
        # Unexpected non-skipped job on docs-only route
        docs_jobs = [make_job(i + 1, name, steps) for i, (name, steps) in enumerate(proof.CI_ALWAYS.items())]
        docs_jobs.append(make_job(99, "packaging", [], conclusion="failure"))
        self.assertFalse(self.check_ci(docs_jobs, route="docs")[0])

    def test_negative_stale_mismatched_and_malformed_proof(self):
        jobs = ci_full_jobs()
        # Wrong run_id, run_attempt, head_sha on run
        self.assertFalse(self.check_ci(jobs, run=make_run(run_id=999))[0])
        self.assertFalse(self.check_ci(jobs, run=make_run(attempt=1))[0])
        self.assertFalse(self.check_ci(jobs, run=make_run(head=MERGE))[0])
        # Stale job inside matching run (including missing run_id even when id matches RUN_ID)
        stale = ci_full_jobs()
        stale[1]["run_attempt"] = 1
        self.assertFalse(self.check_ci(stale)[0])
        stale = ci_full_jobs()
        stale[1]["head_sha"] = "c" * 40
        self.assertFalse(self.check_ci(stale)[0])
        stale = ci_full_jobs()
        stale[0]["id"] = RUN_ID
        del stale[0]["run_id"]
        self.assertFalse(self.check_ci(stale)[0])
        # Non-PR event requires context_sha == expected_head_sha
        self.assertFalse(self.check_ci(jobs, event="push", context_sha=MERGE)[0])
        # Wrong release verified commit and wrong notes/route
        self.assertFalse(self.check_release(release_jobs(), verified_commit="c" * 40)[0])
        self.assertFalse(self.check_ci(jobs, notes_ok="false")[0])
        self.assertFalse(self.check_ci(jobs, route="unknown")[0])
        # Arbitrary API job name is never reflected in summary
        bad = [make_job(i + 1, name, steps) for i, (name, steps) in enumerate(proof.CI_ALWAYS.items())]
        bad.append(make_job(500, "INJECTED|MARKDOWN`NAME`", [], conclusion="failure"))
        ok, summary, _ = self.check_ci(bad, route="docs")
        self.assertTrue(ok)
        self.assertNotIn("INJECTED", summary)
        # Truncated pagination and duplicate job names fail closed
        self.assertFalse(proof.verify(
            "ci", make_run(), pages(jobs, total=len(jobs) + 1),
            repo=REPO, run_id=RUN_ID, run_attempt=ATTEMPT,
            expected_head_sha=HEAD, context_sha=MERGE, event="pull_request",
            route="full", notes_ok="true",
        )[0])
        dup = ci_full_jobs()
        dup.append(make_job(999, dup[0]["name"], []))
        self.assertFalse(self.check_ci(dup)[0])

    def test_cli_writes_summary_and_exits_nonzero_on_failure(self):
        with tempfile.TemporaryDirectory() as d:
            run_path = Path(d) / "run.json"
            jobs_path = Path(d) / "jobs.json"
            summary_path = Path(d) / "summary.md"
            run_path.write_text(json.dumps(make_run()))
            jobs_path.write_text(json.dumps(pages(ci_full_jobs()[:-1])))
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                code = proof.main([
                    "ci", "--run-json", str(run_path), "--jobs-json", str(jobs_path),
                    "--repo", REPO, "--run-id", str(RUN_ID), "--run-attempt", str(ATTEMPT),
                    "--expected-head-sha", HEAD, "--context-sha", MERGE,
                    "--event", "pull_request", "--route", "full", "--notes-ok", "true",
                    "--summary", str(summary_path),
                ])
            self.assertEqual(code, 1)
            self.assertIn("FAILED", summary_path.read_text())


if __name__ == "__main__":
    unittest.main()
