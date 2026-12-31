//! Opt-in link checks. The synthetic test never opens an audio device.
use crate::{
    capture,
    link::{DIAGNOSTIC_DRAIN, Link, diagnostic_clock, endpoint},
    worker::{self, Action, State},
};
use anyhow::{Context, Result, ensure};
use micdeck_core::{Control, Frame, RATE, SAMPLES};
use std::{env, fs, net::SocketAddr, path::PathBuf, time::Duration};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

fn default_id() -> Result<String> {
    Ok(capture::inputs()?
        .into_iter()
        .find(|m| m.default)
        .context("no default microphone")?
        .id)
}

// Use the normal 48 kHz stereo float path, including quantization. For the
// unmodified PCM check, all payload values are below the sequence marker.
fn signal(seq: u64, stamp: u64, tone: bool) -> [f32; SAMPLES * 2] {
    let mut stereo = [0.; SAMPLES * 2];
    for (i, pair) in stereo.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let n = seq * SAMPLES as u64 + i as u64;
        let value = if tone {
            let phase = std::f64::consts::TAU * 997. * n as f64 / f64::from(RATE);
            (16000. * phase.sin()).round() as i16
        } else {
            match i {
                0 => 20000 + seq as i16,
                1..=4 => ((stamp >> (14 * (i - 1))) & 16383) as i16,
                _ => ((n * 337) % 24001) as i16 - 12000,
            }
        };
        pair.fill(f32::from(value) / 32768.);
    }
    stereo
}

#[test]
fn synthetic_packets_and_queue_boundaries() -> Result<()> {
    let (mut input, mut rx) = capture::packets(RATE, 2, 7)?;
    let stamp = 1_234_567_890_123_456;
    for seq in 0..4 {
        assert!(input.push(&signal(seq, stamp, false), stamp));
    }
    for seq in 0..3 {
        let f = rx.try_recv()?;
        assert_eq!((f.session, f.seq, f.captured_us), (7, seq, stamp));
        let samples = f.pcm.as_chunks::<2>().0;
        assert_eq!(i16::from_le_bytes(samples[0]), 20000 + seq as i16);
        let decoded = samples[1..5]
            .iter()
            .rev()
            .fold(0u64, |v, &x| (v << 14) | u64::from(u16::from_le_bytes(x)));
        assert_eq!(decoded, stamp);
    }
    assert!(rx.try_recv().is_err());
    assert!(input.push(&signal(4, stamp, true), stamp));
    assert_eq!(rx.try_recv()?.seq, 4);
    drop(rx);
    assert!(!input.push(&signal(5, stamp, true), stamp));
    Ok(())
}

#[tokio::test]
#[ignore = "sends generated PCM to an isolated paired test receiver, no microphone"]
async fn synthetic() -> Result<()> {
    let dir = PathBuf::from(env::var("MD_DIR")?);
    let addr = env::var("MD_ADDR")?.parse()?;
    let session = env::var("MD_SESSION")?.parse()?;
    let count: u64 = env::var("MD_COUNT")?.parse()?;
    let ppm: i32 = env::var("MD_PPM").unwrap_or_else(|_| "0".into()).parse()?;
    let tone = match env::var("MD_SIGNAL").as_deref() {
        Ok("tone") => true,
        Ok("pcm") | Err(env::VarError::NotPresent) => false,
        _ => anyhow::bail!("MD_SIGNAL must be pcm or tone"),
    };
    // Markers occupy 20000..32000 in s16. A continuous tone needs no marker.
    let limit = if tone { 60_000 } else { 12_000 };
    ensure!((300..=limit).contains(&count) && ppm.abs_diff(0) <= 2000);
    let (mut input, mut frames) = capture::packets(RATE, 2, session)?;
    let ep = endpoint(&dir, addr)?;
    let mut link = Link::connect(&ep, addr).await?;
    sleep(Duration::from_millis(400)).await;
    let start = capture::now_us();
    link.command(Control::Start(session)).await?;
    let ack = capture::now_us();
    let source = diagnostic_clock(count, ppm, move |seq, stamp, _| {
        input.push(&signal(seq, stamp, tone), stamp)
    });
    let mut sent = Vec::with_capacity(count as usize);
    while let Some(f) = frames.recv().await {
        sent.push((
            f.seq,
            f.captured_us,
            capture::now_us(),
            link.conn.rtt().as_micros(),
        ));
        link.send(f)?;
    }
    source.await?;
    sleep(DIAGNOSTIC_DRAIN).await;
    let mute = capture::now_us();
    link.command(Control::Mute).await?;
    let muted = capture::now_us();
    sleep(Duration::from_millis(1200)).await;
    link.command(Control::Bye).await?;
    let stats = link.conn.stats();
    link.conn.close(0u32.into(), b"bye");
    ep.wait_idle().await;
    println!(
        "session={session} frames={} ppm={ppm} tone={tone} lost={}",
        sent.len(),
        stats.path.lost_packets
    );
    println!("SYNC Start {start} {ack}\nSYNC Mute {mute} {muted}");
    for &(seq, stamp, queued, rtt) in &sent {
        println!("DATA {seq} {stamp} {queued} {rtt}");
    }
    ensure!(
        sent.len() == count as usize && stats.frame_tx.datagram == count,
        "sender dropped frames"
    );
    Ok(())
}

#[tokio::test]
async fn sender_restores_priority_on_mute_and_disconnect() -> Result<()> {
    use micdeck_core::{ack, read_control};
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
    };

    let temp = tempfile::tempdir()?;
    let id = temp.path();
    micdeck_core::init_identity(id)?;
    fs::copy(id.join("cert.der"), id.join("peer.der"))?;
    let server = micdeck_core::server(id, "127.0.0.1:0".parse()?)?;
    let addr = server.local_addr()?;
    let ep = endpoint(id, addr)?;
    let receiver = async {
        let conn = server.accept().await.unwrap().await?;
        let (mut tx, mut rx) = conn.accept_bi().await?;
        micdeck_core::accept_hello(&mut tx, &mut rx).await?;
        for expected in [Control::Start(1), Control::Mute, Control::Start(2)] {
            assert_eq!(read_control(&mut rx).await?, expected);
            ack(&mut tx).await?;
        }
        conn.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let sender = async {
        let current = || unsafe { GetThreadPriority(GetCurrentThread()) };
        let mut link = Link::connect(&ep, addr).await?;
        assert_eq!(current(), THREAD_PRIORITY_NORMAL);
        link.command(Control::Start(1)).await?;
        assert_eq!(current(), THREAD_PRIORITY_ABOVE_NORMAL);
        link.command(Control::Mute).await?;
        assert_eq!(current(), THREAD_PRIORITY_NORMAL);
        link.command(Control::Start(2)).await?;
        assert_eq!(current(), THREAD_PRIORITY_ABOVE_NORMAL);
        link.conn.close(0u32.into(), b"test disconnect");
        drop(link);
        assert_eq!(current(), THREAD_PRIORITY_NORMAL);
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(receiver, sender)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn reconnect_policy_does_not_resume_audio() -> Result<()> {
    timeout(Duration::from_secs(12), async {
        let temp = tempfile::tempdir()?;
        let a = temp.path().join("client");
        let b = temp.path().join("server");
        for d in [&a, &b] {
            micdeck_core::init_identity(d)?;
        }
        fs::copy(a.join("cert.der"), b.join("peer.der"))?;
        fs::copy(b.join("cert.der"), a.join("peer.der"))?;
        let server = micdeck_core::server(&b, "127.0.0.1:0".parse()?)?;
        let (tx, actions) = mpsc::unbounded_channel();
        let (ui, mut states) = mpsc::unbounded_channel();
        let (setting, reconnect) = tokio::sync::watch::channel(false);
        let client = worker::run(a, server.local_addr()?, actions, ui, reconnect);
        let check = async {
            for generation in 1..=3 {
                if generation > 1 {
                    assert!(matches!(states.recv().await, Some(State::Connecting)));
                }
                let conn = server.accept().await.unwrap().await?;
                let (mut out, mut input) = conn.accept_bi().await?;
                micdeck_core::accept_hello(&mut out, &mut input).await?;
                assert!(matches!(states.recv().await,Some(State::Muted(g,_)) if g==generation));
                if generation == 3 {
                    tx.send(Action::Quit)?;
                    assert_eq!(micdeck_core::read_control(&mut input).await?, Control::Bye);
                    micdeck_core::ack(&mut out).await?;
                    conn.closed().await;
                } else {
                    conn.close(0u32.into(), b"deliberate test disconnect");
                    assert!(matches!(states.recv().await, Some(State::Offline(_))));
                    if generation == 1 {
                        assert!(
                            timeout(Duration::from_millis(2250), states.recv())
                                .await
                                .is_err()
                        );
                        tx.send(Action::Retry)?;
                    } else {
                        setting.send(true)?;
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(client, check)?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
#[ignore = "reads WASAPI sample timing and transmits synthetic markers to the paired test receiver"]
async fn timing() -> Result<()> {
    let dir = PathBuf::from(env::var("MD_DIR")?);
    let addr = env::var("MD_ADDR")?.parse()?;
    let session = env::var("MD_SESSION")?.parse()?;
    let count: u64 = env::var("MD_COUNT")?.parse()?;
    let ep = endpoint(&dir, addr)?;
    let mut link = Link::connect(&ep, addr).await?;
    sleep(Duration::from_millis(400)).await;
    link.command(Control::Start(session)).await?;
    ensure!((1..=60_000).contains(&count), "test length out of range");
    let mut stamps = Vec::with_capacity(count as usize);
    let mut input = capture::start(&default_id()?, session)?;
    for _ in 0..count {
        let mut frame = timeout(Duration::from_secs(2), input.frames.recv())
            .await?
            .context("microphone stopped")?;
        // Test-only watermark. Encode the sequence as 24 sign bits after a high-level sync pulse.
        frame.pcm.fill(0);
        for (i, pair) in frame
            .pcm
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .take(104)
            .enumerate()
        {
            let value: i16 = if i < 8 {
                28000
            } else if frame.seq & (1 << ((i - 8) / 4)) != 0 {
                12000
            } else {
                -12000
            };
            *pair = value.to_le_bytes();
        }
        stamps.push((frame.seq, frame.captured_us, capture::now_us()));
        link.send(frame)?;
    }
    drop(input);
    sleep(DIAGNOSTIC_DRAIN).await;
    link.command(Control::Mute).await?;
    sleep(Duration::from_millis(550)).await;
    link.command(Control::Bye).await?;
    link.conn.close(0u32.into(), b"bye");
    ep.wait_idle().await;
    // Keep console backpressure entirely outside the real-time loop.
    for (seq, captured, queued) in stamps {
        println!("STAMP {seq} {captured} {queued}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "opens the default mic briefly, sends only to a disposable localhost receiver"]
async fn lifecycle() -> Result<()> {
    timeout(Duration::from_secs(12), run_lifecycle()).await?
}

async fn run_lifecycle() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    for d in [&a, &b] {
        micdeck_core::init_identity(d)?;
    }
    fs::copy(a.join("cert.der"), b.join("peer.der"))?;
    fs::copy(b.join("cert.der"), a.join("peer.der"))?;
    let listener = micdeck_core::server(&b, "127.0.0.1:0".parse::<SocketAddr>()?)?;
    let (tx, actions) = mpsc::unbounded_channel();
    let (ui, mut states) = mpsc::unbounded_channel();
    let id = default_id()?;
    let (_auto, reconnect) = tokio::sync::watch::channel(true);
    let client = worker::run(a, listener.local_addr()?, actions, ui, reconnect);
    let test = async {
        for generation in 1..=2 {
            if generation > 1 {
                assert!(matches!(states.recv().await, Some(State::Connecting)));
            }
            let conn = listener.accept().await.unwrap().await?;
            let (mut out, mut input) = conn.accept_bi().await?;
            micdeck_core::accept_hello(&mut out, &mut input).await?;
            assert!(matches!(states.recv().await,Some(State::Muted(g,_)) if g==generation));
            tx.send(Action::Start(generation - 1, id.clone()))?;
            assert!(matches!(states.recv().await, Some(State::Muted(..))));
            ensure!(
                timeout(Duration::from_millis(200), conn.read_datagram())
                    .await
                    .is_err()
            );
            tx.send(Action::Start(generation, "absent".into()))?;
            for c in [Control::Start(1), Control::Mute] {
                assert_eq!(micdeck_core::read_control(&mut input).await?, c);
                micdeck_core::ack(&mut out).await?;
            }
            assert!(matches!(states.recv().await,Some(State::Muted(_,s)) if s.contains("断开")));
            tx.send(Action::Start(generation, id.clone()))?;
            assert_eq!(
                micdeck_core::read_control(&mut input).await?,
                Control::Start(2)
            );
            micdeck_core::ack(&mut out).await?;
            assert!(matches!(states.recv().await, Some(State::Live)));
            for _ in 0..30 {
                let f = Frame::decode(&conn.read_datagram().await?).unwrap();
                assert_eq!(f.session, 2);
            }
            if generation == 1 {
                conn.close(0u32.into(), b"link down");
                assert!(matches!(states.recv().await, Some(State::Offline(_))));
            } else {
                tx.send(Action::Mute)?;
                assert_eq!(micdeck_core::read_control(&mut input).await?, Control::Mute);
                micdeck_core::ack(&mut out).await?;
                assert!(matches!(states.recv().await, Some(State::Muted(..))));
                sleep(Duration::from_millis(100)).await;
                while timeout(Duration::from_millis(10), conn.read_datagram())
                    .await
                    .is_ok_and(|r| r.is_ok())
                {}
                ensure!(
                    timeout(Duration::from_millis(200), conn.read_datagram())
                        .await
                        .is_err()
                );
                tx.send(Action::Quit)?;
                assert_eq!(micdeck_core::read_control(&mut input).await?, Control::Bye);
                micdeck_core::ack(&mut out).await?;
                conn.closed().await;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(client, test)?;
    Ok(())
}
