use crate::{
    jitter::{Jitter, PERIOD},
    source::{self, Source},
};
use anyhow::{Context, Result, bail, ensure};
use micdeck_core::{self as core, Control, Frame};
use quinn::{Connection, Endpoint, Incoming};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    cell::RefCell,
    env,
    net::SocketAddr,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    signal::unix::{SignalKind, signal},
    time::{self, MissedTickBehavior, timeout},
};

const HANDSHAKE: Duration = Duration::from_secs(5);

#[tokio::main(flavor = "current_thread")]
pub async fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, dir] if cmd == "init" => core::init_identity(Path::new(dir)),
        // Private installer operation. No replacing a concurrent pairing and no
        // copy fallback if the destination is on another filesystem.
        [cmd, staged, dest] if cmd == "install-identity" => {
            renameat_with(CWD, staged, CWD, dest, RenameFlags::NOREPLACE)
                .context("install new identity")
        }
        [cmd, dir, addr, extra @ ..] if cmd == "serve" && extra.len() <= 1 => {
            let delay = extra.first().map_or(Ok(20), |s| s.parse::<u32>())?;
            ensure!(matches!(delay, 10 | 20), "delay must be 10 or 20 ms");
            serve(Path::new(dir), addr.parse()?, delay).await
        }
        _ => bail!("usage: micdeck-linux init <dir> | serve <dir> <ip:port> [20|10]"),
    }
}

async fn serve(dir: &Path, addr: SocketAddr, delay: u32) -> Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let ep = core::server(dir, addr)?;
    let output = RefCell::new(Output {
        source: Source::open().await?,
        stream: None,
    });
    // Both futures run on this one task. Neither holds a borrow across an await.
    // Keep feeding the audio graph through idle, handshakes and control writes.
    let mut clock = time::interval(PERIOD);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let network = listen(&ep, &output, delay);
    tokio::pin!(network);
    loop {
        tokio::select! {
            biased;
            _ = term.recv() => break,
            _ = interrupt.recv() => break,
            _ = hangup.recv() => break,
            _ = clock.tick() => output.borrow_mut().tick()?,
            result = &mut network => return result,
        }
    }
    output.borrow_mut().mute()?;
    ep.close(0u32.into(), b"shutdown");
    Ok(())
}

async fn listen(ep: &Endpoint, output: &RefCell<Output>, delay: u32) -> Result<()> {
    source::wait_ready().await?;
    eprintln!(
        "MicDeck ready addr={} jitter_ms={delay} muted",
        ep.local_addr()?
    );
    while let Some(incoming) = ep.accept().await {
        let result = {
            let client = receive(incoming, output, delay);
            tokio::pin!(client);
            loop {
                tokio::select! {
                    result = &mut client => break result,
                    extra = ep.accept() => match extra {
                        Some(extra) => extra.refuse(),
                        None => return Ok(()),
                    }
                }
            }
        };
        output.borrow_mut().mute()?;
        match result {
            Ok(()) => eprintln!("disconnected muted"),
            Err(e) => eprintln!("disconnected muted: {e:#}"),
        }
    }
    Ok(())
}

async fn receive(incoming: Incoming, output: &RefCell<Output>, delay: u32) -> Result<()> {
    let (conn, mut tx, mut rx) = timeout(HANDSHAKE, async {
        let conn = incoming.await?;
        let (mut tx, mut rx) = conn.accept_bi().await?;
        core::accept_hello(&mut tx, &mut rx).await?;
        Ok::<_, anyhow::Error>((conn, tx, rx))
    })
    .await
    .context("handshake timed out")??;
    eprintln!("connected peer={} muted", conn.remote_address());
    loop {
        // read_control can consume only part of a Start. Pin it across audio events.
        let command = core::read_control(&mut rx);
        tokio::pin!(command);
        let control = loop {
            tokio::select! {
                biased;
                cmd = &mut command => break cmd?,
                data = conn.read_datagram() => {
                    let bytes = data?;
                    if let Some(s) = &mut output.borrow_mut().stream {
                        s.push(&bytes);
                    }
                }
            }
        };
        output.borrow_mut().mute()?;
        if let Control::Start(id) = control {
            output.borrow_mut().stream = Some(Playback::new(id, delay, conn.clone()));
        }
        eprintln!("control={control:?}");
        timeout(Duration::from_secs(1), core::ack(&mut tx)).await??;
        if control == Control::Bye {
            tx.finish()?;
            let _ = timeout(Duration::from_secs(1), tx.stopped()).await;
            return Ok(());
        }
    }
}

struct Output {
    source: Source,
    stream: Option<Playback>,
}

impl Output {
    fn mute(&mut self) -> Result<()> {
        self.source.clear()?;
        if let Some(s) = self.stream.take() {
            s.report();
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<()> {
        let now = Instant::now();
        let Some(s) = &mut self.stream else {
            self.source.output(None)?;
            return Ok(());
        };
        let frame = s.buffer.tick(now);
        if self.source.output(frame.as_ref().map(|f| &f.pcm))? {
            if let Some(f) = frame {
                s.written += 1;
                let wall = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros();
                s.last_age_us = wall as i128 - i128::from(f.captured_us);
            }
        } else {
            s.resets += 1;
        }
        if let Some(last) = s.last_report
            && now.duration_since(last) >= Duration::from_secs(1)
        {
            s.report();
            s.last_report = Some(now);
        }
        Ok(())
    }
}

struct Playback {
    conn: Connection,
    buffer: Jitter,
    written: u64,
    resets: u64,
    malformed: u64,
    last_age_us: i128,
    last_report: Option<Instant>,
}

impl Playback {
    fn new(id: u64, delay: u32, conn: Connection) -> Self {
        Self {
            conn,
            buffer: Jitter::new(id, delay),
            written: 0,
            resets: 0,
            malformed: 0,
            last_age_us: 0,
            last_report: env::var("MICDECK_STATS")
                .is_ok_and(|s| s == "1")
                .then(Instant::now),
        }
    }

    fn push(&mut self, data: &[u8]) {
        if let Some(frame) = Frame::decode(data) {
            self.buffer.push(frame, Instant::now());
        } else {
            self.malformed += 1;
        }
    }

    fn report(&self) {
        eprintln!(
            "{:?} written={} pipe_resets={} malformed={} rtt_us={} last_wall_age_us={}",
            self.buffer.stats,
            self.written,
            self.resets,
            self.malformed,
            self.conn.rtt().as_micros(),
            self.last_age_us
        );
    }
}
