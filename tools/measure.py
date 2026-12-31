"""Measure a paired, idle MicDeck test receiver. Without --synthetic this opens the default mic."""
import argparse
import os
from pathlib import Path
import shlex
import subprocess
import threading
import time

CLOCK = """
import sys,time
for line in sys.stdin:
    print(time.time_ns()//1000,flush=True)
"""
MONITOR = Path(__file__).with_name("monitor.py").read_text(encoding="utf-8")


def remote(host, code, limit, *args):
    command = shlex.join(["timeout", str(limit), "python3", "-u", "-c", code, *args])
    return subprocess.Popen(["ssh", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
                             "--", host, command],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)


def clock(host):
    samples = []
    with remote(host, CLOCK, 10) as c:
        for _ in range(40):
            start = time.time_ns() // 1000
            c.stdin.write("t\n")
            c.stdin.flush()
            other = int(c.stdout.readline())
            end = time.time_ns() // 1000
            middle = (start + end) // 2
            samples.append((end - start, other - middle, middle))
        c.stdin.close()
        if c.wait() != 0:
            raise RuntimeError("clock probe failed")
    return min(samples)


def clock_slope(before, after):
    """Estimate the change in receiver clock offset per sender microsecond."""
    elapsed = after[2] - before[2]
    if elapsed <= 0 or min(before[0], after[0]) < 0:
        raise RuntimeError("clock moved backwards during measurement")
    return (after[1] - before[1]) / elapsed


def stats(name, values):
    values = sorted(values)
    print(f"{name} ms p50={values[len(values)//2]/1000:.2f} "
          f"p95={values[len(values)*95//100]/1000:.2f} max={values[-1]/1000:.2f}")


def check_tone(lines, quiet, count, ppm, slope=0):
    row, = [line.split() for line in lines if line.startswith("TONE ")]
    length, rms, gap, jump, cycles, residual = map(float, row[1:])
    expected = count * 480 * (1 + slope) / (1 + ppm / 1_000_000)
    print(f"continuous tone ppm={ppm} samples={length:.0f} expected={expected:.0f} "
          f"rms={rms:.1f} max_quiet_samples={gap:.0f} peak_step={jump:.0f} "
          f"cycles={cycles:.0f} peak_residual={residual:.1f} quiet_ms={quiet/1000:.1f}")
    # 997 Hz at amplitude 16000 has RMS 11314 and a peak step of about 2087.
    if (not 11000 <= rms <= 11600 or gap > 2 or jump > 3500 or residual > 100
            or abs(cycles - round((count - 2) * 997 / 100)) > 1
            or abs(length - expected) > 960 or quiet < 250000):
        raise RuntimeError("tone discontinuity, wrong duration or mute failure")


def check_markers(sent, lines, quiet, count, session, before, after, synthetic):
    received = {}
    wrong = spacing = 0
    previous = None
    for line in lines:
        seq, read_us, *payload = map(int, line.split())
        if seq in received:
            raise RuntimeError("duplicate marker")
        if synthetic:
            position, stamp, errors = payload
            wrong += bool(errors or seq not in sent or sent[seq][0] != stamp)
            if previous is not None and position - previous != 480:
                spacing += 1
            previous = position
        received[seq] = read_us
    if list(received) != sorted(received):
        raise RuntimeError("out-of-order marker")
    matched = sorted(received.keys() & sent.keys())
    capture_gaps = max(sent, default=-1) + 1 - len(sent)
    print(f"capture queue gaps={capture_gaps}")
    print(f"session={session} sent={len(sent)} matched={len(matched)} "
          f"unknown={len(received)-len(matched)} quiet_ms={quiet/1000:.1f}")
    if len(sent) != count or not matched:
        raise RuntimeError("missing samples")
    origin = "generator" if synthetic else "capture"
    stats(f"{origin} to send", [q-c for c, q in sent.values()])
    print(f"worst {origin} to send us={max(q-c for c, q in sent.values())}")
    gaps = [(b-a-1, a) for a, b in zip(matched, matched[1:]) if b > a+1]
    print(f"longest internal gap (frames, after seq)={max(gaps, default=(0, None))}")
    if synthetic:
        print(f"damaged PCM frames={wrong} abnormal marker intervals={spacing}")
        # Clock correction or an XRUN can turn a header into another valid
        # sequence number. Never publish latency from those false matches.
        if wrong or spacing or len(matched) != count:
            raise RuntimeError("synthetic PCM mismatch or discontinuity (check receiver "
                               "resampling, missing frames and PipeWire XRUNs)")
    # A constant offset can hide several ms of drift between the two windows.
    slope = clock_slope(before, after)
    error = (max(before[0], after[0]) + abs(before[1] - after[1]))/2
    print(f"clock probes (RTT, offset) us {before[:2]} {after[:2]}, "
          f"estimated uncertainty {error/1000:.2f} ms")
    if error < 5000:
        total = [received[s] - sent[s][0] - before[1] - slope * (sent[s][0] - before[2])
                 for s in matched]
        stats(f"{origin} to parec read", total)
        width = min(500, len(total)//3)
        if width:
            stats("first window", total[:width])
            stats("last window", total[-width:])
    else:
        print("One-way latency unavailable: clock uncertainty >= 5 ms")
    if capture_gaps or len(matched) < count*0.99 or len(matched) != len(received) or quiet < 250000:
        raise RuntimeError("marker loss, decoding error or mute failure")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("host")
    p.add_argument("dir", type=Path)
    p.add_argument("address")
    p.add_argument("session", type=int)
    p.add_argument("seconds", type=int, choices=range(3, 601), metavar="3..600")
    p.add_argument("--synthetic", action="store_true", help="generated PCM, no mic, markers up to 120 s")
    p.add_argument("--ppm", type=int,
                   help="with --synthetic, simulate a faster (+) or slower (-) clock using a 997 Hz tone")
    args = p.parse_args()
    if args.synthetic and args.ppm is None and args.seconds > 120:
        p.error("PCM markers support up to 120 seconds. Use --ppm 0 for a longer continuous tone.")
    if args.ppm is not None and (not args.synthetic or abs(args.ppm) > 2000):
        p.error("--ppm requires --synthetic and a value in -2000..2000")
    mode = "tone" if args.ppm is not None else "pcm" if args.synthetic else "mic"
    count = args.seconds * 100
    env = dict(os.environ, MD_DIR=str(args.dir.resolve()), MD_ADDR=args.address,
               MD_SESSION=str(args.session), MD_COUNT=str(count), MD_SIGNAL=mode, MD_PPM=str(args.ppm or 0))
    cmd = ["cargo", "test", "--locked", "--release", "-p", "micdeck"]
    test = "checks::synthetic" if args.synthetic else "checks::timing"
    subprocess.run(cmd + ["--no-run"], check=True)
    before = clock(args.host)
    with remote(args.host, MONITOR, args.seconds + 20, mode) as rec:
        if rec.stdout.readline().strip() != "READY":
            raise RuntimeError("recorder not ready")
        lines = []
        reader = threading.Thread(target=lambda: lines.extend(rec.stdout))
        reader.start()
        try:
            result = subprocess.run(cmd + ["--", "--ignored", "--exact", test, "--nocapture"],
                                    text=True, stdout=subprocess.PIPE, env=env, timeout=args.seconds + 12)
        finally:
            rec.stdin.close()
            reader.join()
        result.check_returncode()
        if rec.wait() != 0:
            raise RuntimeError("monitor failed")
    after = clock(args.host)
    if not lines or not lines[-1].startswith("QUIET "):
        raise RuntimeError("missing mute confirmation")
    quiet = int(lines.pop().split()[1])
    sent = {}
    rtts = []
    for line in result.stdout.splitlines():
        if line.startswith(("STAMP ", "DATA ")):
            seq, captured, queued, *rtt = map(int, line.split()[1:])
            if seq in sent:
                raise RuntimeError("duplicate sender sequence")
            sent[seq] = (captured, queued)
            rtts.extend(rtt)
    if rtts:
        stats("QUIC RTT", rtts)
    if mode == "tone":
        if list(sent) != list(range(count)):
            raise RuntimeError("sender dropped frames")
        check_tone(lines, quiet, count, args.ppm, clock_slope(before, after))
    else:
        check_markers(sent, lines, quiet, count, args.session, before, after, args.synthetic)


if __name__ == "__main__":
    main()
