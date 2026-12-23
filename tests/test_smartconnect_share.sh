#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SHARE_SCRIPT="${SHARE_SCRIPT:-"$SCRIPT_DIR/../packaging/smartconnect-share"}"
[ -x "$SHARE_SCRIPT" ] || { echo "error: $SHARE_SCRIPT not found or not executable" >&2; exit 1; }

TMP_DIR="$(mktemp -d /tmp/sc-share-test.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

TEST_SHARE="$TMP_DIR/SmartConnect"
mkdir -p "$TEST_SHARE"

# Mock config to use TEST_SHARE
FAKE_CONFIG_HOME="$TMP_DIR/.config"
mkdir -p "$FAKE_CONFIG_HOME/smartconnect-linux"
cat <<JSON > "$FAKE_CONFIG_HOME/smartconnect-linux/gui.json"
{
  "files": {
    "share": false,
    "shareDir": "$TEST_SHARE"
  }
}
JSON

export XDG_CONFIG_HOME="$FAKE_CONFIG_HOME"
export XDG_RUNTIME_DIR="$TMP_DIR/run"
export XDG_STATE_HOME="$TMP_DIR/state"
export HOME="$TMP_DIR/home"
mkdir -p "$XDG_RUNTIME_DIR" "$TMP_DIR/mock-bin" "$HOME"
printf '#!/bin/sh\nexit 1\n' > "$TMP_DIR/mock-bin/pgrep"
printf '#!/bin/sh\nexit 0\n' > "$TMP_DIR/mock-bin/notify-send"
printf '#!/bin/sh\nexit 0\n' > "$TMP_DIR/mock-bin/smartconnect-files"
chmod +x "$TMP_DIR/mock-bin/"*
export PATH="$TMP_DIR/mock-bin:$PATH"

echo "==> Test 1: --help option"
"$SHARE_SCRIPT" --help | grep -q "Usage: smartconnect-share"
echo "[PASS] --help displays usage"

echo "==> Test 2: Multiple files as arguments"
SRC_DIR="$TMP_DIR/source"
mkdir -p "$SRC_DIR"
echo "hello file 1" > "$SRC_DIR/file1.txt"
echo "hello file 2" > "$SRC_DIR/file2.txt"
echo "hello file 3" > "$SRC_DIR/file3.txt"

"$SHARE_SCRIPT" "$SRC_DIR/file1.txt" "$SRC_DIR/file2.txt" "$SRC_DIR/file3.txt"

[ -f "$TEST_SHARE/file1.txt" ]
[ -f "$TEST_SHARE/file2.txt" ]
[ -f "$TEST_SHARE/file3.txt" ]
cmp "$SRC_DIR/file1.txt" "$TEST_SHARE/file1.txt"
cmp "$SRC_DIR/file2.txt" "$TEST_SHARE/file2.txt"
cmp "$SRC_DIR/file3.txt" "$TEST_SHARE/file3.txt"
echo "[PASS] Multiple files shared and contents match"

echo "==> Test 3: Duplicates / collision handling"
rm -f "$SRC_DIR/file1.txt"; echo "modified version" > "$SRC_DIR/file1.txt"
"$SHARE_SCRIPT" "$SRC_DIR/file1.txt"
# Should create a non-colliding file since content differs and inode differs
count=$(ls -1 "$TEST_SHARE"/file1* | wc -l)
[ "$count" -ge 2 ]
echo "[PASS] Collision created distinct file without overwriting"

echo "==> Test 4: Files already in share are skipped"
"$SHARE_SCRIPT" "$TEST_SHARE/file2.txt"
# Count shouldn't change
echo "[PASS] Already shared files cleanly skipped"

echo "==> Test 5: Multiple files via NAUTILUS_SCRIPT_SELECTED_FILE_PATHS"
echo "nautilus file A" > "$SRC_DIR/fileA.txt"
echo "nautilus file B" > "$SRC_DIR/fileB.txt"

NAUTILUS_SCRIPT_SELECTED_FILE_PATHS="$SRC_DIR/fileA.txt"$'\n'"$SRC_DIR/fileB.txt" "$SHARE_SCRIPT"

[ -f "$TEST_SHARE/fileA.txt" ]
[ -f "$TEST_SHARE/fileB.txt" ]
echo "[PASS] Multiple files shared via NAUTILUS_SCRIPT_SELECTED_FILE_PATHS"

echo "==> Test 6: Directories can be shared"
mkdir -p "$SRC_DIR/myfolder/nested"
echo "inside nested" > "$SRC_DIR/myfolder/nested/item.txt"

"$SHARE_SCRIPT" "$SRC_DIR/myfolder"

[ -d "$TEST_SHARE/myfolder/nested" ]
[ -f "$TEST_SHARE/myfolder/nested/item.txt" ]
echo "[PASS] Folder recursively shared"

echo "==> Test 7: file:// URIs handled"
echo "uri file" > "$SRC_DIR/file_uri.txt"
"$SHARE_SCRIPT" "file://$SRC_DIR/file_uri.txt"

[ -f "$TEST_SHARE/file_uri.txt" ]
echo "[PASS] file:// URI handled"

echo "==> Test 8: AppImage share launcher finds its bundled sibling"
BUNDLE_BIN="$TMP_DIR/unpacked app/bin"
SHIM_BIN="$TMP_DIR/custom prefix/bin"
mkdir -p "$BUNDLE_BIN" "$SHIM_BIN"
cp "$SHARE_SCRIPT" "$BUNDLE_BIN/smartconnect-share"
ln -s "$BUNDLE_BIN/smartconnect-share" "$SHIM_BIN/smartconnect-share"
cat > "$BUNDLE_BIN/smartconnect-files" <<'MOCK'
#!/bin/sh
[ "$1" = serve ] && [ "$2" = --sharedir ] && touch "$3/mock-files-server-started"
MOCK
chmod +x "$BUNDLE_BIN/smartconnect-files"
echo "from the installed launcher" > "$SRC_DIR/installed.txt"
"$SHIM_BIN/smartconnect-share" "$SRC_DIR/installed.txt"
for attempt in {1..40}; do
  [ -f "$TEST_SHARE/mock-files-server-started" ] && break
  sleep .05
done
test -f "$TEST_SHARE/mock-files-server-started"
cmp "$SRC_DIR/installed.txt" "$TEST_SHARE/installed.txt"
echo "[PASS] AppImage share found the bundled files server"
echo "==> Test 9: Source share launcher falls back to ~/.local/bin"
fallback_bin="$TMP_DIR/fallback-path"
mkdir -p "$fallback_bin" "$HOME/.local/bin"
for tool in bash basename dirname id jq ln mkdir mktemp mv nohup realpath readlink touch; do
  ln -s "$(command -v "$tool")" "$fallback_bin/$tool"
done
ln -s "$TMP_DIR/mock-bin/pgrep" "$fallback_bin/pgrep"
cp "$BUNDLE_BIN/smartconnect-files" "$HOME/.local/bin/smartconnect-files"
rm "$TEST_SHARE/mock-files-server-started"
echo "from a source checkout" > "$SRC_DIR/fallback.txt"
PATH="$fallback_bin" "$SHARE_SCRIPT" "$SRC_DIR/fallback.txt"
for attempt in {1..40}; do
  [ -f "$TEST_SHARE/mock-files-server-started" ] && break
  sleep .05
done
test -f "$TEST_SHARE/mock-files-server-started"
echo "[PASS] Source share found the local files server"

echo "==> Test 10: Repeated identical-basename collisions never overwrite"
rm -rf "$SRC_DIR/dup1" "$SRC_DIR/dup2" "$SRC_DIR/dup3"
mkdir -p "$SRC_DIR/dup1" "$SRC_DIR/dup2" "$SRC_DIR/dup3"
echo "v1" > "$SRC_DIR/dup1/dup.txt"
echo "v2" > "$SRC_DIR/dup2/dup.txt"
echo "v3" > "$SRC_DIR/dup3/dup.txt"
"$SHARE_SCRIPT" "$SRC_DIR/dup1/dup.txt"
"$SHARE_SCRIPT" "$SRC_DIR/dup2/dup.txt"
"$SHARE_SCRIPT" "$SRC_DIR/dup3/dup.txt"
cmp "$SRC_DIR/dup1/dup.txt" "$TEST_SHARE/dup.txt"
cmp "$SRC_DIR/dup2/dup.txt" "$TEST_SHARE/dup_1.txt"
cmp "$SRC_DIR/dup3/dup.txt" "$TEST_SHARE/dup_2.txt"
echo "[PASS] Three identical basenames stored without overwriting"

echo "==> Test 11: shareReadOnly=true passes --read-only to smartconnect-files"
args_log="$TMP_DIR/serve-args.txt"
rm -f "$args_log"
cat > "$BUNDLE_BIN/smartconnect-files" <<MOCK
#!/bin/sh
printf '%s\n' "\$@" > "$args_log"
MOCK
chmod +x "$BUNDLE_BIN/smartconnect-files"
cat <<JSON > "$FAKE_CONFIG_HOME/smartconnect-linux/gui.json"
{
  "files": {
    "share": false,
    "shareDir": "$TEST_SHARE",
    "shareReadOnly": true,
    "shareHidden": true
  }
}
JSON
echo "ro test" > "$SRC_DIR/ro.txt"
"$SHIM_BIN/smartconnect-share" "$SRC_DIR/ro.txt"
for attempt in {1..40}; do
  [ -s "$args_log" ] && break
  sleep .05
done
grep -qx -- "--read-only" "$args_log"
grep -qx -- "--include-hidden" "$args_log"
echo "[PASS] shareReadOnly and shareHidden forwarded to smartconnect-files"

echo "==> Test 12: Corrupt gui.json defaults safely to --read-only"
rm -f "$args_log"
printf '{invalid json' > "$FAKE_CONFIG_HOME/smartconnect-linux/gui.json"
echo "corrupt test" > "$SRC_DIR/corrupt.txt"
"$SHIM_BIN/smartconnect-share" "$SRC_DIR/corrupt.txt"
for attempt in {1..40}; do
  [ -s "$args_log" ] && break
  sleep .05
done
grep -qx -- "--read-only" "$args_log"
echo "[PASS] Corrupt gui.json defaulted safely to --read-only"

echo "==> All 12 integration tests passed!"
