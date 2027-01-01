#!/usr/bin/env python3
"""Comment- and whitespace-insensitive semantic change detection & content hashing.

Computes a normalized semantic SHA-256 fingerprint for each configured component
at HEAD (and optionally at a base commit) using pure Python stdlib. Changing
comments, blank lines, trailing whitespace, or docs will NOT change a code
component's semantic hash or trigger fresh tests.
"""
from __future__ import annotations

import argparse
import fnmatch
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tokenize

DIRECTIVE_RE = re.compile(
    r"(?:@ts-|biome-ignore|eslint|c8\s+ignore|v8\s+ignore|istanbul|"
    r"noqa|type:\s*ignore|pragma:|pylint:|mypy:|pyright:|"
    r"shellcheck\s|noinspection|clippy::|rustfmt::)",
    re.IGNORECASE,
)

C_STYLE_EXTS = {
    ".js", ".mjs", ".cjs", ".jsx", ".ts", ".tsx", ".mts", ".cts",
    ".rs", ".java", ".kt", ".kts", ".c", ".h", ".cc", ".cpp", ".hpp",
    ".go", ".css", ".scss", ".qml",
}
HASH_COMMENT_EXTS = {
    ".sh", ".bash", ".zsh", ".yml", ".yaml", ".toml", ".ini", ".cfg",
    ".conf", ".env", ".gitignore", ".dockerignore", ".properties",
}
XML_COMMENT_EXTS = {".xml", ".html", ".htm", ".svg"}
HASH_COMMENT_NAMES = {"Makefile", "Dockerfile", "Justfile", "PKGBUILD", "requirements.txt"}


def _strip_python(text: str) -> str:
    """Strip Python comments & non-semantic whitespace while keeping directives and code."""
    try:
        tokens = list(tokenize.generate_tokens(io.StringIO(text).readline))
    except (tokenize.TokenError, IndentationError):
        return "\n".join(line.strip() for line in text.splitlines() if line.strip())
    out: list[str] = []
    for tok in tokens:
        ttype, tstr = tok.type, tok.string
        if ttype in (tokenize.NL, tokenize.ENCODING, tokenize.ENDMARKER):
            continue
        if ttype == tokenize.COMMENT:
            if DIRECTIVE_RE.search(tstr):
                out.append(tstr.strip())
            continue
        if ttype == tokenize.NEWLINE:
            out.append("\n")
        elif ttype == tokenize.INDENT:
            out.append("<IND>")
        elif ttype == tokenize.DEDENT:
            out.append("<DED>")
        else:
            out.append(tstr)
    return " ".join(out)


def _strip_c_style(text: str, *, is_rust: bool = False) -> str:
    """Strip // and /* */ comments outside string/char literals while preserving directives."""
    n = len(text)
    i = 0
    out: list[str] = []
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        # Rust raw strings: r"...", r#"..."#, br#"..."#
        if is_rust and ch in ("r", "b"):
            m = re.match(r'(?:b)?r(#*)"', text[i:])
            if m and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
                hashes = m.group(1)
                start = i
                i += len(m.group(0))
                end_seq = '"' + hashes
                end_idx = text.find(end_seq, i)
                if end_idx == -1:
                    out.append(text[start:])
                    break
                i = end_idx + len(end_seq)
                out.append(text[start:i])
                continue

        # Triple-quoted strings (Java/Kotlin text blocks)
        if text[i : i + 3] == '"""':
            start = i
            i += 3
            end_idx = text.find('"""', i)
            if end_idx == -1:
                out.append(text[start:])
                break
            i = end_idx + 3
            out.append(text[start:i])
            continue

        # Double-quoted or template strings
        if ch in ('"', "`"):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                c = text[i]
                out.append(c)
                i += 1
                if c == "\\" and i < n:
                    out.append(text[i])
                    i += 1
                elif c == quote:
                    break
            continue

        # Single-quoted strings/chars (careful with Rust lifetimes like 'a or 'static)
        if ch == "'":
            if is_rust:
                # Rust char literal is 'x' or '\x' or '\u{...}'; lifetime is 'ident without closing '
                m = re.match(r"'(?:\\.|[^'\\])'", text[i:])
                if m:
                    out.append(m.group(0))
                    i += len(m.group(0))
                    continue
                out.append(ch)
                i += 1
                continue
            out.append(ch)
            i += 1
            while i < n:
                c = text[i]
                out.append(c)
                i += 1
                if c == "\\" and i < n:
                    out.append(text[i])
                    i += 1
                elif c == "'":
                    break
            continue

        # Line comment //
        if ch == "/" and nxt == "/":
            end = text.find("\n", i)
            comment = text[i:] if end == -1 else text[i:end]
            if DIRECTIVE_RE.search(comment):
                out.append(comment.strip())
            i = n if end == -1 else end
            continue

        # Block comment /* ... */ (supports nesting in Rust)
        if ch == "/" and nxt == "*":
            start = i
            i += 2
            depth = 1
            while i < n and depth > 0:
                if is_rust and text[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif text[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            comment = text[start:i]
            if DIRECTIVE_RE.search(comment):
                out.append(comment.strip())
            else:
                out.append(" ")
            continue

        out.append(ch)
        i += 1

    lines = [re.sub(r"[ \t]+", " ", ln).strip() for ln in "".join(out).splitlines()]
    joined = "\n".join(ln for ln in lines if ln)
    return joined


def _strip_hash_comments(text: str, *, is_shell: bool = False) -> str:
    """Strip # comments outside quotes while preserving shebangs and directives."""
    out_lines: list[str] = []
    for idx, line in enumerate(text.splitlines()):
        if idx == 0 and line.startswith("#!"):
            out_lines.append(line.strip())
            continue
        in_single = False
        in_double = False
        buf: list[str] = []
        i = 0
        n = len(line)
        while i < n:
            ch = line[i]
            if ch == "\\" and in_double and i + 1 < n:
                buf.append(line[i : i + 2])
                i += 2
                continue
            if ch == "'" and not in_double:
                in_single = not in_single
                buf.append(ch)
                i += 1
                continue
            if ch == '"' and not in_single:
                in_double = not in_double
                buf.append(ch)
                i += 1
                continue
            if ch == "#" and not in_single and not in_double:
                # In shell, ${#var} and $# are syntax, not comments; comments start at BOL or after whitespace
                if not is_shell or i == 0 or line[i - 1].isspace():
                    rest = line[i:]
                    if DIRECTIVE_RE.search(rest):
                        buf.append(rest.strip())
                    break
            buf.append(ch)
            i += 1
        cleaned = re.sub(r"[ \t]+", " ", "".join(buf)).strip()
        if cleaned:
            out_lines.append(cleaned)
    return "\n".join(out_lines)


def _strip_xml_comments(text: str) -> str:
    cleaned = re.sub(r"<!--.*?-->", "", text, flags=re.DOTALL)
    return re.sub(r">\s+<", "><", re.sub(r"[ \t]+", " ", cleaned)).strip()


def normalize_bytes(path: str, data: bytes) -> bytes:
    """Return canonical semantic bytes for a file path + raw content."""
    p = PurePosixPath(path)
    ext = p.suffix.lower()
    name = p.name

    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return data

    if ext == ".py":
        return _strip_python(text).encode("utf-8")
    if ext in C_STYLE_EXTS:
        return _strip_c_style(text, is_rust=(ext == ".rs")).encode("utf-8")
    if ext in HASH_COMMENT_EXTS or name in HASH_COMMENT_NAMES or text.startswith("#!"):
        is_shell = ext in {".sh", ".bash", ".zsh"} or text.startswith("#!")
        return _strip_hash_comments(text, is_shell=is_shell).encode("utf-8")
    if ext in XML_COMMENT_EXTS:
        return _strip_xml_comments(text).encode("utf-8")
    if ext == ".json":
        try:
            return json.dumps(json.loads(text), sort_keys=True, separators=(",", ":")).encode("utf-8")
        except json.JSONDecodeError:
            return data
    return data


def _matches_any(path: str, patterns: list[str]) -> bool:
    for pat in patterns:
        if pat.endswith("/**"):
            prefix = pat[:-3]
            if path == prefix or path.startswith(prefix + "/"):
                return True
        elif fnmatch.fnmatch(path, pat):
            return True
    return False


def _git_ls_tree(rev: str) -> list[str]:
    out = subprocess.check_output(
        ["git", "ls-tree", "-r", "--name-only", "-z", rev],
        stderr=subprocess.DEVNULL,
    )
    return sorted(os.fsdecode(p) for p in out.split(b"\0") if p)


def _git_show(rev: str, path: str) -> bytes | None:
    res = subprocess.run(
        ["git", "show", f"{rev}:{path}"],
        capture_output=True,
        check=False,
    )
    return res.stdout if res.returncode == 0 else None


def _hash_component_worktree(patterns: list[str], excludes: list[str], extra_salt: str) -> str:
    h = hashlib.sha256()
    if extra_salt:
        h.update(f"salt:{extra_salt}\0".encode("utf-8"))
    out = subprocess.check_output(["git", "ls-files", "-z"])
    paths = sorted(os.fsdecode(p) for p in out.split(b"\0") if p)
    for path in paths:
        if excludes and _matches_any(path, excludes):
            continue
        if not _matches_any(path, patterns):
            continue
        fp = Path(path)
        if not fp.is_file():
            continue
        h.update(path.encode("utf-8") + b"\0")
        h.update(normalize_bytes(path, fp.read_bytes()) + b"\0")
    return h.hexdigest()[:16]


def _hash_component_rev(rev: str, patterns: list[str], excludes: list[str], extra_salt: str) -> str | None:
    try:
        paths = _git_ls_tree(rev)
    except subprocess.CalledProcessError:
        return None
    h = hashlib.sha256()
    if extra_salt:
        h.update(f"salt:{extra_salt}\0".encode("utf-8"))
    for path in paths:
        if excludes and _matches_any(path, excludes):
            continue
        if not _matches_any(path, patterns):
            continue
        blob = _git_show(rev, path)
        if blob is None:
            continue
        h.update(path.encode("utf-8") + b"\0")
        h.update(normalize_bytes(path, blob) + b"\0")
    return h.hexdigest()[:16]


def resolve_base_rev() -> str | None:
    event_name = os.environ.get("GITHUB_EVENT_NAME", "")
    event_path = os.environ.get("GITHUB_EVENT_PATH", "")
    if not event_path or not Path(event_path).is_file():
        return None
    try:
        event = json.loads(Path(event_path).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    if event_name == "pull_request":
        pr = event.get("pull_request") or {}
        base_sha = (pr.get("base") or {}).get("sha")
        head_sha = (pr.get("head") or {}).get("sha")
        if base_sha and head_sha:
            res = subprocess.run(
                ["git", "merge-base", base_sha, head_sha],
                capture_output=True, text=True, check=False,
            )
            if res.returncode == 0 and res.stdout.strip():
                return res.stdout.strip()
        return base_sha
    if event_name == "push":
        before = event.get("before", "")
        if before and before != "0" * 40:
            check = subprocess.run(
                ["git", "cat-file", "-e", f"{before}^{{commit}}"],
                capture_output=True, check=False,
            )
            if check.returncode == 0:
                return before
    return None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--component",
        action="append",
        required=True,
        help="Component spec as name=glob1,glob2,...",
    )
    parser.add_argument(
        "--exclude",
        default="*.md,**/*.md,docs/**,LICENSE,LICENSE-*,CHANGELOG.md,AGENTS.md,CLAUDE.md,*.png,**/*.png",
        help="Comma-separated global exclude globs",
    )
    parser.add_argument("--base", default=None, help="Explicit base git rev (auto-detected if omitted)")
    parser.add_argument("--salt", default="", help="Optional toolchain/cache version salt")
    parser.add_argument("--force", action="store_true", help="Force all components as changed")
    args = parser.parse_args(argv)

    excludes = [g.strip() for g in args.exclude.split(",") if g.strip()]
    base = args.base if args.base is not None else resolve_base_rev()
    force = args.force or os.environ.get("FORCE_RUN", "").lower() == "true"

    outputs: dict[str, str] = {}
    any_changed = False

    for spec in args.component:
        name, raw_globs = spec.split("=", 1)
        patterns = [g.strip() for g in raw_globs.split(",") if g.strip()]
        head_hash = _hash_component_worktree(patterns, excludes, args.salt)
        base_hash = None if (force or not base) else _hash_component_rev(base, patterns, excludes, args.salt)
        changed = force or base_hash is None or (head_hash != base_hash)
        outputs[f"{name}_hash"] = head_hash
        outputs[f"{name}_changed"] = "true" if changed else "false"
        if changed:
            any_changed = True
        print(f"component={name} head={head_hash} base={base_hash or 'none'} changed={changed}")

    outputs["any_changed"] = "true" if any_changed else "false"
    outputs["base_rev"] = base or ""

    gh_out = os.environ.get("GITHUB_OUTPUT")
    if gh_out:
        with Path(gh_out).open("a", encoding="utf-8") as fh:
            for k, v in outputs.items():
                fh.write(f"{k}={v}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
