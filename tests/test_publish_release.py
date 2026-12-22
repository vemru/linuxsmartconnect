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
                if args[:2] == ("release", "edit"):
                    draft["draft"] = "--draft=false" not in args
                    draft["prerelease"] = "--prerelease=true" in args
                    return b"https://example.invalid/releases/v1.2.3\n"
                return b""

            argv = ["test", "owner/repo", "v1.2.3", "verified", d]
            stdout = io.StringIO()
            with patch.object(sys, "argv", argv), patch.object(publish, "gh", gh):
                if mismatch:
                    with self.assertRaises(ValueError):
                        publish.main()
                    self.assertTrue(all(cmd[0] == "api" for cmd in commands))
                    return
                with contextlib.redirect_stdout(stdout):
                    publish.main()
            upload, edit = [cmd for cmd in commands if cmd[0] == "release"]
            self.assertEqual([Path(arg).name for arg in upload[3:-2]], self.assets[1:])
            self.assertIn("--latest=false", edit)
            self.assertIn(str(directory / "release-notes.md"), edit)
            edit_index = next(i for i, cmd in enumerate(commands) if cmd[:2] == ("release", "edit"))
            post_api = [cmd[-1] for cmd in commands[edit_index + 1:] if cmd[0] == "api"]
            self.assertIn("repos/owner/repo/releases?per_page=100", post_api)
            self.assertIn("repos/owner/repo/git/ref/tags/v1.2.3", post_api)
            self.assertEqual(stdout.getvalue().strip(), "https://example.invalid/releases/v1.2.3")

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
                if args[:2] == ("release", "edit"):
                    state["release"]["draft"] = "--draft=false" not in args
                    state["release"]["prerelease"] = "--prerelease=true" in args
                    return b"https://example.invalid/releases/v1.2.3\n"
                return b""

            stdout = io.StringIO()
            with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3", "verified", d]), \
                    patch.object(publish, "gh", gh), \
                    contextlib.redirect_stdout(stdout):
                publish.main()
            ops = [cmd[:2] for cmd in commands if cmd[0] == "release"]
            self.assertEqual(ops, [("release", "create"), ("release", "upload"), ("release", "edit")])
            edit = [cmd for cmd in commands if cmd[:2] == ("release", "edit")][0]
            self.assertIn("--latest=true", edit)
            edit_index = commands.index(edit)
            post_api = [cmd[-1] for cmd in commands[edit_index + 1:] if cmd[0] == "api"]
            self.assertIn("repos/owner/repo/releases?per_page=100", post_api)
            self.assertIn("repos/owner/repo/git/ref/tags/v1.2.3", post_api)
            self.assertEqual(stdout.getvalue().strip(), "https://example.invalid/releases/v1.2.3")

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
                if args[:2] == ("release", "edit"):
                    state["release"]["draft"] = "--draft=false" not in args
                    state["release"]["prerelease"] = "--prerelease=true" in args
                    return b"https://example.invalid/releases/v1.2.3-rc.1\n"
                return b""

            stdout = io.StringIO()
            with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3-rc.1", "verified", d]), \
                    patch.object(publish, "gh", gh), \
                    contextlib.redirect_stdout(stdout):
                publish.main()
            edit = [cmd for cmd in commands if cmd[:2] == ("release", "edit")][0]
            self.assertIn("--prerelease=true", edit)
            self.assertIn("--latest=false", edit)
            edit_index = commands.index(edit)
            post_api = [cmd[-1] for cmd in commands[edit_index + 1:] if cmd[0] == "api"]
            self.assertIn("repos/owner/repo/releases?per_page=100", post_api)
            self.assertIn("repos/owner/repo/git/ref/tags/v1.2.3-rc.1", post_api)
            self.assertEqual(stdout.getvalue().strip(), "https://example.invalid/releases/v1.2.3-rc.1")

    def test_fail_on_fake_edit_success(self):
        cases = [
            "missing",
            "stale_draft",
            "missing_draft_field",
            "wrong_prerelease",
            "missing_prerelease_field",
            "missing_asset",
            "missing_digest_key",
            "none_digest",
            "empty_digest",
            "wrong_digest",
            "not_uploaded",
            "duplicate_release",
            "moved_tag_commit",
        ]
        for case in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as d:
                directory = Path(d)
                for name in self.assets + ["release-notes.md"]:
                    (directory / name).write_text(name)
                valid_assets = [
                    {"name": name, "state": "uploaded", "digest": publish.file_digest(directory / name)}
                    for name in self.assets
                ]
                state = {
                    "release": {"tag_name": "v1.2.3", "draft": True, "prerelease": False, "assets": valid_assets},
                    "edited": False,
                }

                def post_edit_releases():
                    release = {
                        "tag_name": "v1.2.3", "draft": False, "prerelease": False,
                        "assets": [dict(item) for item in valid_assets],
                    }
                    if case == "missing":
                        return []
                    if case == "stale_draft":
                        release["draft"] = True
                    elif case == "missing_draft_field":
                        del release["draft"]
                    elif case == "wrong_prerelease":
                        release["prerelease"] = True
                    elif case == "missing_prerelease_field":
                        del release["prerelease"]
                    elif case == "missing_asset":
                        release["assets"].pop()
                    elif case == "missing_digest_key":
                        del release["assets"][0]["digest"]
                    elif case == "none_digest":
                        release["assets"][0]["digest"] = None
                    elif case == "empty_digest":
                        release["assets"][0]["digest"] = ""
                    elif case == "wrong_digest":
                        release["assets"][0]["digest"] = "sha256:00"
                    elif case == "not_uploaded":
                        release["assets"][0]["state"] = "starter"
                    elif case == "duplicate_release":
                        return [release, dict(release)]
                    return [release]

                commands = []

                def gh(*args):
                    commands.append(args)
                    if args[0] == "api":
                        if args[-1].endswith("git/ref/tags/v1.2.3"):
                            sha = "other" if (state["edited"] and case == "moved_tag_commit") else "verified"
                            return json.dumps({"object": {"type": "commit", "sha": sha}}).encode()
                        items = post_edit_releases() if state["edited"] else [state["release"]]
                        return json.dumps([items]).encode()
                    if args[:2] == ("release", "edit"):
                        state["edited"] = True
                        return b"https://example.invalid/releases/v1.2.3\n"
                    raise AssertionError(f"Unexpected gh call: {args}")

                stdout = io.StringIO()
                with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3", "verified", d]), \
                        patch.object(publish, "gh", gh), \
                        contextlib.redirect_stdout(stdout):
                    with self.assertRaises(ValueError):
                        publish.main()
                self.assertTrue(state["edited"])
                self.assertEqual(stdout.getvalue(), "")
                edit_index = next(i for i, cmd in enumerate(commands) if cmd[:2] == ("release", "edit"))
                post_api = [cmd[-1] for cmd in commands[edit_index + 1:] if cmd[0] == "api"]
                self.assertIn("repos/owner/repo/releases?per_page=100", post_api)
                if case == "moved_tag_commit":
                    self.assertIn("repos/owner/repo/git/ref/tags/v1.2.3", post_api)

    def test_fail_on_fake_prerelease_edit_success(self):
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
            valid_assets = [
                {"name": name, "state": "uploaded", "digest": publish.file_digest(directory / name)}
                for name in pre_assets
            ]
            state = {"edited": False}

            def gh(*args):
                if args[0] == "api":
                    if args[-1].endswith("git/ref/tags/v1.2.3-rc.1"):
                        return b'{"object":{"type":"commit","sha":"verified"}}'
                    release = {
                        "tag_name": "v1.2.3-rc.1",
                        "draft": not state["edited"],
                        "prerelease": not state["edited"],
                        "assets": valid_assets,
                    }
                    return json.dumps([[release]]).encode()
                if args[:2] == ("release", "edit"):
                    state["edited"] = True
                    return b"https://example.invalid/releases/v1.2.3-rc.1\n"
                raise AssertionError(f"Unexpected gh call: {args}")

            stdout = io.StringIO()
            with patch.object(sys, "argv", ["test", "owner/repo", "v1.2.3-rc.1", "verified", d]), \
                    patch.object(publish, "gh", gh), \
                    contextlib.redirect_stdout(stdout):
                with self.assertRaises(ValueError):
                    publish.main()
            self.assertTrue(state["edited"])
            self.assertEqual(stdout.getvalue(), "")


if __name__ == "__main__":
    unittest.main()
