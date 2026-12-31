"""Offline fixtures for both measurement modes. No SSH, pairing or audio devices."""
import contextlib
import io
import math
import unittest
from unittest.mock import patch

import measure
from monitor import Markers, Tone, monitor


def packet(seq, stamp):
    return ([20000 + seq] + [(stamp >> k) & 16383 for k in range(0, 56, 14)]
            + [(i * 337 % 24001) - 12000 for i in range(seq * 480 + 5, (seq + 1) * 480)])


class Measurement(unittest.TestCase):
    def setUp(self):
        self.sent = {i: (1_780_000_000_000_000 + i * 10000, 1_780_000_000_000_100 + i * 10000)
                     for i in range(3)}
        self.pcm = [x for i, (t, _) in self.sent.items() for x in packet(i, t)]
        self.output = io.StringIO()
        capture = contextlib.redirect_stdout(self.output)
        capture.__enter__()
        self.addCleanup(capture.__exit__, None, None, None)

    def verify(self, pcm, quiet=300000):
        markers = Markers(True)
        lines = []
        for i in range(0, len(pcm), 71):
            now = self.sent[0][0] + 20000 + i * 1000000 // 48000
            lines.extend(' '.join(map(str, row)) for row in markers.feed(pcm[i:i+71], now))
        measure.check_markers(self.sent, lines, quiet, 3, 1234,
                              (600, 0, self.sent[0][0]), (500, 0, self.sent[2][0]), True)

    def test_elapsed_time_includes_both_host_clocks(self):
        before = (200, 35000, 1000000)
        after = (300, 29000, 101000000)
        self.assertAlmostEqual(measure.clock_slope(before, after), -0.00006)
        sent = {s: (1000000 + 50000000 * s, 1000000 + 50000000 * s) for s in range(3)}
        lines = [f"{s} {stamp + 35000 - 3000 * s + 21000}" for s, (stamp, _) in sent.items()]
        measure.check_markers(sent, lines, 500000, 3, 1, before, after, False)
        self.assertIn("first window ms p50=21.00", self.output.getvalue())
        self.assertIn("last window ms p50=21.00", self.output.getvalue())
        with self.assertRaises(RuntimeError):
            measure.clock_slope(after, before)

    def test_header_time_does_not_include_validation(self):
        markers = Markers(True)
        self.assertEqual(list(markers.feed([0] * 16 + self.pcm[:4], 1)), [])
        self.assertEqual(list(markers.feed(self.pcm[4:5], 2)), [])
        self.assertEqual(list(markers.feed(self.pcm[5:480], 3)), [(0, 2, 16, self.sent[0][0], 0)])
        self.verify([0] * 530 + self.pcm + [0] * 480)
        self.assertIn("damaged PCM frames=0 abnormal marker intervals=0", self.output.getvalue())

    def test_loss_reordering_corruption_and_mute(self):
        p = self.pcm
        for name, broken in {
            "insert": p[:480] + [0] + p[480:],
            "short": p[:350] + p[478:],
            "missing": p[:480] + p[960:],
            "duplicate": p[:480] + p,
            "reorder": p[480:960] + p[:480] + p[960:],
            "stamp": p[:1] + [p[1] + 1] + p[2:],
            "invalid digits": p[:1] + [p[1] + 16384, p[2] - 1] + p[3:],
            "payload": p[:-1] + [p[-1] - 1],
        }.items():
            with self.subTest(name), self.assertRaises(RuntimeError):
                self.verify(broken)
        self.assertNotIn("generator to parec read", self.output.getvalue())
        with self.assertRaisesRegex(RuntimeError, "mute failure"):
            self.verify(p, quiet=5000)

    def test_legacy_timing_pulse(self):
        markers = Markers(False)
        seq = 0x51234
        pulse = [28000] * 8 + [12000 if seq & (1 << k) else -12000 for k in range(24) for _ in range(4)]
        self.assertEqual(list(markers.feed(pulse[:101], 8)), [])
        self.assertEqual(list(markers.feed(pulse[101:] + [0] * 400, 9)), [(seq, 9)])

    def test_tone_with_interior_gap_or_phase_step(self):
        def check(samples):
            tone = Tone()
            tone.feed([0] * 100)
            for i in range(0, len(samples), 129):
                tone.feed(samples[i:i+129])
            tone.feed([0] * 1000)
            measure.check_tone(["TONE " + " ".join(map(str, tone.summary()))], 300000, 100, -500)
        samples = [round(16000 * math.sin(math.tau * 997 * i / 48000)) for i in range(48000)]
        check(samples)
        check(samples + [350, -170, 85, -40, 20, -10, 5, -2, 1])  # Filter tail.
        with self.assertRaises(RuntimeError):
            check(samples[:24000] + samples[24001:])  # Lost zero crossing.
        with self.assertRaises(RuntimeError):
            check(samples[:-480])  # Correct sine, one packet short.
        for pos, replacement in [(500, [0] * 48), (13000, [-30000]), (40000, [0] * 6000)]:
            with self.subTest(pos), self.assertRaises(RuntimeError):
                check(samples[:pos] + replacement + samples[pos+len(replacement):])

    def test_ppm_alone_never_starts_a_microphone(self):
        with patch("sys.argv", ["measure", "test", ".", "127.0.0.1:1", "1", "3", "--ppm", "0"]), \
             patch("subprocess.run") as run, contextlib.redirect_stderr(io.StringIO()), \
             self.assertRaises(SystemExit):
            measure.main()
        run.assert_not_called()

    def test_recorder_must_supply_silence_before_ready(self):
        with patch("subprocess.check_output", return_value="1 MicDeck idle"), \
             patch("subprocess.Popen") as launch:
            for data in (b"", bytes(959), b"\x01" + bytes(959)):
                launch.return_value.stdout = io.BytesIO(data)
                with self.assertRaisesRegex(RuntimeError, "idle MicDeck"):
                    monitor("pcm")
            self.assertNotIn("READY", self.output.getvalue())
            launch.return_value.stdout = io.BytesIO(bytes(1920))
            with patch("select.select", return_value=([1], [], [])):
                monitor("pcm")
            self.assertIn("READY", self.output.getvalue())


if __name__ == "__main__":
    unittest.main()
