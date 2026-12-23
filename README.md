<p align="center">
  <img src="packaging/dev.smartconnect.Linux.svg" width="88" alt="">
</p>

<h1 align="center">Smart Connect for Linux</h1>

<p align="center">
  Open Motorola phone apps in Linux windows, browse your photos, and use your phone as a webcam over Wi-Fi.
</p>

<p align="center">
  <a href="#installation"><strong>Install</strong></a> ·
  <a href="#pair-your-phone">Pair your phone</a> ·
  <a href="docs/usage.md">User guide</a> ·
  <a href="docs/troubleshooting.md">Troubleshooting</a> ·
  <a href="https://github.com/vemru/linuxsmartconnect/releases">Releases</a>
</p>

<a name="camera_flash-interface-preview"></a>
<p align="center">
  <img src="docs/assets/main-page.png" width="48%" alt="Phone overview with battery status, quick actions, and notifications">
  <img src="docs/assets/apps-page.png" width="48%" alt="Android apps available to launch from the Linux desktop">
</p>

Smart Connect for Linux is an unofficial desktop companion for Motorola’s **Smart Connect** app.
Pair once with a QR code. The Linux background service handles reconnection, so you can close
the desktop window and keep receiving notifications. The phone uses the stock app without
root access, developer options, or an extra client.

## What you can do

| On your desktop | How it works |
| --- | --- |
| [Open an Android app](docs/usage.md#app-streaming) | Launch an app in its own window or [mirror the entire phone](docs/usage.md#screen-mirroring). |
| [Share a mouse and keyboard](docs/usage.md#cross-control) | Move the pointer past the edge of your monitor to control the phone, then move it back. |
| [Use a second screen](docs/usage.md#phone-as-an-external-display) | Extend your Linux desktop onto the phone or duplicate a monitor. |
| [Use the phone camera](docs/usage.md#phone-as-a-webcam) | Choose the front or rear camera for a video call or recording. |
| [Move files](docs/usage.md#browsing-the-phones-files) | Browse phone storage in your file manager or share a Linux folder with the phone. |
| [Stay in sync](docs/usage.md#notifications) | Read phone notifications on Linux and [copy text](docs/usage.md#clipboard) between devices. |

<details>
<summary>More screenshots (Display, Files, Timeline, Diagnostics)</summary>

<p align="center">
  <img src="docs/assets/display-page.png" width="48%" alt="Cross Control modes and phone screen position editor">
  <img src="docs/assets/files-page.png" width="48%" alt="Phone storage mount and PC folder sharing controls">
</p>
<p align="center">
  <img src="docs/assets/timeline-page.png" width="48%" alt="Searchable activity timeline for files, clipboard, and notifications">
  <img src="docs/assets/diagnostics-page.png" width="48%" alt="Connection Doctor showing system and network checks">
</p>

</details>

[Full feature and compatibility matrix](docs/usage.md#feature-status-matrix)

## Installation

You’ll need a Motorola phone with Smart Connect, a **Wayland** desktop with a systemd user
session, and both devices on the same Wi-Fi subnet. Local discovery uses Avahi.

The project has been tested on a Motorola Edge 60 Stylus with Smart Connect 09.0.3.013
and Arch Linux running niri 26.04 with Noctalia Shell. Display capture and input support
vary by desktop. See [Linux distribution support](docs/distributions.md) for the
compatibility matrix, per-distribution install steps, and what to do on unsupported
distributions.

### Build from source

Install **Git**, **stable Rust and Cargo 1.96 or newer**, and the packages for your distribution.
Follow the [system service setup](docs/installation.md#system-services) before building.

[Arch Linux](docs/installation.md#arch-linux) · [Debian and Ubuntu](docs/installation.md#debian-and-ubuntu-untested) · [Fedora](docs/installation.md#fedora-untested) · [All distributions](docs/distributions.md)

```bash
git clone https://github.com/vemru/linuxsmartconnect.git
cd linuxsmartconnect
./packaging/install.sh --enable
```

Run the installer as your regular user. It builds the workspace, installs the programs in
`~/.local/bin`, adds **Smart Connect** to your applications menu, and starts the
`smartconnectd` user service.

<details>
<summary>AppImage, release packages, optional components, and removal</summary>

- Prebuilt x86_64 **release packages** are published for Arch Linux (`.pkg.tar.zst`), Fedora 44 (`.rpm`), and Debian 13 (`.deb`); see [release packages](docs/installation.md#release-packages).
- If a release includes an **x86_64 AppImage**, [open it and choose Set up](docs/installation.md#appimage). **Try without installing** keeps the service running only while the app is open.
- For file browsing, install `fusermount3`. See [optional kernel modules](docs/installation.md#optional-kernel-modules) for webcam output and desktop extension on niri.
- To use the shell panel, follow the [Noctalia plugin setup](docs/installation.md#noctalia-plugin).
- To remove a source installation while keeping pairings, run `./packaging/install.sh --uninstall` from the checkout. See [updates and removal](docs/installation.md#updating-and-uninstalling) for other options.

</details>

## Pair your phone

1. Open **Smart Connect** on Linux. In the device menu, choose **Pair new phone…**.
2. On your phone, open **Smart Connect** and tap **+ → Scan QR code**.
3. Scan the code on your desktop. Look for **Linux PC** in the phone’s device list.

To try the connection, open **Apps** on Linux and select an Android app.
For pairing from a terminal or Noctalia, see the [pairing guide](docs/usage.md#pairing).

## Troubleshooting & diagnostics

If pairing stalls, open **Diagnostics** in the desktop app or run these checks from a terminal.

```bash
~/.local/bin/smartconnectd status
~/.local/bin/smartconnectd doctor
```

- **The phone can’t find the PC.** Check that Avahi is running and the Wi-Fi network allows devices to reach each other. Review the [firewall rules for mDNS and TCP 52020](docs/installation.md#firewall).
- **Pairing works but the video stays blank.** Video uses a separate UDP connection. Follow the [mirroring and app streaming checks](docs/troubleshooting.md#mirroring-and-app-streaming).
- **A feature is missing.** Check the [desktop requirements](docs/installation.md#what-you-need) for that feature and the [tested configurations](docs/usage.md#feature-status-matrix).

## Development

Start with the [architecture overview](docs/architecture.md) and [development guide](docs/development.md).
The GTK app, Noctalia plugin, and command-line helpers communicate with the daemon through
a [local control socket](docs/control-socket-api.md). The [protocol notes](docs/protocol/)
describe how the Linux peer talks to the phone.

Read the [contributing guide](CONTRIBUTING.md) before opening a pull request.
For security concerns, review the [security model](docs/security.md) and
[report vulnerabilities privately](SECURITY.md).

## License

Choose either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE).

This independent project is unaffiliated with Motorola Mobility or Lenovo.
Motorola, Lenovo, and Smart Connect are trademarks of their respective owners.
