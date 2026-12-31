"""Linux half of measure.py. Read only the isolated MicDeck source, never save PCM."""

import array
from collections import deque
import math
import select
import subprocess
import sys
import time


class Markers:
    def __init__(self, pcm):
        self.pcm = pcm
        self.samples = []
        self.times = []
        self.offset = 0

    def feed(self, samples, read_us):
        buf = self.samples
        buf.extend(samples)
        self.times.extend([read_us] * len(samples))
        i = 0
        width = 480 if self.pcm else 104
        while i + width <= len(buf):
            if self.pcm and 20000 <= buf[i] < 32000:
                seq = buf[i] - 20000
                digits = buf[i + 1:i + 5]
                stamp = sum(x << (14 * k) for k, x in enumerate(digits))
                wrong = sum(not 0 <= x < 16384 for x in digits)
                wrong += sum(buf[i + k] != ((seq * 480 + k) * 337 % 24001) - 12000
                             for k in range(5, 480))
                # Time the header as soon as it's readable. Checking the rest of
                # the frame must not add another 10 ms to the latency figure.
                yield seq, self.times[i + 4], self.offset + i, stamp, wrong
                # A lost graph block can put the next marker inside these 480 samples.
            elif not self.pcm and buf[i] > 22000 and min(buf[i:i + 6]) > 20000:
                seq = sum((buf[i + 10 + k * 4] > 0) << k for k in range(24))
                yield seq, self.times[i + 103]
                i += 103
            i += 1
        del buf[:i]
        del self.times[:i]
        self.offset += i


class Tone:
    """Measure the interior of a continuous sine; ignore leading/trailing mute."""

    COEFFICIENT = 2 * math.cos(math.tau * 997 / 48000)

    def __init__(self):
        self.pos = self.end = self.start = 0
        self.gap = self.jump = self.energy = self.crossings = self.residual = 0
        self.previous = self.older = None
        self.tail = deque()

    def feed(self, samples):
        for x in samples:
            self.pos += 1
            if abs(x) > 1000:
                if self.start:
                    self.gap = max(self.gap, self.pos - self.end - 1)
                else:
                    self.start = self.pos
                self.end = self.pos
            if not self.start or self.pos - self.end > 2:
                continue
            self.energy += x * x
            # Exclude one frame at each edge from phase checks. A resampled
            # transition to silence can ring and add spurious zero crossings.
            # Duration, RMS and gap checks still cover the entire signal.
            if self.pos - self.start < 480:
                continue
            self.tail.append(x)
            if len(self.tail) > 480:
                self.observe(self.tail.popleft())

    def observe(self, x):
        if self.previous is not None:
            self.jump = max(self.jump, abs(x - self.previous))
            self.crossings += self.previous <= 0 < x
        if self.older is not None:
            # A sine follows this recurrence even at a zero crossing.
            error = x - self.COEFFICIENT * self.previous + self.older
            self.residual = max(self.residual, abs(error))
        self.older, self.previous = self.previous, x

    def summary(self):
        n = self.end - self.start + 1 if self.start else 0
        return n, math.sqrt(self.energy / max(1, n)), self.gap, self.jump, self.crossings, self.residual


def monitor(mode):
    sources = subprocess.check_output(['pactl', 'list', 'short', 'sources'], text=True)
    if sum(line.split()[1] == 'MicDeck' for line in sources.splitlines()) != 1:
        raise RuntimeError('expected one MicDeck source')
    cmd = ['parec', '--device=MicDeck', '--format=s16le', '--channels=1',
           '--rate=48000', '--latency-msec=10', '--raw',
           '--property=node.dont-reconnect=true', '--property=node.dont-fallback=true']
    markers = Markers(mode == 'pcm')
    tone = Tone()
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE)
    try:
        # Confirm that the requested source actually opened and is idle
        # before letting Windows start a stream (especially in mic mode).
        preflight = proc.stdout.read(960)
        if len(preflight) != 960 or any(preflight):
            raise RuntimeError('expected 10 ms of silence from an idle MicDeck source')
        print('READY', flush=True)
        last = 0
        carry = b''
        while True:
            data = proc.stdout.read1(960)
            read_us = time.time_ns() // 1000
            if not data:
                raise RuntimeError('recorder exited')
            data = carry + data
            n = len(data) // 2 * 2
            samples = array.array('h', data[:n])
            carry = data[n:]
            if mode == 'tone':
                tone.feed(samples)
            else:
                for marker in markers.feed(samples, read_us):
                    print(*marker, flush=True)
            if any(abs(x) > 100 for x in samples):
                last = read_us
            if select.select([sys.stdin], [], [], 0)[0]:
                if mode == 'tone':
                    print('TONE', *tone.summary())
                print('QUIET', read_us - last, flush=True)
                break
    finally:
        proc.terminate()
        proc.wait(timeout=3)


if __name__ == '__main__':
    monitor(sys.argv[1])
