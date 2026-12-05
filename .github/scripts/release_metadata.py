"""Validate a release version and extract the matching changelog entry."""
import argparse
import datetime
import json
import os
from pathlib import Path
import re
import subprocess


NUMBER = r"(?:0|[1-9][0-9]*)"
STABLE = rf"{NUMBER}\.{NUMBER}\.{NUMBER}"
VERSION = re.compile(rf"({STABLE})(?:-(alpha|beta|rc)\.({NUMBER}))?")
SECTION = re.compile(r"^##[ \t]+(.+)$", re.M)


def version_metadata(version):
    match = VERSION.fullmatch(version)
    if not match:
        raise ValueError(f"Unsupported release version: {version!r}")
    core, channel, number = match.groups()
    return (f"{core}{channel}.{number}", True) if channel else (core, False)


def may_be_latest(tag, published_tags):
    def stable_tuple(value):
        if re.fullmatch(rf"v{STABLE}", value):
            return tuple(map(int, value[1:].split(".")))
        return ()

    version = stable_tuple(tag)
    return bool(version) and all(version >= stable_tuple(existing) for existing in published_tags)


def release_notes(source, version):
    sections = list(SECTION.finditer(source))
    label = f"[{version}]"
    matches = [
        (index, section) for index, section in enumerate(sections)
        if section[1].strip() == label or section[1].startswith(f"{label} ")
    ]
    if len(matches) != 1:
        raise ValueError(f"Expected exactly one changelog heading for {version}")
    index, section = matches[0]
    date = section[1].strip().removeprefix(f"{label} - ")
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", date):
        raise ValueError(f"Missing or invalid changelog date for {version}")
    datetime.date.fromisoformat(date)
    end = sections[index + 1].start() if index + 1 < len(sections) else len(source)
    content = source[section.end():end].strip()
    if not any(line.strip() and not line.lstrip().startswith("#") for line in content.splitlines()):
        raise ValueError(f"Empty changelog section for {version}")
    return content + "\n"


def workspace_version(metadata, tag):
    members = set(metadata["workspace_members"])
    versions = {p["version"] for p in metadata["packages"] if p["id"] in members}
    if len(versions) != 1:
        raise ValueError(f"Workspace members must share one version. Found: {sorted(versions)}")
    version = versions.pop()
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"Tag {tag!r} does not match workspace version {version}")
    return version


def verify_pkgver(source, expected):
    assignments = re.findall(r"^[ \t]*pkgver[ \t]*=(.*)$", source, re.M)
    if assignments != [expected]:
        raise ValueError(f"Expected one literal PKGBUILD assignment pkgver={expected}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--tag")
    parser.add_argument("--notes", type=Path, required=True)
    args = parser.parse_args()
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1"]
    ))
    try:
        version = workspace_version(metadata, args.tag)
        arch_version, prerelease = version_metadata(version)
        verify_pkgver(Path("packaging/arch/PKGBUILD").read_text(), arch_version)
        notes = release_notes(Path("CHANGELOG.md").read_text(), version)
    except ValueError as error:
        parser.exit(1, f"{error}\n")
    args.notes.write_text(notes)
    if "GITHUB_OUTPUT" in os.environ:
        with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
            print(f"version={version}", file=output)
            print(f"prerelease={str(prerelease).lower()}", file=output)
            print(f"asset=Smart_Connect-{version}-anylinux-x86_64.AppImage", file=output)


if __name__ == "__main__":
    main()
