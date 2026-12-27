use crate::capture::now_us;
use anyhow::{Result, ensure};
use micdeck_core::{Control, Frame, client, control, hello};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use std::{net::SocketAddr, path::Path, time::Duration};
use tokio::time::{Instant, sleep, sleep_until, timeout};

pub struct Link {
    pub conn: Connection,
    tx: SendStream,
    rx: RecvStream,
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
            Ok(Self { conn, tx, rx })
        })
        .await?
    }

    pub async fn command(&mut self, c: Control) -> Result<()> {
        timeout(
            Duration::from_secs(1),
            control(&mut self.tx, &mut self.rx, c),
        )
        .await?
    }

    pub fn send(&self, frame: Frame) -> Result<()> {
        self.conn.send_datagram(frame.encode().into())?;
        Ok(())
    }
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
    for (i, pair) in pcm.chunks_exact_mut(2).enumerate() {
        let x = (12000.0 * (std::f64::consts::PI * i as f64 / 24.0).sin()).round() as i16;
        pair.copy_from_slice(&x.to_le_bytes());
    }
    let start = Instant::now();
    let mut late = Vec::new();
    let mut rtt = Vec::new();
    for seq in 0..seconds * 100 {
        let due = start + Duration::from_millis(seq * 10);
        sleep_until(due).await;
        late.push(due.elapsed().as_micros());
        rtt.push(link.conn.rtt().as_micros());
        link.send(Frame {
            session,
            seq,
            captured_us: now_us(),
            pcm,
        })?;
    }
    sleep(Duration::from_millis(45)).await;
    link.command(Control::Mute).await?;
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
