//! Govee LAN API. Discover by SKU + device, never take a destination from the dashboard.
//! Snapshot every selected lamp before touching any. A partial match changes nothing.
use super::{Light, Mode, Profile};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

#[derive(Deserialize, Clone, Copy)]
struct Color {
    r: u8,
    g: u8,
    b: u8,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct Original {
    color: Color,
    color_tem_in_kelvin: u16,
    on_off: u8,
    brightness: u8,
}

struct Playback {
    steps: std::collections::VecDeque<Option<u32>>,
    strobe: Option<super::Levels>,
    step: Option<Duration>,
    color: u32,
    shown: Option<String>,
    next: Instant,
}

struct Lamp {
    profile: Option<Profile>,
    base: Option<u32>,
    beat: usize,
    light: Light,
    playing: Option<Playback>,
    dirty: bool,
    brightness_changed: bool,
    last_step: Option<Instant>,
    address: SocketAddr,
    original: Option<Original>,
    seen: Instant,
}

// Approximate the light's brightness for the dashboard preview.
fn dimmed(rgb: u32, percent: u8) -> String {
    let [_, r, g, b] = rgb
        .to_be_bytes()
        .map(|v| (u16::from(v) * u16::from(percent) / 100) as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

impl Lamp {
    fn new(address: SocketAddr, light: Light) -> Self {
        Self {
            light,
            profile: None,
            base: None,
            beat: 0,
            address,
            playing: None,
            dirty: false,
            brightness_changed: false,
            last_step: None,
            original: None,
            seen: Instant::now(),
        }
    }

    fn wake(&mut self, socket: &UdpSocket) -> Option<()> {
        if !self.dirty && self.original?.on_off == 0 {
            send(socket, self.address, "turn", json!({"value":1}))?;
        }
        self.dirty = true;
        Some(())
    }

    fn brightness(&mut self, socket: &UdpSocket, value: u8) -> Option<()> {
        self.brightness_changed = true;
        send(socket, self.address, "brightness", json!({"value":value}))
    }

    fn restore(&mut self, socket: &UdpSocket) {
        if !self.dirty {
            return;
        }
        if let Some(old) = self.original {
            let _ = paint(socket, self.address, old.color, old.color_tem_in_kelvin);
            if self.brightness_changed {
                let _ = send(
                    socket,
                    self.address,
                    "brightness",
                    json!({"value":old.brightness}),
                );
            }
            if old.on_off == 0 {
                let _ = send(socket, self.address, "turn", json!({"value":0}));
            }
        }
        self.brightness_changed = false;
        self.dirty = false;
    }

    fn resume(&mut self, socket: &UdpSocket) -> Option<()> {
        if let Some(rgb) = self.base {
            self.wake(socket)?;
            let [_, r, g, b] = rgb.to_be_bytes();
            paint(socket, self.address, Color { r, g, b }, 0)?;
            if let Some(p) = self.profile.as_ref().filter(|p| p.mode == Mode::Fixed) {
                self.brightness(socket, p.brightness)?;
            } else if self.brightness_changed {
                self.brightness(socket, self.original?.brightness)?;
                self.brightness_changed = false;
            }
        } else {
            self.restore(socket);
        }
        Some(())
    }

    fn tick(&mut self, socket: &UdpSocket, now: Instant, interval: Duration) -> Option<()> {
        let Some(mut play) = self.playing.take() else {
            return Some(());
        };
        if now >= play.next {
            let Some(frame) = play.steps.pop_front() else {
                return self.resume(socket);
            };
            self.wake(socket)?;
            let old = self.original?;
            if let Some(rgb) = frame {
                let [_, r, g, b] = rgb.to_be_bytes();
                if play.strobe.is_none() || play.shown.is_none() {
                    paint(socket, self.address, Color { r, g, b }, 0)?;
                }
                play.color = rgb;
                if let Some(levels) = play.strobe {
                    self.brightness(socket, levels.peak)?;
                    play.shown = Some(dimmed(rgb, levels.peak));
                } else {
                    play.shown = Some(format!("#{rgb:06x}"));
                    if self.brightness_changed
                        && !self.profile.as_ref().is_some_and(|p| p.mode == Mode::Fixed)
                    {
                        self.brightness(socket, old.brightness)?;
                        self.brightness_changed = false;
                    }
                }
            } else if let Some(levels) = play.strobe {
                play.shown = Some(dimmed(play.color, levels.low));
                self.brightness(socket, levels.low)?;
            } else {
                let Color { r, g, b } = old.color;
                play.shown = Some(format!("#{r:02x}{g:02x}{b:02x}"));
                paint(socket, self.address, old.color, old.color_tem_in_kelvin)?;
            }
            // Never catch up with a burst after the PC wakes from sleep.
            self.last_step = Some(now);
            play.next = now + play.step.unwrap_or(interval);
        }
        self.playing = Some(play);
        Some(())
    }
}

pub struct Room {
    socket: UdpSocket,
    lamps: Vec<Lamp>,
    next: usize,
    ping: Instant,
}

fn send(socket: &UdpSocket, address: SocketAddr, cmd: &str, data: Value) -> Option<()> {
    let packet = json!({"msg":{"cmd":cmd,"data":data}});
    socket
        .send_to(packet.to_string().as_bytes(), address)
        .ok()?;
    Some(())
}

fn paint(
    socket: &UdpSocket,
    address: SocketAddr,
    Color { r, g, b }: Color,
    white: u16,
) -> Option<()> {
    send(
        socket,
        address,
        "colorwc",
        json!({"color":{"r":r,"g":g,"b":b},"colorTemInKelvin":white}),
    )
}

fn matching(packet: &Value, source: Ipv4Addr, lights: &[Light]) -> Option<usize> {
    let data = &packet["data"];
    if !source.is_private() || packet["cmd"] != "scan" || data["ip"] != source.to_string() {
        return None;
    }
    lights.iter().position(|l| {
        data["sku"] == l.sku
            && data["device"]
                .as_str()
                .is_some_and(|d| d.eq_ignore_ascii_case(&l.device))
    })
}

fn receive(socket: &UdpSocket) -> Option<(Ipv4Addr, Value)> {
    let mut buf = [0; 2048];
    let (n, SocketAddr::V4(from)) = socket.recv_from(&mut buf).ok()? else {
        return None;
    };
    let mut packet = serde_json::from_slice::<Value>(&buf[..n]).ok()?;
    Some((*from.ip(), packet.get_mut("msg")?.take()))
}

impl Room {
    pub fn find(lights: &[Light], cancel: &Receiver<()>) -> Option<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 4002)).ok()?;
        socket
            .set_read_timeout(Some(Duration::from_millis(50)))
            .ok()?;
        let mut found = (0..lights.len()).map(|_| None::<Lamp>).collect::<Vec<_>>();
        for _ in 0..3 {
            socket
                .send_to(
                    br#"{"msg":{"cmd":"scan","data":{"account_topic":"reserve"}}}"#,
                    "239.255.255.250:4001",
                )
                .ok()?;
            for lamp in found.iter().flatten().filter(|l| l.original.is_none()) {
                send(&socket, lamp.address, "devStatus", json!({}))?;
            }
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(1) {
                if cancel.try_recv().is_ok() {
                    return None;
                }
                let Some((ip, packet)) = receive(&socket) else {
                    continue;
                };
                if let Some(i) = matching(&packet, ip, lights) {
                    if found[i].is_none() && !found.iter().flatten().any(|l| l.address.ip() == ip) {
                        found[i] = Some(Lamp::new((ip, 4003).into(), lights[i].clone()));
                        send(&socket, (ip, 4003).into(), "devStatus", json!({}))?;
                    }
                } else if packet["cmd"] == "devStatus" {
                    let Some(lamp) = found.iter_mut().flatten().find(|l| l.address.ip() == ip)
                    else {
                        continue;
                    };
                    lamp.original = serde_json::from_value(packet["data"].clone()).ok();
                    if found
                        .iter()
                        .all(|l| l.as_ref().is_some_and(|l| l.original.is_some()))
                    {
                        socket.set_nonblocking(true).ok()?;
                        return Some(Self {
                            socket,
                            lamps: found.into_iter().flatten().collect(),
                            next: 0,
                            ping: Instant::now(),
                        });
                    }
                }
            }
        }
        None
    }

    pub fn configure(&mut self, profiles: &[Profile]) -> Option<()> {
        for (lamp, p) in self.lamps.iter_mut().zip(profiles) {
            if lamp.profile.as_ref() == Some(p) {
                continue;
            }
            let old = lamp.profile.replace(p.clone());
            if old.as_ref().is_some_and(|o| {
                o.mode == p.mode
                    && o.colors == p.colors
                    && (p.mode != Mode::Fixed || o.brightness == p.brightness)
            }) {
                continue;
            }
            lamp.beat = 0;
            if p.audio() && old.is_some_and(|o| o.audio()) {
                continue;
            }
            lamp.base = (p.mode == Mode::Fixed).then_some(p.colors[0]);
            if lamp.playing.is_none() {
                lamp.resume(&self.socket)?;
            }
        }
        Some(())
    }

    #[cfg(test)]
    pub fn beat(&mut self, colors: &[u32]) -> Option<String> {
        self.react(colors, 0, 0)
    }

    /// Paints the next of the streamer's beat colours (never empty, checked when they're set).
    pub fn react(&mut self, colors: &[u32], level: usize, band: usize) -> Option<String> {
        let rgb = colors[self.next % colors.len()];
        self.next = (self.next % colors.len() + 1) % colors.len();
        let mut shown = None;
        for lamp in &mut self.lamps {
            if let Some(p) = &lamp.profile {
                let index = match p.mode {
                    Mode::Keep | Mode::Fixed => continue,
                    Mode::Sequence => {
                        let i = lamp.beat;
                        lamp.beat = (i + 1) % p.colors.len();
                        i
                    }
                    Mode::Intensity => level,
                    Mode::Frequency => band,
                };
                let c = *p.colors.get(index)?;
                lamp.base = Some(c);
                shown.get_or_insert(c);
                if lamp.playing.is_none() {
                    lamp.resume(&self.socket)?;
                }
                continue;
            }
            let [_, r, g, b] = rgb.to_be_bytes();
            if lamp.playing.is_some() {
                continue;
            }
            lamp.wake(&self.socket)?;
            paint(&self.socket, lamp.address, Color { r, g, b }, 0)?;
        }
        Some(format!("#{:06x}", shown.unwrap_or(rgb)))
    }

    pub fn check(&mut self) -> Option<()> {
        for _ in 0..16 {
            let Some((ip, packet)) = receive(&self.socket) else {
                break;
            };
            if packet["cmd"] == "devStatus" {
                if let Some(lamp) = self.lamps.iter_mut().find(|l| l.address.ip() == ip) {
                    if let Ok(state) = serde_json::from_value::<Original>(packet["data"].clone()) {
                        lamp.seen = Instant::now();
                        // A manual change while idle becomes the new way back.
                        if !lamp.dirty
                            && lamp
                                .last_step
                                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
                        {
                            lamp.original = Some(state);
                        }
                    }
                }
            }
        }
        if self.ping.elapsed() >= Duration::from_secs(4) {
            for lamp in &self.lamps {
                if lamp.seen.elapsed() > Duration::from_secs(12) {
                    return None;
                }
                send(&self.socket, lamp.address, "devStatus", json!({}))?;
            }
            self.ping = Instant::now();
        }
        Some(())
    }

    pub fn restore(&mut self) {
        for lamp in &mut self.lamps {
            if lamp.profile.as_ref().is_some_and(|p| !p.audio()) {
                continue;
            }
            lamp.base = None;
            if lamp.playing.is_none() {
                lamp.restore(&self.socket);
            }
        }
    }

    pub fn start(&mut self, job: super::Job, now: Instant) {
        for lamp in &mut self.lamps {
            if job.lights.contains(&lamp.light) {
                let next = lamp
                    .last_step
                    .map_or(now, |old| now.max(old + Duration::from_millis(200)));
                lamp.playing = Some(Playback {
                    steps: job.frames.clone().into(),
                    step: job.step_ms.map(Duration::from_millis),
                    color: 0,
                    strobe: job
                        .strobe
                        .then_some(job.levels.unwrap_or(super::Levels { peak: 100, low: 1 })),
                    shown: None,
                    next,
                });
            }
        }
    }

    pub fn shades(&self) -> Vec<Option<String>> {
        self.lamps
            .iter()
            .map(|l| {
                l.playing
                    .as_ref()
                    .and_then(|p| p.shown.clone())
                    .or_else(|| l.base.map(|c| format!("#{c:06x}")))
            })
            .collect()
    }

    pub fn shown(&self) -> Option<&str> {
        self.lamps
            .iter()
            .find_map(|l| l.playing.as_ref()?.shown.as_deref())
    }

    pub fn busy(&self) -> bool {
        self.lamps.iter().any(|l| l.playing.is_some())
    }

    pub fn wait(&self, now: Instant) -> Duration {
        self.lamps
            .iter()
            .filter_map(|l| {
                l.playing
                    .as_ref()
                    .map(|p| p.next.saturating_duration_since(now))
            })
            .min()
            .unwrap_or(Duration::from_millis(40))
    }

    pub fn tick(&mut self, now: Instant, speed: u8) -> Option<()> {
        let interval = Duration::from_millis(600 / u64::from(speed.clamp(1, 3)));
        for lamp in &mut self.lamps {
            let pace = lamp.profile.as_ref().map_or(interval, |p| {
                Duration::from_millis(6000 / u64::from(p.rate))
            });
            lamp.tick(&self.socket, now, pace)?;
        }
        Some(())
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        for lamp in &mut self.lamps {
            lamp.restore(&self.socket);
        }
    }
}

#[cfg(test)]
mod tests;
