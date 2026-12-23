# Linux distribution support

This page explains which Linux distributions the app supports, how to install it on each
distribution family, and what to do when your distribution isn't supported—plus why.

Not sure where to start? [Check your system](#check-your-system), then pick your distribution
from the [support matrix](#support-matrix) or [install instructions](#distribution-instructions).
The short version:

- **Arch Linux** is the tested environment and has a release package, a local-checkout `PKGBUILD`,
  `install.sh`, and the AppImage.
- **Fedora 44** and **Debian 13 (trixie)** have prebuilt packages that are smoke-tested in clean
  containers; desktop use on them is still untested.
- On any x86-64 glibc distribution that meets the [desktop requirements](#check-your-system), the
  **AppImage** bundles GTK, libadwaita, GStreamer and their plugins, so it is the fallback for
  releases whose system libraries are too old.
- Wayland and a systemd user session are required by the full feature set. Distributions that
  don't provide them, older LTS releases, non-x86-64 architectures and immutable desktops have
  specific limits explained [below](#why-some-distributions-are-unsupported).

## Support matrix

Status keys:

- ✅ **Tested**: built and used on a real desktop (and phone for feature tests) by the project.
- 🟡 **Package smoke-tested**: the release package builds, installs cleanly and its binaries have
  no missing libraries in a clean container; the desktop session itself is untested.
- ⚠️ **Untested**: expected to work if it meets the requirements below, but this repository has
  no build or runtime test for it. Treat these as community-supported.
- ❌ **Not supported**: a required piece is missing; see the stated workaround or why note.

| Distribution / system | Status | Prebuilt | Install / workaround | Why / caveat |
|---|---|---|---|---|
| Arch Linux (x86_64) | ✅ Tested | AppImage, `.pkg.tar.zst` | `install.sh`, Arch release package, `packaging/arch/PKGBUILD`, AppImage | Development and test target (niri 26.04 + Noctalia Shell on Arch). All build and runtime libraries are in the official repos; optional Noctalia/wvkbd are AUR packages. |
| Fedora 44 (x86_64) | 🟡 Package smoke-tested; desktop untested | AppImage, `.rpm` | `install.sh` or RPM | `rust` does not include `cargo`; the default repos may lack an H.264 decoder (`vah264dec`/`avdec_h264`), so install RPM Fusion GStreamer/VA-API packages if video stays blank. |
| Debian 13 trixie (x86_64) | 🟡 Package smoke-tested; desktop untested | AppImage, `.deb` | `install.sh` with rustup, or `.deb` | Ships GTK 4.18, libadwaita 1.7 and GStreamer 1.26, but rustc 1.85 (< 1.96); install Rust with rustup. |
| Debian 12 bookworm and older | ❌ Not supported for source builds | AppImage | Use the AppImage | GStreamer 1.22 is new enough, but GTK and libadwaita are older than the required 4.18 / 1.7 (and Rust is older than 1.96). |
| Ubuntu 24.04 LTS (noble) and derivatives (Linux Mint 22, Pop!_OS based on 24.04) | ❌ Not supported for source builds | AppImage | Use the AppImage | Ships GTK 4.14 and libadwaita 1.5 (newer 4.18 / 1.7 required) and Rust older than 1.96. CI only dry-runs the installer on Ubuntu 24.04, not a build. |
| Newer Ubuntu releases with GTK 4.18+, libadwaita 1.7+, Rust 1.96+ | ⚠️ Untested | AppImage | `install.sh` or `.deb`-style source build (verify versions first) | Check `pkg-config` versions before building; use rustup when the distro Rust is older than 1.96. |
| Arch derivatives (Manjaro, EndeavourOS, CachyOS) | ⚠️ Untested | AppImage | Arch instructions | Same package layout as Arch; repository lag and AUR helper differences apply. |
| Fedora derivatives (Nobara) | ⚠️ Untested | AppImage | Fedora instructions | Fedora 44 steps apply where repositories match; RPM Fusion is usually enabled. |
| openSUSE Tumbleweed / Leap | ⚠️ Untested | AppImage | `install.sh` or AppImage | Verify GTK 4.18 / libadwaita 1.7 / GStreamer 1.22 availability; Leap releases may be too old, in which case use the AppImage. `packaging/setup-v4l2loopback.sh` supports openSUSE. |
| Immutable/atomic desktops (Fedora Silverblue/Kinoite, Bazzite, SteamOS) | ⚠️ AppImage route; untested | AppImage | AppImage (`--install`), or layer the RPM with `rpm-ostree`; on SteamOS prefer AppImage | `/usr` is read-only, so `dnf install` and `/usr/bin` packages don't apply. Per-user `~/.local` installs work without root. Kernel modules (`vkms`, `v4l2loopback`) must be layered by the host and may disappear after SteamOS updates. |
| NixOS | ⚠️ Untested; no official package | AppImage | AppImage with `programs.appimage.enable = true` and `programs.appimage.binfmt = true`, or build in a dev shell | Non-FHS layout; enable Avahi and Bluetooth and declare kernel modules in `configuration.nix`. |
| aarch64/arm64 and other non-x86_64 | ❌ No prebuilt artifacts | None | Build from source (untested) | Release packages and the AppImage are built for x86-64 only; CI does not build or smoke-test other architectures. |
| Void Linux (runit), Gentoo (OpenRC), Alpine Linux (musl) | ❌ Not supported | None | Build manually and start `smartconnectd` from compositor autostart at your own risk | No systemd user session; Alpine uses musl while release binaries/AppImage are glibc. GTK 4.18 / libadwaita 1.7 / GStreamer 1.22+ are also required. |
| X11-only desktop on any distribution | ❌ Not supported | — | Log into a Wayland session | The app has no X11 capture/input backend; clipboard, screen capture, display and Cross Control use Wayland protocols/portals. |
| Flatpak / Snap / containers | ❌ Not supported | None | Run the AppImage on the host instead | The daemon needs inbound TCP 52020, mDNS, BlueZ/Avahi on the system bus, a systemd user service, helper binaries and the host Wayland socket; a sandboxed build is not provided. |

## Check your system

Before building from source, confirm the minimum versions:

| Requirement | Minimum |
|---|---|
| Rust and Cargo | 1.96 (use rustup if your distro's packages are older) |
| GTK (for the GTK app) | 4.18 |
| libadwaita (for the GTK app) | 1.7 |
| GStreamer (for mirroring, app streaming, display, webcam) | 1.22 with `webrtcbin`, libnice (`nicesrc`/`nicesink`), an H.264 decoder (`vah264dec` or `avdec_h264`), and `v4l2sink` or `pipewiresink` for the webcam |
| Desktop | Wayland compositor started inside a systemd user session with `graphical-session.target`, plus a notification daemon |
| Network | `avahi-daemon` and its tools (`avahi-publish`, `avahi-browse`) for Wi-Fi reconnect; inbound TCP 52020 and UDP 5353 in the firewall |

Check the toolchain and libraries:

```sh
rustc --version && cargo --version          # 1.96 or newer
for m in gtk4 libadwaita-1 gstreamer-1.0 gstreamer-webrtc-1.0 dbus-1 wayland-client; do
  printf '%s: ' "$m"; pkg-config --modversion "$m" || echo "missing"
done
```

The GTK app needs `gtk4` 4.18+ and `libadwaita-1` 1.7+; GStreamer 1.22+ is needed for the media
helpers. The daemon alone does not need GTK, but `install.sh` builds the whole workspace,
including `smartconnect-gui`, so system GTK and libadwaita must meet the minimums when building
from source. The AppImage bundles its own copies.

Check GStreamer elements at runtime:

```sh
gst-inspect-1.0 --version
for e in webrtcbin nicesrc rtph264depay h264parse vah264dec avdec_h264 \
         v4l2sink pipewiresink; do
  gst-inspect-1.0 --exists "$e" && echo "ok       $e" || echo "MISSING  $e"
done
```

You need at least one of `vah264dec` and `avdec_h264`, plus `webrtcbin` and `nicesrc`/`nicesink`.
The optional [installation guide](installation.md#packages) lists what each GStreamer element is
for.

Check the session environment of the systemd user manager (the daemon runs as a user service):

```sh
systemctl --user is-active graphical-session.target
systemctl --user show-environment | grep -E '^(WAYLAND_DISPLAY|DISPLAY)='
```

If `WAYLAND_DISPLAY` is missing, import it in your compositor's autostart:

```sh
systemctl --user import-environment WAYLAND_DISPLAY DISPLAY
```

## Distribution instructions

These are the full steps for building from source with `packaging/install.sh`. `install.sh`
builds the Cargo workspace and installs the binaries, launchers, user unit and Noctalia plugin
for the current user in `~/.local` (never runs `sudo`). Re-run it after `git pull` to update.
For the AppImage, download
`Smart_Connect-<version>-anylinux-x86_64.AppImage` from the
[releases page](https://github.com/vemru/linuxsmartconnect/releases), make it executable and open
it, or run:

```sh
chmod +x Smart_Connect-*.AppImage
./Smart_Connect-*.AppImage --install --enable
```

If it won't start because FUSE is missing, run it with
`APPIMAGE_EXTRACT_AND_RUN=1 ./Smart_Connect-*.AppImage --install --enable` (the web installer in
`packaging/web-install.sh` does this automatically). The AppImage installs without root or Avahi;
for Wi-Fi discovery and reconnect, enable `avahi-daemon` and Bluetooth
(`sudo systemctl enable --now avahi-daemon bluetooth`). Firewall rules and
`vkms`/`v4l2loopback` modules are still manual.

### Arch Linux

Tested. The full package list and element table live in
[the installation guide](installation.md#arch-linux).

```sh
# Build tools
sudo pacman -S --needed git base-devel pkgconf rust

# Daemon and desktop integration
sudo pacman -S --needed avahi bluez dbus wl-clipboard jq python procps-ng

# Mirroring, app streaming, display and webcam
sudo pacman -S --needed gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
  libnice gst-libav gst-plugin-va
# VA-API driver for hardware video: mesa (AMD), intel-media-driver (Intel),
# libva-nvidia-driver (NVIDIA)

# Phone files, GTK app, quick-reply window (skip quickshell if you use Noctalia)
sudo pacman -S --needed fuse3 gtk4 libadwaita quickshell

# Optional
sudo pacman -S --needed networkmanager                              # Hotspot tile
sudo pacman -S --needed pipewire gst-plugin-pipewire gst-plugin-va gst-plugins-ugly
sudo pacman -S --needed v4l2loopback-dkms linux-headers             # webcam
yay -S wvkbd                                                        # keyboard button (AUR)
```

Then:

```sh
git clone https://github.com/vemru/linuxsmartconnect.git
cd linuxsmartconnect
./packaging/install.sh --enable
```

Also available: the Arch release package
(`sudo pacman -U ./smartconnect-linux-<version>-1-x86_64.pkg.tar.zst`, then
`systemctl --user enable --now smartconnectd`), the local-checkout
package (`cd packaging/arch && makepkg -si`, see
[Arch Linux package](installation.md#arch-linux-package)), the AppImage, and
`bash packaging/web-install.sh` for the verified AppImage download.

### Fedora

Fedora 44 has a release `.rpm` that is smoke-tested in a clean container; desktop use is
untested.

```sh
sudo dnf install git gcc pkgconf-pkg-config rust cargo dbus-devel wayland-devel \
  avahi avahi-tools bluez wl-clipboard NetworkManager fuse3 \
  jq python3 procps-ng \
  gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-bad-free-devel \
  gstreamer1-plugins-good gstreamer1-plugins-bad-free libnice-gstreamer1 \
  gtk4-devel libadwaita-devel

git clone https://github.com/vemru/linuxsmartconnect.git
cd linuxsmartconnect
./packaging/install.sh --enable
```

Notes:

- On Fedora and Nobara, `rust` does not pull in `cargo`; install `cargo` too, or use
  [rustup](https://rustup.rs) if the packaged `rustc` is older than 1.96.
- Fedora's default repositories may not provide a working H.264 decoder. Enable RPM Fusion and
  install its GStreamer and VA-API driver packages if `gst-inspect-1.0` shows no `vah264dec` or
  `avdec_h264`; blank video after a successful pairing is the usual symptom.
- Prebuilt RPM:
  [import the release key and verify the Fedora RPM](installation.md#fedora-rpm-signing-key), then
  `systemctl --user enable --now smartconnectd`. Use either the RPM or `install.sh`, not both.

### Debian and Ubuntu

Debian 13 (trixie) has a release `.deb` that is smoke-tested in a clean container; desktop use is
untested. Install Rust with rustup because Debian 13 ships rustc 1.85 (older than 1.96).

```sh
sudo apt install git build-essential pkg-config curl libdbus-1-dev libwayland-dev \
  avahi-daemon avahi-utils bluez wl-clipboard network-manager fuse3 \
  jq python3 procps \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev \
  gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
  gstreamer1.0-gl gstreamer1.0-nice gstreamer1.0-libav \
  libgtk-4-dev libadwaita-1-dev
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"

git clone https://github.com/vemru/linuxsmartconnect.git
cd linuxsmartconnect
./packaging/install.sh --enable
```

Optional packages: `gstreamer1.0-plugins-ugly` (software H.264 encode for phone as display),
`gstreamer1.0-pipewire` (PipeWire capture and webcam fallback), `v4l2loopback-dkms`.

**Ubuntu 24.04 LTS and older, Linux Mint 22, Pop!_OS based on 24.04:** these releases ship
GTK 4.14 and libadwaita 1.5 (older than the required 4.18/1.7) and a Rust older than 1.96. Do
not build from source there; use the AppImage, which bundles its own GTK, libadwaita, GStreamer
and glibc. Install `libfuse2t64` (Ubuntu 24.04) or `libfuse2` (older) if running the AppImage
reports a missing FUSE library, or run it with `APPIMAGE_EXTRACT_AND_RUN=1`.

**Newer Ubuntu releases:** verify with the [system check](#check-your-system) that
`pkg-config --modversion gtk4` is at least 4.18 and `libadwaita-1` at least 1.7, then use the
package list above and rustup for Rust 1.96+. Ubuntu is not smoke-tested as a package target.

Prebuilt `.deb`: `sudo apt install ./smartconnect-linux_<version>-1_amd64.deb`, then
`systemctl --user enable --now smartconnectd`.

### openSUSE

Untested. On Tumbleweed (or a Leap release that has GTK 4.18, libadwaita 1.7 and GStreamer
1.22+):

```sh
sudo zypper install -y git gcc pkg-config rust cargo \
  dbus-1-devel wayland-devel gstreamer-devel gstreamer-plugins-base-devel \
  gstreamer-plugins-bad-devel gtk4-devel libadwaita-devel libnice-devel \
  avahi avahi-utils bluez wl-clipboard NetworkManager fuse3 \
  python3 jq procps \
  gstreamer-plugins-base gstreamer-plugins-good gstreamer-plugins-bad \
  gstreamer-plugins-libav gstreamer-plugins-ugly

git clone https://github.com/vemru/linuxsmartconnect.git
cd linuxsmartconnect
./packaging/install.sh --enable
```

Package names can differ between Leap and Tumbleweed. If zypper's Rust is older than 1.96, use
rustup. Optional: the GStreamer PipeWire plugin for display/webcam fallback, and
`v4l2loopback-kmp-default` (installed by `packaging/setup-v4l2loopback.sh`). If the GTK or
libadwaita versions are too old, use the AppImage instead.

Codec support is separate from these build dependencies: H.264 decoders are not in the default
openSUSE repositories. Follow the [official openSUSE codec instructions](https://doc.opensuse.org/documentation/tumbleweed/codecs/)
(the Packman repository, for example) and check with `gst-inspect-1.0` before expecting video.

### Immutable and atomic desktops

On Fedora Silverblue/Kinoite, Bazzite and SteamOS the root filesystem is read-only and
`/usr/bin` is managed by the image. Use one of:

- **AppImage (recommended):** `./Smart_Connect-*.AppImage --install --enable` unpacks to
  `~/.local/opt/smartconnect-linux`, links into `~/.local/bin` and installs the user unit under
  `~/.config/systemd/user`, so it needs no root. Use `APPIMAGE_EXTRACT_AND_RUN=1` if FUSE is
  missing.
- **Layer the RPM on Fedora immutable systems:**
  `sudo rpm-ostree install ./smartconnect-linux-<version>-1.fc44.x86_64.rpm`, then reboot. H.264
  decoders may still require RPM Fusion repositories layered the same way.
- **Source build:** only after layering the build dependencies
  (`rpm-ostree install gcc pkgconf-pkg-config rust cargo dbus-devel wayland-devel ...`) and
  rebooting, since `install.sh` needs the libraries on the host. Most users should use the
  AppImage instead.

`vkms` (Extend on niri) and `v4l2loopback` (webcam) are kernel modules and must be provided by
the host image or layered; on SteamOS, system updates can remove locally added modules, so those
optional features may stop working after an update. These systems are untested.

### NixOS

Untested; there is no official NixOS package. The simplest route is the AppImage. Enable AppImage
support and run it from your user shell:

```nix
# configuration.nix (example; verify attribute names for your nixpkgs)
programs.appimage.enable = true;
programs.appimage.binfmt = true;
services.avahi.enable = true;
hardware.bluetooth.enable = true;

boot.kernelModules = [ "vkms" "v4l2loopback" ];
boot.extraModulePackages = [ config.boot.kernelPackages.v4l2loopback ];
boot.extraModprobeConfig = ''
  options v4l2loopback devices=1 video_nr=10 card_label="Phone Camera" exclusive_caps=1
'';
```

With `programs.appimage.binfmt = true`, run `./Smart_Connect-*.AppImage --install --enable`
directly; otherwise prefix it with `appimage-run`. Use `APPIMAGE_EXTRACT_AND_RUN=1` if FUSE is
missing. Building from source on NixOS requires a dev shell with Rust 1.96+, pkg-config, GTK 4.18+,
libadwaita 1.7+, GStreamer 1.22+ with plugins, libnice, D-Bus and Wayland development packages;
because NixOS does not use an FHS layout, expect to set `LD_LIBRARY_PATH` or build with
`patchelf`. This is not tested.

### Non-systemd, musl, X11-only and sandboxed systems

These systems are **not supported**:

- **Non-systemd distributions (Void with runit, Gentoo OpenRC, Alpine):** `install.sh` has no
  user manager to enable and only warns; you would have to export `WAYLAND_DISPLAY`/`DISPLAY`
  and start `smartconnectd` from your compositor's autostart, and ensure `avahi-daemon`/BlueZ are
  running by your init system. This loses service supervision/restart and is untested.
- **Alpine/musl:** release binaries and the AppImage are built against glibc; a native musl build
  is possible in principle with Rust 1.96+ and GTK 4.18+/libadwaita 1.7+/GStreamer 1.22+, but
  is untested and has no prebuilt artifacts.
- **X11-only desktops:** the app requires a Wayland compositor. Clipboard, screen capture,
  phone-as-display and Cross Control have no X11 backend (XWayland is only used for
  GNOME clipboard fallback and keyboard input in video windows). Log into a Wayland session.
- **aarch64/arm64 and other architectures:** there are no prebuilt packages or AppImages and CI
  only builds/smoke-tests x86-64. A source build may work if all desktop dependencies are
  available, but is untested.
- **Flatpak, Snap and containers:** the daemon exposes TCP 52020 on the LAN, uses mDNS,
  Avahi/BlueZ D-Bus services, a systemd user unit, helper binaries and the host Wayland socket;
  no sandboxed package is provided. Run the AppImage (or install from source) on the host.

## Why some distributions are unsupported

The app is not a pure static binary; it is a small desktop stack with concrete dependency and
session assumptions:

1. **Minimum library versions.** `gui/Cargo.toml` enables GTK 4.18 and libadwaita 1.7 APIs, and
   the GStreamer bindings enable the 1.22 APIs. The locked Rust workspace requires Rust 1.96
   (`kstring` 2.0.5). Ubuntu 24.04/Mint 22 and Debian 12 ship older GTK/libadwaita and/or Rust,
   so `cargo build --release --workspace` cannot compile there. The AppImage bundles GTK,
   libadwaita, GStreamer, its plugins and glibc for x86-64, which is why it works on those
   releases while a source build does not.
2. **Wayland, not X11.** Screen capture, virtual outputs, input injection, clipboard sync and
   Cross Control rely on Wayland compositor protocols or XDG portals (wlr-screencopy,
   wlr-layer-shell, virtual-pointer/virtual-keyboard, Mutter/KWin ScreenCast and RemoteDesktop,
   InputCapture, data-control, or Xwayland for the GNOME clipboard fallback). On an X11-only
   session these are absent.
3. **systemd user session.** The service is a systemd user unit bound to `graphical-session.target`,
   with `WAYLAND_DISPLAY` expected in the user manager's environment. On non-systemd systems the
   daemon can be started by hand or from autostart, but service supervision and session
   environment integration are not provided.
4. **Architecture and libc.** Release artifacts (`.pkg.tar.zst`, `.rpm`, `.deb`, AppImage) are
   x86-64/glibc only. There is no aarch64 CI job, so other architectures are not claimed as
   supported.
5. **Immutable root filesystems.** System packages install into `/usr`, which is read-only on
   atomic desktops, and kernel modules (`vkms`, `v4l2loopback`) need host kernel support. The
   per-user AppImage installation fits those systems better than system packages.
6. **Distribution packaging gaps (notably H.264 on Fedora).** Video decoding/encoding uses
   GStreamer plugins and (for hardware decode) VA-API drivers. Some distributions omit H.264
   decoders from default repos for licensing reasons; the package installs and pairs, but video
   stays blank until the plugin is installed (on Fedora, from RPM Fusion).
7. **No universal sandboxed package.** A Flatpak/Snap cannot expose port 52020, mDNS, system
   D-Bus services, a user systemd service and helper processes without host privileges and
   integration that aren't implemented here.

## What to do if your distribution isn't listed

1. **Try the AppImage first** if you are on x86-64, Wayland, and a systemd user session. It
   requires no matching distro libraries and installs per-user under `~/.local` without root.
   For Wi-Fi reconnect, also run `avahi-daemon`; firewall rules and the kernel modules remain
   manual. Run the AppImage with `APPIMAGE_EXTRACT_AND_RUN=1` if FUSE is missing.
2. **Check before forcing a source build:**
   ```sh
   for m in gtk4 libadwaita-1 gstreamer-1.0 gstreamer-webrtc-1.0 dbus-1 wayland-client; do
     printf '%s: ' "$m"; pkg-config --modversion "$m" || echo "missing"
   done
   rustc --version
   ./packaging/install.sh --dry-run
   ```
   If `gtk4` is below 4.18, `libadwaita-1` below 1.7, GStreamer is below 1.22, or Rust/Cargo is
   below 1.96, stop—use the AppImage instead of fighting the build.
3. **Older LTS releases:** use the AppImage. The AppImage bundles its own GTK, libadwaita,
   GStreamer and plugins, so you don't need to upgrade the distribution's desktop libraries.
4. **Non-systemd systems:** start `smartconnectd` manually or from your compositor autostart and
   export `WAYLAND_DISPLAY`/`DISPLAY`; this is outside the supported configuration.
5. **X11-only sessions:** switch to a Wayland session (or use another machine). The app cannot
   be made to work fully on X11.
6. **Immutable desktops:** use the AppImage or layer the RPM; avoid editing `/usr` directly.
7. **Help make it supported:** if you test a new distribution successfully, report the distro
   version, desktop/compositor, `pkg-config` versions, and what worked. A new distribution
   becomes eligible for a release package by adding a container build and smoke test to CI, like
   Arch, Fedora 44 and Debian 13; see [Development](development.md#building-and-testing) and
   [Releasing](releasing.md).

## Related documentation

- [Installation](installation.md): detailed package lists, `install.sh` options, release
  packages, AppImage, systemd service, firewall and optional kernel modules.
- [Usage](usage.md#feature-status-matrix): what is verified on a real phone and what is
  untested.
- [Troubleshooting](troubleshooting.md): pairing, video, files, webcam and log locations.
- [Development](development.md): building and testing the workspace, including per-desktop test
  targets.
