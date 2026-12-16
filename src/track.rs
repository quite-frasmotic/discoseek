//! A track of the queue: a song of the Subsonic library, or one fetched through sockseek.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::sockseek::FetchedSong;

pub const COVER_NOT_FOUND: &str = "resources/cover_not_found.jpg";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Seconds
    pub duration: u32,
    pub format: AudioFormat,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AudioFormat {
    pub codec: String,
    /// kbps
    pub bitrate: u32,
    pub bit_depth: u32,
    /// Hz
    pub sampling_rate: u32,
    pub channels: u32,
    /// Bytes of the file
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LibrarySong {
    pub id: String,
    pub cover_id: Option<String>,
    pub info: TrackInfo,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Track {
    Library(LibrarySong),
    Fetched(Arc<FetchedSong>),
}

impl Track {
    pub fn info(&self) -> TrackInfo {
        match self {
            Self::Library(song) => song.info.clone(),
            Self::Fetched(song) => song.info(),
        }
    }

    /// The format, and for a fetched song where it came from, e.g. "FLAC · 16-bit/44.1 kHz · Soulseek"
    pub fn quality(&self) -> String {
        let format = self.info().format.describe();
        let Self::Fetched(song) = self else {
            return format;
        };
        let origin = song.origin_label();
        if format.is_empty() { origin } else { format!("{format} · {origin}") }
    }

    /// The id of the download button, which outlives the queue (and restarts of the bot).
    pub fn download_id(&self) -> String {
        match self {
            Self::Library(song) => format!("dl:lib:{}", song.id),
            Self::Fetched(song) => format!("dl:fetched:{}", song.key),
        }
    }

    /// The cached file of a fetched song (`None` for a library song or while it downloads).
    pub fn fetched_file(&self) -> Option<PathBuf> {
        match self {
            Self::Library(_) => None,
            Self::Fetched(song) => song.file(),
        }
    }
}

impl TrackInfo {
    /// "Artist - Title", then the album and the duration on a second line
    pub fn summary(&self) -> String {
        format!("{}\n{} ({})", self.heading(), self.album, duration(self.duration))
    }

    /// "Artist - Title", or the title alone when the artist is unknown
    pub fn heading(&self) -> String {
        if self.artist.is_empty() {
            return self.title.clone();
        }
        format!("{} - {}", self.artist, self.title)
    }
}

impl AudioFormat {
    /// e.g. "FLAC · 16-bit/44.1 kHz · 912 kbps · 27.4 MB"; empty when nothing is known
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.codec.is_empty() {
            parts.push(self.codec.to_uppercase());
        }
        if self.sampling_rate > 0 {
            parts.push(self.sampling());
        }
        if self.bitrate > 0 {
            parts.push(format!("{} kbps", self.bitrate));
        }
        if self.channels == 1 {
            parts.push("mono".into());
        }
        if self.size > 0 {
            parts.push(format!("{:.1} MB", self.size as f64 / 1_000_000.0));
        }
        parts.join(" · ")
    }

    fn sampling(&self) -> String {
        let mut rate = format!("{} kHz", f64::from(self.sampling_rate) / 1000.0);
        if self.bit_depth > 0 {
            rate = format!("{}-bit/{rate}", self.bit_depth);
        }
        rate
    }
}

/// "mm:ss"
pub fn duration(seconds: u32) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_format() {
        let format = AudioFormat {
            codec: "flac".into(),
            bitrate: 912,
            bit_depth: 16,
            sampling_rate: 44100,
            channels: 2,
            size: 27_384_120,
        };
        assert_eq!(format.describe(), "FLAC · 16-bit/44.1 kHz · 912 kbps · 27.4 MB");
    }

    #[test]
    fn formats_duration() {
        assert_eq!(duration(3725), "62:05");
    }
}
