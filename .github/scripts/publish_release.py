"""Publish the verified release assets, preserving existing published bytes."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from release_metadata import may_be_latest, version_metadata


def gh(*args):
    return subprocess.check_output(["gh", *args])


def file_digest(path):
    with path.open("rb") as stream:
        return "sha256:" + hashlib.file_digest(stream, "sha256").hexdigest()


def releases(repo):
    result = gh("api", "--paginate", "--slurp", f"repos/{repo}/releases?per_page=100")
    return [release for page in json.loads(result) for release in page]


def checked_release(repo, tag, expected):
    matches = [release for release in releases(repo) if release["tag_name"] == tag]
    if len(matches) > 1:
        raise ValueError("Multiple releases use this tag.")
    if not matches:
        return None, set()
    current = matches[0]
    found = {}
    for asset in current["assets"]:
        name = asset["name"]
        if (name in found or name not in expected or asset["state"] != "uploaded"
                or asset["digest"] != expected[name]):
            raise ValueError(f"Existing release has an unexpected or mismatched asset: {name!r}")
        found[name] = asset["digest"]
    return current, set(found)


def verify_remote_tag(repo, tag, commit):
    obj = json.loads(gh("api", f"repos/{repo}/git/ref/tags/{tag}"))["object"]
    for _ in range(8):
        if obj["type"] != "tag":
            break
        obj = json.loads(gh("api", f"repos/{repo}/git/tags/{obj['sha']}"))["object"]
    if obj["type"] != "commit" or obj["sha"] != commit:
        raise ValueError("The remote tag no longer points to the verified commit.")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("repo")
    parser.add_argument("tag")
    parser.add_argument("commit")
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    if not args.tag.startswith("v"):
        parser.error("Expected a v-prefixed release tag.")
    version = args.tag[1:]
    _, prerelease = version_metadata(version)
    repo = args.repo
    appimage = f"Smart_Connect-{version}-anylinux-x86_64.AppImage"
    assets = {name: args.directory / name for name in (appimage, f"{appimage}.zsync", "SHA256SUMS")}
    expected = {name: file_digest(path) for name, path in assets.items()}
    verify_remote_tag(repo, args.tag, args.commit)
    current, found = checked_release(repo, args.tag, expected)
    if current and not current["draft"]:
        if found != expected.keys() or current["prerelease"] != prerelease:
            raise ValueError("Existing published release differs from this run.")
        print("The verified release is already published.")
        return

    if not current:
        gh("release", "create", args.tag, "--repo", repo, "--verify-tag",
               "--draft", f"--prerelease={str(prerelease).lower()}",
               "--title", args.tag, "--notes-file", str(args.directory / "release-notes.md"))
    missing = [str(path) for name, path in assets.items() if name not in found]
    if missing:
        gh("release", "upload", args.tag, *missing, "--repo", repo)
    current, found = checked_release(repo, args.tag, expected)
    if not current or not current["draft"] or found != expected.keys():
        raise ValueError("The draft is missing the verified assets.")

    verify_remote_tag(repo, args.tag, args.commit)
    stable_tags = (
        item["tag_name"] for item in releases(repo)
        if not item["draft"] and not item["prerelease"]
    )
    latest = may_be_latest(args.tag, stable_tags)
    print(gh("release", "edit", args.tag, "--repo", repo, "--draft=false",
                 "--notes-file", str(args.directory / "release-notes.md"),
                 f"--prerelease={str(prerelease).lower()}", f"--latest={str(latest).lower()}").decode().strip())


if __name__ == "__main__":
    main()
