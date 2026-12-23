//! What Spotify is playing on this PC, for the Now playing overlay (ADR 0058). Between
//! `now_playing_start` and `now_playing_stop` a thread reads Spotify once a second while it plays,
//! less often otherwise (Windows' media
//! controls, AppleScript on macOS, MPRIS on Linux) and hands the window that asked a `now-playing`
//! event when the song, the play state or the position (a seek) changed, and every 15 s anyway so
//! the API knows the app is still there. The dashboard forwards it; nothing here is stored or
//! logged, and nothing here talks to the API.

#[cfg(any(target_os = "linux", test))]
mod mpris;
#[cfg(any(target_os = "macos", test))]
mod osascript;
#[cfg(any(windows, test))]
mod smtc;

use serde::Serialize;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State, Url, WebviewWindow};

pub const EVENT: &str = "now-playing";
/// How often Spotify is read while it plays.
const POLL: Duration = Duration::from_secs(1);
/// How often it's read while paused or closed: each read costs work (on a Mac, a program started),
/// and only pressing play changes anything.
const IDLE_POLL: Duration = Duration::from_secs(3);
/// How often the latest reading goes out even when nothing changed (the API empties the overlay
/// after 60 s without one).
const HEARTBEAT: Duration = Duration::from_secs(15);
/// A position this far from where the last reading said it would be is a seek.
const SEEK_MS: u64 = 2_000;
/// The longest title, artist or album sent (`NOW_PLAYING_TEXT_MAX`).
const TEXT_MAX: usize = 200;
/// The longest cover sent, a URL or a data URL (`NOW_PLAYING_ART_MAX`).
pub const ART_MAX: usize = 12_000;
/// The longest position or length sent: a day.
const MS_MAX: u64 = 86_400_000;
/// Spotify's image hosts, the only ones a cover may point at.
const ART_HOSTS: [&str; 2] = [".scdn.co", ".spotifycdn.com"];

/// What a reader saw, before it's cleaned up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Raw {
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub art: Option<String>,
    pub position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// One read of Spotify.
#[derive(Clone, Debug, PartialEq)]
pub enum Sample {
    /// Spotify closed, stopped or with nothing loaded.
    Nothing,
    /// macOS refused the Automation permission (-1743).
    Blocked,
    Track(Raw),
}

/// A song as the dashboard gets it (`NowPlayingTrack` without `state`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// When the position was read (epoch ms).
    pub at: u64,
    /// When this song started playing or got paused (epoch ms).
    pub since: u64,
}

/// The `now-playing` event's payload.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Reading {
    None {
        #[serde(skip_serializing_if = "is_false")]
        blocked: bool,
    },
    Playing(Track),
    Paused(Track),
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Reading {
    fn track(&self) -> Option<&Track> {
        match self {
            Reading::Playing(track) | Reading::Paused(track) => Some(track),
            Reading::None { .. } => None,
        }
    }

    fn same_state(&self, other: &Reading) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

fn same_song(a: &Track, b: &Track) -> bool {
    a.title == b.title && a.artist == b.artist && a.album == b.album
}

/// A text as sent: trimmed, at most 200 UTF-16 units (how the dashboard and the API count it, so an
/// emoji counts 2 and a long title with emoji is cut here, never refused there).
fn clip(text: &str) -> String {
    let mut units = 0;
    text.trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= TEXT_MAX
        })
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// A cover the overlay may draw: an https image on Spotify's hosts (an
/// `open.spotify.com/image/<id>` link becomes `i.scdn.co/image/<id>`), or a small JPEG data URL.
pub fn spotify_art(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() > ART_MAX {
        return None;
    }
    if value.starts_with("data:") {
        let data = value.strip_prefix("data:image/jpeg;base64,")?;
        let ok = !data.is_empty()
            && data
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=');
        return ok.then(|| value.to_string());
    }
    let mut url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "open.spotify.com" {
        let id = url.path().strip_prefix("/image/")?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        return Some(format!("https://i.scdn.co/image/{id}"));
    }
    if !ART_HOSTS.iter().any(|end| host.ends_with(end)) {
        return None;
    }
    url.set_scheme("https").ok()?;
    let url = url.to_string();
    (url.len() <= ART_MAX).then_some(url)
}

/// The reading to send for a sample: cleaned up, with `since` kept from the last reading while
/// the state and the song stay the same.
pub fn reading(prev: Option<&Reading>, sample: Sample, now: u64) -> Reading {
    let raw = match sample {
        Sample::Nothing => return Reading::None { blocked: false },
        Sample::Blocked => return Reading::None { blocked: true },
        Sample::Track(raw) => raw,
    };
    let title = clip(&raw.title);
    if title.is_empty() {
        return Reading::None { blocked: false };
    }
    let duration_ms = raw.duration_ms.filter(|ms| (1..=MS_MAX).contains(ms));
    let position_ms = raw
        .position_ms
        .filter(|ms| *ms <= MS_MAX)
        .map(|ms| duration_ms.map_or(ms, |end| ms.min(end)));
    let mut track = Track {
        title,
        artist: clip(&raw.artist),
        album: raw
            .album
            .as_deref()
            .map(clip)
            .filter(|album| !album.is_empty()),
        art: raw.art.as_deref().and_then(spotify_art),
        position_ms,
        duration_ms,
        at: now,
        since: now,
    };
    let kept = match (prev, raw.playing) {
        (Some(Reading::Playing(before)), true) | (Some(Reading::Paused(before)), false) => {
            same_song(before, &track).then_some(before.since)
        }
        _ => None,
    };
    track.since = kept.unwrap_or(now);
    if raw.playing {
        Reading::Playing(track)
    } else {
        Reading::Paused(track)
    }
}

/// Whether a reading is news to the dashboard: another song, state or cover, or a seek.
pub fn changed(prev: Option<&Reading>, next: &Reading) -> bool {
    let Some(prev) = prev else { return true };
    if !prev.same_state(next) {
        return true;
    }
    let (Some(before), Some(after)) = (prev.track(), next.track()) else {
        // Both none: news only if the permission changed.
        return prev != next;
    };
    if !same_song(before, after)
        || before.art != after.art
        || before.duration_ms != after.duration_ms
    {
        return true;
    }
    match (before.position_ms, after.position_ms) {
        (Some(was), Some(is)) => {
            let moved = if matches!(prev, Reading::Playing(_)) {
                after.at.saturating_sub(before.at)
            } else {
                0
            };
            let expected = was.saturating_add(moved);
            is.abs_diff(expected) > SEEK_MS
        }
        (None, None) => false,
        _ => true,
    }
}

/// How long until the next read.
fn next_read(reading: &Reading) -> Duration {
    match reading {
        Reading::Playing(_) => POLL,
        Reading::Paused(_) | Reading::None { .. } => IDLE_POLL,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
use smtc::Reader;

#[cfg(target_os = "macos")]
use osascript::Reader;

#[cfg(target_os = "linux")]
use mpris::Reader;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
struct Reader;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl Reader {
    fn new() -> Self {
        Reader
    }
    fn read(&mut self) -> Sample {
        Sample::Nothing
    }
}

enum Control {
    Stop,
    /// Send the latest reading now (the page loaded again).
    Resend,
}

/// The running reader: the window it reports to and how to reach it.
#[derive(Default)]
pub struct NowPlaying(Mutex<Option<(String, mpsc::Sender<Control>)>>);

fn run(app: AppHandle, label: String, control: mpsc::Receiver<Control>) {
    let mut reader = Reader::new();
    let mut last: Option<Reading> = None;
    let mut sent_at: Option<Instant> = None;
    let mut resend = true;
    loop {
        let next = reading(last.as_ref(), reader.read(), now_ms());
        let due = sent_at.is_none_or(|at| at.elapsed() >= HEARTBEAT);
        if resend || due || changed(last.as_ref(), &next) {
            let _ = app.emit_to(label.as_str(), EVENT, &next);
            sent_at = Some(Instant::now());
            resend = false;
        }
        let wait = next_read(&next);
        last = Some(next);
        match control.recv_timeout(wait) {
            Ok(Control::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Ok(Control::Resend) => resend = true,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Starts reading Spotify for the calling window; a second call sends the latest reading again.
#[tauri::command]
pub fn now_playing_start(
    window: WebviewWindow,
    state: State<'_, NowPlaying>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut current = state.0.lock().map_err(|_| "busy".to_string())?;
    if let Some((running, control)) = current.as_ref() {
        if *running == label && control.send(Control::Resend).is_ok() {
            return Ok(());
        }
    }
    if let Some((_, control)) = current.take() {
        let _ = control.send(Control::Stop);
    }
    let (control, receiver) = mpsc::channel();
    let app = window.app_handle().clone();
    let thread_label = label.clone();
    std::thread::Builder::new()
        .name("now-playing".into())
        .spawn(move || run(app, thread_label, receiver))
        .map_err(|err| err.to_string())?;
    *current = Some((label, control));
    Ok(())
}

/// Stops reading Spotify.
#[tauri::command]
pub fn now_playing_stop(state: State<'_, NowPlaying>) {
    if let Ok(mut current) = state.0.lock() {
        if let Some((_, control)) = current.take() {
            let _ = control.send(Control::Stop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(title: &str, playing: bool, position_ms: u64) -> Raw {
        Raw {
            playing,
            title: title.into(),
            artist: "Artist".into(),
            album: Some("Album".into()),
            art: None,
            position_ms: Some(position_ms),
            duration_ms: Some(200_000),
        }
    }

    fn read(
        prev: Option<&Reading>,
        title: &str,
        playing: bool,
        position_ms: u64,
        now: u64,
    ) -> Reading {
        reading(prev, Sample::Track(raw(title, playing, position_ms)), now)
    }

    #[test]
    fn the_same_reading_is_no_news() {
        let a = read(None, "Song", false, 10_000, 1_000);
        let b = read(Some(&a), "Song", false, 10_000, 2_000);
        assert!(changed(None, &a));
        assert!(!changed(Some(&a), &b));
        let none = reading(None, Sample::Nothing, 1_000);
        assert!(!changed(
            Some(&none),
            &reading(Some(&none), Sample::Nothing, 2_000)
        ));
    }

    #[test]
    fn another_song_is_news() {
        let a = read(None, "Song", true, 10_000, 1_000);
        let b = read(Some(&a), "Other song", true, 11_000, 2_000);
        assert!(changed(Some(&a), &b));
    }

    #[test]
    fn a_pause_is_news() {
        let a = read(None, "Song", true, 10_000, 1_000);
        let b = read(Some(&a), "Song", false, 11_000, 2_000);
        assert!(changed(Some(&a), &b));
        let none = reading(Some(&b), Sample::Nothing, 3_000);
        assert!(changed(Some(&b), &none));
        let blocked = reading(Some(&none), Sample::Blocked, 4_000);
        assert!(changed(Some(&none), &blocked));
    }

    #[test]
    fn a_drift_is_not_news_but_a_seek_is() {
        let a = read(None, "Song", true, 10_000, 1_000);
        // One second later the song is a second further, give or take one.
        let drift = read(Some(&a), "Song", true, 12_000, 2_000);
        assert!(!changed(Some(&a), &drift));
        let seek = read(Some(&a), "Song", true, 16_000, 2_000);
        assert!(changed(Some(&a), &seek));
        // Paused, the position should stay put.
        let paused = read(None, "Song", false, 10_000, 1_000);
        assert!(!changed(
            Some(&paused),
            &read(Some(&paused), "Song", false, 11_000, 2_000)
        ));
        assert!(changed(
            Some(&paused),
            &read(Some(&paused), "Song", false, 15_000, 2_000)
        ));
    }

    #[test]
    fn since_stays_while_the_state_and_song_stay() {
        let a = read(None, "Song", true, 10_000, 1_000);
        let b = read(Some(&a), "Song", true, 11_000, 2_000);
        let c = read(Some(&b), "Song", true, 12_000, 3_000);
        assert_eq!(c.track().unwrap().since, 1_000);
        assert_eq!(c.track().unwrap().at, 3_000);
        let paused = read(Some(&c), "Song", false, 12_000, 4_000);
        assert_eq!(paused.track().unwrap().since, 4_000);
        let next = read(Some(&paused), "Song", false, 12_000, 5_000);
        assert_eq!(next.track().unwrap().since, 4_000);
        let other = read(Some(&next), "Other song", false, 0, 6_000);
        assert_eq!(other.track().unwrap().since, 6_000);
    }

    #[test]
    fn texts_are_trimmed_to_200_characters_and_an_empty_title_is_none() {
        let long = "é".repeat(250);
        let r = reading(
            None,
            Sample::Track(Raw {
                title: long.clone(),
                artist: format!("  {long}"),
                album: Some("".into()),
                ..raw("x", true, 0)
            }),
            1,
        );
        let track = r.track().unwrap();
        assert_eq!(track.title.chars().count(), 200);
        assert_eq!(track.artist.chars().count(), 200);
        assert_eq!(track.album, None);
        // Emoji are 2 UTF-16 units each, as the dashboard counts: never one past its 200.
        let emoji = reading(
            None,
            Sample::Track(Raw {
                title: format!("{}{}", "a".repeat(190), "🎵".repeat(11)),
                ..raw("x", true, 0)
            }),
            1,
        );
        let title = &emoji.track().unwrap().title;
        assert_eq!(title.encode_utf16().count(), 200);
        assert!(title.ends_with("🎵🎵🎵🎵🎵"));
        assert_eq!(
            reading(None, Sample::Track(raw("   ", true, 0)), 1),
            Reading::None { blocked: false }
        );
    }

    #[test]
    fn covers_only_from_spotify() {
        assert_eq!(
            spotify_art("https://open.spotify.com/image/ab67616d0000b273abc").as_deref(),
            Some("https://i.scdn.co/image/ab67616d0000b273abc")
        );
        assert_eq!(
            spotify_art("https://i.scdn.co/image/ab67616d0000b273abc").as_deref(),
            Some("https://i.scdn.co/image/ab67616d0000b273abc")
        );
        assert!(spotify_art("https://image-cdn-ak.spotifycdn.com/image/ab67").is_some());
        assert!(spotify_art("https://evil.com/i.scdn.co/image/x").is_none());
        assert!(spotify_art("https://scdn.co.evil.com/image/x").is_none());
        assert!(spotify_art("https://user@i.scdn.co/image/x").is_none());
        assert!(spotify_art("https://i.scdn.co:8443/image/x").is_none());
        assert!(spotify_art("https://open.spotify.com/track/abc").is_none());
        assert!(spotify_art("file:///Users/me/cover.jpg").is_none());
        assert!(spotify_art("data:image/jpeg;base64,/9j/4AAQ").is_some());
        assert!(spotify_art("data:image/svg+xml;base64,PHN2Zz4=").is_none());
        assert!(spotify_art(&format!("data:image/jpeg;base64,{}", "A".repeat(ART_MAX))).is_none());
    }

    #[test]
    fn the_payload_is_camel_case_without_unknowns() {
        let none = serde_json::to_value(Reading::None { blocked: false }).unwrap();
        assert_eq!(none, serde_json::json!({ "state": "none" }));
        let blocked = serde_json::to_value(Reading::None { blocked: true }).unwrap();
        assert_eq!(
            blocked,
            serde_json::json!({ "state": "none", "blocked": true })
        );
        let full = read(None, "Song", true, 10_000, 1_000);
        assert_eq!(
            serde_json::to_value(&full).unwrap(),
            serde_json::json!({
                "state": "playing", "title": "Song", "artist": "Artist", "album": "Album",
                "positionMs": 10_000, "durationMs": 200_000, "at": 1_000, "since": 1_000
            })
        );
        let bare = reading(
            None,
            Sample::Track(Raw {
                playing: false,
                title: "Song".into(),
                artist: "A".into(),
                ..Raw::default()
            }),
            5,
        );
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            serde_json::json!({ "state": "paused", "title": "Song", "artist": "A", "at": 5, "since": 5 })
        );
    }
}
