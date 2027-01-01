# smartconnect-linux: rules for every change

This project is published as open source: a Linux peer for Motorola phones running the unmodified
Smart Connect app. Documentation and privacy are part of the definition of done.

## Documentation: update it in the same change as the code

| Where | What goes there |
|---|---|
| `.notes/<feature>.md` | Design log: **What** changed, **How** (approach, key files/functions), **Why** (reasoning, alternatives, constraints). Add a Mermaid diagram when a flow or state machine is easier to see than read. Keep `.notes/index.md` in sync, one line per note. |
| `docs/` | User-facing docs (installation, usage, troubleshooting, architecture, control-socket API, development, security). Update every page the change affects. |
| `docs/protocol/` | Wire protocol per service: commands, payload shapes, sequences, gotchas. Tag facts **OBSERVED** (seen on the wire or in code) or **INFERRED**. |
| `README.md` | Feature matrix (status of each feature) and quick start. |
| `CHANGELOG.md` | One line per user-visible change under `## [Unreleased]`. |

A feature isn't done until its docs say how to use it, what is verified, and what isn't.

## Never put in the repo

- Raw research material: packet captures, logcats, ETL traces, memory dumps, Ghidra/JADX output,
  Motorola APKs or Windows binaries, Smart Connect `config.json` files.
- Real secrets or personal data: pairing keys, tokens, certificate fingerprints, device IDs and
  serials, MAC/IP addresses, phone numbers, contact names, notification or SMS text, Wi-Fi
  SSIDs/passwords. Use placeholders such as `<token>`, `<device-id>`, `192.168.1.20`.
- Copied decompiled code. Describe behaviour in your own words; naming a class or method is fine
  when it helps a reader find it.

## Build and test

The repo root is a Cargo workspace: the daemon is the root package (`smartconnectd`), and
`mirror/`, `crosscontrol/`, `display/`, `webcam/`, `files/`, `fex/` and `gui/` are members sharing one `Cargo.lock`
and one target directory (profiles go in the root `Cargo.toml` only). Run
`cargo build --release --workspace` and `cargo test --release --workspace` (`-p <package>` while
iterating on one crate), and keep builds warning-free. `packaging/install.sh` builds and installs
everything (`--dry-run` to preview).

Programs find each other by `$SMARTCONNECT_<NAME>_BIN`, then the directory of the running binary,
then `PATH` (the Noctalia plugin: its settings, then `PATH`). Never hard-code a home or build
directory path in code, defaults or docs.

## Testing & CI Discipline (Strict)

- **Do not add useless tests.** Never add tautological tests (default path strings, getters, trivial constructors), mock-echo tests, duplicate permutations, or no-op assertions.
- **Justify every new test.** Add a test only for a real bug regression, protocol/security invariant, or nontrivial state/branching logic not already covered.
- **Keep unit tests fast and deterministic.** Reuse expensive test fixtures (like RSA certs via `OnceLock`), bind ephemeral port `0`, and replace fixed `sleep()` waits with bounded condition polls. Fix or delete flaky tests immediately.
- **Keep slow multi-distro integration checks in the outer loop.** Full 3-distro container smoke tests and external doc link checks run nightly in `.github/workflows/outer-loop.yml`; PR CI uses comment-insensitive semantic selection and per-crate targeting.

## Reporting verification evidence

When reporting CI or release results, cite the commit SHA(s) (both PR `head_sha` and merge
`GITHUB_SHA` for PR runs), the exact run/attempt URL, the route or mode (`docs-only`, `full`,
`rehearsal`, or `tag-release`), and the summary pass/fail table. Never paste raw logs or secrets,
and never treat local-only, skipped, failed, incomplete, or stale-attempt runs as proof for code
or release gates. Branch protection on `master` requires `ci-ok` alongside the existing GitHub
Actions checks (admin bypass unchanged).
