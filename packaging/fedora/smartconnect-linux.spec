%global debug_package %{nil}
%define _bins smartconnectd smartconnect-mirror smartconnect-crosscontrol smartconnect-display smartconnect-webcam smartconnect-files smartconnect-fex smartconnect-gui

Name:           smartconnect-linux
Version:        %{pkg_version}
Release:        1%{?dist}
Summary:        Unofficial Linux peer for the Motorola Smart Connect phone app
License:        MIT OR Apache-2.0
URL:            https://github.com/vemru/linuxsmartconnect

BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  rust
BuildRequires:  cargo
BuildRequires:  systemd-rpm-macros
BuildRequires:  dbus-devel
BuildRequires:  wayland-devel
BuildRequires:  gstreamer1-devel
BuildRequires:  gstreamer1-plugins-base-devel
BuildRequires:  gstreamer1-plugins-bad-free-devel
BuildRequires:  gtk4-devel
BuildRequires:  libadwaita-devel

Requires:       avahi
Requires:       /usr/bin/curl
Requires:       dbus
Requires:       gstreamer1
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       gstreamer1-plugins-bad-free
Requires:       libnice-gstreamer1
Requires:       gtk4
Requires:       libadwaita
Requires:       hicolor-icon-theme
Requires:       python3
Requires:       jq
Requires:       procps-ng

Recommends:     wl-clipboard
Recommends:     avahi-tools
Recommends:     bluez
Recommends:     NetworkManager
Recommends:     fuse3
Recommends:     pipewire-gstreamer
Recommends:     xdg-utils
Recommends:     nmap-ncat

%description
Unofficial Linux peer for Motorola phones running the unmodified Smart Connect
app: pairing, notifications, clipboard sync, SMS, screen mirroring, app
streaming, Cross Control, phone as display/webcam, and file sharing.

%build
cd "%{src_dir}"
cargo build --release --workspace --locked

%install
rm -rf %{buildroot}
rel="${CARGO_TARGET_DIR:-%{src_dir}/target}/release"
for b in %{_bins}; do
  install -Dm755 "$rel/$b" "%{buildroot}%{_bindir}/$b"
done
install -Dm755 "%{src_dir}/packaging/smartconnect-share" "%{buildroot}%{_bindir}/smartconnect-share"
install -Dm755 "%{src_dir}/packaging/smartconnect-send" "%{buildroot}%{_bindir}/smartconnect-send"

install -d "%{buildroot}%{_userunitdir}"
sed -e 's|%h/\.local/bin/|%{_bindir}/|' \
    -e 's|%h/\.local/share/doc/smartconnect-linux/|%{_docdir}/%{name}/|' \
    "%{src_dir}/packaging/systemd/smartconnectd.service" \
    >"%{buildroot}%{_userunitdir}/smartconnectd.service"
chmod 644 "%{buildroot}%{_userunitdir}/smartconnectd.service"

install -Dm644 "%{src_dir}/packaging/dev.smartconnect.Linux.desktop" \
  "%{buildroot}%{_datadir}/applications/dev.smartconnect.Linux.desktop"
install -Dm644 "%{src_dir}/packaging/dev.smartconnect.Share.desktop" \
  "%{buildroot}%{_datadir}/applications/dev.smartconnect.Share.desktop"
install -Dm644 "%{src_dir}/packaging/dev.smartconnect.Display.desktop" \
  "%{buildroot}%{_datadir}/applications/dev.smartconnect.Display.desktop"
sed -i 's|^Exec=smartconnect-display$|Exec=%{_bindir}/smartconnect-display|' \
  "%{buildroot}%{_datadir}/applications/dev.smartconnect.Display.desktop"
install -Dm644 "%{src_dir}/packaging/dev.smartconnect.Linux.svg" \
  "%{buildroot}%{_datadir}/icons/hicolor/scalable/apps/dev.smartconnect.Linux.svg"

install -Dm644 "%{src_dir}/packaging/README.md" "%{buildroot}%{_docdir}/%{name}/README.md"
install -Dm644 "%{src_dir}/LICENSE-MIT" "%{buildroot}%{_licensedir}/%{name}/LICENSE-MIT"
install -Dm644 "%{src_dir}/LICENSE-APACHE" "%{buildroot}%{_licensedir}/%{name}/LICENSE-APACHE"

plugin="%{buildroot}%{_datadir}/%{name}/noctalia-plugin/smart-connect"
(
  cd "%{src_dir}/noctalia-plugin/smart-connect"
  find . -type f ! -name settings.json -exec sh -c '
    dst=$1; shift
    for f do install -Dm644 "$f" "$dst/$f"; done
  ' sh "$plugin" {} +
)

%post
echo "Smart Connect for Linux, per user:"
echo "  systemctl --user enable --now smartconnectd"
echo "  smartconnectd pair"
echo "Noctalia plugin copy: /usr/share/%{name}/noctalia-plugin/smart-connect"

%files
%license %{_licensedir}/%{name}/LICENSE-MIT
%license %{_licensedir}/%{name}/LICENSE-APACHE
%doc %{_docdir}/%{name}/README.md
%{_bindir}/smartconnectd
%{_bindir}/smartconnect-mirror
%{_bindir}/smartconnect-crosscontrol
%{_bindir}/smartconnect-display
%{_bindir}/smartconnect-webcam
%{_bindir}/smartconnect-files
%{_bindir}/smartconnect-fex
%{_bindir}/smartconnect-gui
%{_bindir}/smartconnect-share
%{_bindir}/smartconnect-send
%{_userunitdir}/smartconnectd.service
%{_datadir}/applications/dev.smartconnect.Linux.desktop
%{_datadir}/applications/dev.smartconnect.Share.desktop
%{_datadir}/applications/dev.smartconnect.Display.desktop
%{_datadir}/icons/hicolor/scalable/apps/dev.smartconnect.Linux.svg
%{_datadir}/%{name}/noctalia-plugin/smart-connect/
