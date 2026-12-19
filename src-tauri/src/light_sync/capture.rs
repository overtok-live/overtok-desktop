//! Loopback: build an input stream on the default *output* device. Windows hears it through
//! WASAPI; macOS through a Core Audio process tap (cpal's loopback, macOS 14.6 and later, after the
//! streamer allows Overtok to record system audio).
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

// Per-channel low passes split bass, mid and treble without cancelling stereo
// signals. Only the dominant band leaves the 10 ms analysis window.
struct Bands {
    filters: Vec<[f32; 2]>,
    coeff: [f32; 2],
    energy: [f32; 3],
}

impl Bands {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            filters: vec![[0.; 2]; channels],
            coeff: [250., 2500.].map(|hz| 1. - (-std::f32::consts::TAU * hz / rate as f32).exp()),
            energy: [0.; 3],
        }
    }
    fn add(&mut self, x: f32, channel: usize) {
        let filters = &mut self.filters[channel];
        for (y, a) in filters.iter_mut().zip(self.coeff) {
            *y += a * (x - *y);
        }
        let [bass, low] = *filters;
        for (sum, part) in self.energy.iter_mut().zip([bass, low - bass, x - low]) {
            *sum += part * part;
        }
    }
    fn take(&mut self) -> u8 {
        let [a, b, c] = std::mem::take(&mut self.energy);
        if a >= b && a >= c {
            0
        } else if b >= c {
            1
        } else {
            2
        }
    }
}

// Relative to the recent average so a volume change doesn't set a permanent level.
fn strength(power: f32, background: f32) -> u8 {
    if power >= background * 8. {
        2
    } else if power >= background * 4. {
        1
    } else {
        0
    }
}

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
        #[cfg(target_os = "macos")]
        if !mac::tappable(&device) {
            return None;
        }
        // macOS asks to record system audio on the first tap and fails that tap even when the
        // streamer allows it, so a Mac tries once more right after the answer.
        Self::start(&device).or_else(|| {
            if cfg!(target_os = "macos") {
                Self::start(&device)
            } else {
                None
            }
        })
    }

    fn start(device: &Device) -> Option<Self> {
        let supported = device.default_output_config().ok()?;
        let flags = Arc::new(AtomicU8::new(0));
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(device, supported.into(), &flags),
            SampleFormat::I16 => build::<i16>(device, supported.into(), &flags),
            SampleFormat::I32 => build::<i32>(device, supported.into(), &flags),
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

    pub fn read(&self) -> (bool, Option<(usize, usize)>) {
        let value = self.flags.fetch_and(FAILED, Ordering::Relaxed);
        (
            value & SOUND != 0,
            (value & BEAT != 0).then_some((((value >> 3) & 3) as usize, (value >> 5) as usize)),
        )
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
    let channels = usize::from(config.channels);
    let mut bands = Bands::new(config.sample_rate, channels);
    let mut detector = Detector::default();
    let output = flags.clone();
    let failed = flags.clone();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |samples: &[T], _| {
                for &sample in samples {
                    let x = f32::from_sample_(sample);
                    bands.add(x, n % channels);
                    sum += x * x;
                    n += 1;
                    if n == size {
                        let power = sum / size as f32;
                        let level = strength(power, detector.background);
                        let band = bands.take();
                        let flags = detector.window(power);
                        if flags & BEAT != 0 {
                            // Replace the previous indices atomically, even if the reader stalled.
                            #[allow(deprecated)] // try_update is newer than our Rust 1.85 minimum.
                            let _ =
                                output.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                                    Some((old & FAILED) | flags | (level << 3) | (band << 5))
                                });
                        } else {
                            output.fetch_or(flags, Ordering::Relaxed);
                        }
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

/// cpal opens a Mac output device's microphone instead of a tap when the device can also record
/// (AirPods, a headset, most audio interfaces), and the tap's API is missing before macOS 14.6.
#[cfg(target_os = "macos")]
mod mac {
    use cpal::traits::DeviceTrait;

    pub fn tappable(device: &cpal::Device) -> bool {
        !device.supports_input() && version().is_some_and(|v| super::taps_on(&v))
    }

    fn version() -> Option<String> {
        let out = std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()?;
        String::from_utf8(out.stdout).ok()
    }
}

/// Whether a macOS version ("14.6", "26.5.2") has the process taps cpal records output with.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn taps_on(version: &str) -> bool {
    let mut parts = version.trim().split('.').map(|p| p.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten().unwrap_or(0)) {
        (Some(major), minor) => (major, minor) >= (14, 6),
        _ => false,
    }
}

#[test]
fn taps_from_macos_14_6() {
    assert!(taps_on("14.6"));
    assert!(taps_on("15.0.1"));
    assert!(taps_on("26.5.2\n"));
    assert!(!taps_on("14.5"));
    assert!(!taps_on("13.7.2"));
    assert!(!taps_on("11"));
    assert!(!taps_on(""));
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

#[test]
fn classifies_stereo_bursts_by_dominant_band_even_with_opposite_phase() {
    for (hz, expected) in [(100., 0), (1000., 1), (8000., 2)] {
        let mut bands = Bands::new(48000, 2);
        for n in 0..480 {
            let x = (std::f32::consts::TAU * hz * n as f32 / 48000.).sin();
            bands.add(x, 0);
            bands.add(-x, 1);
        }
        assert_eq!(bands.take(), expected);
    }
    assert_eq!(
        [
            strength(0.025, 0.01),
            strength(0.05, 0.01),
            strength(0.2, 0.01)
        ],
        [0, 1, 2]
    );
}
