"""Select CI jobs and check the changelog on pull requests."""
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess

from release_metadata import SECTION, release_notes, version_metadata, verify_pkgver, workspace_version


RELEASE_HEADING = re.compile(r"^## \[([^]\n]+)\] - \d{4}-\d{2}-\d{2}[ \t]*$", re.M)
UNRELEASED = re.compile(r"^(#{2,3}) \[Unreleased\][ \t]*$", re.M)
ENTRY = re.compile(r"^[-*] +(\S.*(?:\n[ \t]+\S.*)*)", re.M)
TEST_ONLY = {"fex/src/mock_tests.rs"}
VISIBLE_DIRS = {"src", "gui", "mirror", "crosscontrol", "display", "webcam",
                "files", "fex", "desktop", "extras", "noctalia-plugin", "packaging"}


def git(*args):
    return subprocess.check_output(["git", *args])


def markdown_path(path):
    return PurePosixPath(path).suffix.lower() == ".md"


def route(paths):
    docs_only = paths and all(
        markdown_path(path) or (
            path.startswith("docs/") and
            PurePosixPath(path).suffix.lower() in {".png", ".jpeg", ".jpg", ".svg", ".webp"}
        ) for path in paths
    )
    return "docs" if docs_only else "full"


def needs_notes(paths, title):
    return bool(re.match(r"^(feat|fix)(\([^)]*\))?!?:", title)) or any(
        path.split("/", 1)[0] in VISIBLE_DIRS
        and path not in TEST_ONLY
        and not markdown_path(path)
        and PurePosixPath(path).name != "Cargo.toml"
        for path in paths
    )


def entries(markdown):
    return {re.sub(r"\s+", " ", entry) for entry in ENTRY.findall(markdown)}


def unreleased(markdown, *, canonical=False):
    headings = list(UNRELEASED.finditer(markdown))
    if len(headings) != 1 or (canonical and headings[0][1] != "##"):
        return None
    heading = headings[0]
    following = SECTION.search(markdown, heading.end())
    return markdown[heading.end():following.start() if following else len(markdown)]


def notes_added(before, after):
    section = unreleased(after, canonical=True)
    return section is not None and bool(entries(section) - entries(unreleased(before) or ""))


def rollover_version(before, after):
    previous, current = RELEASE_HEADING.search(before), RELEASE_HEADING.search(after)
    if not current or (previous and current[1] == previous[1]):
        return None
    pending = entries(unreleased(before) or "")
    remaining = unreleased(after, canonical=True)
    if not pending or remaining is None or entries(remaining):
        return None
    version = current[1]
    try:
        version_metadata(version)
        section = release_notes(after, version)
    except ValueError:
        return None
    return version if pending <= entries(section) else None


def release_prepared(before, after):
    version = rollover_version(before, after)
    if version is None:
        return False
    try:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1"]
        ))
        workspace_version(metadata, f"v{version}")
        arch_version, _ = version_metadata(version)
        verify_pkgver(Path("packaging/arch/PKGBUILD").read_text(), arch_version)
    except (ValueError, OSError, subprocess.CalledProcessError):
        return False
    return True


def event_changes(event):
    pr = event.get("pull_request")
    if pr:
        head = pr["head"]["sha"]
        base = git("merge-base", pr["base"]["sha"], head).decode().strip()
    else:
        head, base = event["after"], event["before"]
    # Treat renames as a deletion and an addition so both paths are checked.
    names = git("diff", "--no-renames", "--name-only", "-z", base, head, "--")
    return base, head, [os.fsdecode(name) for name in names.split(b"\0") if name]


def main():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    selection = "full"
    notes_ok = True
    if os.environ["GITHUB_EVENT_NAME"] != "workflow_dispatch":
        try:
            base, head, paths = event_changes(event)
        except subprocess.CalledProcessError:
            print("Change history unavailable. Selecting full CI.")
            if event.get("pull_request"):
                print("PR history is required to verify the changelog.")
                notes_ok = False
        else:
            selection = route(paths)
            pr = event.get("pull_request")
            if pr and needs_notes(paths, pr["title"]):
                before = git("show", f"{base}:CHANGELOG.md").decode()
                after = git("show", f"{head}:CHANGELOG.md").decode()
                if not notes_added(before, after) and not release_prepared(before, after):
                    print("Add the user-visible change under ## [Unreleased] in CHANGELOG.md.")
                    notes_ok = False
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
        print(f"route={selection}", file=output)
        print(f"notes-ok={str(notes_ok).lower()}", file=output)
    print(f"Selected {selection} CI.")


if __name__ == "__main__":
    main()
