#![cfg(target_os = "linux")]
//! cargo test -p micdeck-linux --test live -- --ignored --nocapture
//! Uses the local Pulse server, a disposable identity pair and loopback only.
//! MICDECK_TEST_EXACT=1 also checks every sample on a clock-locked 48 kHz graph.
use anyhow::{Context, Result, ensure};
use micdeck_core::{Control, Frame, client, control, hello};
use quinn::Connection;
use std::{
    env, fs,
    io::{BufRead, BufReader},
    net::SocketAddr,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncReadExt,
    time::{interval, sleep, timeout},
};

const BIN: &str = env!("CARGO_BIN_EXE_micdeck-linux");

struct Fixture {
    dir: PathBuf,
    server: Option<Child>,
}

impl Fixture {
    fn stop(&mut self) -> Result<()> {
        if let Some(mut child) = self.server.take() {
            if child.try_wait()?.is_none() {
                Command::new("kill")
                    .arg("-TERM")
                    .arg(child.id().to_string())
                    .status()?;
            }
            ensure!(child.wait()?.success(), "server failed");
        }
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.stop();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn pactl(args: &[&str]) -> Result<String> {
    let out = Command::new("pactl").args(args).output()?;
    ensure!(out.status.success(), "pactl {args:?}");
    Ok(String::from_utf8(out.stdout)?)
}

fn routes() -> Result<[String; 4]> {
    Ok([
        pactl(&["get-default-source"])?,
        pactl(&["get-default-sink"])?,
        pactl(&["list", "short", "sinks"])?,
        pactl(&["list", "short", "sink-inputs"])?,
    ])
}

fn present() -> Result<bool> {
    Ok(pactl(&["list", "short", "sources"])?
        .lines()
        .any(|s| s.split_whitespace().nth(1) == Some("MicDeck")))
}

async fn tone(conn: &Connection, session: u64, first: u64, count: u64) -> Result<()> {
    let mut pcm = [0; 960];
    for i in 0..480 {
        let x = (12000. * (std::f64::consts::PI * i as f64 / 24.).sin()) as i16;
        pcm[2 * i..2 * i + 2].copy_from_slice(&x.to_le_bytes());
    }
    let mut ticks = interval(Duration::from_millis(10));
    for seq in first..first + count {
        ticks.tick().await;
        let captured_us = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as u64;
        conn.send_datagram(
            Frame {
                session,
                seq,
                captured_us,
                pcm,
            }
            .encode()
            .into(),
        )?;
    }
    Ok(())
}

fn recorder() -> Result<tokio::process::Child> {
    ensure!(present()?, "MicDeck disappeared");
    Ok(tokio::process::Command::new("parec")
        .args([
            "--device=MicDeck",
            "--rate=48000",
            "--channels=1",
            "--format=s16le",
            "--raw",
            "--latency-msec=20",
            "--property=node.dont-reconnect=true",
            "--property=node.dont-fallback=true",
        ])
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .spawn()?)
}

async fn capture(child: &mut tokio::process::Child, audible: bool) -> Result<()> {
    let mut data = vec![0; 48000];
    child.stdout.as_mut().unwrap().read_exact(&mut data).await?;
    if audible {
        let samples = data[9600..].as_chunks::<2>().0;
        let level = samples
            .iter()
            .map(|&s| f64::from(i16::from_le_bytes(s)).powi(2))
            .sum::<f64>();
        let rms = (level / samples.len() as f64).sqrt();
        let hz = samples
            .windows(2)
            .filter(|p| i16::from_le_bytes(p[0]) <= 0 && i16::from_le_bytes(p[1]) > 0)
            .count() as f64
            / 0.4;
        eprintln!("MicDeck {hz} Hz RMS {rms:.1}");
        ensure!(
            (940.0..1060.0).contains(&hz) && (7800.0..9000.0).contains(&rms),
            "expected 1 kHz"
        );
    } else {
        ensure!(data.iter().all(|&b| b == 0), "expected silence");
        eprintln!("MicDeck 500 ms digital silence");
    }
    Ok(())
}

// Keep the same recorder attached. Bound the tail already in the audio graph
// and recorder, then require another 500 ms of bit-exact zero.
async fn tail(child: &mut tokio::process::Child) -> Result<()> {
    let mut data = [0; 9600];
    child.stdout.as_mut().unwrap().read_exact(&mut data).await?;
    let tail = data.iter().rposition(|&b| b != 0).map_or(0, |n| n + 1);
    eprintln!("MicDeck recorder tail {:.2} ms", tail as f64 / 96.0);
    ensure!(tail <= 96 * 60, "more than 60 ms queued after stop");
    capture(child, false).await
}

// A narrow, uniquely numbered synthetic pulse in every 10 ms frame catches
// drops and duplicates that a steady sine wave can conceal.
async fn markers(conn: &Connection, monitor: &mut tokio::process::Child) -> Result<()> {
    const COUNT: usize = 300;
    let exact = env::var("MICDECK_TEST_EXACT").is_ok_and(|v| v == "1");
    let sample = |position: usize| -> i16 {
        if position.is_multiple_of(480) {
            20000 + (position / 480) as i16
        } else if exact {
            (position * 337 % 24001) as i16 - 12000
        } else {
            0
        }
    };
    let send = async {
        let mut clock = interval(Duration::from_millis(10));
        let mut sent = Vec::with_capacity(COUNT);
        for i in 0..COUNT {
            clock.tick().await;
            let mut pcm = [0; 960];
            for (k, dst) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                dst.copy_from_slice(&sample(i * 480 + k).to_le_bytes());
            }
            let captured_us = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as u64;
            sent.push(std::time::Instant::now());
            conn.send_datagram(
                Frame {
                    session: 9,
                    seq: i as u64,
                    captured_us,
                    pcm,
                }
                .encode()
                .into(),
            )?;
        }
        Ok::<_, anyhow::Error>(sent)
    };
    let read = async {
        let stream = monitor.stdout.as_mut().unwrap();
        let mut found = Vec::new();
        let mut position = 0;
        for _ in 0..COUNT + 20 {
            let mut bytes = [0; 960];
            stream.read_exact(&mut bytes).await?;
            let now = std::time::Instant::now();
            for &pair in bytes.as_chunks::<2>().0 {
                let value = i16::from_le_bytes(pair);
                if exact {
                    if value == 0 && (position == 0 || position == COUNT * 480) {
                        continue;
                    }
                    ensure!(
                        position < COUNT * 480 && value == sample(position),
                        "PCM mismatch at sample {position}"
                    );
                    position += 1;
                }
                if value != 0 && (!exact || value >= 20000) {
                    ensure!(
                        (20000..20000 + COUNT as i16).contains(&value),
                        "unknown marker"
                    );
                    found.push(((value - 20000) as usize, now));
                }
            }
        }
        if exact {
            ensure!(
                position == COUNT * 480,
                "incomplete PCM at sample {position}"
            );
            eprintln!("exact_pcm_samples={position}");
        }
        Ok::<_, anyhow::Error>(found)
    };
    let (sent, found) = tokio::try_join!(send, read)?;
    ensure!(
        found.windows(2).all(|p| p[0].0 < p[1].0),
        "duplicate or reordered marker"
    );
    ensure!(
        found.len() * 100 >= COUNT * 99,
        "only {}/{COUNT} markers",
        found.len()
    );
    let mut delays = found
        .iter()
        .map(|&(seq, t)| t.duration_since(sent[seq]).as_micros())
        .collect::<Vec<_>>();
    delays.sort_unstable();
    eprintln!(
        "markers={}/{COUNT} send_to_parec_us p50={} p95={}",
        delays.len(),
        delays[delays.len() / 2],
        delays[delays.len() * 95 / 100]
    );
    Ok(())
}

async fn exercise(delay: &str) -> Result<()> {
    ensure!(!present()?, "refusing to reuse existing MicDeck");
    let before = routes()?;
    let dir = env::temp_dir().join(format!("micdeck-live-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let mut f = Fixture { dir, server: None };
    let server = f.dir.join("server");
    let sender = f.dir.join("sender");
    for path in [&server, &sender] {
        ensure!(Command::new(BIN).arg("init").arg(path).status()?.success());
    }
    fs::copy(server.join("cert.der"), sender.join("peer.der"))?;
    fs::copy(sender.join("cert.der"), server.join("peer.der"))?;
    // Exercise both logging policies, independent of the caller's environment.
    let diagnostics = delay == "10";
    let mut receiver = Command::new(BIN);
    receiver.env_remove("MICDECK_STATS");
    if diagnostics {
        receiver.env("MICDECK_STATS", "1");
    }
    let child = receiver
        .arg("serve")
        .arg(&server)
        .args(["127.0.0.1:0", delay])
        .stderr(Stdio::piped())
        .spawn()?;
    let child = f.server.insert(child);
    let mut log = BufReader::new(child.stderr.take().unwrap());
    // pw-cat can print a warning (e.g. client-rt.conf on older clients)
    // before the receiver advertises its address.
    let addr: SocketAddr = loop {
        let mut line = String::new();
        ensure!(log.read_line(&mut line)? != 0, "server did not start");
        eprint!("{line}");
        if let Some(ready) = line.strip_prefix("MicDeck ready addr=") {
            break ready
                .split_whitespace()
                .next()
                .context("missing address")?
                .parse()?;
        }
    };
    let logger = std::thread::spawn(move || {
        let mut reports = Vec::new();
        for line in log.lines().map_while(Result::ok) {
            eprintln!("{line}");
            if line.starts_with("control=Start(") {
                reports.push(0);
            } else if line.starts_with("Stats {") {
                *reports.last_mut().expect("stats before Start") += 1;
            }
        }
        reports
    });
    let ep = client(&sender, "127.0.0.1:0".parse()?)?;
    let connect = || ep.connect(addr, "micdeck.local");
    if delay == "20" {
        let silent = connect()?.await?;
        let mut monitor = recorder()?;
        capture(&mut monitor, false).await?;
        monitor.kill().await?;
        timeout(Duration::from_secs(6), silent.closed()).await?;
    }
    let conn = connect()?.await?;
    let (mut tx, mut rx) = conn.open_bi().await?;
    hello(&mut tx, &mut rx).await?;
    ensure!(connect()?.await.is_err(), "second client accepted");
    ensure!(routes()? == before);
    // Interrupt a fragmented Start with a datagram, then send the rest of its ID.
    tx.write_all(b"S").await?;
    tone(&conn, 5, 0, 3).await?;
    tx.write_all(&7u64.to_be_bytes()).await?;
    let mut ack = [0];
    rx.read_exact(&mut ack).await?;
    ensure!(ack == *b"+");
    tone(&conn, 7, 0, 40).await?;
    sleep(Duration::from_millis(150)).await;
    let mut monitor = recorder()?;
    tokio::try_join!(capture(&mut monitor, false), tone(&conn, 6, 40, 50))?;
    ensure!(routes()? == before);
    tokio::try_join!(capture(&mut monitor, true), tone(&conn, 7, 120, 50))?;
    control(&mut tx, &mut rx, Control::Mute).await?;
    tokio::try_join!(tail(&mut monitor), tone(&conn, 7, 170, 60))?;
    monitor.kill().await?;

    control(&mut tx, &mut rx, Control::Start(8)).await?;
    let mut monitor = recorder()?;
    tokio::try_join!(capture(&mut monitor, true), tone(&conn, 8, 0, 50))?;
    monitor.kill().await?;
    // No recorder for part of an active stream. A new recorder must not
    // receive any of the abandoned tone, even before another Mute.
    tone(&conn, 8, 50, 30).await?;
    sleep(Duration::from_millis(150)).await;
    let mut monitor = recorder()?;
    capture(&mut monitor, false).await?;
    tokio::try_join!(capture(&mut monitor, true), tone(&conn, 8, 150, 50))?;
    conn.close(0u32.into(), b"disconnect");
    tail(&mut monitor).await?;
    monitor.kill().await?;
    let next = connect()?.await?;
    let (mut tx, mut rx) = next.open_bi().await?;
    hello(&mut tx, &mut rx).await?;
    let mut monitor = recorder()?;
    tokio::try_join!(capture(&mut monitor, false), tone(&next, 8, 200, 60))?;
    control(&mut tx, &mut rx, Control::Start(9)).await?;
    markers(&next, &mut monitor).await?;
    control(&mut tx, &mut rx, Control::Mute).await?;
    capture(&mut monitor, false).await?;
    monitor.kill().await?;
    control(&mut tx, &mut rx, Control::Bye).await?;
    next.close(0u32.into(), b"finished");
    f.stop()?;
    let reports = logger.join().unwrap();
    eprintln!("diagnostics={diagnostics} stats_per_stream={reports:?}");
    if diagnostics {
        // All streams last over one second, and the marker stream over three.
        ensure!(
            matches!(reports.as_slice(), [2..=3, 2..=3, 4..=5]),
            "missing periodic stats"
        );
    } else {
        ensure!(
            reports == [1, 1, 1],
            "expected only mute/disconnect summaries"
        );
    }
    ensure!(!present()? && routes()? == before, "cleanup failed");
    ensure!(fs::read_dir(&f.dir)?.count() == 2, "runtime files leaked");
    Ok(())
}

#[tokio::test]
#[ignore = "requires a running local pipewire-pulse server and parec"]
async fn live() -> Result<()> {
    for delay in ["20", "10"] {
        timeout(Duration::from_secs(20), exercise(delay)).await??;
    }
    Ok(())
}
