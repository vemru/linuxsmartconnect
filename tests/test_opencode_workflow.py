"""Tests for OpenCode workflow secret-scanning and inert-rendering safeguards."""
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile
import textwrap
import unittest


WORKFLOW_PATH = Path(__file__).resolve().parents[1] / ".github/workflows/opencode.yml"
PINNED_VERSION = "8.30.1"
PINNED_SHA256 = "551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb"


def load_step_scripts(workflow_text: str) -> dict[str, str]:
    """Extract `run: |` block scripts keyed by step name using stdlib only."""
    steps: dict[str, str] = {}
    lines = workflow_text.splitlines()
    i = 0
    current_name = None
    while i < len(lines):
        line = lines[i]
        name_match = re.match(r"^      - name:\s*(.+?)\s*$", line)
        if name_match:
            current_name = name_match.group(1)
            i += 1
            continue
        if current_name and re.match(r"^        run:\s*\|\s*$", line):
            i += 1
            block = []
            while i < len(lines) and (lines[i].startswith("          ") or lines[i] == ""):
                block.append(lines[i][10:] if lines[i].startswith("          ") else "")
                i += 1
            steps[current_name] = "\n".join(block).rstrip() + "\n"
            continue
        i += 1
    return steps


def extract_heredoc(script: str, marker: str) -> str:
    pattern = re.compile(rf"<<'{re.escape(marker)}'[^\n]*\n(.*?)\n{re.escape(marker)}(?:\n|\Z)", re.DOTALL)
    match = pattern.search(script)
    if not match:
        raise AssertionError(f"Heredoc {marker!r} not found")
    return match.group(1) + "\n"


def synthetic_github_pat() -> str:
    # Split prefix so repository secret scans do not treat this test fixture as a real leak.
    return "ghp" + "_" + "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"


class OpenCodeWorkflowStaticTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow_text = WORKFLOW_PATH.read_text(encoding="utf-8")
        cls.steps = load_step_scripts(cls.workflow_text)

    def test_preserves_read_only_no_checkout_and_permissions(self):
        self.assertNotIn("actions/checkout", self.workflow_text)
        self.assertIn("permissions:\n  contents: read\n", self.workflow_text)
        self.assertIn(
            "    permissions:\n"
            "      contents: read\n"
            "      issues: write\n"
            "      pull-requests: read\n",
            self.workflow_text,
        )
        self.assertIn('permission: "deny"', self.workflow_text)
        self.assertIn('share: "disabled"', self.workflow_text)

    def test_pins_gitleaks_release_and_checksum(self):
        install = self.steps["Install and verify Gitleaks"]
        self.assertIn(f'GITLEAKS_VERSION="{PINNED_VERSION}"', install)
        self.assertIn(f'GITLEAKS_SHA256="{PINNED_SHA256}"', install)
        self.assertIn("gitleaks_${GITLEAKS_VERSION}_linux_x64.tar.gz", install)
        self.assertIn("sha256sum -c -", install)

    def test_step_order_and_secret_isolation(self):
        names = list(self.steps.keys())
        self.assertLess(names.index("Collect issue or PR context as text"), names.index("Scan context before calling provider"))
        self.assertLess(names.index("Scan context before calling provider"), names.index("Generate a read-only review"))
        self.assertLess(names.index("Generate a read-only review"), names.index("Scan raw review and render inert comment"))
        self.assertLess(names.index("Scan raw review and render inert comment"), names.index("Scan final comment and post review"))
        self.assertEqual(names[-1], "Clean temporary review files")

        # Provider API key must only appear in the generation step.
        self.assertEqual(self.workflow_text.count("secrets.OPENCODE_PROVIDER_API_KEY"), 1)
        for name, script in self.steps.items():
            if name != "Generate a read-only review":
                self.assertNotIn("OPENCODE_PROVIDER_API_KEY", script)
        self.assertIn("unverified static analysis", self.steps["Generate a read-only review"].lower())
        self.assertIn("do not claim to have run commands, builds, tests", self.steps["Generate a read-only review"].lower())
        self.assertIn('"$GITLEAKS_DIR/scan.sh" "$REVIEW_DIR/comment.md" "comment.md"', self.steps["Scan final comment and post review"])
        self.assertIn('if: always()', self.workflow_text)


class OpenCodeRenderTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        workflow_text = WORKFLOW_PATH.read_text(encoding="utf-8")
        steps = load_step_scripts(workflow_text)
        cls.render_script = extract_heredoc(steps["Scan raw review and render inert comment"], "PY")

    def run_render(self, content: str) -> str:
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "review.md"
            dst = Path(tmp) / "comment.md"
            src.write_text(content, encoding="utf-8")
            proc = subprocess.run(
                ["python3", "-", str(src), str(dst)],
                input=self.render_script,
                text=True,
                capture_output=True,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr)
            return dst.read_text(encoding="utf-8")

    def assert_single_inert_fence(self, comment: str) -> tuple[str, str]:
        self.assertIn("### OpenCode review (unverified static analysis)", comment)
        self.assertIn("No repository checkout, commands, builds, or tests were run", comment)
        fence_match = re.search(r"\n\n([`~]{3,})text\n(.*)\n\1\n\Z", comment, re.DOTALL)
        self.assertIsNotNone(fence_match, msg=f"Missing inert fence in:\n{comment!r}")
        fence, body = fence_match.group(1), fence_match.group(2)
        fence_char = fence[0]
        # No line inside the fenced body may start with a closing fence sequence of the same char.
        closing_re = re.compile(rf"^ {{0,3}}{re.escape(fence_char)}{{{len(fence)},}}[ \t]*$", re.MULTILINE)
        self.assertIsNone(closing_re.search(body), msg="Fence breakout detected!")
        return fence, body

    def test_renders_normal_review_as_inert_unverified_analysis(self):
        comment = self.run_render("All good here.\n- Consider checking bounds.\n")
        fence, body = self.assert_single_inert_fence(comment)
        self.assertEqual(fence, "```")
        self.assertIn("Consider checking bounds.", body)

    def test_prevents_image_and_html_injection_and_fence_breakout(self):
        payload = textwrap.dedent(
            """\
            ![tracker](https://attacker.example/pixel.png)
            <img src="https://attacker.example/x.png" onerror="alert(1)">
            ```
            ![breakout3](https://attacker.example/3.png)
            ````
            ~~~
            ![breakout4](https://attacker.example/4.png)
            <svg onload="alert(1)"></svg>
            """
        )
        comment = self.run_render(payload)
        fence, body = self.assert_single_inert_fence(comment)
        # Body contains 4 consecutive backticks and 3 consecutive tildes, so 4 tildes wins.
        self.assertEqual(fence, "~~~~")
        self.assertIn("![breakout4](https://attacker.example/4.png)", body)
        self.assertIn("<img src=\"https://attacker.example/x.png\"", body)

    def test_truncates_oversized_and_adversarial_backtick_output(self):
        comment = self.run_render("é" * 60000)
        self.assertLessEqual(len(comment), 65536)
        self.assert_single_inert_fence(comment)
        self.assertIn("[Review truncated to fit GitHub comment limits.]", comment)

        adversarial = "`" * 40000 + "\n![x](https://attacker.example/p.png)\n"
        comment2 = self.run_render(adversarial)
        self.assertLessEqual(len(comment2), 65536)
        fence2, _ = self.assert_single_inert_fence(comment2)
        self.assertEqual(fence2, "~~~")

    def test_rejects_empty_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "review.md"
            dst = Path(tmp) / "comment.md"
            src.write_text("   \r\n\x00  ", encoding="utf-8")
            proc = subprocess.run(
                ["python3", "-", str(src), str(dst)],
                input=self.render_script,
                text=True,
                capture_output=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertFalse(dst.exists())


@unittest.skipUnless(shutil.which("gitleaks") and shutil.which("jq"), "gitleaks and jq required")
class OpenCodeScanTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        workflow_text = WORKFLOW_PATH.read_text(encoding="utf-8")
        steps = load_step_scripts(workflow_text)
        cls.scan_script = extract_heredoc(steps["Install and verify Gitleaks"], "EOF")
        cls.render_script = extract_heredoc(steps["Scan raw review and render inert comment"], "PY")
        cls.gitleaks_bin = shutil.which("gitleaks")

    def run_scan(self, content: bytes, *, gitleaks_bin: str | None = None, extra_env: dict | None = None, cwd: Path | None = None, missing: bool = False):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            scan_sh = tmp_path / "scan.sh"
            scan_sh.write_text(self.scan_script, encoding="utf-8")
            scan_sh.chmod(0o755)
            target = tmp_path / "target.md"
            if not missing:
                target.write_bytes(content)
            runner_temp = tmp_path / "runner-temp"
            runner_temp.mkdir()
            env = os.environ.copy()
            env["RUNNER_TEMP"] = str(runner_temp)
            env["GITLEAKS_BIN"] = gitleaks_bin if gitleaks_bin is not None else self.gitleaks_bin
            if extra_env:
                env.update(extra_env)
            proc = subprocess.run(
                ["bash", str(scan_sh), str(target), "target.md"],
                cwd=str(cwd or tmp_path),
                env=env,
                capture_output=True,
                text=True,
            )
            # Confirm scan.sh cleaned up its temporary directory.
            self.assertEqual(list(runner_temp.iterdir()), [])
            return proc

    def test_allows_clean_context_and_review(self):
        proc = self.run_scan(b"Clean issue description and PR diff.\nNo secrets here.\n")
        self.assertEqual(proc.returncode, 0, msg=proc.stderr + proc.stdout)
        self.assertIn("Secret scan passed", proc.stdout)

    def test_blocks_synthetic_leak_without_printing_secret(self):
        secret = synthetic_github_pat()
        proc = self.run_scan(f"token = {secret}\n".encode())
        self.assertNotEqual(proc.returncode, 0)
        combined = proc.stdout + proc.stderr
        self.assertNotIn(secret, combined)
        self.assertIn("1 potential secret finding(s) detected", combined)

    def test_blocks_synthetic_leak_even_with_inline_allow_and_ambient_ignores(self):
        secret = synthetic_github_pat()
        with tempfile.TemporaryDirectory() as ambient:
            ambient_path = Path(ambient)
            # Ambient .gitleaksignore and permissive GITLEAKS_CONFIG must not suppress leaks.
            (ambient_path / ".gitleaksignore").write_text("stdin:github-pat:1\n", encoding="utf-8")
            permissive_cfg = ambient_path / "empty.toml"
            permissive_cfg.write_text("[allowlist]\nregexes = ['.*']\n", encoding="utf-8")
            proc = self.run_scan(
                f"token = {secret} # gitleaks:allow\n".encode(),
                extra_env={"GITLEAKS_CONFIG": str(permissive_cfg)},
                cwd=ambient_path,
            )
        self.assertNotEqual(proc.returncode, 0)
        self.assertNotIn(secret, proc.stdout + proc.stderr)

    def test_blocks_leak_inside_rendered_inert_comment(self):
        secret = synthetic_github_pat()
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "review.md"
            dst = Path(tmp) / "comment.md"
            src.write_text(f"Found key: {secret}\n", encoding="utf-8")
            r = subprocess.run(
                ["python3", "-", str(src), str(dst)],
                input=self.render_script,
                text=True,
                capture_output=True,
            )
            self.assertEqual(r.returncode, 0, msg=r.stderr)
            proc = self.run_scan(dst.read_bytes())
        self.assertNotEqual(proc.returncode, 0)
        self.assertNotIn(secret, proc.stdout + proc.stderr)

    def test_fails_closed_on_missing_empty_or_broken_scanner(self):
        self.assertNotEqual(self.run_scan(b"", missing=True).returncode, 0)
        self.assertNotEqual(self.run_scan(b"").returncode, 0)
        with tempfile.TemporaryDirectory() as tmp:
            bad = Path(tmp) / "fake-gitleaks"
            bad.write_text("#!/usr/bin/env bash\nexit 2\n", encoding="utf-8")
            bad.chmod(bad.stat().st_mode | stat.S_IXUSR)
            proc = self.run_scan(b"clean text\n", gitleaks_bin=str(bad))
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("exit code 2", proc.stderr)

            # A stub that exits 0 without writing an empty JSON report must still fail closed.
            silent = Path(tmp) / "silent-gitleaks"
            silent.write_text("#!/usr/bin/env bash\nexit 0\n", encoding="utf-8")
            silent.chmod(silent.stat().st_mode | stat.S_IXUSR)
            proc2 = self.run_scan(b"clean text\n", gitleaks_bin=str(silent))
            self.assertNotEqual(proc2.returncode, 0)
            self.assertIn("empty findings report", proc2.stderr)


if __name__ == "__main__":
    unittest.main()
