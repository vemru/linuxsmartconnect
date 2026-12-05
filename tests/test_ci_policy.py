import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location(
    "check_pr", Path(__file__).resolve().parents[1] / ".github/scripts/check-pr.py"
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
                      ["Cargo.toml", "Cargo.lock"]):
            self.assertFalse(policy.needs_notes(paths, "Maintenance"))

    def test_meaningful_notes(self):
        old = "### [Unreleased]\n\n### Fixed\n\n- Existing.\n\n## [0.4.0] - 2026-11-27\n"
        self.assertFalse(policy.notes_added(old, old.replace("### [Unreleased]", "## [Unreleased]")))
        self.assertFalse(policy.notes_added(old, old.replace("- Existing.", " ")))
        self.assertTrue(policy.notes_added(old, old.replace("- Existing.", "- Existing.\n- New fix.")))
        self.assertFalse(policy.notes_added(old, old.replace("### Fixed", "### Added")))

    def test_both_sides_of_a_rename_are_classified(self):
        self.assertEqual(policy.route(["packaging/install.sh", "docs/install.md"]), "full")
        self.assertTrue(policy.needs_notes(["src/deleted.rs"], "Remove code"))


if __name__ == "__main__":
    unittest.main()
