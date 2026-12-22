import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
import publish_release as publish


class PublishTests(unittest.TestCase):
    assets = [
        "Smart_Connect-1.2.3-anylinux-x86_64.AppImage",
        "Smart_Connect-1.2.3-anylinux-x86_64.AppImage.zsync",
        "smartconnect-linux-1.2.3-1-x86_64.pkg.tar.zst",
        "smartconnect-linux-1.2.3-1.fc44.x86_64.rpm",
        "smartconnect-linux_1.2.3-1_amd64.deb",
        "SHA256SUMS",
    ]

    def test_annotated_and_lightweight_tags(self):
        commit = json.dumps({"object": {"type": "commit", "sha": "verified"}}).encode()
        tag = json.dumps({"object": {"type": "tag", "sha": "annotation"}}).encode()
        with patch.object(publish, "gh", side_effect=[tag, commit]) as command:
            publish.verify_remote_tag("owner/repo", "v1.2.3", "verified")
            self.assertEqual(command.call_args.args, ("api", "repos/owner/repo/git/tags/annotation"))
        with patch.object(publish, "gh", return_value=commit):
            publish.verify_remote_tag("owner/repo", "v1.2.3", "verified")
            with self.assertRaises(ValueError):
                publish.verify_remote_tag("owner/repo", "v1.2.3", "other")

    def test_resume_draft_without_replacing_newer_latest(self):
        self.run_draft(mismatch=False)

    def test_fail_before_writing_if_draft_differs(self):
        self.run_draft(mismatch=True)

    def run_draft(self, mismatch):
        with tempfile.TemporaryDirectory() as d:
            directory = Path(d)
            for name in self.assets + ["release-notes.md"]:
                (directory / name).write_text(name)
            draft = {"tag_name": "v1.2.3", "draft": True, "prerelease": False, "assets": []}
            draft["assets"].append({
                "name": self.assets[0], "state": "uploaded", "digest": (
                    "wrong" if mismatch else publish.file_digest(directory / self.assets[0])
                ),
            })
            latest = {"tag_name": "v1.2.4", "draft": False, "prerelease": False}
            commands = []

            def gh(*args):
                commands.append(args)
                if args[0] == "api":
                    if args[-1].endswith("git/ref/tags/v1.2.3"):
                        return b'{"object":{"type":"commit","sha":"verified"}}'
                    return json.dumps([[draft, latest]]).encode()
                if args[:2] == ("release", "upload"):
                    for asset in args[3:-2]:
                        path = Path(asset)
                        draft["assets"].append({
                            "name": path.name, "state": "uploaded", "digest": publish.file_digest(path),
                        })
                return b""

            argv = ["test", "owner/repo", "v1.2.3", "verified", d]
            with patch.object(sys, "argv", argv), patch.object(publish, "gh", gh):
                if mismatch:
                    with self.assertRaises(ValueError):
                        publish.main()
                    self.assertTrue(all(cmd[0] == "api" for cmd in commands))
                    return
                with contextlib.redirect_stdout(io.StringIO()):
                    publish.main()
            upload, edit = [cmd for cmd in commands if cmd[0] == "release"]
            self.assertEqual([Path(arg).name for arg in upload[3:-2]], self.assets[1:])
            self.assertIn("--latest=false", edit)
            self.assertIn(str(directory / "release-notes.md"), edit)

    def test_create_fresh_draft_and_publish(self):
        with tempfile.TemporaryDirectory() as d:
            directory = Path(d)
            for name in self.assets + ["release-notes.md"]:
                (directory / name).write_text(name)
            state = {"release": None}
            commands = []

            def gh(*args):
                commands.append(args)
                if args[0] == "api":
                    if args[-1].endswith("git/ref/tags/v1.2.3"):
                        return b'{"object":{"type":"commit","sha":"verified"}}'
                    items = [state["release"]] if state["release"] else []
                    return json.dumps([items]).encode()
                if args[:2] == ("release", "create"):
                    state["release"] = {
                        "tag_name": "v1.2.3", "draft": True, "prerelease": False, "assets": [],
                    }
                if args[:2] == ("release", "upload"):
                    for asset in args[3:-2]:
                        path = Path(asset)
                        state["release"]["assets"].append({
                            "name": path.name, "state": "uploaded", "digest": publish.file_digest(path),
                        })
                return b""

            with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3", "verified", d]), \
                    patch.object(publish, "gh", gh), \
                    contextlib.redirect_stdout(io.StringIO()):
                publish.main()
            ops = [cmd[:2] for cmd in commands if cmd[0] == "release"]
            self.assertEqual(ops, [("release", "create"), ("release", "upload"), ("release", "edit")])
            edit = [cmd for cmd in commands if cmd[:2] == ("release", "edit")][0]
            self.assertIn("--latest=true", edit)

    def test_already_published_matching_release_is_noop(self):
        with tempfile.TemporaryDirectory() as d:
            directory = Path(d)
            for name in self.assets + ["release-notes.md"]:
                (directory / name).write_text(name)
            published = {
                "tag_name": "v1.2.3", "draft": False, "prerelease": False,
                "assets": [
                    {"name": name, "state": "uploaded", "digest": publish.file_digest(directory / name)}
                    for name in self.assets
                ],
            }
            commands = []

            def gh(*args):
                commands.append(args)
                if args[-1].endswith("git/ref/tags/v1.2.3"):
                    return b'{"object":{"type":"commit","sha":"verified"}}'
                return json.dumps([[published]]).encode()

            with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3", "verified", d]), \
                    patch.object(publish, "gh", gh), \
                    contextlib.redirect_stdout(io.StringIO()):
                publish.main()
            self.assertTrue(all(cmd[0] == "api" for cmd in commands))

    def test_reject_unexpected_asset_on_existing_draft(self):
        with tempfile.TemporaryDirectory() as d:
            directory = Path(d)
            for name in self.assets + ["release-notes.md"]:
                (directory / name).write_text(name)
            draft = {
                "tag_name": "v1.2.3", "draft": True, "prerelease": False,
                "assets": [{"name": "extra.bin", "state": "uploaded", "digest": "sha256:00"}],
            }

            def gh(*args):
                if args[-1].endswith("git/ref/tags/v1.2.3"):
                    return b'{"object":{"type":"commit","sha":"verified"}}'
                return json.dumps([[draft]]).encode()

            with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3", "verified", d]), \
                    patch.object(publish, "gh", gh), \
                    self.assertRaises(ValueError):
                publish.main()

    def test_prerelease_never_marked_latest(self):
        pre_assets = [
            "Smart_Connect-1.2.3-rc.1-anylinux-x86_64.AppImage",
            "Smart_Connect-1.2.3-rc.1-anylinux-x86_64.AppImage.zsync",
            "smartconnect-linux-1.2.3rc.1-1-x86_64.pkg.tar.zst",
            "smartconnect-linux-1.2.3-rc.1-1.fc44.x86_64.rpm",
            "smartconnect-linux_1.2.3-rc.1-1_amd64.deb",
            "SHA256SUMS",
        ]
        with tempfile.TemporaryDirectory() as d:
            directory = Path(d)
            for name in pre_assets + ["release-notes.md"]:
                (directory / name).write_text(name)
            state = {"release": None}
            commands = []

            def gh(*args):
                commands.append(args)
                if args[0] == "api":
                    if args[-1].endswith("git/ref/tags/v1.2.3-rc.1"):
                        return b'{"object":{"type":"commit","sha":"verified"}}'
                    items = [state["release"]] if state["release"] else []
                    return json.dumps([items]).encode()
                if args[:2] == ("release", "create"):
                    state["release"] = {
                        "tag_name": "v1.2.3-rc.1", "draft": True, "prerelease": True, "assets": [],
                    }
                if args[:2] == ("release", "upload"):
                    for asset in args[3:-2]:
                        path = Path(asset)
                        state["release"]["assets"].append({
                            "name": path.name, "state": "uploaded", "digest": publish.file_digest(path),
                        })
                return b""

            with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3-rc.1", "verified", d]), \
                    patch.object(publish, "gh", gh), \
                    contextlib.redirect_stdout(io.StringIO()):
                publish.main()
            edit = [cmd for cmd in commands if cmd[:2] == ("release", "edit")][0]
            self.assertIn("--prerelease=true", edit)
            self.assertIn("--latest=false", edit)


if __name__ == "__main__":
    unittest.main()
