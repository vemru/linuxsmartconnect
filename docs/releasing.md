# Releasing smartconnect-linux

See [Release cadence and implementation timeline](release-cadence.md) for **when** to cut a
release (cooldowns, prerelease soak, two-week train rhythm, and hotfix rules). This page covers the
build, rehearsal, publication, and rollback mechanics.

GitHub Actions builds four x86-64 release targets from the chosen commit
(AppImage, Arch Linux `.pkg.tar.zst`, Fedora 44 `.rpm`, and Debian 13 `.deb`),
runs the locked Rust checks, Gitleaks secret scanning, packaging/Python/shell
tests, smoke-tests each package in a clean container or isolated home (explicitly
checking `ldd` output for `not found`), and runs `.github/scripts/verify_proof.py`
in `stage` against the current run/attempt jobs API before staging release
assets. The version must match across all workspace packages, the Arch PKGBUILD
and a dated section of [CHANGELOG.md](../CHANGELOG.md). That section becomes the
GitHub Release body.

Branch protection on `master` requires `ci-ok` alongside the existing GitHub
Actions checks (admin bypass unchanged).

## First-time repository setup

1. Enable GitHub Actions. Once the CI check appears on a PR to `master`, require
   `ci-ok` alongside the existing GitHub Actions checks.
2. Restrict creation, modification and deletion of `v*` tags to maintainers
   permitted to release. Scope publishing to `vemru/linuxsmartconnect`.
3. Ensure the Actions policy permits built-in artifact uploads and the publish
   job's `contents: write`. On the public repository the provenance job also
   needs `attestations: write` and `id-token: write`. Store the dedicated, ASCII-armored, noninteractive RPM signing key in the
   Actions secret `RPM_SIGNING_KEY`. Its public key must match
   [the pinned project key](../packaging/fedora/RPM-GPG-KEY-smartconnect-linux).
   Tagged builds sign offline before checksums and attestations. A missing or mismatched
   key stops publication. Keep a secure backup and rotate the key before its expiry in
   December 2029. Update the public key, fingerprint and digest in the installation guide
   together when rotating.

## Rehearse without publishing

The Release workflow must already be available on the default branch. Select
the branch that contains the candidate commit. The candidate needs matching
Cargo versions, `pkgver` and a dated changelog entry. Dispatch only builds
downloadable Actions artifacts. Its RPM uses a disposable test key.

```bash
gh workflow run release.yml --ref master
gh run list --workflow release.yml --event workflow_dispatch --limit 5
# Copy the desired run ID from that list.
gh run watch RUN_ID --exit-status
gh run download RUN_ID -n release-assets -D rehearsal
(cd rehearsal && sha256sum --strict --check SHA256SUMS)
```

For a local packaging rehearsal, run:

```bash
python3 .github/scripts/release_metadata.py --notes /tmp/smartconnect-release-notes.md
sh packaging/appimage/make-appimage.sh
bash tests/smoke_appimage.sh dist/Smart_Connect-X.Y.Z-anylinux-x86_64.AppImage
```

Substitute your version for `X.Y.Z`. Use `DOCKER=podman` if your local container
engine is Podman. The smoke test does not need FUSE, a phone or a desktop.
For device-level verification, use the [installation guide](installation.md).

## Publish a release

1. In a version-preparation change, update every workspace package version,
   regenerate the lockfile with Cargo, update `pkgver` in
   `packaging/arch/PKGBUILD`, and move the accumulated Unreleased notes into a
   unique `## [X.Y.Z] - YYYY-MM-DD` section. Retain the Unreleased heading for
   subsequent work. Update the version badge link in the README.
2. Get that change onto `master` and rehearse the exact candidate. Before pushing
   a real tag, run the metadata check locally.

```bash
git switch master
git pull --ff-only origin master
TAG=vX.Y.Z
python3 .github/scripts/release_metadata.py --tag "$TAG" --notes /tmp/smartconnect-release-notes.md
git tag -a "$TAG" -m "Release $TAG"
git push origin "refs/tags/$TAG"
```

A stable tag can become Latest only if its version is at least as high as the
published stable versions. A prerelease uses `vX.Y.Z-alpha.N`, `vX.Y.Z-beta.N`
or `vX.Y.Z-rc.N` and is never Latest. Match the suffix in Cargo and the
changelog. In the Arch package use the corresponding `X.Y.Zalpha.N`,
`X.Y.Zbeta.N` or `X.Y.Zrc.N`. A new stable build follows a prerelease in
the Arch package's version order.

GitHub publishes the draft after the AppImage, its `.zsync`, the Arch
`.pkg.tar.zst`, Fedora 44 `.rpm`, Debian 13 `.deb`, and `SHA256SUMS` all match
the build. On interrupted uploads, rerun the failed publish job so it can reuse
the original workflow artifact. If a draft contains different bytes or an
incomplete uploaded asset, inspect that draft before retrying. Published assets
are never overwritten by the workflow.

## Roll back or roll out an existing release

Run **Roll back or roll out a stable release** on `master`. Select `rollback` for an older
release or `rollout` for a newer one. Enter the current Latest tag and the desired target.
Leave dry run enabled to validate the target, then repeat with dry run disabled to apply.
The job checks the manifest against GitHub asset digests, refuses a stale current tag,
serializes changes with publication and verifies the resulting Latest tag.

This switches GitHub Latest and the stable update feed. It keeps tags and downloads intact.
It cannot downgrade installed apps. For users already on a broken build, ship a higher
patch version with the fix. Prerelease-enabled clients can still see older published builds.
