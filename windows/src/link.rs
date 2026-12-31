use crate::{capture::now_us, priority::AudioPriority};
use anyhow::{Result, ensure};
use micdeck_core::{Control, Frame, client, control, hello};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use std::{
    net::SocketAddr,
    path::Path,
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

// Mute discards queued audio immediately. Give only diagnostic signals time
// to reach the recorder after the final packet, even on a large graph quantum.
pub const DIAGNOSTIC_DRAIN: Duration = Duration::from_millis(180);

pub struct Link {
    pub conn: Connection,
    tx: SendStream,
    rx: RecvStream,
    priority: Option<AudioPriority>,
}

pub fn endpoint(dir: &Path, addr: SocketAddr) -> Result<Endpoint> {
    client(
        dir,
        if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        }
        .parse()?,
    )
}

impl Link {
    pub async fn connect(ep: &Endpoint, addr: SocketAddr) -> Result<Self> {
        timeout(Duration::from_secs(4), async {
            let conn = ep.connect(addr, "micdeck.local")?.await?;
            ensure!(
                conn.max_datagram_size().is_some_and(|n| n >= 984),
                "不支持音频数据报"
            );
            let (mut tx, mut rx) = conn.open_bi().await?;
            hello(&mut tx, &mut rx).await?;
            Ok(Self {
                conn,
                tx,
                rx,
                priority: None,
            })
        })
        .await?
    }

    pub async fn command(&mut self, c: Control) -> Result<()> {
        // Each link runs on a current-thread runtime. Release before waiting
        // for Mute/Bye, or on drop if the connection fails mid-stream.
        self.priority = None;
        timeout(
            Duration::from_secs(1),
            control(&mut self.tx, &mut self.rx, c),
        )
        .await??;
        if matches!(c, Control::Start(_)) {
            self.priority = AudioPriority::enter();
        }
        Ok(())
    }

    pub fn send(&self, frame: Frame) -> Result<()> {
        self.conn.send_datagram(frame.encode().into())?;
        Ok(())
    }
}

// Windows async timer granularity can exceed a 10 ms frame. Pace synthetic
// inputs on their own thread like WASAPI, leaving the QUIC runtime free.
pub fn diagnostic_clock(
    count: u64,
    ppm: i32,
    mut tick: impl FnMut(u64, u64, Duration) -> bool + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        let _priority = AudioPriority::enter();
        let base = Instant::now();
        for seq in 0..count {
            let due =
                base + Duration::from_nanos(seq * 10_000_000_000_000 / (1_000_000 + ppm) as u64);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            if !tick(seq, now_us(), due.elapsed()) {
                break;
            }
        }
    })
}

// Send a deterministic signal without touching the microphone. Measure actual timer jitter.
pub async fn tone(dir: &Path, addr: SocketAddr, seconds: u64, session: u64) -> Result<()> {
    ensure!(
        (1..=3600).contains(&seconds),
        "duration must be 1..3600 seconds"
    );
    let ep = endpoint(dir, addr)?;
    let mut link = Link::connect(&ep, addr).await?;
    println!("session={session} MicDeck/1 connected muted");
    sleep(Duration::from_millis(500)).await;
    link.command(Control::Start(session)).await?;
    let mut pcm = [0; 960];
    for (i, pair) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let x = (12000.0 * (std::f64::consts::PI * i as f64 / 24.0).sin()).round() as i16;
        *pair = x.to_le_bytes();
    }
    let count = seconds * 100;
    let mut late = Vec::with_capacity(count as usize);
    let mut rtt = Vec::with_capacity(count as usize);
    let (tx, mut ticks) = tokio::sync::mpsc::channel(3);
    let clock = diagnostic_clock(count, 0, move |seq, stamp, lag| {
        tx.try_send((seq, stamp, lag)).is_ok()
    });
    while let Some((seq, captured_us, lag)) = ticks.recv().await {
        late.push(lag.as_micros());
        rtt.push(link.conn.rtt().as_micros());
        link.send(Frame {
            session,
            seq,
            captured_us,
            pcm,
        })?;
    }
    clock.await?;
    sleep(DIAGNOSTIC_DRAIN).await;
    link.command(Control::Mute).await?;
    ensure!(late.len() == count as usize, "测试音发送队列积压");
    let stats = link.conn.stats();
    late.sort_unstable();
    rtt.sort_unstable();
    let n = late.len();
    println!(
        "session={session} muted sent={n} tick_late_us_p50={} p95={} max={} quic_rtt_us_p50={} p95={} quic_lost={}",
        late[n / 2],
        late[n * 95 / 100],
        late[n - 1],
        rtt[n / 2],
        rtt[n * 95 / 100],
        stats.path.lost_packets
    );
    sleep(Duration::from_millis(900)).await;
    link.command(Control::Bye).await?;
    link.conn.close(0u32.into(), b"bye");
    ep.wait_idle().await;
    Ok(())
}
