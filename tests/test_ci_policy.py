import importlib.util
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
spec = importlib.util.spec_from_file_location(
    "check_pr", Path(sys.path[0]) / "check-pr.py"
)
policy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(policy)


class PolicyTests(unittest.TestCase):
    def test_routes(self):
        self.assertEqual(policy.route(["README.md", "docs/img/pair.png"]), "docs")
        for paths in ([], ["unknown"], ["README.md", "src/main.rs"],
                      ["docs/site.sh"], ["noctalia-plugin/Main.qml"], ["Cargo.lock"]):
            with self.subTest(paths=paths):
                self.assertEqual(policy.route(paths), "full")

    def test_changelog_requirement(self):
        self.assertTrue(policy.needs_notes(["src/lib.rs"], "Update daemon"))
        self.assertTrue(policy.needs_notes(["unknown"], "fix(gui): title"))
        self.assertTrue(policy.needs_notes(["packaging/appimage/AppRun.sh"], "Package it"))
        for paths in (["README.md"], ["tests/handshake.rs"], [".github/test.yml"],
                      ["Cargo.toml", "Cargo.lock"], ["fex/src/mock_tests.rs"]):
            self.assertFalse(policy.needs_notes(paths, "Maintenance"))

    def test_meaningful_notes(self):
        old = "### [Unreleased]\n\n### Fixed\n\n- Existing.\n\n## [0.4.0] - 2026-11-27\n"
        normalized = old.replace("### [Unreleased]", "## [Unreleased]")
        self.assertFalse(policy.notes_added(old, normalized))
        self.assertFalse(policy.notes_added(normalized, normalized.replace("- Existing.", " ")))
        self.assertTrue(policy.notes_added(old, normalized.replace("- Existing.", "- Existing.\n- New fix.")))
        self.assertFalse(policy.notes_added(normalized, normalized.replace("### Fixed", "### Added")))
        self.assertFalse(policy.notes_added(normalized, normalized.replace(
            "## [0.4.0]", "## Other documentation\n\n- Unrelated bullet.\n\n## [0.4.0]"
        )))

    def test_rollover_requires_exact_complete_notes(self):
        old = "## [Unreleased]\n\n- Fix A.\n  Complete note.\n\n## [0.4.0] - 2026-11-27\n"
        new = old.replace("- Fix A.", "## [0.4.1] - 2026-12-01\n\n- Fix A.")
        self.assertEqual(policy.rollover_version(old, new), "0.4.1")
        self.assertIsNone(policy.rollover_version(old, new.replace("2026-12-01", "2026-99-99")))
        self.assertIsNone(policy.rollover_version(old, new.replace("0.4.1", "invalid")))
        self.assertIsNone(policy.rollover_version(old, new.replace("## [Unreleased]", "")))
        self.assertIsNone(policy.rollover_version(old, new.replace("  Complete note.\n", "")))

    def test_both_sides_of_a_rename_are_classified(self):
        self.assertEqual(policy.route(["packaging/install.sh", "docs/install.md"]), "full")
        self.assertTrue(policy.needs_notes(["src/deleted.rs"], "Remove code"))


if __name__ == "__main__":
    unittest.main()
