//! Bridge independently clocked 10 ms datagrams and PipeWire sample reads.
use crate::{
    jitter::Jitter,
    rate::{MAX_SAMPLES, Rate},
};
use micdeck_core::{RATE, SAMPLES};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FRAME_BYTES: usize = 2 * SAMPLES;

pub struct Playout {
    pub buffer: Jitter,
    pub written: u64,
    frame: bool,
    pub resets: u64,
    pub last_age_us: i128,
    pub adjusted: i64,
    pub peak_ppm: u32,
    pub resampled: u64,
    pub recovered: u64,
    retrying: bool,
    rate: Rate,
    pcm: [u8; MAX_SAMPLES * 2],
    len: usize,
    delay: u32,
    offset: usize,
    active: bool,
}

impl Playout {
    pub fn new(id: u64, delay: u32) -> Self {
        Self {
            buffer: Jitter::new(id, delay),
            written: 0,
            frame: false,
            resets: 0,
            last_age_us: 0,
            adjusted: 0,
            peak_ppm: 0,
            resampled: 0,
            recovered: 0,
            retrying: false,
            rate: Rate::new(delay),
            pcm: [0; MAX_SAMPLES * 2],
            len: 0,
            delay,
            offset: 0,
            active: false,
        }
    }

    pub fn ppm(&self) -> i32 {
        self.rate.ppm
    }

    pub fn discard(&mut self) {
        if self.active {
            self.resets += 1;
            self.rate = Rate::new(self.delay);
        }
        self.active = false;
        self.retrying = false;
        self.buffer.discard();
        self.offset = self.len;
    }

    // Only start after pre-roll. From then on consume exactly what pw-cat
    // requests. A quantum may straddle several datagrams, or just part of one.
    pub fn render(&mut self, now: Instant, mut out: &mut [u8], spare: usize) -> usize {
        let bytes = out.len();
        self.active = true;
        while !out.is_empty() {
            if self.offset == self.len {
                let Some(due) = self.buffer.deadline() else {
                    return bytes;
                };
                let at = now - Duration::from_secs_f64((out.len() / 2) as f64 / RATE as f64);
                if at < due {
                    let silence =
                        (due.duration_since(at).as_secs_f64() * RATE as f64).ceil() as usize;
                    if silence * 2 >= out.len() {
                        return bytes;
                    }
                    out = &mut out[silence * 2..];
                    continue;
                }
                // A packet may be ready on the very next poll. If the pipe
                // already covers that time, leave the last part unwritten
                // once. The next refill catches up without shifting audio.
                if !self.retrying && out.len() / 2 <= spare && self.buffer.waiting() {
                    self.retrying = true;
                    return bytes - out.len();
                }
                if let Some((frame, arrival)) = self.buffer.tick(at) {
                    self.recovered += u64::from(self.retrying);
                    self.rate.observe(at.saturating_duration_since(arrival));
                    self.peak_ppm = self.peak_ppm.max(self.rate.ppm.unsigned_abs());
                    self.resampled += u64::from(!self.rate.locked());
                    self.len = self.rate.convert(&frame.pcm, &mut self.pcm);
                    self.adjusted += (self.len / 2) as i64 - SAMPLES as i64;
                    self.frame = true;
                    self.last_age_us = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_micros() as i128
                        - i128::from(frame.captured_us);
                } else {
                    self.frame = false;
                    self.len = self.rate.convert(&[0; FRAME_BYTES], &mut self.pcm);
                    if self.buffer.deadline().is_none() {
                        self.rate = Rate::new(self.delay);
                    }
                }
                self.retrying = false;
                self.offset = 0;
            }
            let n = out.len().min(self.len - self.offset);
            out[..n].copy_from_slice(&self.pcm[self.offset..self.offset + n]);
            self.offset += n;
            if self.frame && self.offset == self.len {
                self.written += 1;
            }
            out = &mut out[n..];
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use micdeck_core::Frame;

    fn packet(seq: u64) -> Frame {
        let mut pcm = [0; FRAME_BYTES];
        for (i, sample) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            sample.copy_from_slice(
                &(((seq as usize * SAMPLES + i) % 30000 + 1) as i16).to_le_bytes(),
            );
        }
        Frame {
            session: 1,
            seq,
            captured_us: 0,
            pcm,
        }
    }

    #[test]
    fn exact_pcm_across_quantum_changes_and_end_of_stream() {
        let start = Instant::now();
        for delay in [10, 20] {
            let mut audio = Playout::new(1, delay);
            let mut expected = Vec::new();
            let mut actual = Vec::new();
            let mut seq = 0;
            for n in [128, 512, 1024, 256, 73, 121].into_iter().cycle().take(200) {
                let elapsed = Duration::from_secs_f64(
                    actual.len() as f64 / (RATE * 2) as f64 + n as f64 / RATE as f64,
                );
                while seq < 120 && Duration::from_millis(seq * 10) <= elapsed {
                    let f = packet(seq);
                    expected.extend_from_slice(&f.pcm);
                    audio
                        .buffer
                        .push(f, start + Duration::from_millis(seq * 10));
                    seq += 1;
                }
                let mut bytes = vec![0; 2 * n];
                audio.render(start + elapsed, &mut bytes, 0);
                actual.extend_from_slice(&bytes);
            }
            let first = actual.iter().position(|b| *b != 0).unwrap();
            assert_eq!(seq, 120);
            assert!(actual[first..].starts_with(&expected));
            assert!(actual[first + expected.len()..].iter().all(|&v| v == 0));
            assert_eq!(audio.written, seq);
            assert_eq!(audio.buffer.stats.missing, 0);
            assert_eq!(audio.adjusted, 0);
        }
    }

    #[test]
    fn three_packets_per_capture_callback_do_not_change_rate() {
        let start = Instant::now();
        for delay in [10, 20] {
            let mut audio = Playout::new(1, delay);
            for ms in (0u64..6120).step_by(2) {
                let now = start + Duration::from_millis(ms);
                if ms < 6000 && ms.is_multiple_of(30) {
                    for offset in 0..3 {
                        audio.buffer.push(packet(ms / 10 + offset), now);
                    }
                }
                audio.render(now, &mut [0; 192], 0);
            }
            assert_eq!(audio.resampled, 0);
            assert_eq!(audio.written, 600);
            assert_eq!(audio.buffer.stats.skipped, 0);
            assert_eq!(audio.buffer.stats.missing, 0);
        }
    }

    #[test]
    fn late_packet_uses_spare_pipe_time_only_once() {
        let start = Instant::now();
        let mut audio = Playout::new(1, 10);
        audio.buffer.push(packet(0), start);
        let at = |ms| start + Duration::from_millis(ms);
        let mut bytes = [0; 1056];
        assert_eq!(audio.render(at(21), &mut bytes, 96), 960);
        audio.buffer.push(packet(1), at(22));
        assert_eq!(audio.render(at(31), &mut bytes, 96), 960);
        assert_eq!(audio.recovered, 1);
        assert_eq!(audio.written, 2);
        assert_eq!(&bytes[..48], &packet(0).pcm[912..]);
        assert_eq!(&bytes[48..960], &packet(1).pcm[..912]);
        assert_eq!(audio.render(at(32), &mut [0; 192], 96), 192);
        assert_eq!(audio.buffer.stats.tail, 1);
    }

    #[test]
    fn stall_drops_partial_frame_and_filter_history() {
        let start = Instant::now();
        let mut audio = Playout::new(1, 10);
        audio.buffer.push(packet(0), start);
        audio.buffer.push(packet(1), start);
        let mut partial = [0; 256];
        audio.render(start + Duration::from_millis(15), &mut partial, 0);
        assert!(partial.iter().any(|&v| v != 0));
        audio.discard();
        audio
            .buffer
            .push(packet(1), start + Duration::from_millis(50));
        let mut buf = [0; 2048];
        audio.render(start + Duration::from_millis(100), &mut buf, 0);
        assert_eq!(buf, [0; 2048]);
        assert_eq!(audio.resets, 1);
    }
}
