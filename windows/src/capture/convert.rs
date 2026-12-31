use anyhow::{Result, ensure};
use cpal::{FromSample, SizedSample};
use decibri_resampler::{PolyphaseResampler, Resampler};
use micdeck_core::{Frame, RATE, SAMPLES};

const FPS: u32 = RATE / SAMPLES as u32;

// Fractional 10 ms callbacks can round down or up. Round the cumulative
// input boundary down and retain one input sample of history (rounded up)
// so neither callback cadence has to wait a whole extra period.
fn edge_samples(rate: u32) -> usize {
    if rate.is_multiple_of(FPS) {
        0
    } else {
        RATE.div_ceil(rate) as usize
    }
}

/// Collect exactly one packet's worth of input, independent of WASAPI packet sizes.
/// All scratch space and the filter table are allocated before starting capture.
pub(super) struct Converter {
    rate: u32,
    channels: usize,
    session: u64,
    seq: u64,
    start_us: u64,
    needed: usize,
    mono: Vec<f32>,
    right: Vec<f32>,
    left_weight: Option<f32>,
    filter: PolyphaseResampler,
    output: Vec<f32>,
}

impl Converter {
    pub(super) fn new(rate: u32, channels: usize, session: u64) -> Result<Self> {
        ensure!(channels != 0 && rate >= FPS, "无效的麦克风格式");
        let filter = PolyphaseResampler::new(rate, RATE)?;
        let n = rate.div_ceil(FPS) as usize;
        let capacity = SAMPLES + filter.max_output_len(n.max(64));
        Ok(Self {
            rate,
            channels,
            session,
            seq: 0,
            start_us: 0,
            needed: (rate / FPS) as usize,
            mono: Vec::with_capacity(n),
            right: Vec::with_capacity(if channels == 2 { n } else { 0 }),
            left_weight: None,
            filter,
            output: Vec::with_capacity(capacity),
        })
    }

    pub(super) fn push<T: SizedSample>(
        &mut self,
        data: &[T],
        time: u64,
        mut send: impl FnMut(Frame),
    ) where
        f32: FromSample<T>,
    {
        let sample = |x: &T| {
            let v = x.to_sample::<f32>();
            if v.is_finite() { v } else { 0.0 }
        };
        for (i, input) in data.chunks_exact(self.channels).enumerate() {
            if self.mono.is_empty() {
                self.start_us = time.saturating_add(i as u64 * 1_000_000 / u64::from(self.rate));
            }
            let value = match input {
                [x] => sample(x),
                [l, r] => {
                    self.right.push(sample(r));
                    sample(l)
                }
                other => other.iter().map(sample).sum::<f32>() / self.channels as f32,
            };
            self.mono.push(value);
            if self.mono.len() == self.needed {
                send(self.packet());
            }
        }
    }

    fn packet(&mut self) -> Frame {
        if self.channels == 2 {
            downmix(&mut self.mono, &self.right, &mut self.left_weight);
            self.right.clear();
        }
        let delay = self.filter.latency_samples();
        if self.seq == 0 && delay != 0 {
            // Extend the first sample backwards instead of mixing in a silent edge.
            let edge = [self.mono[0]; 64];
            let mut primed = 0;
            while primed < 2 * delay + 1 {
                self.filter
                    .process(&edge, &mut self.output)
                    .expect("filter never flushed");
                primed += self.output.len();
                self.output.clear();
            }
            self.output.resize(edge_samples(self.rate), self.mono[0]);
        }
        let mut frame = Frame {
            session: self.session,
            seq: self.seq,
            captured_us: self
                .start_us
                .saturating_sub((delay + self.output.len()) as u64 * 1_000_000 / u64::from(RATE)),
            pcm: [0; SAMPLES * 2],
        };
        self.filter
            .process(&self.mono, &mut self.output)
            .expect("filter never flushed");
        self.mono.clear();
        debug_assert!(self.output.len() >= SAMPLES);
        for (bytes, x) in frame
            .pcm
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(self.output.drain(..SAMPLES))
        {
            // Rust's float-to-int cast saturates, including +1.0 and filter overshoot.
            *bytes = ((x * 32768.0).round() as i16).to_le_bytes();
        }
        self.seq += 1;
        // At e.g. 22,050 Hz the input blocks alternate between 220 and 221
        // samples. Carry the extra output across the boundary, not a whole frame.
        let pos = self.seq % u64::from(FPS) * u64::from(self.rate);
        self.needed =
            ((pos + u64::from(self.rate)) / u64::from(FPS) - pos / u64::from(FPS)) as usize;
        frame
    }
}

// Stereo mic drivers sometimes supply an empty or polarity-inverted second
// channel. Decide on the whole packet, never on individual zero crossings.
fn downmix(left: &mut [f32], right: &[f32], previous: &mut Option<f32>) {
    let (mut l2, mut r2, mut sum2) = (0.0, 0.0, 0.0);
    for (&l, &r) in left.iter().zip(right) {
        l2 += l * l;
        r2 += r * r;
        sum2 += (l + r) * (l + r);
    }
    if l2 + r2 == 0.0 {
        *previous = None;
        return;
    }
    // Hysteresis prevents gain pumping around the threshold. Select a single
    // channel at a 40 dB imbalance, and return to averaging below 30 dB.
    let single = matches!(previous, Some(0.0 | 1.0));
    let quiet = if single { 0.001 } else { 0.0001 };
    let cancellation = if single { 0.03 } else { 0.01 };
    let target = if l2 <= r2 * quiet {
        0.0
    } else if r2 <= l2 * quiet {
        1.0
    } else if sum2 < (l2 + r2) * cancellation {
        // If the right channel is already in use, keep its polarity.
        if *previous == Some(0.0) { 0.0 } else { 1.0 }
    } else {
        0.5
    };
    let start = previous.replace(target).unwrap_or(target);
    let step = (target - start) / left.len() as f32;
    for (i, (l, &r)) in left.iter_mut().zip(right).enumerate() {
        let w = start + (i + 1) as f32 * step;
        *l = *l * w + r * (1.0 - w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_rate_and_downmix_across_callbacks() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let mut c = Converter::new(rate, 2, 42).unwrap();
            let data = [1.0f32, -0.5].repeat(rate as usize);
            let mut count = 0;
            for block in data.chunks(274) {
                c.push(block, 100, |f| {
                    assert_eq!((f.session, f.seq), (42, count));
                    assert!(
                        f.pcm
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .all(|&v| v == 8192i16.to_le_bytes())
                    );
                    count += 1;
                });
            }
            assert_eq!(count, 100);
        }
    }

    fn collect<T: SizedSample>(rate: u32, channels: usize, data: &[T], chunk: usize) -> Vec<Frame>
    where
        f32: FromSample<T>,
    {
        let mut c = Converter::new(rate, channels, 123).unwrap();
        let capacity = (c.mono.capacity(), c.right.capacity(), c.output.capacity());
        let mut frames = vec![];
        for (n, block) in data.chunks(chunk * channels).enumerate() {
            let time = 1_000_000 + (n * chunk) as u64 * 1_000_000 / rate as u64;
            c.push(block, time, |frame| {
                assert_eq!(frame.session, 123);
                assert_eq!(frame.seq, frames.len() as u64);
                frames.push(frame);
            });
            assert_eq!(
                capacity,
                (c.mono.capacity(), c.right.capacity(), c.output.capacity())
            );
        }
        frames
    }

    fn pcm(frames: &[Frame]) -> Vec<i16> {
        frames
            .iter()
            .flat_map(|f| {
                f.pcm
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(i16::from_le_bytes)
            })
            .collect()
    }

    #[test]
    fn native_rate_preserves_s16_and_timestamps() {
        let mut input: Vec<_> = (i16::MIN..=i16::MAX).collect();
        input.resize(input.len().next_multiple_of(SAMPLES), 0);
        let frames = collect(RATE, 1, &input, 73);
        assert_eq!(pcm(&frames), input);
        for f in &frames {
            assert!(f.captured_us.abs_diff(1_000_000 + f.seq * 10_000) <= 1);
        }
        let floats: Vec<_> = input.iter().map(|&x| x as f32 / 32768.).collect();
        assert_eq!(pcm(&collect(RATE, 1, &floats, 1327)), input);
        let wide: Vec<_> = input.iter().map(|&x| i32::from(x) << 16).collect();
        assert_eq!(pcm(&collect(RATE, 1, &wide, 113)), input);
        let packed: Vec<_> = wide
            .iter()
            .map(|x| cpal::I24::new(x >> 8).unwrap())
            .collect();
        assert_eq!(pcm(&collect(RATE, 1, &packed, 293)), input);
    }

    #[test]
    fn filter_delay_matches_impulse_position() {
        for rate in [
            8_000, 11_025, 16_000, 22_050, 44_100, 48_000, 96_000, 192_000,
        ] {
            let mut data = vec![0.0f32; rate / 10];
            data[rate / 25] = 0.75; // An impulse exactly 40 ms into the stream.
            let frames = collect(rate as u32, 1, &data, 117);
            let samples = pcm(&frames);
            let (peak, _) = samples
                .iter()
                .enumerate()
                .max_by_key(|(_, x)| x.unsigned_abs())
                .unwrap();
            let stamp = frames[peak / SAMPLES].captured_us
                + (peak % SAMPLES) as u64 * 1_000_000 / u64::from(RATE);
            assert!(
                stamp.abs_diff(1_040_000) <= 23,
                "rate={rate}, stamp={stamp}"
            );
        }
    }

    #[test]
    fn downmix_keeps_level_and_polarity_at_thresholds() {
        let mut input = Vec::new();
        for left in [0f32, 0.004, 0.006, 0.004, -0.5, -0.42, -0.5] {
            input.extend([left, 0.5].repeat(SAMPLES));
        }
        let result = pcm(&collect(RATE, 2, &input, 113));
        assert!(result.iter().all(|&sample| sample == 16384));
    }

    #[test]
    fn stereo_cancellation_empty_channels_and_invalid_floats() {
        for pair in [
            [0.5f32, 0.5],
            [0.5, -0.5],
            [0., 0.5],
            [0.5, 0.],
            [0.001, 0.5],
            [0.5, -0.001],
            [0.5, -0.49],
            [0.5, f32::NAN],
        ] {
            let samples = pcm(&collect(RATE, 2, &pair.repeat(SAMPLES), 37));
            assert_eq!(samples, vec![16384; SAMPLES]);
        }
        let signal = [0.5f32, 0.5].repeat(SAMPLES);
        let mut changing = signal.clone();
        changing.extend([0.5, -0.5].repeat(SAMPLES * 2));
        let out = pcm(&collect(RATE, 2, &changing, 101));
        assert!(
            out[SAMPLES..SAMPLES * 2]
                .windows(2)
                .all(|p| p[0].abs_diff(p[1]) <= 36)
        );
        assert_eq!(&out[SAMPLES * 2..], &[16384; SAMPLES]);
        let clipped = pcm(&collect(
            RATE,
            1,
            &[2.0f32, -2., f32::INFINITY, f32::NAN].repeat(SAMPLES / 4),
            480,
        ));
        assert_eq!(&clipped[..4], &[i16::MAX, i16::MIN, 0, 0]);
    }

    fn sine(rate: u32, hz: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (0.5 * (std::f64::consts::TAU * i as f64 * hz / rate as f64).sin()) as f32)
            .collect()
    }

    #[test]
    fn fractional_callback_cadence_never_batches_two_packets() {
        for rate in [11_025, 22_050, 47_999] {
            for round_up in [false, true] {
                let mut c = Converter::new(rate, 1, 7).unwrap();
                let samples = sine(rate, 997., rate as usize);
                let mut start = 0;
                for n in 1..=FPS {
                    let end = if round_up {
                        (n * rate).div_ceil(FPS)
                    } else {
                        n * rate / FPS
                    } as usize;
                    let mut count = 0;
                    c.push(&samples[start..end], 0, |_| count += 1);
                    assert_eq!(count, 1, "rate={rate} round_up={round_up} callback={n}");
                    start = end;
                }
            }
        }
    }

    #[test]
    fn conversion_is_invariant_to_callback_boundaries() {
        for rate in [
            8_000u32, 11_025, 16_000, 22_050, 44_100, 47_999, 48_000, 88_200, 96_000, 192_000,
        ] {
            let n = rate.div_ceil(10) as usize;
            let data = sine(rate, 997., n);
            let a = collect(rate, 1, &data, 17);
            let b = collect(rate, 1, &data, n);
            assert_eq!(a.len(), 10, "rate={rate}");
            assert_eq!(pcm(&a), pcm(&b), "rate={rate}");
            let delay = PolyphaseResampler::new(rate, RATE)
                .unwrap()
                .latency_samples() as u64;
            let delay_us = (delay + edge_samples(rate) as u64) * 1_000_000 / u64::from(RATE);
            assert!(delay_us <= if rate >= 44_100 { 2_500 } else { 14_000 });
            for (i, (a, b)) in a.iter().zip(&b).enumerate() {
                assert!(a.captured_us.abs_diff(b.captured_us) <= 1);
                let expected = 1_000_000 + 10_000 * i as u64 - delay_us;
                // Less than one 48 kHz sample plus integer clock rounding.
                assert!(a.captured_us.abs_diff(expected) <= 23, "rate={rate}");
            }
        }
    }

    #[test]
    fn passband_and_alias_rejection() {
        for (rate, hz) in [
            (16_000, 6_000.),
            (44_100, 10_000.),
            (44_100, 20_000.),
            (96_000, 18_000.),
            (96_000, 25_500.),
            (96_000, 30_000.),
            (192_000, 60_000.),
        ] {
            let input = sine(rate, hz, rate as usize / 10);
            let out = pcm(&collect(rate, 1, &input, 79));
            let body = &out[SAMPLES * 2..];
            let power = body.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / body.len() as f64;
            let relative = 10. * (power / (16384f64.powi(2) / 2.)).log10();
            eprintln!("rate={rate} input_hz={hz} output_relative_db={relative:.5}");
            if hz > 24_000. {
                assert!(relative < -80.);
            } else {
                assert!(relative.abs() < 0.01);
                // An integer number of periods fits this window. Check the
                // residual as well as the RMS so an image can't pass as signal.
                let (mut re, mut im) = (0., 0.);
                for (i, &sample) in body.iter().enumerate() {
                    let angle = std::f64::consts::TAU * hz * i as f64 / f64::from(RATE);
                    re += f64::from(sample) * angle.cos();
                    im += f64::from(sample) * angle.sin();
                }
                let fundamental = 2. * (re * re + im * im) / (body.len() as f64).powi(2);
                let residual = ((power - fundamental) / power).max(0.);
                assert!(residual < 1e-8, "rate={rate}, hz={hz}, residual={residual}");
            }
        }
    }
}
