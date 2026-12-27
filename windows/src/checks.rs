//! Opt-in hardware checks. Only the synthetic marker is transmitted by the timing test.
use crate::{
    capture,
    link::{Link, endpoint},
    worker::{self, Action, State},
};
use anyhow::{Context, Result, ensure};
use micdeck_core::{Control, Frame};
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
    sleep(Duration::from_millis(65)).await;
    link.command(Control::Mute).await?;
    sleep(Duration::from_millis(550)).await;
    link.command(Control::Bye).await?;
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
