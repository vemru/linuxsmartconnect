"""Select CI jobs and check the changelog on pull requests."""
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess


RELEASE_HEADING = re.compile(r"^## \[[^]\n]+\] - \d{4}-\d{2}-\d{2}\s*$", re.M)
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
        and not markdown_path(path)
        and PurePosixPath(path).name != "Cargo.toml"
        for path in paths
    )


def entries(markdown):
    return set(re.findall(r"^[-*] +(\S.*)$", markdown, re.M))


def unreleased(markdown):
    heading = re.search(r"^#{2,3} \[Unreleased\][ \t]*$", markdown, re.M)
    return RELEASE_HEADING.split(markdown[heading.end():], maxsplit=1)[0] if heading else ""


def notes_added(before, after):
    return bool(entries(unreleased(after)) - entries(unreleased(before)))


def release_prepared(before, after):
    previous, current = RELEASE_HEADING.search(before), RELEASE_HEADING.search(after)
    if not current or (previous and current.group() == previous.group()):
        return False
    pending = entries(unreleased(before))
    new_section = RELEASE_HEADING.split(after[current.end():], maxsplit=1)[0]
    return bool(pending) and pending <= entries(new_section) and not entries(unreleased(after))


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
