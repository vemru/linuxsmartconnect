"""Minimal tray host for the private session bus created by desktop_smoke.py."""
import os
import threading

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib


WATCHER = "org.kde.StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"


class Watcher(dbus.service.Object):
    name = None

    @dbus.service.method(WATCHER, in_signature="s", out_signature="")
    def RegisterStatusNotifierItem(self, name):
        self.name = str(name)

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, interface, prop):
        assert interface == WATCHER and prop == "IsStatusNotifierHostRegistered"
        return dbus.Boolean(True)


def exercise(binary, fixture, launch, wait_for):
    assert os.environ["SC_REPLAY_DIR"] == os.environ["HOME"]
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    owner = dbus.service.BusName(WATCHER, bus=bus, do_not_queue=True)
    watcher = Watcher(owner, "/StatusNotifierWatcher")
    loop = GLib.MainLoop()
    thread = threading.Thread(target=loop.run, daemon=True)
    thread.start()
    try:
        with launch(binary, "--background"):
            assert fixture.ready.wait(15)
            name = wait_for(lambda: watcher.name)
            item = bus.get_object(name, "/StatusNotifierItem")
            props = dbus.Interface(item, dbus.PROPERTIES_IFACE)
            menu = bus.get_object(name, props.Get(ITEM, "Menu"))

            def labels():
                layout = menu.GetLayout(0, 1, ["label"], dbus_interface="com.canonical.dbusmenu")
                return [child[1].get("label") for child in layout[1][2]]

            wait_for(lambda: "Show Window" in labels())
            item.Activate(0, 0, dbus_interface=ITEM)
            wait_for(lambda: "Hide Window" in labels())
            for value in range(15, 60):
                fixture.update(battery=value)
            wait_for(lambda: "59%" in props.Get(ITEM, "ToolTip")[3])
            fixture.update(connected=False)
            wait_for(lambda: "disconnected" in props.Get(ITEM, "ToolTip")[3])
            item.Activate(0, 0, dbus_interface=ITEM)
            wait_for(lambda: "Show Window" in labels())
            print("Verified tray registration, window toggles, latest battery and disconnect")
    finally:
        loop.quit()
        thread.join(2)
