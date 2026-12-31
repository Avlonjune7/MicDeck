#!/usr/bin/python3 -B
"""Linux: python3 -B linux/tests/install.py /path/to/micdeck-linux

Everything after sandbox creation runs with a private HOME, /run, devices,
network namespace, DBus, PipeWire, WirePlumber policy and Pulse server.
Platform and address queries can be simulated. The user manager is a
test double, with real systemd unit verification and enablement queries.
"""
import base64
import fcntl
import os
from pathlib import Path
import signal
import socket
import struct
import subprocess as sp
import sys
import time


NAME = "micdeck-linux.service"
HOME = Path("/test-home")
BIN = HOME / ".local/bin/micdeck-linux"
UNIT = HOME / ".config/systemd/user" / NAME
LINK = UNIT.parent / "default.target.wants" / NAME
IDENTITY = HOME / ".config/micdeck"
PID = Path("/run/md/receiver.pid")
THIS = Path(__file__).resolve()


def sandbox():
    linux = THIS.parents[1]
    binary = Path(sys.argv[1]).resolve(strict=True)
    args = sys.argv[2:]
    ssh = bool(args and args[0] == "--ssh")
    bind = ["--tmpfs", str(HOME)]
    if ssh:
        root = linux.parent / ".tmp/install-test"
        if root.resolve() != root:
            raise RuntimeError("unexpected test root")
        test_home = root / "ssh-home"
        test_home.mkdir(mode=0o700, parents=True, exist_ok=True)
        if test_home.is_symlink():
            raise RuntimeError("unexpected test home")
        bind = ["--bind", str(test_home), str(HOME)]
    # hostname -I excludes the sandbox's loopback. Pass a read-only snapshot.
    addresses = sp.check_output(["hostname", "-I"], text=True).strip() if ssh else "192.0.2.10"
    variables = dict(PATH="/usr/bin:/bin", HOME=str(HOME), LC_ALL="C", TMPDIR="/tmp",
                     XDG_STATE_HOME="/tmp/state", PULSE_COOKIE="/tmp/pulse-cookie",
                     XDG_RUNTIME_DIR="/run/md", PIPEWIRE_RUNTIME_DIR="/run/md",
                     PIPEWIRE_REMOTE="pipewire-0", PULSE_RUNTIME_PATH="/run/md/pulse",
                     PULSE_SERVER="unix:/run/md/pulse/native",
                     DBUS_SESSION_BUS_ADDRESS="unix:path=/run/md/bus",
                     DBUS_SYSTEM_BUS_ADDRESS="unix:path=/run/md/no-system-bus",
                     MD_HOST_NET=os.readlink("/proc/self/ns/net"), MD_IPS=addresses,
                     SSH_CONNECTION=os.environ.get("SSH_CONNECTION", ""))
    cmd = ["bwrap", "--die-with-parent", "--new-session", "--unshare-user",
           "--unshare-pid", "--unshare-ipc", "--unshare-uts", "--unshare-net",
           "--clearenv", "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
           "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
           "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/run",
           "--dir", "/var", *bind]
    for key, value in variables.items():
        cmd.extend(["--setenv", key, value])
    for item in ["passwd", "group", "nsswitch.conf", "ld.so.cache", "ssl/openssl.cnf"]:
        cmd.extend(["--ro-bind", "/etc/"+item, "/etc/"+item])
    for src, dst in [(binary, "/fixture/receiver"), (linux/"install.sh", "/fixture/install"),
                     (linux/"systemd"/NAME, "/fixture/unit"), (linux/"tests/probe.py", "/fixture/probe"),
                     ("/usr/bin/systemctl", "/fixture/systemctl-real"), (THIS, "/fixture/test.py"),
                     (THIS, "/usr/bin/hostname"), (THIS, "/usr/bin/ip"), (THIS, "/usr/bin/uname"),
                     ("/dev/null", "/usr/bin/mv"), (THIS, "/usr/bin/systemctl")]:
        cmd.extend(["--ro-bind", str(src), dst])
    os.execvp("bwrap", [*cmd, "--chdir", str(HOME), "--", "/usr/bin/python3", "-B",
                        "/fixture/test.py", *args])


def isolated():
    if (os.readlink("/proc/self/ns/net") == os.environ["MD_HOST_NET"]
            or socket.if_nameindex() != [(1, "lo")] or Path("/dev/snd").exists()
            or Path("/run/user").exists() or Path.home() != HOME):
        raise RuntimeError("refusing to run outside the test namespace")


def manager(args):
    # Test-only adapter. Never proxy a request to the host user manager.
    isolated()
    if args[0] != "--user":
        return 1
    action = args[1]
    fault = os.environ.get("MD_FAULT")
    if action == "daemon-reload":
        if UNIT.exists():
            return sp.call(["systemd-analyze", "--user", "verify", UNIT])
        return 0
    if args[-1] != NAME:
        return 1
    if action == "show":
        if fault == "session":
            return 1
        props = {"LoadState": "loaded" if UNIT.is_file() or fault == "foreign" else "not-found",
                 "FragmentPath": str(UNIT) if UNIT.is_file() else "",
                 "MainPID": PID.read_text() if PID.is_file() else "0",
                 "DropInPaths": "/foreign.conf" if fault == "override" else ""}
        if args[2:4] != ["--value", "-p"]:
            return 1
        print(props[args[4]])
        return 0
    if action == "is-enabled":
        return sp.call(["/fixture/systemctl-real", "--root=/", "--user", "is-enabled", NAME])
    if action == "start":
        if PID.exists() or fault == "start":
            return 1
        command, = [line.split("=",1)[1].replace("%h", str(HOME)).split()
                    for line in UNIT.read_text().splitlines() if line.startswith("ExecStart=")]
        with open("/tmp/server.log", "ab") as log:
            child = sp.Popen(command, stdin=sp.DEVNULL, stdout=log, stderr=log,
                             start_new_session=True)
        PID.write_text(str(child.pid))
        return int(fault == "after-start")
    if not PID.is_file():
        return 0 if action == "stop" else 3
    pid = int(PID.read_text())
    exe = Path(f"/proc/{pid}/exe")
    if action == "is-active":
        return 0 if exe.exists() and exe.samefile(BIN) else 3
    if action == "stop":
        if exe.exists() and exe.samefile(BIN):
            os.kill(pid, signal.SIGTERM)
            wait(lambda: not exe.exists())
        PID.unlink()
        return 0
    return 1


def wait(check):
    for _ in range(120):
        if check():
            return
        time.sleep(.025)
    raise RuntimeError("readiness timeout")


def pulse(*args):
    return sp.check_output(["pactl", *args], text=True, timeout=3).strip()


def routes():
    return (pulse("get-default-source"), pulse("get-default-sink"), pulse("list", "short", "sink-inputs"))


def graph():
    isolated()
    os.umask(0o077)
    Path("/run/md/pulse").mkdir(parents=True)
    sp.run(["dbus-uuidgen", "--ensure=/etc/machine-id"], check=True)
    help_text = sp.run(["pw-cat","--help"],env={**os.environ,"LC_ALL":"C"},
                       capture_output=True,check=True,timeout=2)
    raw = any(b"--raw" in text.replace(b",",b" ").split()
              for text in (help_text.stdout,help_text.stderr))
    children = []
    for program, path, args in [
        ("dbus-daemon", "bus", ["--session", "--nofork", "--address=unix:path=/run/md/bus"]),
        ("pipewire", "pipewire-0", []), ("wireplumber", None, ["-p", "policy"]),
        ("pipewire-pulse", "pulse/native", []),
        ("pw-cat", None, ["--playback", "--target=0", "--media-category=Capture", *(["--raw"] if raw else []),
                          "--format=s16", "--channels=1", "--rate=48000", "--channel-map=mono",
                          "--properties=media.class=Audio/Source node.name=MD_Reference "
                          "node.virtual=true priority.session=1000 node.autoconnect=false", "-"])]:
        with open("/dev/zero","rb") as zero, open("/tmp/"+program+".log","wb") as log:
            proc = sp.Popen([program,*args], stdin=zero, stdout=log, stderr=log)
        children.append(proc)
        if path:
            sockpath = Path("/run/md")/path
            wait(sockpath.is_socket)
            with socket.socket(socket.AF_UNIX) as sock:
                sock.connect(str(sockpath))
                pid, _, _ = struct.unpack("3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
                if pid != proc.pid:
                    raise RuntimeError("wrong audio graph")
    wait(lambda: routes() == ("MD_Reference", "auto_null", ""))
    if any(c.poll() is not None for c in children) or "MicDeck" in pulse("list","short","sources"):
        raise RuntimeError("invalid audio graph")
    return children


def install_args(*args):
    return ["sh", "-c", Path("/fixture/install").read_text(), "micdeck", *map(str,args)]


def ssh_run(args):
    # A second SSH call gets a fresh graph, with its previous test home mounted.
    if LINK.is_symlink() and UNIT.exists() and BIN.exists():
        sp.run(["systemctl","--user","start",NAME],check=True)
        wait(lambda: "MicDeck" in pulse("list","short","sources"))
    if args[:2] == ["sh", "-c"]:
        if args[2].rstrip("\n") != Path("/fixture/install").read_text().rstrip("\n") or args[3] != "micdeck":
            raise RuntimeError("installer bytes differ")
        args = args[4:]
    return sp.call(install_args(*args))


def suite():
    print("Private network, audio sockets and HOME verified; user manager simulated.", flush=True)
    assert not Path("/etc/debian_version").exists()
    assert not os.access("/usr/bin/mv", os.X_OK)
    ip = next(x for x in os.environ["MD_IPS"].split() if "." in x and ":" not in x)
    peer = Path("/tmp/peer")
    other = Path("/tmp/other")
    for path in peer, other:
        sp.run(["/fixture/receiver", "init", path], check=True)
    elf = Path("/fixture/receiver").read_bytes()
    unit = Path("/fixture/unit").read_bytes()
    cert = (peer/"cert.der").read_bytes()
    env = dict(os.environ, SSH_CONNECTION=f"192.0.2.2 1025 {ip} 22")
    baseline = routes()

    def snapshot():
        items = [BIN, UNIT, LINK, IDENTITY]
        if IDENTITY.is_dir() and not IDENTITY.is_symlink():
            items += list(IDENTITY.iterdir())
        return {p: (s.st_ino, s.st_mode, s.st_size, s.st_mtime_ns)
                for p in items if p.exists() or p.is_symlink() for s in [p.lstat()]}

    def run(error=None, addr="auto", parts=(elf,unit,cert), data=None, sizes=None, **extra):
        before = snapshot()
        args = install_args(*(sizes or list(map(len,parts))),addr)
        result = sp.run(args, input=b"".join(parts) if data is None else data,
                        capture_output=True,env={**env,**extra},timeout=30)
        assert not list(HOME.glob(".micdeck-install.*")), "staging leak"
        if error:
            assert result.returncode == 1 and not result.stdout, error
            assert result.stderr == f"MICDECK_ERROR {error}\n".encode(), (error,result.stderr)
            assert before == snapshot(), f"{error}: changed installation"
        else:
            assert result.returncode == 0 and not result.stderr, result.stderr
            reply = b"MICDECK/1 "+ip.encode()+b" "+base64.b64encode((IDENTITY/"cert.der").read_bytes())+b"\n"
            assert result.stdout == reply
            return reply

    for bad in ["0","01","-1","67108865","1.0","9999999999999999999999999"]:
        run("ARGS", sizes=[bad,1,1],data=b"")
    for bad in ["127.0.0.1","1.2","::1",ip+".0",ip+" ","255.255.255.256",ip+";false"]:
        run("ADDRESS",addr=bad,data=b"")
    run("ADDRESS",SSH_CONNECTION="",data=b"")
    run("ADDRESS",SSH_CONNECTION="::1 22 ::1 22",data=b"")
    run("ADDRESS",addr="192.0.2.1",MD_FAULT="no-hostname",data=b"")
    run("DEPENDENCY",MD_FAULT="no-address-tools",data=b"")
    run("PLATFORM",MD_SYSNAME="Darwin",data=b"")
    for bad in ["i686","armv7l","riscv64","amd64","aarch64_be"]:
        run("PLATFORM",MD_MACHINE=bad,data=b"")
    # A deliberately invalid unit stops each positive probe just after the
    # ELF check, before a foreign header could ever reach exec.
    for arch, code in [("x86_64",62),("aarch64",183),("arm64",183)]:
        header = bytearray(elf[:64])
        for kind in [2,3]:
            struct.pack_into("<HH",header,16,kind,code)
            run("UNIT",parts=(header,b"invalid",cert),MD_MACHINE=arch)
        for offset, value in [(4,1),(5,2),(6,0),(16,1),(18,62 if code == 183 else 183),(19,1)]:
            bad = header.copy()
            bad[offset] = value
            run("BINARY",parts=(bad,b"invalid",cert),MD_MACHINE=arch)
    print("PASS Linux ELF64 LE x86_64/aarch64/arm64, wrong OS, class, endian, type and machine",flush=True)
    for data in [elf[:-1], elf+unit[:-1], elf+unit+cert[:-1], elf+unit+cert+b"\x00"]:
        run("INPUT",data=data)
    run("UNIT",parts=(elf,unit+b"\n",cert))
    run("BINARY",parts=(b"bad",unit,cert))
    run("BINARY",parts=(elf[:32],unit,cert))
    for bad in [cert[:-1],cert+b"x",cert[:-1]+bytes([cert[-1]^1])]:
        run("CERTIFICATE",parts=(elf,unit,bad))
    print("PASS lengths, truncated fields, trailing byte, IP, ELF, unit, DER and signature",flush=True)

    staged = Path("/tmp/staged")
    staged.mkdir()
    inode = staged.stat().st_ino
    occupied_dir = Path("/tmp/existing")
    occupied_dir.mkdir()
    existing_inode = occupied_dir.stat().st_ino
    dangling = Path("/tmp/dangling")
    dangling.symlink_to("/tmp/absent")
    for dest in [occupied_dir, dangling, Path("/run/cross-device")]:
        result = sp.run(["/fixture/receiver","install-identity",staged,dest],capture_output=True)
        assert result.returncode != 0 and staged.stat().st_ino == inode
    assert occupied_dir.stat().st_ino == existing_inode and dangling.is_symlink()
    assert not Path("/run/cross-device").exists()
    print("PASS no replacement of empty directory or symlink, no cross-device copy",flush=True)

    lock = os.open(HOME,os.O_RDONLY)
    fcntl.flock(lock,fcntl.LOCK_EX)
    run("BUSY")
    os.close(lock)
    BIN.parent.mkdir(parents=True,exist_ok=True)
    BIN.write_text("keep")
    run("CONFLICT")
    BIN.unlink()
    IDENTITY.parent.mkdir(exist_ok=True)
    IDENTITY.symlink_to("/tmp/absent")
    run("CONFLICT")
    IDENTITY.unlink()
    run("SESSION",MD_FAULT="session")
    run("CONFLICT",MD_FAULT="foreign")
    run("AUDIO",PULSE_SERVER="unix:/run/md/absent")
    run("CONFLICT",MD_FAULT="override")
    for fault in ["start","after-start"]:
        run("SERVICE",MD_FAULT=fault)
        assert not PID.exists() and not UNIT.parent.exists()
        wait(lambda:"MicDeck" not in pulse("list","short","sources"))
    print("PASS exclusive lock, conflicts, symlink, bus/graph errors and rollback before/after start",flush=True)
    # The network namespace is checked before graph startup. This address
    # exists only inside that namespace, even if the desktop uses 47831.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as occupied:
        occupied.bind(("0.0.0.0",47831))
        run("SERVICE")
        assert not PID.exists() and not UNIT.parent.exists()
    print("PASS isolated UDP 47831 collision and rollback",flush=True)

    # The receiver must stay recoverable even when its first reply cannot be delivered.
    read,write = os.pipe()
    os.close(read)
    lost = sp.run(install_args(len(elf),len(unit),len(cert),"auto"),
                  env=env,input=elf+unit+cert,stdout=write,stderr=sp.PIPE,timeout=25)
    os.close(write)
    assert lost.returncode != 0 and PID.exists()
    assert not list(HOME.glob(".micdeck-install.*")), "staging leak after disconnect"
    prior, pid = snapshot(), PID.read_text()
    reply = run(addr=ip,MD_FAULT="no-hostname")
    assert reply == run() and snapshot() == prior and PID.read_text() == pid
    legacy = unit.replace(b":47831 10\n", b":47831 20\n")
    assert legacy != unit
    run("UNIT", parts=(elf, legacy, cert))
    UNIT.write_bytes(legacy)
    old = snapshot()
    assert run() == reply and snapshot() == old and PID.read_text() == pid
    UNIT.write_bytes(legacy + b"\n")
    run("CONFLICT")
    UNIT.write_bytes(unit)
    print("PASS read-only retry of the shipped 20 ms unit and rejection of modified units")
    foreign = bytearray(elf)
    foreign[18] = 183 if elf[18] == 62 else 62
    run("BINARY",parts=(foreign,unit,cert))
    run("CONFLICT",parts=(foreign,unit,cert),MD_MACHINE="aarch64" if foreign[18] == 183 else "x86_64")
    print("PASS no debian_version or mv, iproute2 fallback, architecture rechecked on retry")
    assert BIN.read_bytes() == elf and UNIT.read_bytes() == unit
    assert os.readlink(LINK) == str(UNIT)
    assert (IDENTITY/"peer.der").read_bytes() == cert
    for p in [IDENTITY,BIN,UNIT,*IDENTITY.iterdir()]:
        assert p.stat().st_mode & 0o777 == (0o700 if p in (IDENTITY,BIN) else 0o600)
    sp.run(["systemd-analyze","--user","verify",UNIT],check=True)
    assert sp.check_output(["/fixture/systemctl-real","--user","--root=/","is-enabled",NAME])==b"enabled\n"
    assert routes() == baseline
    sp.run(["python3","-B","/fixture/probe","--monitor","1"],check=True)
    run("PAIRED",parts=(elf,unit,(other/"cert.der").read_bytes()))
    key = IDENTITY/"key.der"
    key.chmod(0o644)
    run("CONFLICT")
    key.chmod(0o600)
    key.rename(IDENTITY/"missing")
    run("CONFLICT")
    (IDENTITY/"missing").rename(key)
    LINK.unlink()
    run("CONFLICT")
    LINK.symlink_to(UNIT)
    assert snapshot()[BIN] == prior[BIN] and PID.read_text()==pid
    print("PASS lost reply, idempotent auto/explicit retry, modes, offline unit checks, new peer rejection and partial installs")
    sp.run(["systemctl","--user","stop",NAME],check=True)
    wait(lambda:"MicDeck" not in pulse("list","short","sources"))
    assert routes()==baseline
    print("PASS teardown and unchanged private defaults")


if __name__ == "__main__":
    if THIS == Path("/usr/bin/uname"):
        isolated()
        print({"-s":os.environ.get("MD_SYSNAME",os.uname().sysname),
               "-m":os.environ.get("MD_MACHINE",os.uname().machine)}[sys.argv[1]])
    elif THIS == Path("/usr/bin/ip"):
        isolated()
        if sys.argv[1:] != ["-o","-4","addr","show"] or os.environ.get("MD_FAULT") == "no-address-tools":
            sys.exit(1)
        for addr in os.environ["MD_IPS"].split():
            print("2: test0    inet",addr+"/24 scope global test0")
    elif THIS == Path("/usr/bin/hostname"):
        isolated()
        if sys.argv[1:] != ["-I"] or os.environ.get("MD_FAULT") in ("no-hostname","no-address-tools"):
            sys.exit(1)
        print(os.environ["MD_IPS"])
    elif THIS == Path("/usr/bin/systemctl"):
        sys.exit(manager(sys.argv[1:]))
    elif THIS == Path("/fixture/test.py"):
        daemons = graph()
        if sys.argv[1:2] == ["--ssh"]:
            sys.exit(ssh_run(sys.argv[2:]))
        suite()
    else:
        sandbox()
