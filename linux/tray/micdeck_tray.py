"""Read-only MicDeck StatusNotifierItem for the Linux user session."""

import re
import signal
from functools import lru_cache

import gi

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf, Gio, GLib

NAME = "io.github.Avlonjune7.MicDeck.Tray"
WATCHER = "org.kde.StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
PATH = "/StatusNotifierItem"
SYSTEMD = "org.freedesktop.systemd1"
MANAGER = "/org/freedesktop/systemd1"
UNIT = MANAGER + "/unit/micdeck_2dlinux_2eservice"
SERVICE = "micdeck-linux.service"
PROPERTIES = "org.freedesktop.DBus.Properties"

# Use the Windows tray colors and distinguish the shapes without color as well.
STATES = {
    "offline": ("未连接", "#c92c3a"),
    "muted": ("已连接 · 静音", "#165dc9"),
    "live": ("已连接 · 正在传音", "#008651"),
    "unknown": ("状态暂不可用", "#586577"),
}

# Stats can follow a Start, or precede a Mute/Bye. Select the latest actual
# state, even when diagnostic logging is enabled. Restrict the query to this
# invocation so an earlier connection can never survive a service restart.
EVENT = (
    r"^(MicDeck ready |connected peer=|disconnected muted|"
    r"control=(Start\([0-9]+\)|Mute|Bye)( linux_us=[0-9]+)?$)"
)


def state_for(line):
    if not re.match(EVENT, line):
        return None
    if line.startswith("control=Start("):
        return "live"
    if line.startswith(("connected peer=", "control=Mute")):
        return "muted"
    return "offline"


def journal_args(invocation):
    return [
        "/usr/bin/journalctl",
        "--user",
        "--no-pager",
        "--output=cat",
        "--follow",
        "--lines=1",
        "--grep=" + EVENT,
        "_SYSTEMD_USER_UNIT=" + SERVICE,
        "_SYSTEMD_INVOCATION_ID=" + invocation,
        "_COMM=micdeck-linux",
    ]


class Receiver:
    def __init__(self, bus, publish):
        self.bus = bus
        self.publish = publish
        self.invocation = None
        self.reader = None
        self.child = None
        self.retry = None

    def watch(self):
        self.bus.signal_subscribe(
            SYSTEMD,
            PROPERTIES,
            "PropertiesChanged",
            UNIT,
            SYSTEMD + ".Unit",
            Gio.DBusSignalFlags.NONE,
            self.changed,
        )
        self.bus.call_sync(
            SYSTEMD,
            MANAGER,
            SYSTEMD + ".Manager",
            "Subscribe",
            None,
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )
        self.refresh()

    def changed(self, bus, sender, path, interface, member, params):
        _, values, invalidated = params.unpack()
        if {"ActiveState", "InvocationID"} & (values.keys() | set(invalidated)):
            if self.retry:
                GLib.source_remove(self.retry)
            self.refresh()

    def refresh(self):
        self.retry = None
        try:
            result = self.bus.call_sync(
                SYSTEMD,
                UNIT,
                PROPERTIES,
                "GetAll",
                GLib.Variant("(s)", (SYSTEMD + ".Unit",)),
                None,
                Gio.DBusCallFlags.NONE,
                2000,
                None,
            )
            props = result.unpack()[0]
        except GLib.Error as error:
            # An unloaded unit has no running receiver.
            if Gio.DBusError.get_remote_error(error) in (
                "org.freedesktop.DBus.Error.UnknownObject",
                "org.freedesktop.systemd1.NoSuchUnit",
            ):
                self.follow(None)
            else:
                self.failed()
            return
        invocation = bytes(props.get("InvocationID", []))
        running = props.get("ActiveState") in ("active", "reloading")
        self.follow(invocation.hex() if running and any(invocation) else None)

    def stop(self):
        # Every pending callback retains its own stream. Ignore it as soon as
        # the service exits, even if an old Start was queued in the pipe.
        self.reader = None
        self.invocation = None
        if self.child is not None:
            self.child.force_exit()
            self.child = None

    def follow(self, invocation):
        if invocation and invocation == self.invocation:
            return
        self.stop()
        if not invocation:
            self.publish("offline")
            return
        self.publish("unknown")
        self.invocation = invocation
        try:
            self.child = Gio.Subprocess.new(
                journal_args(invocation), Gio.SubprocessFlags.STDOUT_PIPE
            )
            self.reader = Gio.DataInputStream.new(self.child.get_stdout_pipe())
            self.reader.read_line_async(GLib.PRIORITY_DEFAULT, None, self.read)
        except GLib.Error:
            self.failed()

    def read(self, stream, result):
        if stream is not self.reader:
            return
        try:
            line, _ = stream.read_line_finish_utf8(result)
        except GLib.Error:
            line = None
        if line is None:
            self.failed()
            return
        state = state_for(line)
        if state:
            self.publish(state)
        stream.read_line_async(GLib.PRIORITY_DEFAULT, None, self.read)

    def failed(self):
        self.stop()
        self.publish("unknown")
        if not self.retry:
            self.retry = GLib.timeout_add_seconds(3, self.refresh)


def icon_svg(state):
    color = STATES[state][1]
    shape = (
        '<rect x="12.4" y="5.4" width="7.2" height="14.2" rx="3.6" fill="white" stroke="none"/>'
        '<path d="M9 14v2a7 7 0 0 0 14 0v-2 M16 23v3 M12.5 26.3h7"/>'
    )
    if state == "muted":
        shape += (
            f'<path d="M25 7 7 25" stroke="{color}" stroke-width="6.2"/>'
            '<path d="M25 7 7 25" stroke-width="2.5"/>'
        )
    elif state == "offline":
        shape = '<path d="M10 10 22 22 M22 10 10 22" stroke-width="3.6"/>'
    elif state == "unknown":
        shape = '<path d="M11.5 12a4.5 4.5 0 1 1 7 3.8Q16 17 16 19 M16 24v.1" stroke-width="3"/>'
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="32" height="32">'
        f'<circle cx="16" cy="16" r="15.8" fill="{color}"/>'
        f'<g stroke="white" fill="none" stroke-width="2.5" stroke-linecap="round">{shape}</g></svg>'
    ).encode()


@lru_cache(maxsize=len(STATES))
def pixmaps(state):
    # SNI pixmaps use network-order ARGB, not GdkPixbuf's native RGBA.
    images = []
    for size in (16, 22, 24, 32, 48, 64):
        loader = GdkPixbuf.PixbufLoader.new_with_type("svg")
        loader.set_size(size, size)
        loader.write(icon_svg(state))
        loader.close()
        rgba = loader.get_pixbuf().get_pixels()
        argb = bytearray(len(rgba))
        argb[0::4] = rgba[3::4]
        argb[1::4] = rgba[0::4]
        argb[2::4] = rgba[1::4]
        argb[3::4] = rgba[2::4]
        pixels = GLib.Variant.new_from_bytes(
            GLib.VariantType.new("ay"), GLib.Bytes.new(bytes(argb)), True
        )
        dimension = GLib.Variant("i", size)
        images.append(GLib.Variant.new_tuple(dimension, dimension, pixels))
    return GLib.Variant.new_array(GLib.VariantType.new("(iiay)"), images)


class Tray:
    def __init__(self, bus):
        self.bus = bus
        # Active means visible in the panel, including while disconnected.
        self.properties = {
            "Category": GLib.Variant("s", "Hardware"),
            "Id": GLib.Variant("s", "MicDeck"),
            "Status": GLib.Variant("s", "Active"),
            "WindowId": GLib.Variant("u", 0),
            "IconName": GLib.Variant("s", ""),
            "IconThemePath": GLib.Variant("s", ""),
            "OverlayIconName": GLib.Variant("s", ""),
            "OverlayIconPixmap": GLib.Variant("a(iiay)", []),
            "AttentionIconName": GLib.Variant("s", ""),
            "AttentionIconPixmap": GLib.Variant("a(iiay)", []),
            "AttentionMovieName": GLib.Variant("s", ""),
            "ItemIsMenu": GLib.Variant("b", False),
            "Menu": GLib.Variant("o", "/NO_DBUSMENU"),
        }
        self.state = None
        self.update("unknown")
        properties = "".join(
            f'<property name="{key}" type="{value.get_type_string()}" access="read"/>'
            for key, value in self.properties.items()
        )
        methods = "".join(
            f'<method name="{name}"><arg type="i"/><arg type="i"/></method>'
            for name in ("Activate", "SecondaryActivate", "ContextMenu")
        )
        xml = (
            f'<node><interface name="{ITEM}">{properties}{methods}'
            '<method name="Scroll"><arg type="i"/><arg type="s"/></method>'
            '<signal name="NewIcon"/><signal name="NewTitle"/><signal name="NewToolTip"/>'
            "</interface></node>"
        )
        self.node = Gio.DBusNodeInfo.new_for_xml(xml)
        bus.register_object(PATH, self.node.interfaces[0], self.call, self.get_property, None)
        # Register again if the panel is restarted, or starts after this process.
        Gio.bus_watch_name_on_connection(
            bus, WATCHER, Gio.BusNameWatcherFlags.NONE, self.register, None
        )

    def get_property(self, bus, sender, path, interface, key):
        return self.properties[key]

    def register(self, bus, name, owner):
        bus.call(
            owner,
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            GLib.Variant("(s)", (PATH,)),
            None,
            Gio.DBusCallFlags.NONE,
            3000,
            None,
            self.registered,
        )

    def registered(self, bus, result):
        try:
            bus.call_finish(result)
        except GLib.Error as error:
            print("MicDeck tray registration failed:", error, flush=True)

    def update(self, state):
        if state == self.state:
            return
        previous, self.state = self.state, state
        self.title = "MicDeck · " + STATES[state][0]
        self.properties.update(
            Title=GLib.Variant("s", self.title),
            IconPixmap=pixmaps(state),
            ToolTip=GLib.Variant("(sa(iiay)ss)", ("", [], "MicDeck", STATES[state][0])),
        )
        if previous is not None:
            for member in ("NewIcon", "NewTitle", "NewToolTip"):
                self.bus.emit_signal(None, PATH, ITEM, member, None)

    def call(self, bus, sender, path, interface, method, params, reply):
        reply.return_value(None)
        if method != "Scroll":
            # Clicks are informational only. Never send a microphone command.
            bus.call(
                "org.freedesktop.Notifications",
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "Notify",
                GLib.Variant(
                    "(susssasa{sv}i)",
                    (
                        "MicDeck",
                        0,
                        "audio-input-microphone",
                        self.title,
                        "请在 Windows 托盘控制开麦和静音。",
                        [],
                        {"transient": GLib.Variant("b", True)},
                        3000,
                    ),
                ),
                None,
                Gio.DBusCallFlags.NONE,
                3000,
                None,
                None,
            )


def main():
    loop = GLib.MainLoop()
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    owned = bus.call_sync(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        GLib.Variant("(su)", (NAME, 4)),
        GLib.VariantType.new("(u)"),
        Gio.DBusCallFlags.NONE,
        2000,
        None,
    )
    if owned.unpack() != (1,):  # DO_NOT_QUEUE: another copy already owns the icon.
        return
    tray = Tray(bus)
    receiver = Receiver(bus, tray.update)
    receiver.watch()
    for sig in (signal.SIGINT, signal.SIGTERM):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, loop.quit)
    try:
        loop.run()
    finally:
        receiver.stop()


if __name__ == "__main__":
    main()
