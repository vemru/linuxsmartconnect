"""Exercise the release daemon on a private socket in a fresh Linux network namespace."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import socket
import statistics
import subprocess
import tempfile
import time


def request(path, command, timeout=5):
    start = time.monotonic()
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(timeout)
        client.connect(str(path))
        line = json.dumps(command) if isinstance(command, dict) else command
        client.sendall((line + "\n").encode())
        with client.makefile("rb") as stream:
            data = json.loads(stream.readline())
    return data, (time.monotonic() - start) * 1000


def exercise(root, binary, env, legacy):
    path = root / "smartconnectd.sock"

    def checked(command):
        reply, elapsed = request(path, command)
        assert reply["ok"], command
        return reply, elapsed

    assert not request(path, "status")[0]["connected"]
    try:
        reply, cold = request(path, dict(cmd="feature.set", device="demo",
                                        feature="clipboard", enabled=False), 3)
    except TimeoutError:
        if not legacy:
            raise
        return {"first_write_timeout_ms": 3000}
    assert reply["ok"]
    assert not checked(dict(cmd="feature.get", device="demo"))[0]["features"]["clipboard"]

    samples = []
    for i in range(8):
        enabled = i % 2 == 0
        _, elapsed = checked("feature demo clipboard " + ("on" if enabled else "off"))
        assert checked("feature demo")[0]["features"]["clipboard"] == enabled
        samples.append(elapsed)

    for cmd, field in [("capabilities", "capabilities"), ("doctor", "report")]:
        assert field in checked(cmd)[0]
        assert field in checked({"cmd": cmd})[0]
    assert not request(path, dict(cmd="feature.set", device="demo",
                                  feature="unknown", enabled=True))[0]["ok"]
    assert checked(dict(cmd="timeline.search", kind="file", query="test"))[0]["items"] == []
    assert not request(path, "send_file ./missing")[0]["ok"]

    # A writer must not lose another setting while it waits on storage or plugin discovery.
    with ThreadPoolExecutor(max_workers=2) as pool:
        list(pool.map(checked, ["feature demo notifications off", "feature demo mirror off"]))
    cli = subprocess.run([binary, "feature", "demo", "clipboard", "on"], env=env, cwd=root,
                         timeout=5, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True)
    assert json.loads(cli.stdout)["ok"]
    saved = json.loads((root / "state/features.json").read_text())["demo"]
    assert saved["clipboard"] and not saved["notifications"] and not saved["mirror"]
    assert saved == checked("feature demo")[0]["features"]
    return {"first_write_ms": cold, "warm_write_ms": samples,
            "median_warm_ms": statistics.median(samples)}


def run(root, binary, legacy):
    for name in ["gst-inspect-1.0", "fusermount3"]:
        tool = Path("/usr/bin") / name
        if tool.exists():
            (root / name).symlink_to(tool)
    env = dict(HOME=root, PATH=root, XDG_RUNTIME_DIR=root, XDG_STATE_HOME=root,
               SMARTCONNECT_HELPERS="0", LANG="C.UTF-8",
               DBUS_SESSION_BUS_ADDRESS="unix:path=/nonexistent",
               DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent")
    # The TCP listener binds all interfaces. Isolate it even though the test only uses Unix I/O.
    daemon = subprocess.Popen(
        ["/usr/bin/unshare", "-Urn", binary, "--state-dir", root / "state",
         "--name", "Test desktop", "--ip", "127.0.0.1", "--port", "0",
         "--no-ble", "--no-ble-wake"], cwd=root, env=env,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(500):
            if (root / "smartconnectd.sock").is_socket():
                return exercise(root, binary, env, legacy)
            assert daemon.poll() is None, "Daemon exited. Check unprivileged namespace support."
            time.sleep(.04)
        raise TimeoutError("Daemon control socket did not appear")
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=2)
        except subprocess.TimeoutExpired:
            daemon.kill()
            daemon.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=Path("target/release"))
    parser.add_argument("--legacy", action="store_true", help="Report baseline write timeout")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="sc-daemon-") as tmp:
        print(json.dumps(run(Path(tmp), args.bin.resolve() / "smartconnectd", args.legacy)))
