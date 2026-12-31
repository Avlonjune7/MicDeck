use anyhow::Result;
use micdeck_core::*;
use std::{fs, net::SocketAddr, path::Path, time::Duration};
use tempfile::tempdir;
use tokio::time::timeout;

fn local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}
fn trust(dir: &Path, peer: &Path) -> Result<()> {
    fs::copy(peer.join("cert.der"), dir.join("peer.der"))?;
    Ok(())
}

#[tokio::test]
async fn authenticated_link() -> Result<()> {
    let a = tempdir()?;
    let b = tempdir()?;
    for dir in [a.path(), b.path()] {
        init_identity(dir)?;
        assert!(init_identity(dir).is_err());
        assert!(client(dir, local()).is_err());
    }
    trust(a.path(), b.path())?;
    trust(b.path(), a.path())?;
    let listener = server(b.path(), local())?;
    let sender = client(a.path(), local())?;
    let addr = listener.local_addr()?;
    let receive = async {
        let conn = listener.accept().await.unwrap().await?;
        let (mut tx, mut rx) = conn.accept_bi().await?;
        accept_hello(&mut tx, &mut rx).await?;
        for expected in [Control::Start(9), Control::Mute, Control::Bye] {
            assert_eq!(read_control(&mut rx).await?, expected);
            ack(&mut tx).await?;
            if expected == Control::Start(9) {
                let mut seen = [false; 3];
                for _ in 0..3 {
                    let frame = Frame::decode(&conn.read_datagram().await?).unwrap();
                    assert_eq!((frame.session, frame.pcm[959]), (9, 42));
                    seen[frame.seq as usize] = true;
                }
                assert_eq!(seen, [true; 3]);
            }
        }
        tx.finish()?;
        conn.closed().await;
        Ok::<_, anyhow::Error>(())
    };
    let transmit = async {
        let conn = sender.connect(addr, "micdeck.local")?.await?;
        let (mut tx, mut rx) = conn.open_bi().await?;
        hello(&mut tx, &mut rx).await?;
        control(&mut tx, &mut rx, Control::Start(9)).await?;
        // A single WASAPI wakeup can fill the three-frame capture queue.
        // Send the burst before yielding to Quinn on this current-thread runtime.
        for seq in 0..3 {
            let data = Frame {
                session: 9,
                seq,
                captured_us: 10,
                pcm: [42; 960],
            }
            .encode();
            assert!(
                conn.datagram_send_buffer_space() >= data.len(),
                "queue full before frame {seq}"
            );
            conn.send_datagram(data.into())?;
        }
        assert!(conn.datagram_send_buffer_space() < 984);
        control(&mut tx, &mut rx, Control::Mute).await?;
        control(&mut tx, &mut rx, Control::Bye).await?;
        conn.close(0u32.into(), b"done");
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(receive, transmit)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn rejects_unknown_client_and_server() -> Result<()> {
    let a = tempdir()?;
    let b = tempdir()?;
    let other = tempdir()?;
    for dir in [a.path(), b.path(), other.path()] {
        init_identity(dir)?;
    }
    for wrong_client in [true, false] {
        trust(a.path(), if wrong_client { b.path() } else { other.path() })?;
        trust(b.path(), if wrong_client { other.path() } else { a.path() })?;
        let listener = server(b.path(), local())?;
        let sender = client(a.path(), local())?;
        let addr = listener.local_addr()?;
        let connecting = sender.connect(addr, "micdeck.local")?;
        let (server_result, client_result) = timeout(Duration::from_secs(5), async {
            tokio::join!(async { listener.accept().await.unwrap().await }, async {
                let conn = connecting.await?;
                let (mut tx, mut rx) = conn.open_bi().await?;
                hello(&mut tx, &mut rx).await
            })
        })
        .await?;
        assert!(server_result.is_err() && client_result.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn incompatible_format_and_unknown_control_are_not_acknowledged() -> Result<()> {
    let a = tempdir()?;
    let b = tempdir()?;
    init_identity(a.path())?;
    init_identity(b.path())?;
    trust(a.path(), b.path())?;
    trust(b.path(), a.path())?;
    let listener = server(b.path(), local())?;
    let sender = client(a.path(), local())?;
    let addr = listener.local_addr()?;
    for bad_hello in [true, false] {
        let receive = async {
            let conn = listener.accept().await.unwrap().await?;
            let (mut tx, mut rx) = conn.accept_bi().await?;
            if bad_hello {
                let err = accept_hello(&mut tx, &mut rx).await.unwrap_err();
                assert!(err.to_string().contains("unsupported version"));
            } else {
                accept_hello(&mut tx, &mut rx).await?;
                let err = read_control(&mut rx).await.unwrap_err();
                assert!(err.to_string().contains("unknown control"));
            }
            conn.close(1u32.into(), b"incompatible");
            Ok::<_, anyhow::Error>(())
        };
        let transmit = async {
            let conn = sender.connect(addr, "micdeck.local")?.await?;
            let (mut tx, mut rx) = conn.open_bi().await?;
            if bad_hello {
                tx.write_all(b"MicDeck/2 PCM-S16LE 44100 2 441\n").await?;
            } else {
                hello(&mut tx, &mut rx).await?;
                tx.write_all(b"?").await?;
            }
            assert!(rx.read_exact(&mut [0]).await.is_err());
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(receive, transmit)
        })
        .await??;
    }
    Ok(())
}
