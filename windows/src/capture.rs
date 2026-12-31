use anyhow::{Context, Result, bail, ensure};
use cpal::{
    Device, DeviceType, FromSample, SampleFormat, SizedSample, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use micdeck_core::Frame;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

mod convert;
use convert::Converter;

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
        SampleFormat::I24 => open::<cpal::I24>(device, config, session),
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
    let (mut input, frames) = packets(config.sample_rate(), config.channels() as usize, session)?;
    let (err, errors) = mpsc::channel(1);
    let mut first_callback = true;
    let stream = device.build_input_stream(
        config.into(),
        move |data: &[T], info| {
            let ts = info.timestamp();
            let time =
                now_us().saturating_sub(ts.callback.duration_since(ts.capture).as_micros() as u64);
            if std::mem::take(&mut first_callback) {
                // This WASAPI thread exits with the stream, including on mute.
                crate::priority::raise_if_normal();
            }
            input.push(data, time);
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

// The synthetic sender exercises the same converter and bounded callback queue
// as WASAPI. A new stream always owns a fresh filter, packet and sequence.
pub struct Input {
    converter: Converter,
    tx: mpsc::Sender<Frame>,
}

pub fn packets(rate: u32, channels: usize, session: u64) -> Result<(Input, mpsc::Receiver<Frame>)> {
    let (tx, frames) = mpsc::channel(3);
    let converter = Converter::new(rate, channels, session)?;
    Ok((Input { converter, tx }, frames))
}

impl Input {
    pub fn push<T: SizedSample>(&mut self, data: &[T], time: u64) -> bool
    where
        f32: FromSample<T>,
    {
        self.converter.push(data, time, |frame| {
            let _ = self.tx.try_send(frame);
        });
        !self.tx.is_closed()
    }
}
