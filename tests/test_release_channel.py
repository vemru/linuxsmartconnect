import hashlib
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
import release_channel as channel


class ReleaseChannelTests(unittest.TestCase):
    def fixture(self, tag):
        names = channel.expected_assets(tag[1:])
        digest = hashlib.sha256(b"pkg").hexdigest()
        sums = "".join(f"{digest}  {name}\n" for name in names).encode()
        assets = [{"name": name, "size": 3, "state": "uploaded", "digest": "sha256:" + digest}
                  for name in names]
        assets.append({"name": "SHA256SUMS", "size": len(sums), "state": "uploaded",
                       "digest": "sha256:" + hashlib.sha256(sums).hexdigest()})
        return {"tag_name": tag, "draft": False, "prerelease": False, "assets": assets}, sums

    def test_reversible_switch(self):
        for action, old, target in [("rollback", "v0.5.3", "v0.5.2"),
                                    ("rollout", "v0.5.2", "v0.5.3")]:
            channel.validate(action, old, target, *self.fixture(target))

    def test_reject_unpublished_mismatched_or_incomplete(self):
        for change in [{"draft": True}, {"prerelease": True}, {"assets": []},
                       {"tag_name": "v0.5.3"}]:
            release, sums = self.fixture("v0.5.2")
            with self.assertRaises(ValueError):
                channel.validate("rollback", "v0.5.3", "v0.5.2", release | change, sums)
        release, sums = self.fixture("v0.5.2")
        release["assets"][0]["digest"] = "sha256:" + "0" * 64
        with self.assertRaises(ValueError):
            channel.validate("rollback", "v0.5.3", "v0.5.2", release, sums)

    def test_wrong_direction_or_invalid_tag(self):
        with self.assertRaises(ValueError):
            channel.validate("rollout", "v0.5.3", "v0.5.2", *self.fixture("v0.5.2"))
        for tag in ["v0.5.2-rc.1", "--help", "v01.2.3", "v1.2.3/other"]:
            with self.assertRaises(ValueError):
                channel.stable(tag)

    def test_dry_run_and_stale_current_never_write(self):
        release, sums = self.fixture("v0.5.2")
        for current in ["v0.5.1", "v0.5.4"]:
            with patch.object(sys, "argv", ["channel", "--dry-run", "rollout", "v0.5.1", "v0.5.2"]), \
                    patch.object(channel, "latest", return_value=current), \
                    patch.object(channel, "gh", side_effect=[channel.json.dumps(release), sums]) as gh:
                if current == "v0.5.1":
                    channel.main()
                else:
                    with self.assertRaises(ValueError):
                        channel.main()
                self.assertEqual(gh.call_count, 2)
