#!/usr/bin/env bash
# Run the real GTK dialog and restart helper with a synthetic GitHub release.
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(cargo test --locked -p smartconnect-gui --no-run --message-format=json |
    python3 -c 'import json,sys
for obj in map(json.loads,sys.stdin):
    if obj.get("executable") and obj["target"]["name"]=="smartconnect-gui": print(obj["executable"])')
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
mkdir -m700 "$tmp/runtime"
printf 'original' > "$tmp/portable app"
cat > "$tmp/new" <<'APP'
#!/bin/sh
printf restarted > "$HOME/result"
APP
cat > "$tmp/curl" <<'CURL'
#!/usr/bin/env bash
set -eu
[[ $1 == --disable ]]
asset=Smart_Connect-99.0.0-anylinux-x86_64.AppImage
case "${!#}" in
    */latest) printf '{"tag_name":"v99.0.0","assets":[{"name":"SHA256SUMS"},{"name":"%s","size":%s}]}' "$asset" "$(stat -c%s "$HOME/new")" ;;
    */SHA256SUMS) printf '%s  %s\n' "$(sha256sum "$HOME/new" | cut -d' ' -f1)" "$asset" ;;
    */"$asset")
        [[ " $* " == *" --max-filesize $(stat -c%s "$HOME/new") "* ]]
        while [[ "$1" != -o ]]; do shift; done
        if [[ ! -f "$HOME/partial" ]]; then
            printf incomplete > "$2"
            touch "$HOME/partial"
            exec sleep 30
        fi
        cp "$HOME/new" "$2" ;;
    *) exit 2 ;;
esac
CURL
chmod +x "$tmp/curl"
env -i PATH="$tmp:/usr/bin:/bin" HOME="$tmp" XDG_RUNTIME_DIR="$tmp/runtime" \
    G_DEBUG=fatal-criticals GTK_A11Y=none GSK_RENDERER=cairo SC_UPDATE_FIXTURE=yes APPIMAGE="$tmp/portable app" \
    xvfb-run -a dbus-run-session -- "$binary" --ignored --exact update_ui::tests::portable_dialog_rehearsal
for i in {1..100}; do [[ -f "$tmp/result" ]] && break; sleep 0.05; done
test "$(cat "$tmp/result")" = restarted
test "$(cat "$tmp/portable app.before-99.0.0")" = original
cmp "$tmp/new" "$tmp/portable app"
if compgen -G "$tmp/.smartconnect-update-*.part" >/dev/null; then
    echo "Partial download was left behind" >&2
    exit 1
fi
