#!/bin/sh
# Builds the Debian 13 (trixie) .deb package inside a debian:trixie container.
# Debian 13 ships GTK 4.18, libadwaita 1.7, and GStreamer 1.26, but rustc 1.85 (< 1.96),
# so stable Rust is installed via rustup for the build.
# Inputs: checkout at /src (read-only), caches at /cache, output to /out.
set -eu

BINS="smartconnectd smartconnect-mirror smartconnect-crosscontrol smartconnect-display smartconnect-webcam smartconnect-files smartconnect-fex smartconnect-gui"

echo "==> Packages"
export DEBIAN_FRONTEND=noninteractive
apt-get -qq update
apt-get -y -qq install \
	build-essential pkg-config curl ca-certificates dpkg-dev \
	libdbus-1-dev libwayland-dev \
	libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev \
	libgtk-4-dev libadwaita-1-dev >/dev/null

echo "==> Rust (rustup stable)"
export CARGO_HOME=/cache/cargo RUSTUP_HOME=/cache/rustup CARGO_TARGET_DIR=/cache/target
if [ ! -x "$CARGO_HOME/bin/rustup" ]; then
	mkdir -p "$CARGO_HOME" "$RUSTUP_HOME"
	curl -fsSL https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain stable
fi
export PATH="$CARGO_HOME/bin:$PATH"
rustup update stable >/dev/null 2>&1 || :
rustc --version
cargo --version

echo "==> Staging checkout"
rm -rf /build && mkdir -p /build
(cd /src && tar --exclude=./target --exclude=./dist --exclude=./.notes --exclude='*/target' \
	--exclude=./.git --exclude=./noctalia-plugin/smart-connect/settings.json -cf - .) | tar -xf - -C /build
cd /build

version=$(awk -F'"' '/^version/ {print $2; exit}' /build/Cargo.toml)
deb_version=$(printf '%s' "$version" | sed 's/-/~/')
out_name="smartconnect-linux_${version}-1_amd64.deb"

echo "==> Building workspace"
cargo build --release --workspace --locked

echo "==> Staging .deb tree"
stage=/tmp/deb-stage
rm -rf "$stage" && mkdir -p "$stage/DEBIAN"
for b in $BINS; do
	install -Dm755 "$CARGO_TARGET_DIR/release/$b" "$stage/usr/bin/$b"
done
install -Dm755 /build/packaging/smartconnect-share "$stage/usr/bin/smartconnect-share"
install -Dm755 /build/packaging/smartconnect-send "$stage/usr/bin/smartconnect-send"

install -d "$stage/usr/lib/systemd/user"
sed -e 's|%h/\.local/bin/|/usr/bin/|' \
	-e 's|%h/\.local/share/doc/smartconnect-linux/|/usr/share/doc/smartconnect-linux/|' \
	/build/packaging/systemd/smartconnectd.service \
	>"$stage/usr/lib/systemd/user/smartconnectd.service"
chmod 644 "$stage/usr/lib/systemd/user/smartconnectd.service"

install -Dm644 /build/packaging/dev.smartconnect.Linux.desktop \
	"$stage/usr/share/applications/dev.smartconnect.Linux.desktop"
install -Dm644 /build/packaging/dev.smartconnect.Share.desktop \
	"$stage/usr/share/applications/dev.smartconnect.Share.desktop"
install -Dm644 /build/packaging/dev.smartconnect.Display.desktop \
	"$stage/usr/share/applications/dev.smartconnect.Display.desktop"
sed -i 's|^Exec=smartconnect-display$|Exec=/usr/bin/smartconnect-display|' \
	"$stage/usr/share/applications/dev.smartconnect.Display.desktop"
install -Dm644 /build/packaging/dev.smartconnect.Linux.svg \
	"$stage/usr/share/icons/hicolor/scalable/apps/dev.smartconnect.Linux.svg"
install -Dm644 /build/packaging/README.md "$stage/usr/share/doc/smartconnect-linux/README.md"
install -Dm644 /build/LICENSE "$stage/usr/share/doc/smartconnect-linux/copyright"

plugin="$stage/usr/share/smartconnect-linux/noctalia-plugin/smart-connect"
(
	cd /build/noctalia-plugin/smart-connect
	find . -type f ! -name settings.json -exec sh -c '
		dst=$1; shift
		for f do install -Dm644 "$f" "$dst/$f"; done
	' sh "$plugin" {} +
)

echo "==> Resolving shared library dependencies"
shlib_dir=/tmp/shlib-work
rm -rf "$shlib_dir" && mkdir -p "$shlib_dir/debian"
cat >"$shlib_dir/debian/control" <<'EOF'
Source: smartconnect-linux
Section: net
Priority: optional
Maintainer: smartconnect-linux contributors <noreply@github.com>

Package: smartconnect-linux
Architecture: amd64
Description: Unofficial Linux peer for the Motorola Smart Connect phone app
EOF
elf_args=""
for b in $BINS; do
	elf_args="$elf_args $stage/usr/bin/$b"
done
# shellcheck disable=SC2086
shlib_deps=$(cd "$shlib_dir" && dpkg-shlibdeps -O $elf_args | sed -n 's/^shlibs:Depends=//p')
test -n "$shlib_deps"

installed_size=$(du -sk "$stage/usr" | awk '{print $1}')
cat >"$stage/DEBIAN/control" <<EOF
Package: smartconnect-linux
Version: ${deb_version}-1
Section: net
Priority: optional
Architecture: amd64
Installed-Size: ${installed_size}
Maintainer: smartconnect-linux contributors <noreply@github.com>
Homepage: https://github.com/vemru/linuxsmartconnect
Depends: ${shlib_deps}, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-nice, hicolor-icon-theme
Recommends: avahi-daemon, avahi-utils, bluez, wl-clipboard, network-manager, fuse3, gstreamer1.0-gl, gstreamer1.0-libav, gstreamer1.0-pipewire
Description: Unofficial Linux peer for the Motorola Smart Connect phone app
 Pairing, notifications, clipboard sync, SMS, screen mirroring, app streaming,
 Cross Control, phone as display/webcam, and file sharing for Motorola phones.
 Built for Debian 13 (trixie) and Ubuntu 25.04+.
EOF

cat >"$stage/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
  echo "Smart Connect for Linux, per user:"
  echo "  systemctl --user enable --now smartconnectd"
  echo "  smartconnectd pair"
  echo "Noctalia plugin copy: /usr/share/smartconnect-linux/noctalia-plugin/smart-connect"
fi
EOF
chmod 755 "$stage/DEBIAN/postinst"

mkdir -p /out
dpkg-deb --root-owner-group --build "$stage" "/out/$out_name"
chown -R "${HOST_UID:-0}:${HOST_GID:-0}" /out
ls -la /out
