//! macOS: Spotify's AppleScript dictionary through `osascript`. The script asks only when Spotify
//! is already running (so it never opens it) and compiles the Spotify part only then (`run script`),
//! so a Mac without Spotify never sees a "Where is Spotify?" prompt. The first ask shows macOS's
//! "Overtok wants to control Spotify"; a refusal is error -1743.

use super::{Raw, Sample};

/// Between fields: the ASCII unit separator, never in a song's name.
const SEP: char = '\u{1f}';

/// One line: state, name, artist, album, duration (ms), position (s), artwork URL; empty when
/// Spotify is closed or stopped.
#[cfg(target_os = "macos")]
const SCRIPT: &str = r#"if application "Spotify" is running then
	return run script "tell application \"Spotify\"
		set playerState to player state
		if playerState is stopped then return \"\"
		if playerState is playing then
			set stateName to \"playing\"
		else
			set stateName to \"paused\"
		end if
		set sep to character id 31
		set theTrack to current track
		set pos to \"\"
		try
			set pos to player position
		end try
		set artUrl to \"\"
		try
			set artUrl to artwork url of theTrack
		end try
		return stateName & sep & (name of theTrack) & sep & (artist of theTrack) & sep & (album of theTrack) & sep & (duration of theTrack) & sep & pos & sep & artUrl
	end tell"
end if
return ""
"#;

#[cfg(target_os = "macos")]
pub struct Reader;

#[cfg(target_os = "macos")]
impl Reader {
    pub fn new() -> Self {
        Reader
    }

    pub fn read(&mut self) -> Sample {
        let Ok(out) = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", SCRIPT])
            .stdin(std::process::Stdio::null())
            .output()
        else {
            return Sample::Nothing;
        };
        if !out.status.success() {
            return if is_blocked(&String::from_utf8_lossy(&out.stderr)) {
                Sample::Blocked
            } else {
                Sample::Nothing
            };
        }
        parse_osascript(&String::from_utf8_lossy(&out.stdout))
            .map_or(Sample::Nothing, Sample::Track)
    }
}

/// Whether osascript failed because the streamer refused the Automation permission.
pub fn is_blocked(stderr: &str) -> bool {
    stderr.contains("-1743")
}

/// A number AppleScript wrote: `12.5`, `12,5` (a comma locale) or `1.25E+4`.
fn number(text: &str) -> Option<f64> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// The script's line as a raw reading; `None` when Spotify is closed, stopped, or the line is
/// not one the script writes (a name holding the separator).
pub fn parse_osascript(out: &str) -> Option<Raw> {
    let line = out.trim_end_matches(['\n', '\r']);
    let fields: Vec<&str> = line.split(SEP).collect();
    let [state, title, artist, album, duration, position, art] = fields[..] else {
        return None;
    };
    let playing = match state {
        "playing" => true,
        "paused" => false,
        _ => return None,
    };
    if title.trim().is_empty() {
        return None;
    }
    Some(Raw {
        playing,
        title: title.to_string(),
        artist: artist.to_string(),
        album: Some(album.to_string()),
        art: Some(art.trim().to_string()).filter(|art| !art.is_empty()),
        position_ms: number(position).map(|s| (s * 1000.0).round() as u64),
        duration_ms: number(duration).map(|ms| ms.round() as u64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(fields: &[&str]) -> String {
        format!("{}\n", fields.join("\u{1f}"))
    }

    #[test]
    fn reads_the_script_line() {
        let out = line(&[
            "playing",
            "Song",
            "Artist",
            "Album",
            "215000",
            "12.345",
            "https://i.scdn.co/image/ab67",
        ]);
        assert_eq!(
            parse_osascript(&out),
            Some(Raw {
                playing: true,
                title: "Song".into(),
                artist: "Artist".into(),
                album: Some("Album".into()),
                art: Some("https://i.scdn.co/image/ab67".into()),
                position_ms: Some(12_345),
                duration_ms: Some(215_000),
            })
        );
    }

    #[test]
    fn nothing_when_spotify_is_closed_or_stopped() {
        assert_eq!(parse_osascript(""), None);
        assert_eq!(parse_osascript("\n"), None);
        assert_eq!(
            parse_osascript(&line(&["stopped", "Song", "A", "B", "1", "0", ""])),
            None
        );
        assert_eq!(
            parse_osascript(&line(&["playing", " ", "A", "B", "1", "0", ""])),
            None
        );
    }

    #[test]
    fn a_title_with_commas_and_quotes() {
        let out = line(&[
            "paused",
            "Hello, \"World\", it's me",
            "A, B & C",
            "Live",
            "1.8E+5",
            "61,5",
            "",
        ]);
        let raw = parse_osascript(&out).unwrap();
        assert!(!raw.playing);
        assert_eq!(raw.title, "Hello, \"World\", it's me");
        assert_eq!(raw.artist, "A, B & C");
        assert_eq!(raw.duration_ms, Some(180_000));
        assert_eq!(raw.position_ms, Some(61_500));
        assert_eq!(raw.art, None);
    }

    #[test]
    fn missing_artwork_and_position() {
        let raw =
            parse_osascript(&line(&["playing", "Ad", "Spotify", "", "30000", "", ""])).unwrap();
        assert_eq!(raw.art, None);
        assert_eq!(raw.position_ms, None);
    }

    #[test]
    fn a_name_holding_the_separator_is_not_misread() {
        let out = line(&["playing", "Odd\u{1f}Song", "A", "B", "1000", "0", ""]);
        assert_eq!(parse_osascript(&out), None);
    }

    #[test]
    fn a_refused_permission_is_blocked() {
        assert!(is_blocked(
            "execution error: Not authorized to send Apple events to Spotify. (-1743)"
        ));
        assert!(!is_blocked(
            "execution error: Spotify got an error: Can’t get current track. (-1728)"
        ));
    }
}
