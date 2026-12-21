# Desktop performance and verification

Measured on Fedora 45, x86-64, with Rust 1.98.1 and the locked release workspace.
The reference build is `49741de` and the revised build is `3a209e4`. Both ran on the
same machine. The figures describe local operations with synthetic phone data.

| Workload | Before | After | Change |
|---|---:|---:|---:|
| Browse 5,000 local files in 50 consecutive pages | 1,003.09 ms | 23.16 ms | 43.3× faster |
| Query the idle mirror host for sessions | 8.43 ms | 0.52 ms | 16.1× faster |
| Mirror query 95th percentile | 14.80 ms | 1.04 ms | 14.2× faster |
| Launch through first status processing with 400 cached apps | 960 ms | 502 ms | 1.91× faster |
| GTK process resident memory after first status | 168.47 MiB | 155.01 MiB | 8.0% lower |
| Control requests through a burst of 20 battery updates | 27 | 4 | 85% fewer |
| Idle mirror main thread voluntary context switches per second | 66.25 | 0 | None observed during sampling |

The first settings write missed a three-second deadline in both reference runs. After the
fix it took 0.38 and 0.65 ms, with plugin checks already performed at daemon startup.
Sixteen subsequent writes had a median of 0.34 ms. A timeout gives no completion time
to use for a speedup ratio.

## What the tests measure

- **Folders.** Seven full walks per build, each with a fresh `LocalFs` over the same 5,000
  filenames. Each page requests 100 entries and checks its size and first name. The median
  excludes file creation. The reference used the same benchmark function added to its
  test module. A one-page request still incurs the initial scan and sort.
- **Mirror.** Two runs of 100 sequential Unix socket requests per build, spaced by a
  reproducible random delay of 0–30 ms. The table averages each run's median and 95th
  percentile. Each run samples the main thread's voluntary context switches for two idle
  seconds before sending requests. This does not measure total CPU use or video frame latency.
- **GTK.** Two batches of five launches per build, ordered before, after, after, before.
  Each batch used its own Xvfb display and private D-Bus session with Cairo rendering.
  Discard the first launch of each batch and take the median of the other eight per build.
  Time runs from process launch to the first mute-list request after status delivery.
  This is a proxy for readiness. The initial window can appear earlier. Resident memory
  includes shared pages and was sampled 600 ms after that request. Request counts include
  subscription setup and the following status burst.
- **Settings.** Each run starts the real daemon with temporary state inside an unprivileged
  network namespace, with Bluetooth and helpers disabled. The check verifies text, JSON
  and CLI commands, concurrent updates, error handling, and persisted values.

The largest gains come from eliminating repeated directory walks, replacing idle polling,
and avoiding eager work on hidden pages. The first directory scan, GTK widget construction,
socket scheduling and rendering still cost time. Phone storage speed, Wi-Fi, encoding,
decoding and display hardware need separate end-to-end tests. These results do not support
a 100× whole-app speedup.

## Reproduce

Use the workspace build dependencies, Python 3, Pillow, Xvfb, xauth, D-Bus, FFmpeg
with X11 capture and libx264, libX11 and libXtst. The tray check uses dbus-python and
PyGObject. The daemon check needs `unshare` and unprivileged user and network namespaces.
Run these from the repository root.

```sh
cargo build --workspace --locked --release
cargo test --workspace --locked --release
cargo clippy --workspace --locked --release --all-targets -- -D warnings
cargo test --workspace --release --locked --bin smartconnect-files benchmark_folder_pages -- --ignored --nocapture
python3 tests/daemon_smoke.py
python3 tests/desktop_smoke.py --apps 400 --runs 5
python3 tests/desktop_smoke.py --mirror
python3 tests/desktop_smoke.py --storage
python3 tests/desktop_smoke.py --tray
python3 tests/desktop_smoke.py --apps 12 --tour /tmp/smartconnect-light
python3 tests/desktop_smoke.py --apps 12 --tour /tmp/smartconnect-dark --dark --rollback
```

Use `--bin /path/to/release` to test another build. Add `--legacy` for the reference GUI
and daemon. The desktop replay creates a temporary home, fixture control socket, app list
and sample photos. No personal phone or installed service is required. The recording uses
a fixed display geometry, so desktop font and theme differences can affect click targets.

## Additional checks

The revised build passed three WebRTC loopback cases and a real FUSE mount with a local
server restart. Private GNOME sessions exercised mirror, extend, rotation, placement,
layout restoration, input, PipeWire monitor audio using a virtual sink, Wayland-to-X11
clipboard transfer, desktop notifications, the screencast portal picker and file dialogs.
These use virtual monitors and test data. The default release suite passed 386 Rust tests
and skipped 22 opt-in tests. Sixteen of those also passed when explicitly run, including
the directory benchmark. The remaining six need niri or Hyprland. Neither compositor
was installed. A physical phone remains unverified.
