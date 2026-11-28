//! Windows: the system media controls (SMTC, `GlobalSystemMediaTransportControlsSessionManager`).
//! Only Spotify's session counts (its app id holds "Spotify": `Spotify.exe`, or the Store
//! package's), never "the current session", so another player never shows. Its cover is a
//! picture, not a link: shrunk to a 128 px JPEG with Windows' own imaging and sent as a data URL,
//! read once per song.

use super::ART_MAX;

/// The cover's longest side, in pixels.
#[cfg(windows)]
const ART_SIZE: u32 = 128;
/// How many readings of a song may try to get its cover (Spotify sometimes hands it late).
#[cfg(windows)]
const ART_TRIES: u8 = 3;
/// 100 ns ticks from 1601 (Windows' clock) to 1970.
const EPOCH_TICKS: i64 = 116_444_736_000_000_000;
const TICKS_PER_MS: i64 = 10_000;

/// Standard base64, with padding.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = (byte(0) << 16) | (byte(1) << 8) | byte(2);
        out.push(ABC[(n >> 18) as usize & 63] as char);
        out.push(ABC[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ABC[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ABC[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// A JPEG as a data URL, if it's small enough to send.
pub fn jpeg_data_url(bytes: &[u8]) -> Option<String> {
    const PREFIX: &str = "data:image/jpeg;base64,";
    if bytes.is_empty() || PREFIX.len() + bytes.len().div_ceil(3) * 4 > ART_MAX {
        return None;
    }
    Some(format!("{PREFIX}{}", base64(bytes)))
}

/// Position and length (ms) from the session's timeline (100 ns ticks). Spotify updates the
/// timeline only on a change (play, pause, seek), so while playing the position moves on by the
/// time since `last_updated` (a Windows date).
pub fn timeline(
    start: i64,
    end: i64,
    position: i64,
    last_updated: i64,
    playing: bool,
    now_ms: u64,
) -> (Option<u64>, Option<u64>) {
    let length = end - start;
    if length <= 0 {
        return (None, None);
    }
    let mut at = position - start;
    if playing && last_updated > EPOCH_TICKS {
        let updated_ms = (last_updated - EPOCH_TICKS) / TICKS_PER_MS;
        let since = i64::try_from(now_ms)
            .unwrap_or(i64::MAX)
            .saturating_sub(updated_ms);
        if since > 0 {
            at = at.saturating_add(since.saturating_mul(TICKS_PER_MS));
        }
    }
    let at = at.clamp(0, length);
    (
        Some((at / TICKS_PER_MS) as u64),
        Some((length / TICKS_PER_MS) as u64),
    )
}

#[cfg(windows)]
pub use reader::Reader;

#[cfg(windows)]
mod reader {
    use super::{jpeg_data_url, timeline, ART_SIZE, ART_TRIES};
    use crate::now_playing::{now_ms, Raw, Sample};
    use windows::core::{Result, HSTRING};
    use windows::Foundation::{PropertyType, PropertyValue};
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapEncoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapPropertySet, BitmapTransform, BitmapTypedValue, ColorManagementMode,
        ExifOrientationMode, SoftwareBitmap,
    };
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{
        DataReader, IRandomAccessStreamReference, InMemoryRandomAccessStream,
    };

    pub struct Reader {
        manager: Option<Manager>,
        /// The song the cover below belongs to, and how often it was tried.
        song: Option<(String, String, String)>,
        art: Option<String>,
        art_tries: u8,
    }

    fn spotify(manager: &Manager) -> Result<Option<Session>> {
        let sessions = manager.GetSessions()?;
        for i in 0..sessions.Size()? {
            let session = sessions.GetAt(i)?;
            let id = session
                .SourceAppUserModelId()
                .map(|id| id.to_string())
                .unwrap_or_default();
            if id.to_lowercase().contains("spotify") {
                return Ok(Some(session));
            }
        }
        Ok(None)
    }

    fn encode(bitmap: &SoftwareBitmap, quality: f32) -> Result<Vec<u8>> {
        let out = InMemoryRandomAccessStream::new()?;
        let options = BitmapPropertySet::new()?;
        options.Insert(
            &HSTRING::from("ImageQuality"),
            &BitmapTypedValue::Create(
                &PropertyValue::CreateSingle(quality)?,
                PropertyType::Single,
            )?,
        )?;
        let encoder = BitmapEncoder::CreateWithEncodingOptionsAsync(
            BitmapEncoder::JpegEncoderId()?,
            &out,
            &options,
        )?
        .join()?;
        encoder.SetSoftwareBitmap(bitmap)?;
        encoder.FlushAsync()?.join()?;
        let size = u32::try_from(out.Size()?).unwrap_or(u32::MAX);
        if size == 0 || size > 64 * 1024 {
            return Ok(Vec::new());
        }
        let reader = DataReader::CreateDataReader(&out.GetInputStreamAt(0)?)?;
        let loaded = reader.LoadAsync(size)?.join()?;
        let mut bytes = vec![0u8; loaded as usize];
        reader.ReadBytes(&mut bytes)?;
        Ok(bytes)
    }

    /// The cover as a small JPEG data URL; a lower quality if the first is too big, else none.
    fn cover(thumbnail: &IRandomAccessStreamReference) -> Result<Option<String>> {
        let stream = thumbnail.OpenReadAsync()?.join()?;
        let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
        let (width, height) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
        let longest = width.max(height).max(1);
        let scale = |side: u32| {
            ((u64::from(side) * u64::from(ART_SIZE.min(longest))) / u64::from(longest)).max(1)
                as u32
        };
        let transform = BitmapTransform::new()?;
        transform.SetScaledWidth(scale(width))?;
        transform.SetScaledHeight(scale(height))?;
        transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
        let bitmap = decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Ignore,
                &transform,
                ExifOrientationMode::IgnoreExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )?
            .join()?;
        for quality in [0.8, 0.5] {
            if let Some(url) = jpeg_data_url(&encode(&bitmap, quality)?) {
                return Ok(Some(url));
            }
        }
        Ok(None)
    }

    impl Reader {
        pub fn new() -> Self {
            Reader {
                manager: None,
                song: None,
                art: None,
                art_tries: 0,
            }
        }

        pub fn read(&mut self) -> Sample {
            match self.try_read() {
                Ok(sample) => sample,
                Err(_) => {
                    // Asked again next time (the media service restarted, say).
                    self.manager = None;
                    Sample::Nothing
                }
            }
        }

        fn try_read(&mut self) -> Result<Sample> {
            if self.manager.is_none() {
                self.manager = Some(Manager::RequestAsync()?.join()?);
            }
            let Some(manager) = self.manager.as_ref() else {
                return Ok(Sample::Nothing);
            };
            let Some(session) = spotify(manager)? else {
                return Ok(Sample::Nothing);
            };
            let playing = match session.GetPlaybackInfo()?.PlaybackStatus()? {
                Status::Playing | Status::Changing => true,
                Status::Paused => false,
                _ => return Ok(Sample::Nothing),
            };
            let media = session.TryGetMediaPropertiesAsync()?.join()?;
            let title = media.Title().map(|t| t.to_string()).unwrap_or_default();
            if title.trim().is_empty() {
                return Ok(Sample::Nothing);
            }
            let artist = media.Artist().map(|t| t.to_string()).unwrap_or_default();
            let album = media
                .AlbumTitle()
                .map(|t| t.to_string())
                .unwrap_or_default();
            let song = (title.clone(), artist.clone(), album.clone());
            if self.song.as_ref() != Some(&song) {
                self.song = Some(song);
                self.art = None;
                self.art_tries = 0;
            }
            if self.art.is_none() && self.art_tries < ART_TRIES {
                self.art_tries += 1;
                self.art = media
                    .Thumbnail()
                    .ok()
                    .and_then(|thumbnail| cover(&thumbnail).ok().flatten());
            }
            let (position_ms, duration_ms) = match session.GetTimelineProperties() {
                Ok(line) => timeline(
                    line.StartTime().map(|t| t.Duration).unwrap_or(0),
                    line.EndTime().map(|t| t.Duration).unwrap_or(0),
                    line.Position().map(|t| t.Duration).unwrap_or(0),
                    line.LastUpdatedTime().map(|t| t.UniversalTime).unwrap_or(0),
                    playing,
                    now_ms(),
                ),
                Err(_) => (None, None),
            };
            Ok(Sample::Track(Raw {
                playing,
                title,
                artist,
                album: Some(album),
                art: self.art.clone(),
                position_ms,
                duration_ms,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd, 0x00]), "//79AA==");
    }

    #[test]
    fn a_cover_too_big_is_dropped() {
        assert!(jpeg_data_url(&[1, 2, 3])
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
        assert!(jpeg_data_url(&vec![0; 9_000]).is_none());
        assert!(jpeg_data_url(&[]).is_none());
        let fits = jpeg_data_url(&vec![0; 8_900]).unwrap();
        assert!(fits.len() <= ART_MAX);
    }

    #[test]
    fn the_timeline_moves_on_while_playing() {
        let s = TICKS_PER_MS;
        let now = 1_000_000_u64;
        let updated = EPOCH_TICKS + (now as i64 - 3_000) * s;
        // Paused: as it was.
        assert_eq!(
            timeline(0, 200_000 * s, 10_000 * s, updated, false, now),
            (Some(10_000), Some(200_000))
        );
        // Playing, last told 3 s ago: 3 s further.
        assert_eq!(
            timeline(0, 200_000 * s, 10_000 * s, updated, true, now),
            (Some(13_000), Some(200_000))
        );
        // Never past the end, and no timeline at all.
        assert_eq!(
            timeline(0, 200_000 * s, 199_000 * s, updated, true, now),
            (Some(200_000), Some(200_000))
        );
        assert_eq!(timeline(0, 0, 0, 0, true, now), (None, None));
        // No update time: no guess.
        assert_eq!(
            timeline(0, 200_000 * s, 10_000 * s, 0, true, now),
            (Some(10_000), Some(200_000))
        );
    }
}
