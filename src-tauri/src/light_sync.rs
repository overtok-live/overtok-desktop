//! One session on this PC, independent of the scene or LIVE. Only light commands and
//! activity state cross the webview boundary. The audio never leaves the capture callback.
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[cfg(any(windows, target_os = "macos"))]
mod capture;
#[cfg(any(windows, target_os = "macos", test))]
mod lan;

#[derive(Clone, Deserialize, Serialize, PartialEq, Debug)]
pub struct Light {
    sku: String,
    device: String,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Keep,
    Fixed,
    Sequence,
    Intensity,
    Frequency,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    mode: Mode,
    colors: Vec<u32>,
    brightness: u8,
    // Tenths of normal speed.
    rate: u8,
}
impl Profile {
    fn audio(&self) -> bool {
        matches!(
            self.mode,
            Mode::Sequence | Mode::Intensity | Mode::Frequency
        )
    }
    fn valid(&self) -> bool {
        (10..=50).contains(&self.rate)
            && (1..=100).contains(&self.brightness)
            && valid_colors(&self.colors)
            && match self.mode {
                Mode::Frequency | Mode::Intensity => self.colors.len() == 3,
                Mode::Fixed | Mode::Keep => self.colors.len() == 1,
                Mode::Sequence => true,
            }
    }
}

#[derive(Clone, Serialize)]
pub struct Status {
    profiles: Vec<Profile>,
    shades: Vec<Option<String>>,
    phase: &'static str,
    lights: Vec<Light>,
    color: Option<String>,
    speed: u8,
    audio: bool,
    /// The colours the beats take turns through, as 0xRRGGBB.
    colors: Vec<u32>,
}

/// Pink, orange, teal, blue and purple: the beat colours until the streamer picks their own.
pub const BEAT_COLORS: [u32; 5] = [0xff2d74, 0xff7e20, 0x1ce0b5, 0x1c92ff, 0xac3cff];

fn valid_colors(colors: &[u32]) -> bool {
    (1..=5).contains(&colors.len()) && colors.iter().all(|c| *c <= 0xffffff)
}

#[derive(Clone, Copy, Deserialize)]
struct Levels {
    peak: u8,
    low: u8,
}

/// A null frame is the previous colour (or the dark half of a strobe).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    step_ms: Option<u64>,
    levels: Option<Levels>,
    lights: Vec<Light>,
    frames: Vec<Option<u32>>,
    strobe: bool,
}

#[tauri::command]
pub fn play_light_sequence(state: tauri::State<LightSync>, job: Job) -> bool {
    if job.step_ms.is_some_and(|ms| !(170..=600).contains(&ms))
        || job
            .levels
            .is_some_and(|l| !job.strobe || l.low == 0 || l.low >= l.peak || l.peak > 100)
        || !(2..=30).contains(&job.frames.len())
        || job.frames.iter().flatten().any(|c| *c > 0xffffff)
        || job.lights.is_empty()
        || job.lights.len() > 5
        || (job.strobe
            && job
                .frames
                .iter()
                .enumerate()
                .any(|(i, c)| c.is_some() != (i % 2 == 0)))
    {
        return false;
    }
    let current = state.0.lock().unwrap();
    let Some(session) = current.as_ref() else {
        return false;
    };
    let status = session.status.lock().unwrap();
    (status.speed > 1 || !status.profiles.is_empty())
        && matches!(status.phase, "waiting" | "playing" | "ready" | "effect")
        && job.lights.iter().all(|light| status.lights.contains(light))
        && session.jobs.try_send(job).is_ok()
}

struct Session {
    jobs: std::sync::mpsc::SyncSender<Job>,
    status: Arc<Mutex<Status>>,
    cancel: std::sync::mpsc::Sender<()>,
    worker: std::thread::JoinHandle<()>,
}

#[derive(Default)]
pub struct LightSync(Mutex<Option<Session>>);

impl LightSync {
    pub fn stop(&self) {
        stop(&mut self.0.lock().unwrap());
    }
}

fn stop(current: &mut Option<Session>) {
    if let Some(session) = current.take() {
        let _ = session.cancel.send(());
        // Release port 4002 and restore colours before another session starts.
        let _ = session.worker.join();
    }
}

fn snapshot(current: &Option<Session>) -> Status {
    match current {
        Some(session) => session.status.lock().unwrap().clone(),
        None => Status {
            phase: "off",
            profiles: vec![],
            shades: vec![],
            color: None,
            speed: 1,
            audio: false,
            lights: vec![],
            colors: BEAT_COLORS.to_vec(),
        },
    }
}

#[tauri::command]
pub fn light_sync(state: tauri::State<LightSync>) -> Status {
    snapshot(&state.0.lock().unwrap())
}

#[tauri::command]
pub async fn set_light_sync(
    state: tauri::State<'_, LightSync>,
    lights: Vec<Light>,
    speed: Option<u8>,
    audio: Option<bool>,
    colors: Option<Vec<u32>>,
    profiles: Option<Vec<Profile>>,
) -> Result<Status, ()> {
    let mut current = state.0.lock().unwrap();
    let speed = speed.unwrap_or(1);
    let profiles = profiles.unwrap_or_default();
    let audio = if profiles.is_empty() {
        audio.unwrap_or(true)
    } else {
        profiles.iter().any(Profile::audio)
    };
    let colors = colors.unwrap_or_else(|| BEAT_COLORS.to_vec());
    if !(1..=3).contains(&speed)
        || !valid_colors(&colors)
        || lights.len() > 5
        || (!profiles.is_empty()
            && (profiles.len() != lights.len() || !profiles.iter().all(Profile::valid)))
        || lights.iter().any(|l| {
            l.sku.is_empty() || l.device.is_empty() || l.sku.len() > 32 || l.device.len() > 64
        })
    {
        return Err(());
    }
    // Editing a palette or dragging a slider must not restart discovery or interrupt playback.
    if let Some(session) = current.as_ref().filter(|_| !profiles.is_empty()) {
        let mut status = session.status.lock().unwrap();
        if !status.profiles.is_empty()
            && status.lights == lights
            && status.audio == audio
            && !matches!(status.phase, "audio" | "missing")
        {
            status.profiles = profiles;
            return Ok(status.clone());
        }
    }
    stop(&mut current);
    if !lights.is_empty() && (audio || speed > 1 || !profiles.is_empty()) {
        #[cfg(not(any(windows, target_os = "macos")))]
        return Err(());
        #[cfg(any(windows, target_os = "macos"))]
        {
            let status = Arc::new(Mutex::new(Status {
                phase: "searching",
                shades: vec![],
                profiles,
                speed,
                audio,
                color: None,
                lights: lights.clone(),
                colors,
            }));
            let shared = status.clone();
            let (jobs, queue) = std::sync::mpsc::sync_channel(8);
            let (cancel, rx) = std::sync::mpsc::channel();
            let worker = std::thread::Builder::new()
                .spawn(move || {
                    let update = |phase, color: Option<&str>| {
                        let mut status = shared.lock().unwrap();
                        if status.color.as_deref() != color {
                            status.color = color.map(str::to_owned);
                        }
                        if matches!(phase, "missing" | "audio") {
                            status.shades.clear();
                        }
                        status.phase = phase;
                    };

                    if let Err(phase) = run(&lights, rx, queue, speed, audio, &update, &shared) {
                        update(phase, None);
                    }
                })
                .map_err(|_| ())?;
            *current = Some(Session {
                status,
                cancel,
                worker,
                jobs,
            });
        }
    }
    Ok(snapshot(&current))
}

/// Changes the running session's beat colours in place: the lights keep following the music, with
/// no search for them again. Without a session there's nothing to change; the dashboard keeps the
/// colours and passes them to `set_light_sync`.
#[tauri::command]
pub fn set_light_sync_colors(
    state: tauri::State<LightSync>,
    colors: Vec<u32>,
) -> Result<Status, ()> {
    if !valid_colors(&colors) {
        return Err(());
    }
    let current = state.0.lock().unwrap();
    if let Some(session) = current.as_ref() {
        session.status.lock().unwrap().colors = colors;
    }
    Ok(snapshot(&current))
}

#[cfg(any(windows, target_os = "macos"))]
fn run(
    lights: &[Light],
    cancel: std::sync::mpsc::Receiver<()>,
    jobs: std::sync::mpsc::Receiver<Job>,
    speed: u8,
    audio: bool,
    update: &dyn Fn(&'static str, Option<&str>),
    shared: &Mutex<Status>,
) -> Result<(), &'static str> {
    use std::time::{Duration, Instant};
    let mut room = lan::Room::find(lights, &cancel).ok_or("missing")?;
    let mut input = if audio {
        Some(capture::Input::open().ok_or("audio")?)
    } else {
        None
    };
    let mut check = Instant::now();
    let mut heard = None;
    let mut color = None;
    let idle = if audio { "waiting" } else { "ready" };
    update(idle, None);
    loop {
        let now = Instant::now();
        {
            let state = shared.lock().unwrap();
            room.configure(&state.profiles).ok_or("missing")?;
        }
        for job in jobs.try_iter().take(8) {
            room.start(job, now);
        }
        room.tick(now, speed).ok_or("missing")?;
        if let Some(device) = input.as_mut() {
            if check.elapsed() >= Duration::from_secs(2) {
                if device.changed() {
                    *device = capture::Input::open().ok_or("audio")?;
                }
                check = Instant::now();
            }
            let (sound, beat) = device.read();
            if sound {
                heard = Some(now);
            }
            if let Some((level, band)) = beat {
                let colors = shared.lock().unwrap().colors.clone();
                color = Some(room.react(&colors, level, band).ok_or("missing")?);
            }
            if heard.is_some_and(|t: Instant| t.elapsed() > Duration::from_secs(2)) {
                room.restore();
                heard = None;
                color = None;
            }
        }
        {
            let mut status = shared.lock().unwrap();
            if !status.profiles.is_empty() {
                status.shades = room.shades();
            }
        }
        if room.busy() {
            update("effect", room.shown());
        } else if heard.is_some() {
            update("playing", color.as_deref());
        } else {
            update(idle, None);
        }
        room.check().ok_or("missing")?;
        let pause = room.wait(now).min(Duration::from_millis(40));
        if !matches!(
            cancel.recv_timeout(pause),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beat_colours_are_one_to_five_rgb_values() {
        assert!(valid_colors(&BEAT_COLORS));
        assert!(valid_colors(&[0x000000]));
        assert!(!valid_colors(&[]));
        assert!(!valid_colors(&[0xffffff; 6]));
        assert!(!valid_colors(&[0x1000000]));
    }
}
