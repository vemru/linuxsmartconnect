from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / ".github/scripts"))
from opencode_request import request


class RequestTests(unittest.TestCase):
    def test_standalone_owner_command(self):
        self.assertEqual(request("7", "7", "7", "1", "true", "/oc review"), "review")
        self.assertIsNotNone(request("7", "7", "7", "1", "true", "/opencode"))

    def test_rejects_wrong_identity_attempt_and_command(self):
        for args in (
            ("7", "8", "7", "1", "true", "/oc"),
            ("7", "7", "8", "1", "true", "/oc"),
            ("7", "7", "7", "2", "true", "/oc"),
            ("7", "7", "7", "1", "false", "/oc"),
            ("7", "7", "7", "1", "true", "/octopus"),
            ("7", "7", "7", "1", "true", "please run /oc"),
        ):
            with self.subTest(args=args):
                self.assertIsNone(request(*args))


if __name__ == "__main__":
    unittest.main()
