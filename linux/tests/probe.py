"""Run the synthetic Linux loopback, or observe an existing MicDeck source."""

import argparse
import array
import math
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


def pactl(*args):
    return subprocess.check_output(["pactl", *args], text=True, timeout=5).strip()


def routes():
    return (
        pactl("get-default-source"),
        pactl("get-default-sink"),
        pactl("list", "short", "sinks"),
        pactl("list", "short", "sink-inputs"),
    )


def source():
    rows = [s for s in pactl("list", "short", "sources").splitlines()
            if s.split()[1] == "MicDeck"]
    if len(rows) != 1 or "s16le 1ch 48000Hz" not in rows[0]:
        raise RuntimeError(f"missing or unexpected MicDeck source: {rows}")
    return rows[0]


def measure(raw):
    samples = array.array("h", raw)
    if sys.byteorder != "little":
        samples.byteswap()
    if not samples:
        raise RuntimeError("no PCM")
    rms = math.sqrt(sum(x*x for x in samples) / len(samples))
    crossings = sum(a <= 0 < b for a, b in zip(samples, samples[1:]))
    hz = crossings * 48000 / len(samples)
    print(f"samples={len(samples)} rms={rms:.1f} peak={max(map(abs, samples))} "
          f"positive_crossings_per_sec={hz:.1f}", flush=True)


def monitor(seconds):
    before = routes()
    print(source(), flush=True)
    proc = subprocess.Popen([
        "parec", "--device=MicDeck", "--raw", "--format=s16le", "--channels=1",
        "--rate=48000", "--latency-msec=10", "--property=node.dont-reconnect=true",
        "--property=node.dont-fallback=true",
    ], stdout=subprocess.PIPE)
    try:
        signal.alarm(math.ceil(seconds) + 5)
        remaining = round(seconds * 48000)
        start = time.monotonic()
        while remaining:
            size = min(remaining, 48000)
            data = proc.stdout.read(size * 2)
            if len(data) != size * 2:
                raise RuntimeError("MicDeck recording ended early")
            if "RUNNING" not in source() or routes() != before:
                raise RuntimeError("routing changed or MicDeck inactive")
            print(f"t={time.monotonic() - start:.2f}s", end=" ")
            measure(data)
            remaining -= size
    finally:
        signal.alarm(0)
        proc.terminate()
        proc.wait(timeout=3)
    if routes() != before:
        raise RuntimeError("route mismatch after recording")
    print("default routes and playback unchanged")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--monitor", type=float, metavar="SECONDS",
                        help="report levels only, without saving or playing PCM")
    args = parser.parse_args()
    if args.monitor is None:
        linux = Path(__file__).resolve().parents[1]
        os.chdir(linux)
        os.execvp("cargo", ["cargo", "test", "--release", "--locked", "-p",
                            "micdeck-linux", "--test", "live", "--", "--ignored", "--nocapture"])
    if not 0.1 <= args.monitor <= 3600:
        parser.error("monitor duration must be 0.1 to 3600 seconds")
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    signal.signal(signal.SIGALRM, signal.default_int_handler)
    monitor(args.monitor)
