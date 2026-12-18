//! WASAPI loopback: build an input stream on the default *output* endpoint.
//! Measure energy in 10 ms windows, independent of callback size and channel count.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};

const SOUND: u8 = 1;
const BEAT: u8 = 2;
const FAILED: u8 = 4;

#[derive(Default)]
struct Detector {
    background: f32,
    cooldown: u8,
}

impl Detector {
    fn window(&mut self, power: f32) -> u8 {
        self.cooldown = self.cooldown.saturating_sub(1);
        let onset = power > self.background * 2.0;
        self.background += (power - self.background) * 0.05;
        if power < 0.00001 {
            return 0;
        }
        if onset && self.cooldown == 0 {
            self.cooldown = 35;
            SOUND | BEAT
        } else {
            SOUND
        }
    }
}

pub struct Input {
    _stream: Stream,
    id: Option<cpal::DeviceId>,
    flags: Arc<AtomicU8>,
}

impl Input {
    pub fn open() -> Option<Self> {
        let device = cpal::default_host().default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let flags = Arc::new(AtomicU8::new(0));
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, supported.into(), &flags),
            SampleFormat::I16 => build::<i16>(&device, supported.into(), &flags),
            SampleFormat::I32 => build::<i32>(&device, supported.into(), &flags),
            _ => None,
        }?;
        stream.play().ok()?;
        Some(Self {
            _stream: stream,
            id: device.id().ok(),
            flags,
        })
    }

    pub fn changed(&self) -> bool {
        self.flags.load(Ordering::Relaxed) & FAILED != 0
            || cpal::default_host()
                .default_output_device()
                .is_none_or(|d| d.id().ok() != self.id)
    }

    pub fn read(&self) -> (bool, bool) {
        let value = self.flags.fetch_and(FAILED, Ordering::Relaxed);
        (value & SOUND != 0, value & BEAT != 0)
    }
}

fn build<T: SizedSample + Send + 'static>(
    device: &Device,
    config: StreamConfig,
    flags: &Arc<AtomicU8>,
) -> Option<Stream>
where
    f32: FromSample<T>,
{
    let size = (config.sample_rate / 100).max(1) as usize * usize::from(config.channels);
    let (mut sum, mut n) = (0.0, 0);
    let mut detector = Detector::default();
    let output = flags.clone();
    let failed = flags.clone();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |samples: &[T], _| {
                for &sample in samples {
                    let x = f32::from_sample_(sample);
                    sum += x * x;
                    n += 1;
                    if n == size {
                        output.fetch_or(detector.window(sum / size as f32), Ordering::Relaxed);
                        sum = 0.0;
                        n = 0;
                    }
                }
            },
            move |_| {
                failed.fetch_or(FAILED, Ordering::Relaxed);
            },
            None,
        )
        .ok()
}

#[test]
fn detects_attacks_without_repeating_on_a_sustained_note_or_silence() {
    let mut detector = Detector::default();
    assert_eq!(detector.window(0.0), 0);
    assert_eq!(detector.window(0.2), SOUND | BEAT);
    for _ in 0..100 {
        assert_eq!(detector.window(0.2), SOUND);
    }
    for _ in 0..50 {
        assert_eq!(detector.window(0.0), 0);
    }
    assert_eq!(detector.window(0.1), SOUND | BEAT);
}
