#!/usr/bin/env bash
# Guarded autonomous triage & draft-PR autofix for outer-loop integration failures.
# Runs only when OPENAI_API_KEY or ANTHROPIC_API_KEY is configured as a repository secret;
# otherwise exits cleanly after the deduplicated GitHub Issue alert has been created/updated.
set -euo pipefail

ISSUE_NUMBER="${ISSUE_NUMBER:-}"
TEST_CMD="${AUTOFIX_TEST_CMD:-}"
WORKFLOW_NAME="${WORKFLOW_NAME:-Outer Loop}"

if [[ -z "${OPENAI_API_KEY:-}" && -z "${ANTHROPIC_API_KEY:-}" ]]; then
  {
    echo "### Outer-Loop Agent Autofix"
    echo "- Alert issue: #${ISSUE_NUMBER:-n/a}"
    echo "- Autofix skipped: set \`OPENAI_API_KEY\` or \`ANTHROPIC_API_KEY\` in repository secrets to enable automated draft fix PRs."
  } >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
  exit 0
fi

BRANCH="autofix/outer-loop-${GITHUB_RUN_ID:-manual}"
LOG_FILE="$(mktemp)"
trap 'rm -f "$LOG_FILE"' EXIT
gh run view "${GITHUB_RUN_ID}" -R "${GITHUB_REPOSITORY}" --log-failed 2>&1 | tail -n 120 > "$LOG_FILE" || true

PROMPT="Outer-loop workflow '${WORKFLOW_NAME}' failed on ${GITHUB_REPOSITORY} (issue #${ISSUE_NUMBER}).
Diagnose the root cause from the failure log below and apply the minimal fix (fix the bug or fix/delete a genuinely flaky test; do NOT add useless tests or blind retries).
Verification command: ${TEST_CMD:-run the repository test suite}.

Failure log excerpt:
$(cat "$LOG_FILE")"

git config user.name "github-actions[bot]"
git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
git checkout -b "$BRANCH"

if [[ -n "${OPENAI_API_KEY:-}" ]]; then
  npx --yes @openai/codex exec --full-auto "$PROMPT" || true
elif [[ -n "${ANTHROPIC_API_KEY:-}" ]]; then
  npx --yes @anthropic-ai/claude-code -p "$PROMPT" --permission-mode acceptEdits || true
fi

if [[ -z "$(git status --porcelain)" ]]; then
  echo "Agent produced no changes for issue #${ISSUE_NUMBER}." >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
  exit 0
fi

if [[ -n "$TEST_CMD" ]]; then
  bash -c "$TEST_CMD"
fi

git add -A
git commit -m "fix(ci): resolve outer-loop failure from run ${GITHUB_RUN_ID}"
git push -u origin "$BRANCH"
PR_URL=$(gh pr create --draft \
  --title "fix(ci): resolve ${WORKFLOW_NAME} failure (#${ISSUE_NUMBER})" \
  --body "Automated draft fix for outer-loop failure in run ${GITHUB_RUN_ID}.

Fixes #${ISSUE_NUMBER}" \
  --head "$BRANCH")
echo "Opened draft autofix PR: ${PR_URL}" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
