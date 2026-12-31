//! Small asynchronous sample-rate correction. Both endpoints nominally run
//! at 48 kHz, so the normal path is a delayed, bit-exact copy.
use micdeck_core::SAMPLES;
use std::{f64::consts::PI, sync::LazyLock, time::Duration};

const TAPS: usize = 48;
const PHASES: usize = 128;
const SCALE: usize = 1_000_000;
const LIMIT_PPM: i32 = 2500;
const WINDOW: usize = 15;
pub const MAX_SAMPLES: usize = SAMPLES + 2;

// Windowed sinc, interpolated between adjacent fractional-sample phases.
// A half-filter of history (0.5 ms) avoids needing the next network packet.
static FILTER: LazyLock<Vec<[f32; TAPS]>> = LazyLock::new(|| {
    (0..=PHASES)
        .map(|phase| {
            let mut taps = std::array::from_fn(|j| {
                let x = j as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / PHASES as f64;
                let angle = PI * x;
                let w = angle / (TAPS / 2) as f64;
                let window = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
                if x == 0.0 {
                    1.0
                } else {
                    (window * angle.sin() / angle) as f32
                }
            });
            let sum = taps.iter().sum::<f32>();
            for tap in &mut taps {
                *tap /= sum;
            }
            taps
        })
        .collect()
});

pub struct Rate {
    history: [i16; TAPS + SAMPLES],
    phase: usize,
    target: Duration,
    ages: [Duration; WINDOW],
    error_us: f64,
    reference_us: f64,
    skew_ppm: f64,
    steering: bool,
    settled: u32,
    pub ppm: i32,
}

impl Rate {
    pub fn new(delay_ms: u32) -> Self {
        LazyLock::force(&FILTER);
        let target = Duration::from_millis(delay_ms.into());
        Self {
            history: [0; TAPS + SAMPLES],
            phase: 0,
            target,
            ages: [target; WINDOW],
            error_us: 0.,
            reference_us: 0.,
            skew_ppm: 0.,
            steering: false,
            settled: 0,
            ppm: 0,
        }
    }

    // Compare arrival to its position *within* the read. Using callback time
    // alone would inject a whole quantum of apparent skew. Reject transients,
    // leave a dead band for scheduler jitter, then gradually steer the rate.
    pub fn observe(&mut self, age: Duration) {
        // A capture callback can deliver three packets at once. Only the
        // first measures the actual margin. The lower quintile retains
        // those packets while ignoring isolated late arrivals.
        self.ages.rotate_left(1);
        self.ages[WINDOW - 1] = age;
        let mut sorted = self.ages;
        let (_, low, _) = sorted.select_nth_unstable(WINDOW / 5);
        let error = (low.as_secs_f64() - self.target.as_secs_f64()) * 1e6;
        self.error_us += (error - self.error_us).clamp(-4000., 4000.) / 40.;
        // A missed graph cycle can move the phase by a few ms without
        // changing the clock rate. Do not chase that step. There is less
        // margin for a slow sender (underrun) than for a fast one.
        if !self.steering {
            // The difference to a two-second moving reference estimates
            // clock skew. Start there instead of treating accumulated phase
            // as a sudden speed change, especially on long, stable calls.
            self.reference_us += (self.error_us - self.reference_us) / 200.;
            self.steering = !(-3500.0..=6500.0).contains(&self.error_us);
        }
        if self.steering {
            // Move the set point back to nominal at most 2 us per 10 ms
            // frame (200 ppm), while reacting to new rate changes immediately.
            self.reference_us -= self.reference_us.clamp(-2., 2.);
            // Track the actual rate correction on a slower time scale.
            // A persistent offset in sample clocks should not eat into the
            // jitter margin. Using the applied rate also limits windup.
            self.skew_ppm += (f64::from(self.ppm) - self.skew_ppm) / 800.;
            if self.error_us.abs() < 160. && self.skew_ppm.abs() < 45. {
                self.settled += 1;
                if self.settled >= 100 {
                    self.steering = false;
                    self.skew_ppm = 0.;
                }
            } else {
                self.settled = 0;
            }
        }
        let desired = if self.steering {
            ((self.skew_ppm + (self.error_us - self.reference_us) * 0.5).round() as i32)
                .clamp(-LIMIT_PPM, LIMIT_PPM)
        } else {
            0
        };
        self.ppm += (desired - self.ppm).clamp(-12, 12);
    }

    pub fn locked(&self) -> bool {
        self.ppm == 0 && self.phase == 0
    }

    pub fn convert(&mut self, pcm: &[u8; SAMPLES * 2], out: &mut [u8; MAX_SAMPLES * 2]) -> usize {
        let locked = self.locked();
        let input = &mut self.history;
        input.copy_within(SAMPLES.., 0);
        for (dst, &sample) in input[TAPS..].iter_mut().zip(pcm.as_chunks::<2>().0) {
            *dst = i16::from_le_bytes(sample);
        }
        if locked {
            for (dst, sample) in out
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(&input[TAPS / 2..TAPS / 2 + SAMPLES])
            {
                dst.copy_from_slice(&sample.to_le_bytes());
            }
            return SAMPLES * 2;
        }
        // If the clocks lock again, return smoothly to an integer phase
        // rather than filtering the rest of the call at a fixed offset.
        let mut ppm = self.ppm;
        if ppm == 0 {
            let nearest = if self.phase > SCALE / 2 { SCALE } else { 0 };
            ppm = ((nearest as i32 - self.phase as i32) / SAMPLES as i32).clamp(-12, 12);
            if ppm == 0 {
                self.phase = nearest;
            }
        }
        let step = (SCALE as i32 + ppm) as usize;
        let mut written = 0;
        while self.phase < SAMPLES * SCALE {
            let start = self.phase / SCALE + 1;
            let fraction = (self.phase % SCALE) * PHASES;
            let index = fraction / SCALE;
            let blend = (fraction % SCALE) as f32 / SCALE as f32;
            let left = &FILTER[index];
            let right = &FILTER[index + 1];
            let mut value = 0.;
            for (j, &v) in input[start..start + TAPS].iter().enumerate() {
                value += v as f32 * (left[j] + blend * (right[j] - left[j]));
            }
            out[written..written + 2].copy_from_slice(&(value.round() as i16).to_le_bytes());
            written += 2;
            self.phase += step;
        }
        self.phase -= SAMPLES * SCALE;
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use micdeck_core::RATE;

    #[test]
    fn exact_when_locked_and_after_transient_jitter() {
        let mut rate = Rate::new(10);
        let mut out = [0; MAX_SAMPLES * 2];
        let mut expected = vec![0; TAPS];
        let mut rendered = Vec::new();
        for n in 0..160 {
            let age = if n % 20 == 0 { 24 } else { 9 + n % 3 };
            rate.observe(Duration::from_millis(age));
            assert_eq!(rate.ppm, 0);
            let mut pcm = [0; SAMPLES * 2];
            for (i, pair) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                pair.copy_from_slice(&((n as usize * SAMPLES + i) as i16).to_le_bytes());
            }
            expected.extend_from_slice(&pcm);
            let bytes = rate.convert(&pcm, &mut out);
            assert_eq!(bytes, SAMPLES * 2);
            rendered.extend_from_slice(&out[..bytes]);
        }
        assert_eq!(rendered, expected[..rendered.len()]);
    }

    #[test]
    fn one_off_phase_changes_are_not_clock_drift() {
        let mut rate = Rate::new(10);
        for step in [0, 2667, 5333, 0, -2667, 0] {
            for k in 0..1000 {
                let jitter = (k * 337) % 1801 - 900;
                let us = 10000 + step + jitter;
                rate.observe(Duration::from_micros(us as u64));
                assert!(rate.locked());
            }
        }
    }

    #[test]
    fn signed_clock_skew_is_bounded_and_recovers() {
        for skew in [-2000, -500, -100, -50, 50, 100, 500, 2000] {
            let mut rate = Rate::new(10);
            let mut error = 0.0f64;
            let mut corrected = 0;
            let mut peak = 0;
            for k in 0..30000 {
                let jitter = (k * 337) % 1801 - 900;
                let us = 10_000. + error + f64::from(jitter);
                let previous = rate.ppm;
                rate.observe(Duration::from_micros(us.round() as u64));
                assert!((rate.ppm - previous).abs() <= 12);
                error += f64::from(skew - rate.ppm) / 100.;
                assert!(
                    (-6500.0..=10000.0).contains(&error),
                    "skew={skew} err={error}"
                );
                peak = peak.max(rate.ppm.abs());
                if k >= 27000 {
                    corrected += rate.ppm;
                }
            }
            assert!(
                (corrected / 3000 - skew).abs() < 10,
                "skew={skew} corrected={corrected}"
            );
            if skew.abs() <= 500 {
                assert!(peak <= skew.abs() + 450, "skew={skew} peak={peak}");
            }
            assert!(error.abs() < 1000., "skew={skew} steady error={error}");
            for _ in 0..3000 {
                rate.observe(Duration::from_micros((10000. + error) as u64));
                error -= f64::from(rate.ppm) / 100.;
            }
            assert_eq!(rate.ppm, 0);
        }
    }

    #[test]
    fn interpolation_preserves_tone_and_phase_across_frames() {
        for ppm in [-LIMIT_PPM, -500, 500, LIMIT_PPM] {
            for hz in [997., 12_000., 18_000.] {
                let signal = |pos: f64| 16000. * (2. * PI * hz * pos / RATE as f64).sin();
                let mut rate = Rate::new(10);
                rate.ppm = ppm;
                let mut index = 0;
                let mut worst = 0.0f64;
                let mut buf = [0; MAX_SAMPLES * 2];
                for frame in 0..12 {
                    let mut pcm = [0; SAMPLES * 2];
                    for (j, pair) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        pair.copy_from_slice(
                            &(signal((frame * SAMPLES + j) as f64).round() as i16).to_le_bytes(),
                        );
                    }
                    let n = rate.convert(&pcm, &mut buf);
                    for &sample in buf[..n].as_chunks::<2>().0 {
                        let pos =
                            index as f64 * (1. + ppm as f64 / SCALE as f64) - (TAPS / 2) as f64;
                        if index >= TAPS {
                            worst =
                                worst.max((i16::from_le_bytes(sample) as f64 - signal(pos)).abs());
                        }
                        index += 1;
                    }
                }
                assert!(worst < 8., "ppm={ppm} hz={hz} max error={worst}");
                rate.ppm = 0;
                for _ in 0..100 {
                    rate.convert(&[0; SAMPLES * 2], &mut buf);
                }
                assert_eq!(rate.phase, 0);
            }
        }
    }
}
