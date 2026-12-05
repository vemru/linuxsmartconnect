#!/usr/bin/env bash
# Check setup and teardown using the real AppImage, without FUSE or a desktop session.
set -euo pipefail
asset=$(realpath "$1")
test -s "$asset"
test -x "$asset"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
home_dir="$tmp/home"
config="$tmp/config"
data="$tmp/data"
prefix="$tmp/custom bin prefix"
install_dir="$home_dir/.local/opt/smartconnect-linux"
mkdir -p "$home_dir" "$config/noctalia/plugins/smart-connect" "$data"
printf '{"test":true}\n' > "$config/noctalia/plugins/smart-connect/settings.json"

run_image() {
  env -i PATH=/usr/bin:/bin HOME="$home_dir" XDG_CONFIG_HOME="$config" XDG_DATA_HOME="$data" \
    PREFIX="$prefix" APPIMAGE_EXTRACT_AND_RUN=1 "$asset" "$@"
}

run_image --install
for executable in smartconnectd smartconnect-{gui,mirror,crosscontrol,display,webcam,files,fex,send,share}; do
  test -x "$prefix/bin/$executable"
  test "$(readlink -f "$prefix/bin/$executable")" = "$(readlink -f "$install_dir/bin/$executable")"
done

# Confirm that the bundled loader can start a native binary on the runner.
run_image smartconnectd --help > "$tmp/help"
grep -q 'Usage:' "$tmp/help"
"$prefix/bin/smartconnect-share" --help > "$tmp/share-help"
grep -q 'Usage:' "$tmp/share-help"

test -s "$data/icons/hicolor/scalable/apps/dev.smartconnect.Linux.svg"
grep -Fqx 'ExecStart="%h/.local/opt/smartconnect-linux/bin/smartconnectd" --token-ttl 600 --no-ble --name "Linux PC"' \
  "$config/systemd/user/smartconnectd.service"
grep -Fqx "Exec=\"$install_dir/bin/smartconnect-gui\"" "$data/applications/dev.smartconnect.Linux.desktop"
grep -Fqx "Exec=\"$install_dir/bin/smartconnect-display\"" "$data/applications/dev.smartconnect.Display.desktop"
grep -Fqx "Exec=\"$install_dir/bin/smartconnect-share\" %F" "$data/applications/dev.smartconnect.Share.desktop"
test -s "$config/noctalia/plugins/smart-connect/manifest.json"
grep -Fxq '{"test":true}' "$config/noctalia/plugins/smart-connect/settings.json"

run_image --uninstall
test ! -e "$install_dir"
test ! -L "$prefix/bin/smartconnectd"
test ! -e "$data/applications/dev.smartconnect.Share.desktop"
test ! -e "$config/systemd/user/smartconnectd.service"
echo "AppImage setup, bundled daemon, and uninstall passed."
