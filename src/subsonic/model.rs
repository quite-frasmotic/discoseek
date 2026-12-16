//! The JSON of the Subsonic API, and the items the bot uses.

use std::time::Duration;

use serde::Deserialize;

use super::{Result, SubsonicError};
use crate::lyrics::{Line, Lyrics};
use crate::track::{AudioFormat, LibrarySong, TrackInfo};

#[derive(Deserialize)]
pub(super) struct Envelope<T> {
    #[serde(rename = "subsonic-response")]
    response: Body<T>,
}

#[derive(Deserialize)]
struct Body<T> {
    status: String,
    error: Option<ErrorJson>,
    #[serde(flatten)]
    data: Option<T>,
}

#[derive(Deserialize)]
struct ErrorJson {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

impl<T> Envelope<T> {
    pub(super) fn into_result(self) -> Result<T> {
        let body = self.response;
        match (body.status.as_str(), body.data) {
            ("ok", Some(data)) => Ok(data),
            _ => {
                let error = body.error.unwrap_or(ErrorJson { code: 0, message: "unknown error".into() });
                Err(SubsonicError::Api { code: error.code, message: error.message })
            }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Empty {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SearchBody {
    #[serde(default)]
    pub search_result3: SearchJson,
}

#[derive(Deserialize, Default)]
pub(super) struct SearchJson {
    #[serde(default)]
    song: Vec<SongJson>,
    #[serde(default)]
    album: Vec<AlbumJson>,
    #[serde(default)]
    artist: Vec<ArtistJson>,
}

#[derive(Deserialize)]
pub(super) struct SongBody {
    pub song: SongJson,
}

#[derive(Deserialize)]
pub(super) struct AlbumBody {
    pub album: AlbumJson,
}

#[derive(Deserialize)]
pub(super) struct ArtistBody {
    pub artist: ArtistJson,
}

#[derive(Deserialize)]
pub(super) struct PlaylistsBody {
    #[serde(default)]
    pub playlists: PlaylistList,
}

#[derive(Deserialize, Default)]
pub(super) struct PlaylistList {
    #[serde(default)]
    pub playlist: Vec<PlaylistJson>,
}

#[derive(Deserialize)]
pub(super) struct PlaylistBody {
    pub playlist: PlaylistJson,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RandomSongsBody {
    #[serde(default)]
    pub random_songs: SongList,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SimilarSongsBody {
    #[serde(default)]
    pub similar_songs: SongList,
}

#[derive(Deserialize, Default)]
pub(super) struct SongList {
    #[serde(default)]
    pub song: Vec<SongJson>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SongJson {
    id: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover_art: Option<String>,
    #[serde(default)]
    duration: u32,
    #[serde(default)]
    suffix: String,
    #[serde(default)]
    bit_rate: u32,
    #[serde(default)]
    bit_depth: u32,
    #[serde(default)]
    sampling_rate: u32,
    #[serde(default)]
    channel_count: u32,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AlbumJson {
    pub id: String,
    name: Option<String>,
    artist: Option<String>,
    cover_art: Option<String>,
    #[serde(default)]
    song_count: u32,
    #[serde(default)]
    duration: u32,
    #[serde(default)]
    song: Vec<SongJson>,
}

#[derive(Deserialize)]
pub(super) struct ArtistJson {
    pub id: String,
    pub name: Option<String>,
    #[serde(default)]
    pub album: Vec<AlbumJson>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PlaylistJson {
    id: String,
    name: Option<String>,
    cover_art: Option<String>,
    #[serde(default)]
    song_count: u32,
    #[serde(default)]
    duration: u32,
    #[serde(default)]
    entry: Vec<SongJson>,
}

pub struct SearchResults {
    pub songs: Vec<LibrarySong>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
}

pub struct Artist {
    pub id: String,
    pub name: String,
}

pub struct Album {
    pub id: String,
    pub name: String,
    pub artist: String,
    pub cover_id: Option<String>,
    pub song_count: u32,
    pub duration: u32,
    pub songs: Vec<LibrarySong>,
}

pub struct Playlist {
    pub id: String,
    pub name: String,
    pub cover_id: Option<String>,
    pub song_count: u32,
    pub duration: u32,
    pub songs: Vec<LibrarySong>,
}

impl From<SearchJson> for SearchResults {
    fn from(json: SearchJson) -> Self {
        Self {
            songs: json.song.into_iter().map(Into::into).collect(),
            albums: json.album.into_iter().map(Into::into).collect(),
            artists: json.artist.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<SongJson> for LibrarySong {
    fn from(json: SongJson) -> Self {
        Self {
            id: json.id,
            cover_id: json.cover_art,
            info: TrackInfo {
                title: json.title.unwrap_or_else(|| "Unknown Track".into()),
                artist: json.artist.unwrap_or_else(|| "Unknown Artist".into()),
                album: json.album.unwrap_or_else(|| "Unknown Album".into()),
                duration: json.duration,
                format: AudioFormat {
                    codec: json.suffix,
                    bitrate: json.bit_rate,
                    bit_depth: json.bit_depth,
                    sampling_rate: json.sampling_rate,
                    channels: json.channel_count,
                    size: json.size,
                },
            },
        }
    }
}

impl From<AlbumJson> for Album {
    fn from(json: AlbumJson) -> Self {
        Self {
            id: json.id,
            name: json.name.unwrap_or_else(|| "Unknown Album".into()),
            artist: json.artist.unwrap_or_else(|| "Unknown Artist".into()),
            cover_id: json.cover_art,
            song_count: json.song_count,
            duration: json.duration,
            songs: json.song.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<ArtistJson> for Artist {
    fn from(json: ArtistJson) -> Self {
        Self { id: json.id, name: json.name.unwrap_or_else(|| "Unknown Artist".into()) }
    }
}

impl From<PlaylistJson> for Playlist {
    fn from(json: PlaylistJson) -> Self {
        let songs: Vec<LibrarySong> = json.entry.into_iter().map(Into::into).collect();
        let cover_id = json.cover_art.or_else(|| songs.first().and_then(|song| song.cover_id.clone()));
        Self {
            id: json.id,
            name: json.name.unwrap_or_else(|| "Unknown Playlist".into()),
            cover_id,
            song_count: json.song_count,
            duration: json.duration,
            songs,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LyricsBody {
    #[serde(default)]
    pub(super) lyrics_list: LyricsList,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LyricsList {
    #[serde(default)]
    structured_lyrics: Vec<StructuredLyrics>,
}

impl LyricsList {
    pub(super) fn into_lyrics(self) -> Option<Lyrics> {
        let mut found = self.structured_lyrics;
        found.retain(|lyrics| !lyrics.line.is_empty());
        found.sort_by_key(|lyrics| !lyrics.synced);
        found.into_iter().next().map(StructuredLyrics::into_lyrics)
    }
}

#[derive(Deserialize)]
struct StructuredLyrics {
    #[serde(default)]
    synced: bool,
    /// Milliseconds the lines are shown earlier
    #[serde(default)]
    offset: i64,
    #[serde(default)]
    line: Vec<LyricLineJson>,
}

impl StructuredLyrics {
    fn into_lyrics(self) -> Lyrics {
        if !self.synced {
            return Lyrics::Plain(self.line.into_iter().map(|line| line.value).collect::<Vec<_>>().join("\n"));
        }
        let start = |millis: u64| Duration::from_millis(millis.saturating_add_signed(-self.offset));
        Lyrics::Synced(
            self.line
                .into_iter()
                .map(|line| Line { start: start(line.start.unwrap_or(0)), text: line.value })
                .collect(),
        )
    }
}

#[derive(Deserialize)]
struct LyricLineJson {
    /// Milliseconds
    start: Option<u64>,
    #[serde(default)]
    value: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_error_response() {
        let json = r#"{"subsonic-response":{"status":"failed","error":{"code":40,"message":"Wrong password"}}}"#;
        let envelope: Envelope<Empty> = serde_json::from_str(json).unwrap();
        assert!(matches!(envelope.into_result(), Err(SubsonicError::Api { code: 40, .. })));
    }

    #[test]
    fn reads_search_results() {
        let json = r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"1","title":"Song"}]}}}"#;
        let envelope: Envelope<SearchBody> = serde_json::from_str(json).unwrap();
        let results: SearchResults = envelope.into_result().unwrap().search_result3.into();
        assert_eq!(results.songs[0].info.title, "Song");
        assert_eq!(results.songs[0].info.artist, "Unknown Artist");
    }

    #[test]
    fn reads_synced_lyrics_first() {
        let json = r#"{"lyricsList": {"structuredLyrics": [
            {"synced": false, "line": [{"value": "plain"}]},
            {"synced": true, "offset": 100, "line": [{"start": 1100, "value": "synced"}]}
        ]}}"#;
        let body: LyricsBody = serde_json::from_str(json).unwrap();
        let Some(Lyrics::Synced(lines)) = body.lyrics_list.into_lyrics() else { panic!("expected synced lyrics") };
        assert_eq!(lines, vec![Line { start: Duration::from_secs(1), text: "synced".into() }]);
    }
}
