#!/usr/bin/env bash
# Install the latest stable Smart Connect AppImage and verify its release digest.
set -euo pipefail

repo=vemru/linuxsmartconnect
prefix=${PREFIX:-$HOME/.local}
die() { printf 'Error: %s\n' "$*" >&2; exit 1; }

[[ $(uname -sm) == "Linux x86_64" ]] || die "The release installer requires Linux x86-64."
[[ $prefix == /* ]] || die "PREFIX must be an absolute directory."
for tool in curl jq sha256sum; do
  command -v "$tool" >/dev/null || die "$tool is required."
done

metadata=$(curl -fsSL "https://api.github.com/repos/$repo/releases/latest") ||
  die "Could not fetch release metadata. See docs/installation.md for other installation methods."
tag=$(jq -er '.tag_name | strings' <<< "$metadata") || die "Missing release tag."
[[ $tag =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
  die "The latest release tag is not a stable version."

asset="Smart_Connect-${tag#v}-anylinux-x86_64.AppImage"
release_url="https://github.com/$repo/releases/download/$tag"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

curl -fsSL -o "$tmp/SHA256SUMS" "$release_url/SHA256SUMS" ||
  die "SHA256SUMS is unavailable for $tag. Download the release manually."
digest=$(awk -v asset="$asset" '
  $2 == asset || $2 == "*" asset {
    count++
    if ($0 == $1 "  " asset || $0 == $1 " *" asset) digest = $1
  }
  END { if (count != 1 || digest == "") exit 1; print digest }
' "$tmp/SHA256SUMS") || die "Expected exactly one SHA-256 entry for $asset."
[[ $digest =~ ^[[:xdigit:]]{64}$ ]] || die "Invalid SHA-256 digest for $asset."

curl -fsSL -o "$tmp/$asset" "$release_url/$asset" || die "Could not download $asset."
(cd "$tmp" && printf '%s  %s\n' "$digest" "$asset" | sha256sum --check --strict) ||
  die "SHA-256 verification failed for $asset."
chmod +x "$tmp/$asset"
PREFIX="$prefix" APPIMAGE_EXTRACT_AND_RUN=1 "$tmp/$asset" --install "$@"
