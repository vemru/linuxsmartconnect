"""X11 interactions for desktop_smoke.py, only on its private Xvfb display."""
import ctypes as c
from pathlib import Path
import os
import subprocess
import time

from PIL import ImageGrab


def function(lib, name, result, *args):
    fn = getattr(lib, name)
    fn.argtypes = args
    fn.restype = result
    return fn


class Display:
    def __init__(self):
        x = c.CDLL("libX11.so.6")
        test = c.CDLL("libXtst.so.6")
        ptr, word, num = c.c_void_p, c.c_ulong, c.c_int
        self.d = function(x, "XOpenDisplay", ptr, c.c_char_p)(None)
        self.root = function(x, "XDefaultRootWindow", word, ptr)(self.d)
        self.tree = function(x, "XQueryTree", num, ptr, word, ptr, ptr, ptr, ptr)
        self.free = function(x, "XFree", num, ptr)
        self.geom = function(x, "XGetGeometry", num, ptr, word, *([ptr]*7))
        self.place = function(x, "XMoveResizeWindow", num, ptr, word, num, num, num, num)
        self.focus = function(x, "XSetInputFocus", num, ptr, word, num, word)
        self.keycode = function(x, "XKeysymToKeycode", num, ptr, word)
        self.press = function(test, "XTestFakeKeyEvent", num, ptr, num, num, word)
        self.symbol = function(x, "XStringToKeysym", word, c.c_char_p)
        self.motion = function(test, "XTestFakeMotionEvent", num, ptr, num, num, num, word)
        self.mouse = function(test, "XTestFakeButtonEvent", num, ptr, num, num, word)
        self.flush = function(x, "XSync", num, ptr, num)
        windows = self.windows()
        self.main = max(windows, key=windows.get)

    def windows(self):
        children = c.POINTER(c.c_ulong)()
        count = c.c_uint()
        root, parent = c.c_ulong(), c.c_ulong()
        self.tree(self.d, self.root, c.byref(root), c.byref(parent),
                  c.byref(children), c.byref(count))
        sizes = {}
        for i in range(count.value):
            size = [c.c_int() for _ in range(6)]
            self.geom(self.d, children[i], c.byref(root), *(c.byref(v) for v in size))
            w, h = size[2].value, size[3].value
            if w > 200 and h > 100:
                sizes[children[i]] = w, h
        self.free(children)
        return sizes

    def resize(self, width, height):
        self.place(self.d, self.main, (1120-width)//2, (840-height)//2, width, height)
        self.focus(self.d, self.main, 1, 0)
        self.flush(self.d, 0)
        time.sleep(.35)

    def click(self, x, y):
        self.motion(self.d, 0, x, y, 0)
        for pressed in (1, 0):
            self.mouse(self.d, 1, pressed, 0)
        self.flush(self.d, 0)

    def key(self, *keys):
        codes = [self.keycode(self.d, self.symbol(key.encode())) for key in keys]
        assert all(codes)
        for code in codes:
            self.press(self.d, code, 1, 0)
        for code in reversed(codes):
            self.press(self.d, code, 0, 0)
        self.flush(self.d, 0)
        time.sleep(.06)


def tour(fixture, output, proc, legacy):
    assert Path(os.environ["SC_REPLAY_DIR"]) == Path.home()
    output.mkdir(parents=True, exist_ok=True)
    display = Display()
    display.resize(1000, 760)
    display.motion(display.d, 0, 1090, 812, 0)
    display.flush(display.d, 0)
    recorder = subprocess.Popen([
        "ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-f", "x11grab",
        "-framerate", "15", "-video_size", "1120x840", "-i", os.environ["DISPLAY"],
        "-c:v", "libx264", "-threads", "2", "-preset", "veryfast", "-crf", "19",
        "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(output / "desktop.mp4")])

    def snapshot(name):
        time.sleep(.85)
        assert proc.poll() is None
        assert recorder.poll() is None
        ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).save(output / f"{name}.png")

    try:
        snapshot("phone")
        if legacy:
            for x, name in [(351, "apps"), (443, "display"), (534, "files"),
                            (623, "photos"), (705, "timeline"), (801, "diagnostics"),
                            (892, "settings"), (260, "home")]:
                display.click(x, 68)
                snapshot(name)
            display.resize(490, 720)
            snapshot("compact")
            display.resize(1000, 760)
        else:
            for i, page in enumerate(["apps", "display", "files", "photos",
                                      "timeline", "diagnostics", "settings"], 2):
                display.key("Control_L", str(i))
                snapshot(page)
            assert fixture.counts["timeline"] and fixture.counts["doctor"]
            assert fixture.counts["feature.get"] == 1
            display.key("Control_L", "k")
            time.sleep(.45)
            popups = {k: v for k, v in display.windows().items() if k != display.main}
            popup = max(popups, key=popups.get)
            w, h = popups[popup]
            display.place(display.d, popup, (1120-w)//2, (840-h)//2, w, h)
            display.focus(display.d, popup, 1, 0)
            display.flush(display.d, 0)
            for letter in "photos":
                display.key(letter)
            snapshot("palette")
            display.key("Return")
            snapshot("result")
            assert popup not in display.windows(), "Command palette stayed open"
            display.focus(display.d, display.main, 1, 0)
            display.key("Control_L", "1")
            display.resize(490, 720)
            snapshot("compact")
            display.resize(1000, 760)
        fixture.update(connected=False)
        snapshot("disconnected")
        fixture.update(connected=True)
        snapshot("reconnected")
    finally:
        recorder.send_signal(2)
        recorder.wait(10)
    assert (output / "desktop.mp4").stat().st_size > 5000
