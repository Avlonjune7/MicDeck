use micdeck_core::Frame;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub const PERIOD: Duration = Duration::from_millis(10);

#[derive(Default, Debug)]
pub struct Stats {
    pub received: u64,
    pub played: u64,
    pub missing: u64,
    pub tail: u8,
    pub rejected: u64,
    pub skipped: u64,
    pub peak_frames: usize,
}

/// One instance per Start. Only the first playout deadline uses arrival time.
/// Subsequent frames use the local clock, independent of sender wall-clock skew.
pub struct Jitter {
    pub stats: Stats,
    session: u64,
    delay: u32,
    queue: BTreeMap<u64, (Frame, Instant)>,
    next: u64,
    due: Option<Instant>,
    playing: bool,
}

impl Jitter {
    pub fn new(session: u64, delay_ms: u32) -> Self {
        Self {
            session,
            delay: delay_ms / 10,
            queue: BTreeMap::new(),
            next: 0,
            due: None,
            playing: false,
            stats: Stats::default(),
        }
    }

    pub fn push(&mut self, frame: Frame, now: Instant) {
        let seq = frame.seq;
        let delay = u64::from(self.delay);
        if frame.session != self.session
            || seq == u64::MAX
            || seq < self.next
            || self.queue.contains_key(&seq)
        {
            self.stats.rejected += 1;
            return;
        }
        if self.due.is_none() {
            self.due = Some(now + PERIOD * self.delay);
        }
        // Bound drift and recover from bursts without replaying a long backlog.
        if seq - self.next > delay + 2 {
            let resume = seq - delay;
            self.stats.skipped = self.stats.skipped.saturating_add(resume - self.next);
            self.next = resume;
            self.queue.retain(|&n, _| n >= resume);
        }
        self.queue.insert(seq, (frame, now));
        self.stats.received += 1;
        self.stats.peak_frames = self.stats.peak_frames.max(self.queue.len());
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.due
    }

    pub fn waiting(&self) -> bool {
        self.playing && !self.queue.contains_key(&self.next)
    }

    pub fn discard(&mut self) {
        if let Some((&last, _)) = self.queue.last_key_value() {
            self.next = last + 1;
        }
        self.queue.clear();
        self.due = None;
        self.playing = false;
        self.stats.tail = 0;
    }

    pub fn tick(&mut self, now: Instant) -> Option<(Frame, Instant)> {
        if now < self.due? {
            return None;
        }
        if !self.playing {
            // After a gap, start at the earliest reordered packet still available.
            self.next = *self.queue.first_key_value()?.0;
            self.playing = true;
        }
        let frame = self.queue.remove(&self.next);
        self.next = self.next.saturating_add(1);
        // Count a gap only once audio resumes or a later packet proves
        // it. Draining a complete stream before Mute is not packet loss.
        if frame.is_some() || !self.queue.is_empty() {
            self.stats.missing += u64::from(self.stats.tail) + u64::from(frame.is_none());
            self.stats.tail = 0;
            self.stats.played += u64::from(frame.is_some());
        } else {
            self.stats.tail += 1;
            if self.stats.tail >= 2 {
                self.due = None;
                self.playing = false;
            }
        }
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(seq: u64) -> Frame {
        Frame {
            session: 7,
            seq,
            captured_us: 0,
            pcm: [1; 960],
        }
    }

    #[test]
    fn delay_reordering_and_loss() {
        for ms in [10, 20] {
            let mut b = Jitter::new(7, ms);
            let now = Instant::now();
            let due = now + PERIOD * (ms / 10);
            b.push(packet(1), now);
            b.push(packet(0), now);
            b.push(packet(1), now);
            assert!(b.tick(due - Duration::from_micros(1)).is_none());
            assert_eq!(b.tick(due).unwrap().0.seq, 0);
            b.push(packet(3), due);
            assert_eq!(b.tick(due + PERIOD).unwrap().0.seq, 1);
            assert!(b.tick(due + PERIOD * 2).is_none());
            b.push(packet(2), due + PERIOD * 2);
            assert_eq!(b.tick(due + PERIOD * 3).unwrap().0.seq, 3);
            assert_eq!(b.stats.rejected, 2);
            assert_eq!(b.stats.missing, 1);
        }
    }

    #[test]
    fn trailing_silence_is_only_a_gap_if_more_audio_follows() {
        let now = Instant::now();
        let mut b = Jitter::new(7, 10);
        b.push(packet(0), now);
        assert_eq!(b.tick(now + PERIOD).unwrap().0.seq, 0);
        assert!(b.tick(now + PERIOD * 2).is_none());
        assert_eq!(b.stats.missing, 0);
        b.push(packet(2), now + PERIOD * 2);
        assert_eq!(b.tick(now + PERIOD * 3).unwrap().0.seq, 2);
        assert_eq!(b.stats.missing, 1);
        assert!(b.tick(now + PERIOD * 4).is_none());
        assert!(b.tick(now + PERIOD * 5).is_none());
        assert_eq!(b.stats.missing, 1);
        assert_eq!(b.stats.tail, 2);
        assert_eq!(b.deadline(), None);
    }

    #[test]
    fn session_and_sequence_boundaries() {
        let now = Instant::now();
        let mut b = Jitter::new(8, 20);
        b.push(packet(0), now);
        b.push(
            Frame {
                session: 8,
                ..packet(u64::MAX)
            },
            now,
        );
        assert_eq!(b.stats.rejected, 2);
        assert!(b.tick(now + PERIOD * 2).is_none());
    }

    #[test]
    fn drift_and_recovery_are_bounded() {
        let start = Instant::now();
        for micros in [9900, 10100] {
            let mut b = Jitter::new(7, 20);
            let mut seq = 0;
            let mut last = None;
            for i in 0..5000 {
                let now = start + PERIOD * i;
                while seq * micros <= u64::from(i) * 10000 {
                    b.push(packet(seq), now);
                    seq += 1;
                }
                if let Some((frame, _)) = b.tick(now) {
                    assert!(last.is_none_or(|n| n < frame.seq));
                    last = Some(frame.seq);
                }
            }
            assert!(b.stats.peak_frames <= 5);
            assert!(b.stats.played > 4800, "{:?}", b.stats);
            assert!(seq - last.unwrap() <= 6);
        }
    }

    #[test]
    fn long_gap_rebuffers_and_discards_old_packets() {
        let mut b = Jitter::new(7, 10);
        let now = Instant::now();
        b.push(packet(0), now);
        assert_eq!(b.tick(now + PERIOD).unwrap().0.seq, 0);
        assert!(b.tick(now + PERIOD * 2).is_none());
        assert!(b.tick(now + PERIOD * 3).is_none());
        b.push(packet(1), now + PERIOD * 4);
        b.push(packet(200), now + PERIOD * 4);
        assert!(b.tick(now + PERIOD * 4).is_none());
        assert_eq!(b.tick(now + PERIOD * 5).unwrap().0.seq, 200);
        assert_eq!(b.stats.rejected, 1);
    }
}
