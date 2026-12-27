use anyhow::{Context, Result, bail, ensure};
use cpal::{
    Device, DeviceType, FromSample, SampleFormat, SizedSample, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use micdeck_core::{Frame, RATE, SAMPLES};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

pub fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

#[derive(Clone, Debug)]
pub struct Mic {
    pub id: String,
    pub name: String,
    pub default: bool,
}

impl Mic {
    pub fn label(&self) -> String {
        if self.default {
            format!("{}（默认）", self.name)
        } else {
            self.name.clone()
        }
    }
}

pub fn inputs() -> Result<Vec<Mic>> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let mut mics = Vec::new();
    for device in host.input_devices()? {
        let (Ok(desc), Ok(id)) = (device.description(), device.id()) else {
            continue;
        };
        if !matches!(
            desc.device_type(),
            DeviceType::Microphone | DeviceType::Headset | DeviceType::Handset
        ) {
            continue;
        }
        mics.push(Mic {
            default: Some(&id) == default.as_ref(),
            id: id.to_string(),
            name: desc.name().to_string(),
        });
    }
    Ok(mics)
}

pub struct Capture {
    _stream: Stream,
    pub frames: mpsc::Receiver<Frame>,
    pub errors: mpsc::Receiver<String>,
}

pub fn start(id: &str, session: u64) -> Result<Capture> {
    // Resolve a specific capture endpoint each time. Never follow Windows fallback to another mic.
    ensure!(inputs()?.iter().any(|m| m.id == id), "所选麦克风已断开");
    let device = cpal::default_host()
        .input_devices()?
        .find(|d| d.id().is_ok_and(|i| i.to_string() == id))
        .context("所选麦克风不可用")?;
    let config = device.default_input_config()?;
    eprintln!(
        "WASAPI {:?} {} Hz {} channels",
        config.sample_format(),
        config.sample_rate(),
        config.channels()
    );
    match config.sample_format() {
        SampleFormat::F32 => open::<f32>(device, config, session),
        SampleFormat::I16 => open::<i16>(device, config, session),
        SampleFormat::I32 => open::<i32>(device, config, session),
        format => bail!("不支持的录音格式 {format:?}"),
    }
}

fn open<T: SizedSample>(
    device: Device,
    config: cpal::SupportedStreamConfig,
    session: u64,
) -> Result<Capture>
where
    f32: FromSample<T>,
{
    let (tx, frames) = mpsc::channel(3);
    let (err, errors) = mpsc::channel(1);
    let mut converter = Converter::new(config.sample_rate(), config.channels() as usize, session);
    let stream = device.build_input_stream(
        config.into(),
        move |data: &[T], info| {
            let ts = info.timestamp();
            let time =
                now_us().saturating_sub(ts.callback.duration_since(ts.capture).as_micros() as u64);
            converter.push(data, time, |frame| {
                let _ = tx.try_send(frame);
            });
        },
        move |e| {
            // WASAPI reports a recoverable gap as Xrun and continues delivering input.
            // A stopped stream is caught separately by the capture watchdog.
            if !matches!(
                e.kind(),
                cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
            ) {
                let _ = err.try_send(e.to_string());
            }
        },
        None,
    )?;
    stream.play()?;
    Ok(Capture {
        _stream: stream,
        frames,
        errors,
    })
}

struct Converter {
    rate: u32,
    channels: usize,
    phase: u64,
    previous: Option<f32>,
    used: usize,
    frame: Frame,
}

impl Converter {
    fn new(rate: u32, channels: usize, session: u64) -> Self {
        Self {
            rate,
            channels,
            phase: 0,
            previous: None,
            used: 0,
            frame: Frame {
                session,
                seq: 0,
                captured_us: 0,
                pcm: [0; 960],
            },
        }
    }

    fn push<T: SizedSample>(&mut self, data: &[T], time: u64, mut send: impl FnMut(Frame))
    where
        f32: FromSample<T>,
    {
        for (index, input) in data.chunks_exact(self.channels).enumerate() {
            let current =
                input.iter().map(|&v| v.to_sample::<f32>()).sum::<f32>() / self.channels as f32;
            let previous = self.previous.replace(current).unwrap_or(current);
            // Carry the fractional sample position across WASAPI callbacks.
            self.phase += RATE as u64;
            while self.phase >= self.rate as u64 {
                self.phase -= self.rate as u64;
                let sample = current + (previous - current) * (self.phase as f32 / RATE as f32);
                if self.used == 0 {
                    self.frame.captured_us = time + index as u64 * 1_000_000 / self.rate as u64;
                }
                let pcm = (sample.clamp(-1., 1.) * 32767.).round() as i16;
                self.frame.pcm[self.used..self.used + 2].copy_from_slice(&pcm.to_le_bytes());
                self.used += 2;
                if self.used == SAMPLES * 2 {
                    send(self.frame.clone());
                    self.frame.seq += 1;
                    self.used = 0;
                }
            }
        }
    }
}

#[test]
fn exact_rate_and_downmix_across_callbacks() {
    for rate in [16_000, 44_100, 48_000, 96_000] {
        let mut c = Converter::new(rate, 2, 42);
        let data = [1.0f32, -0.5].repeat(rate as usize);
        let mut count = 0;
        for block in data.chunks(274) {
            c.push(block, 100, |f| {
                assert_eq!((f.session, f.seq), (42, count));
                assert!(
                    f.pcm
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .all(|&v| v == 8192i16.to_le_bytes())
                );
                count += 1;
            });
        }
        assert_eq!(count, 100);
    }
}
