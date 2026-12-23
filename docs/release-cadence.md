# Release cadence and implementation timeline

This guide defines **when** to ship a release and **how** to stage changes so users get steady,
reliable updates instead of same-day update bursts or risky multi-week drops. For the mechanics of
rehearsing, tagging, signing, publishing, and rolling back a release, see
[Releasing](releasing.md).

## Why cadence matters here

- `smartconnect-gui` checks GitHub Releases automatically every **24 hours**
  (`CHECK_INTERVAL_SECS` in `gui/src/update.rs`). Multiple stable releases on the same day cause
  users to skip intermediate versions, hit inconsistent bugs, or see repeated update banners.
- [Roll back or roll out a stable release](releasing.md#roll-back-or-roll-out-an-existing-release)
  can switch the `Latest` feed to an older tag, **but it cannot downgrade installed apps**. Users
  who already upgraded to a broken release need a higher patch version (`vX.Y.(Z+1)`).

## End-to-end timeline

```mermaid
flowchart LR
  A["1. Branch<br/>(topic branch off master)"] --> B["2. Implement safely<br/>(flags, tests, docs, Unreleased)"]
  B --> C["3. PR &amp; merge<br/>(ci-ok green)"]
  C --> D["4. Batch in Unreleased<br/>(1-2 week train)"]
  D --> E{"5. Risky or large?"}
  E -- Yes --> F["Prerelease -rc.N<br/>(48-72 h soak)"]
  E -- No --> G["Rehearsal run<br/>(release.yml dispatch)"]
  F --> G
  G --> H["6. Release day<br/>(max 1 stable tag / 24 h)"]
  H --> I["7. 48 h watch<br/>(issues, updater, logs)"]
  I -- Broken --> J["Rollback Latest feed<br/>+ higher patch"]
  I -- Clean --> D
```

| Stage | How to execute | Gate to advance |
|---|---|---|
| **1. Branch** | Branch from `master` (`feat/...`, `fix/...`, `deps/...`, `docs/...`). Avoid committing feature work directly to `master`. | One logical change per PR. |
| **2. Implement** | Ship code, tests, docs, and a `## [Unreleased]` bullet in the same PR (see [CONTRIBUTING.md](../CONTRIBUTING.md)). Put sensitive or experimental features behind a per-device switch defaulting **OFF**. | `cargo fmt --check`, strict `clippy`, `cargo test --workspace`, and device-test status noted in the PR. |
| **3. Merge & hold** | Merge once `ci-ok` is green. **Merging to `master` does not mean releasing.** Let fixes, polish, and dependency bumps accumulate in `## [Unreleased]`. | `master` stays buildable at all times. |
| **4. Pre-release soak** | For major UI, protocol, packaging, or updater changes, publish `vX.Y.Z-rc.1` (prereleases never become `Latest`). | 48–72 hours of real-device use with no regressions. |
| **5. Rehearse** | Dispatch `release.yml` on `master` and validate `release_metadata.py` locally ([Rehearse without publishing](releasing.md#rehearse-without-publishing)). | All four targets build, smoke tests pass, and `SHA256SUMS` verifies. |
| **6. Tag & publish** | Move `## [Unreleased]` into `## [X.Y.Z] - YYYY-MM-DD`, bump all workspace versions and `PKGBUILD`, then push **one** annotated tag ([Publish a release](releasing.md#publish-a-release)). | Cooldown met (see table below), unless it is a P0 hotfix. |
| **7. Watch** | Monitor issues, updater behavior, RPM signature verification, and logs for 48 hours before preparing the next release. | If broken: switch `Latest` back via [release-channel.yml](../.github/workflows/release-channel.yml), then fix forward in `vX.Y.(Z+1)`. |

## When to release vs. when to wait

| Change type | Version / channel | Wait rule | Notes |
|---|---|---|---|
| **Docs, tests, CI, internal refactors** | Do **not** release | Hold on `master` | Ships naturally with the next code release. |
| **Routine dependency bumps** (e.g. Dependabot) | Do **not** release alone | Hold for next train | Only cut a standalone patch for an active crash or security advisory. |
| **Normal bug fixes** | Patch `v0.x.(Z+1)` | **At most 1 per week** (min 72 h gap) | Batch small fixes together instead of tagging each one. |
| **User-visible feature(s)** | Minor `v0.(X+1).0` | **Every 2–4 weeks** | Cut `-rc.1` first when touching daemon protocol, packaging, or the updater. |
| **Security advisory, broken install, or crash-on-launch** | Hotfix `v0.x.(Z+1)` | **Immediate** (bypasses cooldown) | Roll back `Latest` first (`dry_run: true`, then apply) if users are actively hitting the broken build. |
| **Minor tweak right after a release** | Hold | **Never** tag again the same day | Hard cap: **1 stable tag per 24 hours**, matching the GUI auto-check window. |

## Two-week release train rhythm

- **Days 1–9 (Merge window):** Merge ready PRs to `master` as `ci-ok` passes; notes accumulate under `## [Unreleased]`.
- **Day 10 (Freeze):** Stop merging risky features. If the train includes a large or high-risk change, tag `vX.Y.Z-rc.1` and test it on real hardware.
- **Days 11–12 (Soak & rehearse):** Fix RC issues on `master` and run `release.yml` via `workflow_dispatch`.
- **Day 13 (Release day):** Merge the version-preparation PR and push **one** stable tag.
- **Day 14 (Quiet watch):** Do not prepare or tag another release. Only intervene for a rollback or hotfix.

If `## [Unreleased]` has no meaningful user-visible changes on Day 13, **skip the train**.

## Implementation safety habits

1. **Separate risky domains:** Do not bundle major dependency bumps, protocol changes, and packaging or updater changes in a single PR.
2. **Default risky behavior OFF:** Gate new sensitive or experimental features behind per-device switches or capability probes so upgrades never break existing setups.
3. **Be explicit about verification:** Keep `docs/usage.md` honest about what is verified on a real phone versus untested, and keep `tests/handshake.rs` in sync when changing the handshake or tiles.
4. **Test the upgrade path:** Before shipping changes to `packaging/`, `gui/src/update.rs`, or config formats, upgrade from the *previous* published release to the rehearsal artifact—not only a clean install.
5. **Use the 24-hour warning in CI:** [release.yml](../.github/workflows/release.yml) emits a non-blocking warning when a stable tag is pushed less than 24 hours after the previous stable tag, so intentional hotfixes still succeed while accidental bursts stand out.
