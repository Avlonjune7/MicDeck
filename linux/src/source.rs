use anyhow::{Context, Result, ensure};
use micdeck_core::RATE;
use rustix::{
    io::{Errno, ioctl_fionbio, ioctl_fionread},
    pipe::{SpliceFlags, splice},
};
use std::{
    fs::File,
    io::{PipeReader, PipeWriter, Write, pipe},
    process::{Child, Command},
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

// All sizes count mono samples. Between reads, stay three polls ahead
// of demand. Actual consumption anchors every new cycle, even when the
// graph changes quantum. Never accumulate more than 26.7 ms in the pipe.
pub const POLL: Duration = Duration::from_millis(2);
pub const POLL_SAMPLES: usize = (POLL.as_millis() * RATE as u128 / 1000) as usize;
const MIN_FILL: usize = POLL_SAMPLES * 3;
const MAX_FILL: usize = 1_280;
const STALL: Duration = Duration::from_millis(48);

// Older pw-cat reads raw stdin for "-" implicitly. Newer versions need
// --raw to keep stdin out of the sound file decoder.
async fn supports_raw(pw_cat: &mut tokio::process::Command) -> Result<bool> {
    let help = timeout(
        Duration::from_secs(2),
        pw_cat
            .arg("--help")
            .env("LC_ALL", "C")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("pw-cat --help timed out")?
    .context("run pw-cat --help")?;
    ensure!(
        help.status.success(),
        "pw-cat --help failed: {}",
        help.status
    );
    Ok([help.stdout, help.stderr].iter().any(|text| {
        text.split(|b| b.is_ascii_whitespace() || *b == b',')
            .any(|token| token == b"--raw")
    }))
}

async fn registered() -> Result<bool> {
    let out = tokio::process::Command::new("pactl")
        .args(["list", "short", "sources"])
        .kill_on_drop(true)
        .output()
        .await
        .context("run pactl")?;
    ensure!(
        out.status.success(),
        "list sources: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?
        .lines()
        .any(|s| s.split_whitespace().nth(1) == Some("MicDeck")))
}

pub async fn wait_ready() -> Result<()> {
    timeout(Duration::from_secs(3), async {
        while !registered().await? {
            sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("MicDeck not registered")?
}

pub struct Source {
    child: Child,
    fifo: Fifo,
}

impl Source {
    pub async fn open() -> Result<Self> {
        ensure!(
            !timeout(Duration::from_secs(3), registered()).await??,
            "MicDeck already exists"
        );
        let raw = supports_raw(&mut tokio::process::Command::new("pw-cat")).await?;
        let mut fifo = Fifo::new()?;
        fifo.silence(MAX_FILL)?;
        // --playback makes stdin the producer. --target=0 disables automatic links.
        // Audio/Source exposes only a microphone. Always process even with no
        // recorder so the next opener cannot hear a previous recorder's tail.
        let child = Command::new("stdbuf")
            .args(["-i0", "pw-cat", "--playback", "--target=0", "--media-category=Capture"])
            .args(raw.then_some("--raw"))
            .args(["--channels=1", "--channel-map=mono", "--format=s16",
                "--latency=256", &format!("--rate={RATE}"),
                "--properties=media.class=Audio/Source node.name=MicDeck node.description=MicDeck node.virtual=true priority.session=1 node.autoconnect=false node.always-process=true", "-"])
            .stdin(fifo.reader.try_clone()?)
            .spawn().context("start pw-cat with unbuffered stdin")?;
        Ok(Self { child, fifo })
    }

    pub fn clear(&mut self) -> Result<()> {
        self.fifo.silence(self.fifo.previous)
    }

    pub fn pump(
        &mut self,
        now: Instant,
        render: impl FnOnce(&mut [u8], bool) -> usize,
    ) -> Result<bool> {
        if let Some(status) = self.child.try_wait()? {
            anyhow::bail!("pw-cat exited: {status}");
        }
        self.fifo.pump(now, render)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// Both ends are private. A nonblocking splice drains only bytes pw-cat has
// not yet taken, without putting its own blocking stdin into nonblocking mode.
struct Fifo {
    reader: PipeReader,
    writer: PipeWriter,
    discard: File,
    // Occupancy after our last write, even if pw-cat has already read it.
    previous: usize,
    last_read: Instant,
    stalled: bool,
}

impl Fifo {
    fn new() -> Result<Self> {
        let (reader, writer) = pipe()?;
        ioctl_fionbio(&writer, true)?;
        Ok(Self {
            reader,
            writer,
            discard: File::options().write(true).open("/dev/null")?,
            previous: 0,
            last_read: Instant::now(),
            stalled: false,
        })
    }

    fn silence(&mut self, samples: usize) -> Result<()> {
        loop {
            match splice(
                &self.reader,
                None,
                &self.discard,
                None,
                MAX_FILL * 2,
                SpliceFlags::NONBLOCK,
            ) {
                Ok(0) | Err(Errno::AGAIN) => break,
                Ok(_) | Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        self.writer.write_all(&[0; MAX_FILL * 2][..samples * 2])?;
        self.previous = samples;
        Ok(())
    }

    fn pump(
        &mut self,
        now: Instant,
        render: impl FnOnce(&mut [u8], bool) -> usize,
    ) -> Result<bool> {
        let pending = ioctl_fionread(&self.reader)? as usize / 2;
        // A long scheduler pause can also leave old audio here even if
        // the reader consumed *some* data during the pause.
        if !self.stalled && now.duration_since(self.last_read) >= STALL {
            self.stalled = true;
            self.silence(MAX_FILL)?;
            return Ok(false);
        }
        if pending < self.previous {
            self.last_read = now;
            self.stalled = false;
        } else if self.stalled {
            return Ok(false);
        }

        // A large quantum is accumulated just in time, not an entire cycle
        // early. E.g. no read for 20 ms is normal at 1024/48000.
        let elapsed = now.duration_since(self.last_read);
        let fill = (MIN_FILL + (elapsed.as_secs_f64() * RATE as f64) as usize).min(MAX_FILL);
        self.previous = pending;
        if pending < fill {
            let mut pcm = [0; MAX_FILL * 2];
            let chunk = &mut pcm[..(fill - pending) * 2];
            let bytes = render(chunk, pending == 0);
            debug_assert!(bytes.is_multiple_of(2) && chunk.len() - bytes <= 2 * POLL_SAMPLES);
            // Each nonblocking write is below Linux PIPE_BUF and thus atomic.
            self.writer.write_all(&chunk[..bytes])?;
            self.previous += bytes / 2;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[tokio::test]
    async fn pw_cat_raw_option_and_probe_errors() -> Result<()> {
        async fn probe(script: &str) -> Result<bool> {
            supports_raw(tokio::process::Command::new("sh").args(["-c", script])).await
        }
        assert!(
            probe(r#"[ "$0" = --help ] && [ "$LC_ALL" = C ] && echo ' -a, --raw  RAW mode'"#)
                .await?
        );
        assert!(probe("echo --raw >&2").await?);
        assert!(!probe("echo ' --raw-data --playback --no-raw'").await?);
        assert!(
            probe("echo --raw; exit 1")
                .await
                .unwrap_err()
                .to_string()
                .contains("failed")
        );
        assert!(
            probe("exec sleep 5")
                .await
                .unwrap_err()
                .to_string()
                .contains("timed out")
        );
        Ok(())
    }

    #[test]
    fn changing_quantum_preserves_every_sample_in_the_pipe() -> Result<()> {
        let mut fifo = Fifo::new()?;
        let start = Instant::now();
        let (mut produced, mut consumed) = (0u16, 0u16);
        let mut poll = 0;
        let mut read = 0;
        for quantum in [128, 512, 1024, 256].into_iter().cycle().take(200) {
            read += quantum;
            while poll < read {
                let now = start + Duration::from_secs_f64(poll as f64 / RATE as f64);
                assert!(fifo.pump(now, |chunk, _| {
                    for dst in chunk.as_chunks_mut::<2>().0 {
                        dst.copy_from_slice(&produced.to_le_bytes());
                        produced = produced.wrapping_add(1);
                    }
                    chunk.len()
                })?);
                poll += POLL_SAMPLES;
            }
            let available = ioctl_fionread(&fifo.reader)? as usize / 2;
            assert!((quantum..=MAX_FILL).contains(&available));
            let mut pcm = vec![0; 2 * quantum];
            fifo.reader.read_exact(&mut pcm)?;
            for &sample in pcm.as_chunks::<2>().0 {
                assert_eq!(u16::from_le_bytes(sample), consumed);
                consumed = consumed.wrapping_add(1);
            }
        }
        Ok(())
    }

    #[test]
    fn long_scheduler_pause_discards_partially_consumed_audio() -> Result<()> {
        let mut fifo = Fifo::new()?;
        let now = fifo.last_read;
        assert!(fifo.pump(now, |out, _| {
            out.fill(7);
            out.len()
        })?);
        let mut first = [0; 128];
        fifo.reader.read_exact(&mut first)?;
        assert_eq!(first, [7; 128]);
        assert!(!fifo.pump(now + STALL, |_, _| panic!())?);
        let mut pending = [1; MAX_FILL * 2];
        fifo.reader.read_exact(&mut pending)?;
        assert_eq!(pending, [0; MAX_FILL * 2]);
        assert!(fifo.pump(now + STALL + POLL, |out, _| {
            out.fill(8);
            out.len()
        })?);
        Ok(())
    }

    #[test]
    fn stopped_graph_discards_audio_but_normal_slow_reads_do_not() -> Result<()> {
        let mut fifo = Fifo::new()?;
        fifo.silence(MAX_FILL)?;
        let mut buf = [0; 2048];
        let now = Instant::now();
        fifo.reader.read_exact(&mut buf)?;
        assert!(fifo.pump(now, |out, _| {
            out.fill(7);
            out.len()
        })?);
        for ms in [2, 10, 20, 40] {
            assert!(fifo.pump(now + Duration::from_millis(ms), |out, _| {
                out.fill(7);
                out.len()
            })?);
        }
        assert!(!fifo.pump(now + STALL, |_, _| panic!())?);
        fifo.reader.read_exact(&mut buf)?;
        assert_eq!(buf, [0; 2048]);
        assert!(fifo.pump(now + STALL + POLL, |out, _| {
            out.fill(8);
            out.len()
        })?);
        fifo.silence(MAX_FILL)?;
        let mut buf = [1; MIN_FILL * 2];
        fifo.reader.read_exact(&mut buf)?;
        assert_eq!(buf, [0; MIN_FILL * 2]);
        Ok(())
    }
}
