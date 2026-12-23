#!/bin/sh
# Builds the Arch Linux package (.pkg.tar.zst) inside an Arch Linux container.
# Inputs: checkout at /src (read-only), caches at /cache, output to /out.
set -eu

echo "==> Packages"
pacman -Syu --noconfirm --needed \
	base-devel git rust pkgconf \
	avahi dbus glib2 glibc gtk4 hicolor-icon-theme libadwaita libnice \
	gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad >/dev/null

id builder >/dev/null 2>&1 || useradd -m -s /bin/bash builder

echo "==> Staging checkout"
rm -rf /build && mkdir -p /build /cache/cargo /cache/target
(cd /src && tar --exclude=./target --exclude=./dist --exclude=./.notes --exclude='*/target' \
	--exclude=./.git --exclude=./noctalia-plugin/smart-connect/settings.json -cf - .) | tar -xf - -C /build
chown -R builder:builder /build /cache /out

echo "==> Building Arch package with makepkg"
su - builder -c '
  set -eu
  export CARGO_HOME=/cache/cargo
  export CARGO_TARGET_DIR=/cache/target
  cd /build/packaging/arch
  makepkg --noconfirm --nocheck --nodeps
'

mkdir -p /out
pkg_file=$(find /build/packaging/arch -maxdepth 1 -name 'smartconnect-linux-*.pkg.tar.zst' ! -name 'smartconnect-linux-debug-*' | head -n 1)
test -n "$pkg_file"
cp -f "$pkg_file" /out/
chown -R "${HOST_UID:-0}:${HOST_GID:-0}" /out
ls -la /out
