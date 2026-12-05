#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT
export FIXTURE=$fixture
asset=Smart_Connect-0.4.0-anylinux-x86_64.AppImage
mkdir -p "$fixture"/{bin,downloads,home,prefix,tmp}

cat > "$fixture/bin/curl" <<'MOCK'
#!/usr/bin/env bash
set -eu
output=
while [ $# -gt 0 ]; do
  case "$1" in
    -o) output=$2; shift 2 ;;
    https://*) url=$1; shift ;;
    *) shift ;;
  esac
done
case "$url" in
  */releases/latest) printf '{"tag_name":"v0.4.0"}\n' ;;
  *) cp "$FIXTURE/downloads/${url##*/}" "$output" ;;
esac
MOCK
cat > "$fixture/downloads/$asset" <<'MOCK'
#!/usr/bin/env bash
set -eu
[[ $1 = --install && $PREFIX = "$FIXTURE/prefix" ]]
touch "$FIXTURE/ran"
exit "${INSTALL_STATUS:-0}"
MOCK
chmod +x "$fixture/bin/curl"
export PATH="$fixture/bin:$PATH"

run_install() {
  env HOME="$fixture/home" PREFIX="$fixture/prefix" TMPDIR="$fixture/tmp" \
    bash "$root/packaging/web-install.sh"
}

reject() {
  if run_install > "$fixture/output" 2>&1; then
    printf 'Expected failure for %s\n' "$1" >&2
    exit 1
  fi
  test ! -e "$fixture/ran"
  test -z "$(ls -A "$fixture/tmp")"
}

(cd "$fixture/downloads" && sha256sum "$asset" > SHA256SUMS)
run_install
test -f "$fixture/ran"
test -z "$(ls -A "$fixture/tmp")"
rm "$fixture/ran"

if INSTALL_STATUS=23 run_install; then
  echo "Installer ignored setup failure" >&2
  exit 1
fi
test -f "$fixture/ran"
test -z "$(ls -A "$fixture/tmp")"
rm "$fixture/ran"

mv "$fixture/downloads/SHA256SUMS" "$fixture/good"
reject "missing manifest"
sed "s/$asset/other.AppImage/" "$fixture/good" > "$fixture/downloads/SHA256SUMS"
reject "missing checksum entry"
cat "$fixture/good" "$fixture/good" > "$fixture/downloads/SHA256SUMS"
reject "duplicate checksum entry"
sed "s/  $asset/ *$asset/" "$fixture/good" >> "$fixture/downloads/SHA256SUMS"
reject "binary-marker duplicate checksum entry"
sed 's/$/ trailing/' "$fixture/good" > "$fixture/downloads/SHA256SUMS"
reject "malformed checksum entry"
cp "$fixture/good" "$fixture/downloads/SHA256SUMS"
echo '# modified' >> "$fixture/downloads/$asset"
reject "tampered asset"
echo "Web installer fixtures passed."
