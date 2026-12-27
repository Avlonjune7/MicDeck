use anyhow::{Context, Result, ensure};
use micdeck_core::{RATE, SAMPLES};
use rustix::{
    io::{Errno, ioctl_fionbio, ioctl_fionread},
    pipe::{SpliceFlags, splice},
};
use std::{
    fs::File,
    io::{PipeReader, PipeWriter, Write, pipe},
    process::{Child, Command},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const SIZE: usize = SAMPLES * 2;
const ZERO: [u8; SIZE] = [0; SIZE];

// pw-cat calls fread in the graph callback. Keep about two small graph
// quanta in reserve for the asynchronous 10 ms writer, never a full backlog.
const RESERVE: usize = 640;
const LIMIT: usize = SIZE + SIZE / 2;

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
        fifo.clear()?;
        // --playback makes stdin the producer. --target=0 disables automatic links.
        // Audio/Source exposes only a microphone. Always process even with no
        // recorder so the next opener cannot hear a previous recorder's tail.
        let child = Command::new("stdbuf")
            .args(["-i0", "pw-cat", "--playback", "--target=0", "--media-category=Capture"])
            .args(raw.then_some("--raw"))
            .args(["--channels=1", "--channel-map=mono", "--format=s16",
                "--latency=128", &format!("--rate={RATE}"),
                "--properties=media.class=Audio/Source node.name=MicDeck node.description=MicDeck node.virtual=true priority.session=1 node.autoconnect=false node.always-process=true", "-"])
            .stdin(fifo.reader.try_clone()?)
            .spawn().context("start pw-cat with unbuffered stdin")?;
        Ok(Self { child, fifo })
    }

    pub fn clear(&mut self) -> Result<()> {
        self.fifo.clear()
    }

    pub fn output(&mut self, pcm: Option<&[u8; SIZE]>) -> Result<bool> {
        if let Some(status) = self.child.try_wait()? {
            anyhow::bail!("pw-cat exited: {status}");
        }
        self.fifo.output(pcm.unwrap_or(&ZERO))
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
    previous: usize,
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
        })
    }

    fn clear(&mut self) -> Result<()> {
        loop {
            match splice(
                &self.reader,
                None,
                &self.discard,
                None,
                SIZE * 3,
                SpliceFlags::NONBLOCK,
            ) {
                Ok(0) | Err(Errno::AGAIN) => break,
                Ok(_) | Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        self.writer.write_all(&ZERO)?;
        self.previous = SIZE;
        Ok(())
    }

    fn output(&mut self, pcm: &[u8; SIZE]) -> Result<bool> {
        let mut pending = ioctl_fionread(&self.reader)? as usize;
        if pending > LIMIT || pending == self.previous && pending != 0 {
            // Stopped graph or excess clock drift. Discard old audio immediately.
            self.clear()?;
            return Ok(false);
        }
        if pending == 0 {
            self.writer.write_all(&ZERO[..RESERVE])?;
            pending = RESERVE;
        }
        self.writer.write_all(pcm)?;
        self.previous = pending + SIZE;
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
    fn stalled_graph_retains_only_silence_and_mute_replaces_queued_audio() -> Result<()> {
        let mut fifo = Fifo::new()?;
        fifo.clear()?;
        let mut buf = [1; SIZE];
        for _ in 0..100 {
            assert!(!fifo.output(&[9; SIZE])?);
        }
        assert_eq!(ioctl_fionread(&fifo.reader)?, SIZE as u64);
        fifo.reader.read_exact(&mut buf)?;
        assert_eq!(buf, ZERO);
        assert!(fifo.output(&[7; SIZE])?);
        fifo.reader.read_exact(&mut buf[..RESERVE])?;
        fifo.reader.read_exact(&mut buf)?;
        assert_eq!(buf, [7; SIZE]);
        assert!(fifo.output(&[8; SIZE])?);
        assert!(!fifo.output(&[9; SIZE])?);
        fifo.reader.read_exact(&mut buf)?;
        assert_eq!(buf, ZERO);
        assert!(fifo.output(&[6; SIZE])?);
        fifo.clear()?;
        fifo.reader.read_exact(&mut buf)?;
        assert_eq!(buf, ZERO);
        assert_eq!(ioctl_fionread(&fifo.reader)?, 0);
        Ok(())
    }
}
