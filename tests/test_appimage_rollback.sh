#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
opt="$tmp/home/.local/opt/smartconnect-linux"
mkdir -p "$opt" "$tmp/new/share/smartconnect-linux" "$tmp/new/bin"
echo previous > "$opt/version"
echo candidate > "$tmp/new/version"
install_candidate() {
    env -i PATH=/usr/bin:/bin HOME="$tmp/home" APPDIR="$tmp/new" \
        DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent sh packaging/appimage/AppRun.sh --install
}
# Missing desktop files cause integration to fail after the application tree swap.
if install_candidate >"$tmp/log" 2>&1; then exit 1; fi
grep -q 'Adding the launcher' "$tmp/log"
test "$(cat "$opt/version")" = previous
cp packaging/dev.smartconnect.*.desktop packaging/dev.smartconnect.Linux.svg \
    packaging/systemd/smartconnectd.service "$tmp/new/share/smartconnect-linux/"
install_candidate >/dev/null
test "$(cat "$opt/version")" = candidate
test ! -e "$opt.old"
echo "AppImage rollback and retry passed"
