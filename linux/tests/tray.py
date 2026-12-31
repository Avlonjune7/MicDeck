"""Test the real status item on a private D-Bus with simulated service events."""

import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tray"))
import micdeck_tray as tray
from micdeck_tray import Gio, GLib


def wait(predicate):
    deadline = time.monotonic() + 4
    context = GLib.MainContext.default()
    while time.monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        if predicate():
            return
        time.sleep(0.005)
    raise AssertionError(f"timeout at line {predicate.__code__.co_firstlineno}")


def run(bus, directory):
    invocations = [bytes([n]) * 16 for n in (1, 2)]
    pipes = []
    for ident in invocations:
        path = directory / ident.hex()
        os.mkfifo(path)
        pipes.append(os.open(path, os.O_RDWR | os.O_NONBLOCK))
    props = {
        "ActiveState": GLib.Variant("s", "active"),
        "InvocationID": GLib.Variant("ay", invocations[0]),
    }
    registered = []
    notices = []
    nodes = []

    def name(key, release=False):
        bus.call_sync(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ReleaseName" if release else "RequestName",
            GLib.Variant("(s)", (key,)) if release else GLib.Variant("(su)", (key, 4)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )

    def call(conn, sender, path, iface, method, params, reply):
        if method == "RegisterStatusNotifierItem":
            registered.append(params.unpack()[0])
        elif method == "Notify":
            notices.append(params.unpack()[3])
            reply.return_value(GLib.Variant("(u)", (1,)))
            return
        else:
            assert method == "Subscribe"
        reply.return_value(None)

    def mock(path, interface, contents):
        node = Gio.DBusNodeInfo.new_for_xml(
            f'<node><interface name="{interface}">{contents}</interface></node>'
        )
        nodes.append(node)
        bus.register_object(path, node.interfaces[0], call, lambda *a: props[a[-1]], None)

    name(tray.SYSTEMD)
    name(tray.WATCHER)
    name("org.freedesktop.Notifications")
    mock(tray.MANAGER, tray.SYSTEMD + ".Manager", '<method name="Subscribe"/>')
    mock(
        tray.UNIT,
        tray.SYSTEMD + ".Unit",
        '<property name="ActiveState" type="s" access="read"/>'
        '<property name="InvocationID" type="ay" access="read"/>',
    )
    mock(
        "/StatusNotifierWatcher",
        tray.WATCHER,
        '<method name="RegisterStatusNotifierItem"><arg type="s"/></method>',
    )
    mock(
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        '<method name="Notify"><arg type="s"/><arg type="u"/><arg type="s"/>'
        '<arg type="s"/><arg type="s"/><arg type="as"/><arg type="a{sv}"/>'
        '<arg type="i"/><arg type="u" direction="out"/></method>',
    )

    def prop(key):
        # Keep dispatching fake systemd requests while the tray fetches its unit.
        result = []

        def done(conn, response):
            result.append(conn.call_finish(response).unpack()[0])

        bus.call(
            tray.NAME,
            tray.PATH,
            tray.PROPERTIES,
            "Get",
            GLib.Variant("(ss)", (tray.ITEM, key)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
            done,
        )
        wait(lambda: result)
        return result[0]

    def expect(state):
        label = tray.STATES[state][0]
        wait(lambda: prop("Title") == "MicDeck · " + label)
        assert prop("ToolTip")[3] == label
        assert prop("Status") == "Active"

    def service(status, number):
        props["ActiveState"] = GLib.Variant("s", status)
        props["InvocationID"] = GLib.Variant("ay", invocations[number])
        bus.emit_signal(
            None,
            tray.UNIT,
            tray.PROPERTIES,
            "PropertiesChanged",
            GLib.Variant("(sa{sv}as)", (tray.SYSTEMD + ".Unit", props, [])),
        )

    child = [sys.executable, "-IB", str(Path(__file__).resolve()), "--observer", str(directory)]
    process = subprocess.Popen(child)
    try:
        wait(lambda: registered)
        assert registered == [tray.PATH]
        expect("unknown")
        icons = set()
        for message, status in (
            ("MicDeck ready addr=0.0.0.0:47831 jitter_ms=10 muted", "offline"),
            ("connected peer=127.0.0.1:12345 muted", "muted"),
            ("control=Start(17)", "live"),
            ("control=Mute linux_us=123", "muted"),
            ("control=Start(18) linux_us=456", "live"),
            ("disconnected muted: connection lost", "offline"),
            ("connected peer=127.0.0.1:12346 muted", "muted"),
            ("control=Bye", "offline"),
        ):
            os.write(pipes[0], (message + "\n").encode())
            expect(status)
            icons.add(bytes(next(data for w, h, data in prop("IconPixmap") if w == h == 24)))
        assert len(icons) == 3 and all(len(i) == 24 * 24 * 4 for i in icons)
        os.write(pipes[0], b"control=Start(19)\n")
        expect("live")
        service("inactive", 0)
        expect("offline")
        os.write(pipes[0], b"control=Start(20)\n")
        service("active", 1)
        expect("unknown")
        os.write(pipes[1], b"connected peer=127.0.0.1:12555 muted\n")
        expect("muted")
        name(tray.WATCHER, release=True)
        name(tray.WATCHER)
        wait(lambda: len(registered) == 2)
        subprocess.run(child, check=True, timeout=3)
        assert registered == [tray.PATH, tray.PATH] and not notices
        bus.call_sync(
            tray.NAME,
            tray.PATH,
            tray.ITEM,
            "Activate",
            GLib.Variant("(ii)", (1, 2)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )
        wait(lambda: notices)
        assert notices == ["MicDeck · 已连接 · 静音"]
        expect("muted")
    finally:
        process.terminate()
        process.wait(timeout=3)
        for fd in pipes:
            os.close(fd)
    assert process.returncode == 0


def test():
    assert tray.state_for("Stats { received: 100, played: 98 }") is None
    assert tray.state_for("control=Start(bad)") is None
    assert tray.state_for("control=Mute extra") is None
    query = tray.journal_args("example")
    assert "_SYSTEMD_INVOCATION_ID=example" in query
    assert "_SYSTEMD_USER_UNIT=micdeck-linux.service" in query
    assert "--follow" in query and "--lines=1" in query
    # No user's panel, user journal, microphone or live receiver is touched.
    private = Gio.TestDBus.new(Gio.TestDBusFlags.NONE)
    private.up()
    try:
        bus = Gio.DBusConnection.new_for_address_sync(
            private.get_bus_address(),
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        with tempfile.TemporaryDirectory() as work:
            run(bus, Path(work))
        bus.close_sync(None)
    finally:
        private.down()
    print("PASS: isolated status changes, fresh invocation, panel restart, singleton and click")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--observer"]:
        tray.journal_args = lambda inv: ["/usr/bin/cat", str(Path(sys.argv[2]) / inv)]
        tray.main()
    else:
        test()
