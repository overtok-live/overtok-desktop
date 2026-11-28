//! Linux: Spotify's MPRIS player on the session D-Bus (`org.mpris.MediaPlayer2.spotify`), read
//! without a property cache: Spotify never announces `Position`, so a cached one would stand still.

use super::Raw;

/// The player's fields, as read from D-Bus.
#[derive(Debug, Default)]
pub struct Mpris {
    pub status: String,
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub art_url: Option<String>,
    /// `mpris:length`, in microseconds.
    pub length_us: Option<i64>,
    /// `Position`, in microseconds.
    pub position_us: Option<i64>,
}

fn ms(us: Option<i64>) -> Option<u64> {
    us.filter(|us| *us >= 0).map(|us| (us / 1000) as u64)
}

/// The player's fields as a raw reading; `None` when stopped or without a song.
pub fn from_mpris(player: &Mpris) -> Option<Raw> {
    let playing = match player.status.as_str() {
        "Playing" => true,
        "Paused" => false,
        _ => return None,
    };
    let title = player.title.as_deref().unwrap_or_default();
    if title.trim().is_empty() {
        return None;
    }
    Some(Raw {
        playing,
        title: title.to_string(),
        artist: player.artists.join(", "),
        album: player.album.clone(),
        art: player.art_url.clone(),
        // Some Spotify builds answer 0 for Position whatever the song is at: while playing, 0
        // counts as unknown, or every reading would look like a seek.
        position_ms: ms(player.position_us).filter(|ms| !playing || *ms > 0),
        duration_ms: ms(player.length_us).filter(|ms| *ms > 0),
    })
}

#[cfg(target_os = "linux")]
pub use reader::Reader;

#[cfg(target_os = "linux")]
mod reader {
    use super::{from_mpris, Mpris};
    use crate::now_playing::Sample;
    use std::collections::HashMap;
    use zbus::blocking::{proxy::Builder, Connection, Proxy};
    use zbus::proxy::CacheProperties;
    use zbus::zvariant::{OwnedValue, Value};

    const BUS: &str = "org.mpris.MediaPlayer2.spotify";
    const PATH: &str = "/org/mpris/MediaPlayer2";
    const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

    pub struct Reader {
        connection: Option<Connection>,
    }

    fn inner<'a>(value: &'a Value<'a>) -> &'a Value<'a> {
        match value {
            Value::Value(boxed) => inner(boxed),
            other => other,
        }
    }

    fn text(value: Option<&OwnedValue>) -> Option<String> {
        match inner(value?) {
            Value::Str(text) => Some(text.to_string()),
            _ => None,
        }
    }

    fn texts(value: Option<&OwnedValue>) -> Vec<String> {
        match value.map(|value| inner(value)) {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| match inner(item) {
                    Value::Str(text) => Some(text.to_string()),
                    _ => None,
                })
                .collect(),
            Some(Value::Str(text)) => vec![text.to_string()],
            _ => Vec::new(),
        }
    }

    fn integer(value: Option<&OwnedValue>) -> Option<i64> {
        match inner(value?) {
            Value::I64(n) => Some(*n),
            Value::U64(n) => i64::try_from(*n).ok(),
            Value::I32(n) => Some(i64::from(*n)),
            Value::U32(n) => Some(i64::from(*n)),
            _ => None,
        }
    }

    fn read_player(connection: &Connection) -> zbus::Result<Mpris> {
        let proxy: Proxy = Builder::new(connection)
            .destination(BUS)?
            .path(PATH)?
            .interface(PLAYER)?
            .cache_properties(CacheProperties::No)
            .build()?;
        let status: String = proxy.get_property("PlaybackStatus")?;
        let metadata: HashMap<String, OwnedValue> = proxy.get_property("Metadata")?;
        let position_us: Option<i64> = proxy.get_property("Position").ok();
        Ok(Mpris {
            status,
            title: text(metadata.get("xesam:title")),
            artists: texts(metadata.get("xesam:artist")),
            album: text(metadata.get("xesam:album")),
            art_url: text(metadata.get("mpris:artUrl")),
            length_us: integer(metadata.get("mpris:length")),
            position_us,
        })
    }

    impl Reader {
        pub fn new() -> Self {
            Reader { connection: None }
        }

        pub fn read(&mut self) -> Sample {
            if self.connection.is_none() {
                self.connection = Connection::session().ok();
            }
            let Some(connection) = self.connection.as_ref() else {
                return Sample::Nothing;
            };
            match read_player(connection) {
                Ok(player) => from_mpris(&player).map_or(Sample::Nothing, Sample::Track),
                Err(err) => {
                    // Spotify closed answers ServiceUnknown; a broken bus connection is dialled
                    // again next time.
                    if matches!(err, zbus::Error::InputOutput(_)) {
                        self.connection = None;
                    }
                    Sample::Nothing
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::now_playing::{reading, Reading, Sample};

    fn spotify() -> Mpris {
        Mpris {
            status: "Playing".into(),
            title: Some("Song".into()),
            artists: vec!["One".into(), "Two".into()],
            album: Some("Album".into()),
            art_url: Some("https://open.spotify.com/image/ab67616d00001e02ff".into()),
            length_us: Some(215_000_000),
            position_us: Some(12_345_678),
        }
    }

    #[test]
    fn maps_spotify_s_player() {
        let raw = from_mpris(&spotify()).unwrap();
        assert!(raw.playing);
        assert_eq!(raw.artist, "One, Two");
        assert_eq!(raw.position_ms, Some(12_345));
        assert_eq!(raw.duration_ms, Some(215_000));
        let Reading::Playing(track) = reading(None, Sample::Track(raw), 1) else {
            panic!("playing")
        };
        assert_eq!(
            track.art.as_deref(),
            Some("https://i.scdn.co/image/ab67616d00001e02ff")
        );
    }

    #[test]
    fn paused_stopped_and_empty() {
        assert!(
            !from_mpris(&Mpris {
                status: "Paused".into(),
                ..spotify()
            })
            .unwrap()
            .playing
        );
        assert_eq!(
            from_mpris(&Mpris {
                status: "Stopped".into(),
                ..spotify()
            }),
            None
        );
        assert_eq!(
            from_mpris(&Mpris {
                title: None,
                ..spotify()
            }),
            None
        );
        let odd = from_mpris(&Mpris {
            length_us: Some(0),
            position_us: Some(-1),
            ..spotify()
        })
        .unwrap();
        assert_eq!((odd.duration_ms, odd.position_ms), (None, None));
        let stuck = from_mpris(&Mpris {
            position_us: Some(0),
            ..spotify()
        })
        .unwrap();
        assert_eq!(stuck.position_ms, None);
        let paused = Mpris {
            status: "Paused".into(),
            position_us: Some(0),
            ..spotify()
        };
        assert_eq!(from_mpris(&paused).unwrap().position_ms, Some(0));
    }
}
