#!/bin/sh
# Builds the Fedora 44 RPM package inside a fedora:44 container.
# Inputs: checkout at /src (read-only), caches at /cache, output to /out.
set -eu

echo "==> Packages"
dnf -y install \
	gcc pkgconf-pkg-config rust cargo rpm-build systemd-rpm-macros \
	dbus-devel wayland-devel \
	gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-bad-free-devel \
	gtk4-devel libadwaita-devel >/dev/null

echo "==> Staging checkout"
rm -rf /build /tmp/rpmbuild && mkdir -p /build /cache/cargo /cache/target /tmp/rpmbuild
(cd /src && tar --exclude=./target --exclude=./dist --exclude=./.notes --exclude='*/target' \
	--exclude=./.git --exclude=./noctalia-plugin/smart-connect/settings.json -cf - .) | tar -xf - -C /build

version=$(awk -F'"' '/^version/ {print $2; exit}' /build/Cargo.toml)
pkg_version=$(printf '%s' "$version" | sed 's/-/~/')
out_name="smartconnect-linux-${version}-1.fc44.x86_64.rpm"

echo "==> Building RPM ($out_name)"
export CARGO_HOME=/cache/cargo
export CARGO_TARGET_DIR=/cache/target
rpmbuild -bb \
	--define "_topdir /tmp/rpmbuild" \
	--define "dist .fc44" \
	--define "pkg_version $pkg_version" \
	--define "src_dir /build" \
	/build/packaging/fedora/smartconnect-linux.spec

mkdir -p /out
rpm_file=$(find /tmp/rpmbuild/RPMS/x86_64 -maxdepth 1 -name 'smartconnect-linux-*.rpm' | head -n 1)
test -n "$rpm_file"
cp -f "$rpm_file" "/out/$out_name"
chown -R "${HOST_UID:-0}:${HOST_GID:-0}" /out
ls -la /out
