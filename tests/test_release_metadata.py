from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
import release_metadata as release


class ReleaseMetadataTests(unittest.TestCase):
    def test_versions(self):
        self.assertEqual(release.version_metadata("1.2.3"), ("1.2.3", False))
        self.assertEqual(release.version_metadata("1.2.3-rc.2"), ("1.2.3rc.2", True))
        for bad in ("1.02.3", "1.2.3-rc.02", "v1.2.3", "1.2.3+build", "1.2.3-anything"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                release.version_metadata(bad)

    def test_exact_changelog_entry(self):
        changelog = (
            "## [Unreleased]\n\n- Pending.\n\n"
            "## [1.2.30] - 2026-11-28\n\n- Later.\n\n"
            "## [1.2.3] - 2026-11-27\n\n### Fixed\n\n- This one.\n\n"
            "## [1.2.2] - 2026-11-26\n\n- Older.\n"
        )
        self.assertEqual(release.release_notes(changelog, "1.2.3"), "### Fixed\n\n- This one.\n")
        for bad in (changelog * 2, "## [1.2.3] - 2026-02-31\n- Invalid date.",
                    "## [1.2.3] - 2026-11-27\n\n### Fixed\n", changelog.replace("[1.2.3]", "[1.2.4]")):
            with self.assertRaises(ValueError):
                release.release_notes(bad, "1.2.3")

    def test_all_members_match_tag(self):
        metadata = {
            "workspace_members": ["daemon", "helper"],
            "packages": [{"id": "daemon", "version": "1.2.3"}, {"id": "helper", "version": "1.2.3"}],
        }
        self.assertEqual(release.workspace_version(metadata, "v1.2.3"), "1.2.3")
        self.assertEqual(release.workspace_version(metadata, None), "1.2.3")
        with self.assertRaises(ValueError):
            release.workspace_version(metadata, "v1.2.2")
        metadata["packages"][1]["version"] = "1.2.2"
        with self.assertRaises(ValueError):
            release.workspace_version(metadata, "v1.2.3")

    def test_pkgbuild(self):
        release.verify_pkgver("pkgver=1.2.3rc.1\npkgrel=1\n", "1.2.3rc.1")
        for bad in ("pkgver=1.2.3\n", "pkgver=1.2.3rc.1\npkgver=1.2.3rc.1\n"):
            with self.assertRaises(ValueError):
                release.verify_pkgver(bad, "1.2.3rc.1")

    def test_expected_assets(self):
        for ver, arch_ver in (
            ("1.2.3-alpha.1", "1.2.3alpha.1"),
            ("1.2.3-beta.4", "1.2.3beta.4"),
            ("1.2.3-rc.2", "1.2.3rc.2"),
        ):
            with self.subTest(ver=ver):
                self.assertEqual(
                    release.expected_assets(ver),
                    (
                        f"Smart_Connect-{ver}-anylinux-x86_64.AppImage",
                        f"Smart_Connect-{ver}-anylinux-x86_64.AppImage.zsync",
                        f"smartconnect-linux-{arch_ver}-1-x86_64.pkg.tar.zst",
                        f"smartconnect-linux-{ver}-1.fc44.x86_64.rpm",
                        f"smartconnect-linux_{ver}-1_amd64.deb",
                    ),
                )

    def test_latest_comparison(self):
        self.assertFalse(release.may_be_latest("v1.2.3-rc.2", []))
        self.assertFalse(release.may_be_latest("v1.2.3", ["v1.2.12"]))
        self.assertTrue(release.may_be_latest("v1.2.12", ["v1.2.3", "v2.0.0-rc.1"]))


if __name__ == "__main__":
    unittest.main()
