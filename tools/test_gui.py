"""Exercise only the supplied MicDeck.exe, on an invisible Win32 desktop and temp profile."""
import ctypes as c
from ctypes import wintypes as w
from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

u = c.WinDLL("user32", use_last_error=True)
k = c.WinDLL("kernel32", use_last_error=True)
handle = w.HANDLE
ptr = c.c_void_p
uint = w.DWORD
desktop_name = "MicDeckTest-" + uuid.uuid4().hex
exe = Path(sys.argv[1]).resolve(strict=True)
ids = {n: int(i) for _, n, i in (s.split() for s in
       (Path(__file__).resolve().parents[1]/"windows/resources/ids.h").read_text().splitlines() if s)}


def api(lib, name, result, *args):
    fn = getattr(lib, name)
    fn.argtypes = args
    fn.restype = result
    return fn


def wait(fn, limit=6):
    stop = time.monotonic()+limit
    while time.monotonic() < stop:
        result = fn()
        if result:
            return result
        time.sleep(0.04)
    raise AssertionError("timeout: " + str(fn.__code__.co_firstlineno))


class Startup(c.Structure):
    _fields_ = [("cb", uint), ("reserved", ptr), ("desktop", w.LPWSTR),
                ("title", ptr), ("options", uint*8), ("show", w.WORD),
                ("reserved2", w.WORD), ("data", ptr), ("streams", handle*3)]


class Process(c.Structure):
    _fields_ = [("process", handle), ("thread", handle), ("pid", uint), ("tid", uint)]


create = api(k, "CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, ptr, ptr, w.BOOL,
             uint, ptr, w.LPCWSTR, ptr, ptr)
close = api(k, "CloseHandle", w.BOOL, handle)
exited = api(k, "WaitForSingleObject", uint, handle, uint)
item = api(u, "GetDlgItem", handle, handle, c.c_int)
post = api(u, "PostMessageW", w.BOOL, handle, uint, w.WPARAM, w.LPARAM)
send = api(u, "SendMessageW", w.LPARAM, handle, uint, w.WPARAM, w.LPARAM)
visible = api(u, "IsWindowVisible", w.BOOL, handle)
owner = api(u, "GetWindowThreadProcessId", uint, handle, ptr)
popup = api(u, "GetLastActivePopup", handle, handle)


class App:
    def __init__(self, *args):
        s, p = Startup(), Process()
        s.cb, s.desktop = c.sizeof(s), desktop_name
        cmd = c.create_unicode_buffer(subprocess.list2cmdline([str(exe), *args]))
        if not create(str(exe), cmd, None, None, False, 0, None, None, c.byref(s), c.byref(p)):
            raise c.WinError(c.get_last_error())
        close(p.thread)
        self.proc, self.pid, self.hwnd = p.process, p.pid, None

    def ready(self):
        def window():
            if exited(self.proc, 0) == 0:
                raise AssertionError("MicDeck closed before creating settings")
            if not current.exists() or not current.read_text().isdigit():
                return False
            h = int(current.read_text())
            pid = uint()
            owner(h, c.byref(pid))
            return h if pid.value == self.pid else False
        self.hwnd = wait(window)
        time.sleep(.35)
        return self

    def control(self, name):
        h = item(self.hwnd, ids[name])
        assert h, name
        return h

    def click(self, name):
        assert post(self.control(name), 0xF5, 0, 0)  # BM_CLICK
        time.sleep(.15)

    def text(self, name):
        buf = c.create_unicode_buffer(256)
        send(self.control(name), 13, 256, c.addressof(buf))
        return buf.value

    def done(self):
        assert exited(self.proc, 5000) == 0
        code = uint()
        assert api(k,"GetExitCodeProcess",w.BOOL,handle,ptr)(self.proc,c.byref(code))
        close(self.proc)
        self.proc = None
        assert code.value == 0, code.value

    def __enter__(self):
        return self

    def __exit__(self, *unused):
        if not self.proc:
            return
        if self.hwnd:
            post(self.hwnd, 0x111, ids["EXIT_APP"], 0)
        if exited(self.proc, 2000) != 0:
            api(k,"TerminateProcess",w.BOOL,handle,uint)(self.proc,1)
            exited(self.proc,3000)
        close(self.proc)


def screenshot(app, name):
    if len(sys.argv)<3:
        return
    import struct
    import zlib
    time.sleep(.4)
    g = c.WinDLL("gdi32")
    rect = w.RECT()
    assert api(u,"GetWindowRect",w.BOOL,handle,ptr)(app.hwnd,c.byref(rect))
    x,y = rect.right-rect.left,rect.bottom-rect.top
    dc = api(u,"GetDC",handle,handle)(app.hwnd)
    mem = api(g,"CreateCompatibleDC",handle,handle)(dc)
    bmp = api(g,"CreateCompatibleBitmap",handle,handle,c.c_int,c.c_int)(dc,x,y)
    select = api(g,"SelectObject",handle,handle,handle)
    old = select(mem,bmp)
    assert api(u,"PrintWindow",w.BOOL,handle,handle,uint)(app.hwnd,mem,0)
    g.GdiFlush()
    select(mem,old)
    data = c.create_string_buffer(x*y*4)
    header = struct.pack("<IiiHHIIiiII",40,x,-y,1,32,0,len(data),0,0,0,0)
    assert api(g,"GetDIBits",c.c_int,handle,handle,uint,uint,ptr,ptr,uint)(
        mem,bmp,0,y,data,header,0)==y
    api(g,"DeleteObject",w.BOOL,handle)(bmp)
    api(g,"DeleteDC",w.BOOL,handle)(mem)
    api(u,"ReleaseDC",c.c_int,handle,handle)(app.hwnd,dc)
    def chunk(tag,body):
        return struct.pack(">I",len(body))+tag+body+struct.pack(">I",zlib.crc32(tag+body))
    rgb = bytearray(x*y*3)
    for ch in range(3):
        rgb[ch::3] = data.raw[2-ch::4]
    raw = b"".join(b"\0"+rgb[i:i+x*3] for i in range(0,len(rgb),x*3))
    dest=Path(sys.argv[2])
    dest.mkdir(exist_ok=True,parents=True)
    (dest/(name+".png")).write_bytes(b"\x89PNG\r\n\x1a\n" +
        chunk(b"IHDR",struct.pack(">IIBBBBB",x,y,8,2,0,0,0))+
        chunk(b"IDAT",zlib.compress(raw))+chunk(b"IEND",b""))


def exercise(root):
    with App() as first:
        first.ready()
        assert visible(first.hwnd) and visible(first.control("HOST"))
        assert first.text("PRIMARY") == "连接并配置"
        for key in ("LOGIN","SILENT","CLOSE_TRAY","RETRY","AUTO_MIC"):
            assert send(first.control(key),0xF0,0,0)==int(key!="AUTO_MIC"),key
        first.click("REFRESH")
        screenshot(first,"setup")
        text=c.create_unicode_buffer("not valid")
        assert send(first.control("HOST"),0x0C,0,c.addressof(text))
        assert first.text("HOST")=="not valid"
        first.click("PRIMARY")
        dialog=wait(lambda: popup(first.hwnd) if popup(first.hwnd)!=first.hwnd else None)
        post(dialog,0x10,0,0)
        wait(lambda: popup(first.hwnd)==first.hwnd)
        assert first.text("HOST")=="not valid"
        assert not (root/"MicDeck").exists()
        first.click("EXIT_APP")
        first.done()
    print("PASS first-run, defaults, refresh, invalid target and retained input")

    profile=root/"MicDeck"
    for folder in (profile,root/"test-peer"):
        subprocess.run([exe,"init",folder],check=True,timeout=5)
    shutil.copyfile(root/"test-peer/cert.der",profile/"peer.der")
    (profile/"peer.txt").write_text("127.0.0.1:47839\n")
    # Never toggle LOGIN on a paired profile. The shell link has a separate isolated Rust test.
    with App("--startup") as a:
        a.ready()
        assert not visible(a.hwnd)
        with App() as other:
            other.done()
        wait(lambda: visible(a.hwnd))
        assert not visible(a.control("HOST"))
        assert a.text("ADDRESS")=="127.0.0.1:47839"
        a.click("RETRY")
        a.click("SILENT")
        wait(lambda:a.text("TITLE")=="未连接")
        assert a.text("PRIMARY")=="立即重连"
        screenshot(a,"offline")
        a.click("PRIMARY")
        wait(lambda:a.text("TITLE")=="正在连接")
        post(a.hwnd,0x10,0,0)
        wait(lambda:not visible(a.hwnd))
        a.click("EXIT_APP")
        a.done()
    print("PASS quiet login, single instance, legacy layout, manual retry and close to tray")
    with App("--startup") as a:
        a.ready()
        assert visible(a.hwnd)
        assert not any(send(a.control(name),0xF0,0,0) for name in ("RETRY","SILENT","AUTO_MIC"))
        a.click("CLOSE_TRAY")
        post(a.hwnd,0x10,0,0)
        a.done()
    print("PASS persisted options and exit on close")


if __name__=="__main__":
    u.SetProcessDPIAware()
    desktop=api(u,"CreateDesktopW",handle,w.LPCWSTR,ptr,ptr,uint,uint,ptr)(
        desktop_name,None,None,0,0x1ff,None)
    if not desktop or not api(u,"SetThreadDesktop",w.BOOL,handle)(desktop):
        raise c.WinError(c.get_last_error())
    with tempfile.TemporaryDirectory(prefix="micdeck-gui-") as t:
        os.environ["LOCALAPPDATA"]=t
        current=Path(t)/"MicDeck.hwnd"
        exercise(Path(t))
