"""Isolated Linux desktop replay. Run with python3 tests/desktop_smoke.py --help.

Uses the actual release GUI and mirror host, with a simulated local daemon.
No installed service, personal data, phone, or desktop is used.
"""
import argparse
from collections import Counter
import contextlib
import json
import os
from pathlib import Path
import random
import socket
import socketserver
import statistics
import subprocess
import sys
import tempfile
import threading
import time


def wait_for(check, limit=10):
    end = time.monotonic() + limit
    while time.monotonic() < end:
        if result := check():
            return result
        time.sleep(.01)
    raise TimeoutError(f"condition not met in {limit}s: {check}")


def encode(obj):
    return (json.dumps(obj) + "\n").encode()


class Fixture(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True
    request_queue_size = 128

    def __init__(self, home):
        super().__init__(str(home / "smartconnectd.sock"), Handler)
        self.counts = Counter()
        self.ready = threading.Event()
        self.stream = None
        self.reject_save = False
        self.features = {key: True for key in ("mirror", "webcam", "phoneDisplay",
                        "crossControl", "appStreaming", "storageMount", "folderShare",
                        "clipboard", "notifications")}
        self.status = dict(connected=True, paired=True, name="Alex’s phone", model="Motorola",
                           deviceId="demo", battery=84, wifi=True, wifiSignal=5, cellSignal=4,
                           bluetooth=True, unread=2, wallpaper=str(home / "wall.png"),
                           capabilities={key: {"status": "available"} for key in self.features},
                           notifications=[
                               dict(key="a", app="Messages", pkg="example.messages",
                                    title="Team picnic", body="See you by the lake at 4!",
                                    replyable=True, service=5),
                               dict(key="b", app="Calendar", pkg="example.calendar",
                                    title="Design review", body="Tomorrow, 10:00 AM",
                                    replyable=False, service=5)])
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def update(self, **changes):
        self.status.update(changes)
        self.stream.write(encode(self.status))


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        server = self.server
        for line in self.rfile:
            text = line.decode().strip()
            request = json.loads(text) if text.startswith("{") else {"cmd": text}
            cmd = request["cmd"]
            server.counts[cmd] += 1
            reply = {"ok": True}
            if cmd == "subscribe":
                server.stream = self.wfile
                reply = server.status
            elif cmd == "status":
                reply = server.status
            elif cmd == "call_ui":
                reply["id"] = 1
            elif cmd == "notif_mute":
                reply["muted"] = []
                if not server.ready.is_set():
                    server.first_sync = time.monotonic()
                    server.ready.set()
            elif cmd == "reply":
                # Leave time for a second keypress while the first reply is outstanding.
                assert request["key"] == "a" and request["text"] == "okay"
                time.sleep(.25)
            elif cmd == "feature.get":
                reply["features"] = server.features
            elif cmd == "feature.set":
                if server.reject_save:
                    reply = {"ok": False, "message": "Test write declined"}
                else:
                    server.features[request["feature"]] = request["enabled"]
            elif cmd.startswith("timeline"):
                query = request.get("query", cmd.removeprefix("timeline search ")).lower()
                kind_filter = request.get("kind")
                reply["items"] = [
                    dict(id=i, ts=int(time.time())-i*300, device="demo", kind=kind,
                         title=title, detail=detail, direction="incoming")
                    for i, (kind, title, detail) in enumerate([
                        ("file", "Lake.jpg", "Photo received"),
                        ("file", "Agenda.pdf", "Document received"),
                        ("session", "Phone connected", "Alex’s phone")], 1)
                    if kind_filter in (None, "all", kind) and
                    (cmd in ("timeline", "timeline "+kind) or query in title.lower())]
            elif cmd == "doctor":
                reply["report"] = {"checks": [dict(id=str(i), status="ok", title=title,
                    detail=detail) for i, (title, detail) in enumerate([
                        ("Connection", "Phone connected over Wi-Fi"),
                        ("Streaming", "Video and audio available"),
                        ("Storage", "File access available")])]}
            self.wfile.write(encode(reply))


def seed(home, count):
    from PIL import Image, ImageDraw
    cache = home / ".cache/smartconnect"
    cache.mkdir(parents=True)
    names = ["Calendar", "Camera", "Clock", "Contacts", "Files", "Gallery",
             "Maps", "Messages", "Music", "Notes", "Photos", "Weather"]
    apps = [dict(name=names[i] if i < len(names) else f"Sample {i:03}",
                 pkg=f"app.demo{i}") for i in range(count)]
    (cache / "apps.json").write_text(json.dumps(apps))
    images = home / "Phone/DCIM/Camera"
    images.mkdir(parents=True)
    for i in range(9):
        canvas = Image.new("RGB", (900, 660), ["#9edbdf", "#ffcfaa", "#b4c1ef"][i % 3])
        draw = ImageDraw.Draw(canvas)
        x = 220 + (i * 49) % 430
        draw.ellipse((x, 104, x+142, 246), fill="#fff2d7")
        for layer, fill in enumerate(["#7283ad", "#49628b", "#1b3b58"]):
            y = 350 + layer*90
            points = [(j, y + random.Random(i*20+j+layer).randint(-130, 65))
                      for j in range(0, 1001, 100)]
            draw.polygon([(0,660)] + points + [(900,660)], fill=fill)
        canvas.save(images / f"View {i+1:02}.jpg")
    canvas.crop((300,0,620,660)).save(home / "wall.png")
    stub = home / "apps"
    stub.write_text('#!/bin/sh\ncat "$HOME/.cache/smartconnect/apps.json"\n')
    stub.chmod(0o700)
    os.environ["SMARTCONNECT_MIRROR_BIN"] = str(stub)


@contextlib.contextmanager
def launch(binary, *args):
    proc = subprocess.Popen([binary, *args], stdout=subprocess.DEVNULL)
    try:
        yield proc
        assert proc.poll() is None, f"{binary.name} exited {proc.returncode}"
    finally:
        proc.terminate()
        try:
            proc.wait(4)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            raise


def mirror(home, binary):
    path = home / "smartconnect-mirror.sock"
    with launch(binary, "--host") as proc:
        wait_for(path.exists)
        def switches():
            status = Path(f"/proc/{proc.pid}/status").read_text()
            return int(status.split("\nvoluntary_ctxt_switches:")[1].split()[0])
        time.sleep(.25)
        start = switches()
        time.sleep(2)
        rate = (switches()-start)/2
        samples = []
        rng = random.Random(42)
        for _ in range(100):
            time.sleep(rng.uniform(0, .030))
            t = time.perf_counter_ns()
            with socket.socket(socket.AF_UNIX) as client:
                client.settimeout(2)
                client.connect(str(path))
                client.sendall(encode({"cmd": "sessions"}))
                reply = json.loads(client.makefile("rb").readline())
                assert reply["ok"] and reply["sessions"] == []
                samples.append((time.perf_counter_ns()-t)/1e6)
        print(json.dumps(dict(samples=len(samples), median_ms=statistics.median(samples),
                              p95_ms=sorted(samples)[94], idle_switches_per_sec=rate)))


def storage_checks(home, binary, fixture):
    """A saved auto-start preference must respect the phone's current permissions."""
    settings = home / ".config/smartconnect-linux/gui.json"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(json.dumps({"files": {"autoMount": True, "share": True}}))
    requests = home / "requests"
    stub = home / "files"
    stub.write_text(f"""#!{sys.executable}
import os
from pathlib import Path
import signal
import sys
import time

def stopped(signum, frame):
    with (Path.home() / "requests").open("a") as log:
        print("stopped", sys.argv[1], file=log)
    sys.exit(0)

signal.signal(signal.SIGTERM, stopped)
with (Path.home() / "requests").open("a") as log:
    print(sys.argv[1], file=log)
parent = os.getppid()
while os.getppid() == parent:
    time.sleep(.05)
""")
    stub.chmod(0o700)
    os.environ["SMARTCONNECT_FILES_BIN"] = str(stub)
    caps = fixture.status["capabilities"]
    for key in ("storageMount", "folderShare"):
        caps[key] = dict(status="unavailable", reason="disabled in settings")
    with launch(binary):
        assert fixture.ready.wait(15)
        for battery in range(80, 90):
            fixture.update(battery=battery)
        time.sleep(.65)
        assert not requests.exists(), "Disabled storage helpers started"
        caps["folderShare"] = dict(status="available")
        fixture.update(capabilities=caps)
        wait_for(lambda: requests.exists() and requests.read_text())
        assert requests.read_text().splitlines() == ["serve"]
        caps["storageMount"] = dict(status="available")
        fixture.update(capabilities=caps)
        wait_for(lambda: "mount" in requests.read_text())
        assert requests.read_text().splitlines() == ["serve", "mount"]
        # Revoke during startup. Turning access back on must honor auto-mount again.
        denied = dict(status="unavailable", reason="disabled in settings")
        caps.update(storageMount=denied, folderShare=denied)
        fixture.update(capabilities=caps)
        # Require termination before the 2.5 s mount timeout. The stub cannot
        # perform a real FUSE mount, so waiting longer would mask a leak.
        wait_for(lambda: "stopped mount" in requests.read_text(), limit=2)
        wait_for(lambda: "stopped serve" in requests.read_text())
        caps.update(storageMount=dict(status="available"))
        fixture.update(capabilities=caps)
        wait_for(lambda: requests.read_text().splitlines().count("mount") == 2)
        caps.update(storageMount=denied)
        fixture.update(capabilities=caps)
        wait_for(lambda: requests.read_text().splitlines().count("stopped mount") == 2, limit=2)
        assert requests.read_text().splitlines().count("serve") == 1
        print("Verified permission checks, revocation and re-enabling auto-mount")


def gui(home, binary, fixture, args):
    for _ in range(args.runs):
        fixture.ready.clear()
        fixture.counts.clear()
        start = time.monotonic()
        with launch(binary) as proc:
            assert fixture.ready.wait(15), "GUI never completed initial status processing"
            elapsed = (fixture.first_sync-start)*1000
            time.sleep(.6)
            status = Path(f"/proc/{proc.pid}/status").read_text()
            rss = int(status.split("VmRSS:")[1].split()[0])
            for battery in range(60, 80):
                fixture.update(battery=battery)
            time.sleep(1.0)
            print(json.dumps(dict(first_status_ms=elapsed, rss_kib=rss,
                                  requests=fixture.counts)), flush=True)
            if not args.legacy:
                assert not any(fixture.counts[k] for k in ("feature.get", "timeline", "doctor"))
            if args.tour:
                from desktop_tour import tour
                tour(fixture, args.tour, proc, args.legacy, args.rollback)
        time.sleep(.25)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=Path("target/release"))
    parser.add_argument("--mirror", action="store_true")
    parser.add_argument("--apps", type=int, default=400)
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--legacy", action="store_true", help="Use pre-sidebar navigation")
    parser.add_argument("--tray", action="store_true", help="Check the tray over private D-Bus")
    parser.add_argument("--storage", action="store_true", help="Check auto-start permissions with stub helpers")
    parser.add_argument("--rollback", action="store_true", help="Also simulate a failed settings write on tour")
    parser.add_argument("--dark", action="store_true", help="Use the dark color scheme")
    parser.add_argument("--tour", type=Path, help="Directory for recorded UI checks")
    args = parser.parse_args()
    binary = args.bin.resolve()
    if not os.environ.get("SC_REPLAY_DIR"):
        with tempfile.TemporaryDirectory(prefix="sc-replay-") as tmp:
            env = dict(HOME=tmp, XDG_RUNTIME_DIR=tmp, PATH="/usr/bin:/bin",
                       LANG="C.UTF-8", GDK_BACKEND="x11", GSK_RENDERER="cairo",
                       GSETTINGS_BACKEND="memory", GTK_A11Y="none",
                       GIO_USE_VFS="local", GIO_USE_VOLUME_MONITOR="unix",
                       SMARTCONNECT_SMARTCONNECTD_BIN="/usr/bin/false",
                       SMARTCONNECT_DISPLAY_BIN="/usr/bin/false",
                       SC_REPLAY_DIR=tmp)
            if args.dark:
                env["ADW_DEBUG_COLOR_SCHEME"] = "prefer-dark"
            cmd = ["xvfb-run", "-a", "-s", "-screen 0 1120x840x24", "dbus-run-session",
                   "--", sys.executable, "-B", *sys.argv]
            try:
                subprocess.run(cmd, env=env, check=True)
            finally:
                # A D-Bus desktop portal can outlive its session by a few milliseconds.
                # Let it release FUSE mounts before TemporaryDirectory traverses the home.
                wait_for(lambda: tmp + "/" not in Path("/proc/self/mountinfo").read_text())
        return
    home = Path(os.environ["SC_REPLAY_DIR"])
    assert str(home) == os.environ["HOME"] == os.environ["XDG_RUNTIME_DIR"]
    assert home.name.startswith("sc-replay-") and not (home / "smartconnectd.sock").exists()
    seed(home, args.apps)
    with Fixture(home) as fixture:
        if args.mirror:
            mirror(home, binary / "smartconnect-mirror")
        elif args.tray:
            import desktop_tray
            desktop_tray.exercise(binary / "smartconnect-gui", fixture, launch, wait_for)
        elif args.storage:
            storage_checks(home, binary / "smartconnect-gui", fixture)
        else:
            gui(home, binary / "smartconnect-gui", fixture, args)


if __name__ == "__main__":
    main()
