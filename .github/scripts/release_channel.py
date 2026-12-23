"""Move Latest between existing stable releases without rewriting tags or assets."""
import argparse
import hashlib
import json
import re
import time

from publish_release import gh
from release_metadata import expected_assets

REPO = "vemru/linuxsmartconnect"


def stable(tag):
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag):
        raise ValueError("Expected a stable vX.Y.Z tag")
    return tuple(map(int, tag[1:].split(".")))


def validate(action, current, target, release, manifest):
    old, new = stable(current), stable(target)
    if not ((action == "rollback" and new < old) or (action == "rollout" and new > old)):
        raise ValueError("Target does not match requested direction")
    if release["draft"] or release["prerelease"] or release["tag_name"] != target:
        raise ValueError("Only published stable releases can be selected")
    names = expected_assets(target[1:])
    if new < (0, 5, 1):
        names = names[:2]
    assets = {a["name"]: a for a in release["assets"]}
    if len(assets) != len(release["assets"]) or set(assets) != {*names, "SHA256SUMS"}:
        raise ValueError("Unexpected or missing release files")
    if any(a["state"] != "uploaded" or a["size"] <= 0 for a in assets.values()):
        raise ValueError("Incomplete release upload")
    if assets["SHA256SUMS"]["digest"] != "sha256:" + hashlib.sha256(manifest).hexdigest():
        raise ValueError("Manifest digest mismatch")
    expected = set()
    for name in names:
        digest = assets[name]["digest"]
        if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
            raise ValueError("Invalid asset digest")
        expected.add(f"{digest[7:]}  {name}")
    lines = manifest.decode().splitlines()
    if len(lines) != len(expected) or set(lines) != expected:
        raise ValueError("Release digests differ from SHA256SUMS")


def latest():
    return json.loads(gh("api", f"repos/{REPO}/releases/latest"))["tag_name"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["rollback", "rollout"])
    parser.add_argument("current")
    parser.add_argument("target")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    stable(args.target)
    release = json.loads(gh("api", f"repos/{REPO}/releases/tags/{args.target}"))
    manifest = gh("release", "download", args.target, "--repo", REPO, "-p", "SHA256SUMS", "-O", "-")
    validate(args.action, args.current, args.target, release, manifest)
    if latest() != args.current:
        raise ValueError("Latest changed since the operation was requested")
    print(f"{args.action} {args.current} -> {args.target}")
    if args.dry_run:
        return
    gh("release", "edit", args.target, "--repo", REPO, "--latest")
    for _ in range(12):
        if latest() == args.target:
            return
        time.sleep(5)
    raise RuntimeError("Could not confirm Latest after the change")


if __name__ == "__main__":
    main()
