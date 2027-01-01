"""Select CI jobs and check the changelog on pull requests."""
import hashlib
import importlib.util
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
LEAF_CRATES = {
    "mirror": "smartconnect-mirror",
    "crosscontrol": "smartconnect-crosscontrol",
    "display": "smartconnect-display",
    "webcam": "smartconnect-webcam",
    "gui": "smartconnect-gui",
    "files": "smartconnect-files",
}


def _load_semantic():
    script = Path(__file__).with_name("semantic-select.py")
    spec = importlib.util.spec_from_file_location("semantic_select", script)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def git(*args):
    return subprocess.check_output(["git", *args])


def git_blob(rev, path):
    res = subprocess.run(["git", "show", f"{rev}:{path}"], capture_output=True, check=False)
    return res.stdout if res.returncode == 0 else None


def markdown_path(path):
    return PurePosixPath(path).suffix.lower() == ".md"


def is_doc_path(path):
    return markdown_path(path) or (
        path.startswith("docs/") and
        PurePosixPath(path).suffix.lower() in {".png", ".jpeg", ".jpg", ".svg", ".webp"}
    )


def route(paths):
    docs_only = paths and all(is_doc_path(path) for path in paths)
    return "docs" if docs_only else "full"


def filter_semantically_changed(base, head, paths):
    """Drop paths whose before/after content differs only in comments or whitespace."""
    sem = _load_semantic()
    effective = []
    for path in paths:
        if is_doc_path(path):
            effective.append(path)
            continue
        before = git_blob(base, path)
        after = git_blob(head, path)
        if before is None or after is None:
            effective.append(path)
            continue
        if sem.normalize_bytes(path, before) != sem.normalize_bytes(path, after):
            effective.append(path)
    return effective


def select_rust_packages(paths, *, is_pr):
    """Return cargo package flags: targeted leaf crates on PRs, or --workspace."""
    if not is_pr or not paths:
        return "--workspace"
    crates = set()
    for path in paths:
        if is_doc_path(path):
            continue
        top = path.split("/", 1)[0]
        if top in LEAF_CRATES:
            crates.add(LEAF_CRATES[top])
        elif top in {"packaging", "desktop", "extras", "noctalia-plugin"}:
            continue
        else:
            # Root daemon (src/), fex/ (depended on by root), Cargo.toml, Cargo.lock, tests/, .github/
            return "--workspace"
    if not crates:
        return "--workspace"
    return " ".join(f"-p {crate}" for crate in sorted(crates))


def compute_rust_hash(rust_packages):
    """Compute a comment-insensitive semantic hash for the Rust workspace inputs."""
    sem = _load_semantic()
    h = hashlib.sha256()
    h.update(f"pkg:{rust_packages}\0".encode("utf-8"))
    out = git("ls-files", "-z")
    for raw in sorted(out.split(b"\0")):
        if not raw:
            continue
        path = os.fsdecode(raw)
        if is_doc_path(path):
            continue
        p = PurePosixPath(path)
        if p.suffix == ".rs" or p.name in {"Cargo.toml", "Cargo.lock", "deny.toml"} or path == ".github/workflows/rust-checks.yml":
            fp = Path(path)
            if fp.is_file():
                h.update(path.encode("utf-8") + b"\0")
                h.update(sem.normalize_bytes(path, fp.read_bytes()) + b"\0")
    return h.hexdigest()[:16]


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
    rust_packages = "--workspace"
    run_install_smoke = False
    event_name = os.environ["GITHUB_EVENT_NAME"]
    if event_name != "workflow_dispatch":
        try:
            base, head, paths = event_changes(event)
        except subprocess.CalledProcessError:
            print("Change history unavailable. Selecting full CI.")
            run_install_smoke = True
            if event.get("pull_request"):
                print("PR history is required to verify the changelog.")
                notes_ok = False
        else:
            effective = filter_semantically_changed(base, head, paths)
            if paths and not effective:
                print("All changed files differed only in comments/whitespace. Skipping heavy CI.")
                selection = "docs"
            else:
                selection = route(effective)
                rust_packages = select_rust_packages(effective, is_pr=bool(event.get("pull_request")))
                run_install_smoke = any(
                    p.startswith("packaging/") or p == ".github/workflows/ci.yml"
                    for p in effective
                )
            pr = event.get("pull_request")
            if pr and needs_notes(effective, pr["title"]):
                before = git("show", f"{base}:CHANGELOG.md").decode()
                after = git("show", f"{head}:CHANGELOG.md").decode()
                if not notes_added(before, after) and not release_prepared(before, after):
                    print("Add the user-visible change under ## [Unreleased] in CHANGELOG.md.")
                    notes_ok = False
    else:
        run_install_smoke = True

    rust_hash = compute_rust_hash(rust_packages)
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
        print(f"route={selection}", file=output)
        print(f"notes-ok={str(notes_ok).lower()}", file=output)
        print(f"rust-packages={rust_packages}", file=output)
        print(f"rust-hash={rust_hash}", file=output)
        print(f"run-install-smoke={str(run_install_smoke).lower()}", file=output)
    print(f"Selected {selection} CI (rust={rust_packages}, hash={rust_hash}, install_smoke={run_install_smoke}).")


if __name__ == "__main__":
    main()
