#!/usr/bin/env python3
"""Deduplicated GitHub Issue alerting & auto-recovery for outer-loop CI runs."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

LABEL = "outer-loop-failure"


def run_gh(args: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["gh", *args],
        capture_output=True,
        text=True,
        check=check,
    )


def find_open_issue(repo: str) -> int | None:
    res = run_gh(
        [
            "issue", "list", "-R", repo,
            "--label", LABEL, "--state", "open",
            "--limit", "1", "--json", "number",
        ],
        check=False,
    )
    if res.returncode != 0:
        return None
    try:
        items = json.loads(res.stdout or "[]")
    except json.JSONDecodeError:
        return None
    return items[0]["number"] if items else None


def tail_failed_logs(repo: str, run_id: str) -> str:
    res = run_gh(["run", "view", run_id, "-R", repo, "--log-failed"], check=False)
    text = (res.stdout or res.stderr or "").strip()
    if not text:
        return "(no failed job logs available)"
    lines = text.splitlines()[-60:]
    joined = "\n".join(lines)
    if len(joined) > 4000:
        joined = joined[-4000:]
    return joined


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--status", choices=("success", "failure"), required=True)
    parser.add_argument("--workflow", default="Outer Loop")
    parser.add_argument("--failed-jobs", default="")
    args = parser.parse_args(argv)

    repo = os.environ["GITHUB_REPOSITORY"]
    run_id = os.environ["GITHUB_RUN_ID"]
    sha = os.environ.get("GITHUB_SHA", "")
    ref_name = os.environ.get("GITHUB_REF_NAME", "")
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    run_url = f"{server}/{repo}/actions/runs/{run_id}"

    existing = find_open_issue(repo)

    if args.status == "success":
        if existing is not None:
            run_gh(
                [
                    "issue", "close", str(existing), "-R", repo,
                    "--comment",
                    f"Recovered on `{ref_name}` (`{sha[:7]}`): {run_url}",
                ],
                check=False,
            )
            print(f"Closed recovered alert issue #{existing}")
        else:
            print("Outer loop succeeded; no open alert issue to close.")
        return 0

    run_gh(
        [
            "label", "create", LABEL, "-R", repo,
            "--description", "Automated outer-loop integration CI failure alert",
            "--color", "B60205", "--force",
        ],
        check=False,
    )

    excerpt = tail_failed_logs(repo, run_id)
    body = (
        f"## {args.workflow} failure\n\n"
        f"- **Branch:** `{ref_name}`\n"
        f"- **Commit:** `{sha}`\n"
        f"- **Run:** {run_url}\n"
        f"- **Failed jobs:** `{args.failed_jobs or 'unknown'}`\n\n"
        f"<details><summary>Last failed log lines</summary>\n\n"
        f"```text\n{excerpt}\n```\n\n</details>\n"
    )

    if existing is not None:
        run_gh(["issue", "comment", str(existing), "-R", repo, "--body", body], check=True)
        issue_num = existing
        print(f"Updated alert issue #{issue_num}")
    else:
        title = f"[Outer Loop] {args.workflow} failed on {ref_name}"
        res = run_gh(
            ["issue", "create", "-R", repo, "--title", title, "--label", LABEL, "--body", body],
            check=True,
        )
        url = res.stdout.strip().splitlines()[-1]
        issue_num = int(url.rstrip("/").split("/")[-1])
        print(f"Created alert issue #{issue_num}")

    gh_out = os.environ.get("GITHUB_OUTPUT")
    if gh_out:
        with Path(gh_out).open("a", encoding="utf-8") as fh:
            fh.write(f"issue_number={issue_num}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
