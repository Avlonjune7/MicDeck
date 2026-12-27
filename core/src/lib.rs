//! MicDeck v1. A single reliable control stream gates unreliable audio.
mod identity;
use anyhow::{Result, ensure};
pub use identity::{client, init_identity, server};
use quinn::{RecvStream, SendStream};

pub const RATE: u32 = 48_000;
pub const SAMPLES: usize = 480;
const HELLO: &[u8] = b"MicDeck/1 PCM-S16LE 48000 1 480\n";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub session: u64,
    pub seq: u64,
    pub captured_us: u64,
    pub pcm: [u8; SAMPLES * 2],
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24 + self.pcm.len());
        for val in [self.session, self.seq, self.captured_us] {
            out.extend_from_slice(&val.to_be_bytes());
        }
        out.extend_from_slice(&self.pcm);
        out
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() != 24 + SAMPLES * 2 {
            return None;
        }
        let mut words = data.as_chunks::<8>().0.iter();
        let mut word = || words.next().copied().map(u64::from_be_bytes);
        Some(Self {
            session: word()?,
            seq: word()?,
            captured_us: word()?,
            pcm: data[24..].try_into().ok()?,
        })
    }
}

#[derive(Debug, Eq, PartialEq, Clone, Copy)]
pub enum Control {
    Start(u64),
    Mute,
    Bye,
}

pub async fn ack(tx: &mut SendStream) -> Result<()> {
    tx.write_all(b"+").await?;
    Ok(())
}

async fn expect_ack(rx: &mut RecvStream) -> Result<()> {
    let mut b = [0];
    rx.read_exact(&mut b).await?;
    ensure!(b == *b"+", "invalid acknowledgement");
    Ok(())
}

pub async fn hello(tx: &mut SendStream, rx: &mut RecvStream) -> Result<()> {
    tx.write_all(HELLO).await?;
    expect_ack(rx).await
}

pub async fn accept_hello(tx: &mut SendStream, rx: &mut RecvStream) -> Result<()> {
    let mut bytes = [0; HELLO.len()];
    rx.read_exact(&mut bytes).await?;
    ensure!(bytes == HELLO, "unsupported version or audio format");
    ack(tx).await
}

pub async fn control(tx: &mut SendStream, rx: &mut RecvStream, command: Control) -> Result<()> {
    match command {
        Control::Start(id) => {
            let mut bytes = [b'S'; 9];
            bytes[1..].copy_from_slice(&id.to_be_bytes());
            tx.write_all(&bytes).await?;
        }
        Control::Mute => tx.write_all(b"M").await?,
        Control::Bye => tx.write_all(b"B").await?,
    }
    expect_ack(rx).await
}

/// Keep this future alive between datagrams. A partially read Start is not cancel-safe.
pub async fn read_control(rx: &mut RecvStream) -> Result<Control> {
    let mut kind = [0];
    rx.read_exact(&mut kind).await?;
    Ok(match kind[0] {
        b'S' => {
            let mut id = [0; 8];
            rx.read_exact(&mut id).await?;
            Control::Start(u64::from_be_bytes(id))
        }
        b'M' => Control::Mute,
        b'B' => Control::Bye,
        _ => anyhow::bail!("unknown control"),
    })
}

#[test]
fn wire_format() {
    let f = Frame {
        session: 1,
        seq: u64::MAX,
        captured_us: 123,
        pcm: [42; 960],
    };
    let mut data = f.encode();
    assert_eq!(data.len(), 984);
    assert_eq!(data[7], 1);
    assert_eq!(Frame::decode(&data), Some(f));
    assert!(Frame::decode(&data[..983]).is_none());
    data.push(0);
    assert!(Frame::decode(&data).is_none());
}
