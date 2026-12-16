//! Client for the Subsonic API of the music library.

mod model;

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use md5::{Digest, Md5};
use rand::distr::{Alphanumeric, SampleString};
use reqwest::{Client, Response};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

pub use model::{Album, Playlist, SearchResults};
use model::{
    AlbumBody, ArtistBody, Envelope, LyricsBody, PlaylistBody, PlaylistsBody, RandomSongsBody, SearchBody,
    SimilarSongsBody, SongBody,
};

use crate::lyrics::Lyrics;
use crate::secret::Secret;
use crate::track::LibrarySong;

const API_VERSION: &str = "1.15.0";
const CLIENT_NAME: &str = "discoseek";
const COVER_CACHE_DIR: &str = "cache/covers";
const COVER_SIZE: u32 = 300;
const STREAM_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const ERROR_CONTENT_TYPES: [&str; 4] = ["text/xml", "application/xml", "application/json", "text/json"];

#[derive(Debug, thiserror::Error)]
pub enum SubsonicError {
    #[error("Subsonic error {code}: {message}")]
    Api { code: i64, message: String },
    /// Without its URL, which holds the login token
    #[error("Subsonic request failed: {0}")]
    Http(reqwest::Error),
    #[error("Subsonic refused to send song {id}: {reason}")]
    Refused { id: String, reason: String },
    #[error("writing the file failed: {0}")]
    Io(#[from] std::io::Error),
}

impl From<reqwest::Error> for SubsonicError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.without_url())
    }
}

pub type Result<T> = std::result::Result<T, SubsonicError>;

/// How many items of each kind a search returns.
#[derive(Default, Clone, Copy)]
pub struct SearchCounts {
    pub artists: usize,
    pub albums: usize,
    pub songs: usize,
}

/// A Subsonic library login, set per server in /settings
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub server: String,
    pub user: String,
    pub password: Secret,
}

#[derive(Clone)]
pub struct Subsonic {
    http: Client,
    config: Login,
}

impl Subsonic {
    pub fn new(http: Client, config: Login) -> Self {
        Self { http, config }
    }

    pub async fn ping(&self) -> Result<()> {
        self.get::<model::Empty>("ping.view", &[]).await.map(drop)
    }

    pub async fn search(&self, query: &str, counts: SearchCounts) -> Result<SearchResults> {
        let params = [
            ("query", query.to_owned()),
            ("artistCount", counts.artists.to_string()),
            ("albumCount", counts.albums.to_string()),
            ("songCount", counts.songs.to_string()),
        ];
        let body: SearchBody = self.get("search3.view", &params).await?;
        Ok(body.search_result3.into())
    }

    pub async fn first_song(&self, query: &str) -> Result<Option<LibrarySong>> {
        let found = self.search(query, SearchCounts { songs: 1, ..Default::default() }).await?;
        Ok(found.songs.into_iter().next())
    }

    pub async fn song(&self, id: &str) -> Result<LibrarySong> {
        let body: SongBody = self.get("getSong.view", &[("id", id.to_owned())]).await?;
        Ok(body.song.into())
    }

    /// The playlists of the Subsonic user, without their songs
    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        let body: PlaylistsBody = self.get("getPlaylists.view", &[]).await?;
        Ok(body.playlists.playlist.into_iter().map(Into::into).collect())
    }

    pub async fn playlist(&self, id: &str) -> Result<Playlist> {
        let body: PlaylistBody = self.get("getPlaylist.view", &[("id", id.to_owned())]).await?;
        Ok(body.playlist.into())
    }

    pub async fn album(&self, id: &str) -> Result<Album> {
        let body: AlbumBody = self.get("getAlbum.view", &[("id", id.to_owned())]).await?;
        Ok(body.album.into())
    }

    /// All albums, with their songs, of the artist best matching the name; empty when there is none
    pub async fn discography(&self, artist_name: &str) -> Result<Vec<Album>> {
        let found = self.search(artist_name, SearchCounts { artists: 1, ..Default::default() }).await?;
        let Some(artist) = found.artists.into_iter().next() else {
            return Ok(Vec::new());
        };
        let body: ArtistBody = self.get("getArtist.view", &[("id", artist.id)]).await?;
        let albums = body.artist.album.iter().map(|album| self.album(&album.id));
        futures::future::try_join_all(albums).await
    }

    pub async fn random_songs(&self, count: usize) -> Result<Vec<LibrarySong>> {
        let body: RandomSongsBody = self.get("getRandomSongs.view", &[("size", count.to_string())]).await?;
        Ok(body.random_songs.song.into_iter().map(Into::into).collect())
    }

    pub async fn similar_songs(&self, id: &str, count: usize) -> Result<Vec<LibrarySong>> {
        let params = [("id", id.to_owned()), ("count", count.to_string())];
        let body: SimilarSongsBody = self.get("getSimilarSongs.view", &params).await?;
        Ok(body.similar_songs.song.into_iter().map(Into::into).collect())
    }

    /// The song's lyrics, synced ones first (an OpenSubsonic extension that some servers lack)
    pub async fn lyrics(&self, id: &str) -> Result<Option<Lyrics>> {
        let body: LyricsBody = self.get("getLyricsBySongId.view", &[("id", id.to_owned())]).await?;
        Ok(body.lyrics_list.into_lyrics())
    }

    /// The cached cover art, or the placeholder when there is none
    pub async fn cover_file(&self, cover_id: Option<&str>) -> PathBuf {
        let Some(cover_id) = cover_id.filter(|id| !id.is_empty()) else {
            return PathBuf::from(crate::track::COVER_NOT_FOUND);
        };
        let target = Path::new(COVER_CACHE_DIR).join(format!("{}-{}.jpg", self.server_tag(), sanitize_id(cover_id)));
        if target.exists() || self.download_cover(cover_id, &target).await.is_ok() {
            return target;
        }
        PathBuf::from(crate::track::COVER_NOT_FOUND)
    }

    /// Tells apart the covers of different servers' libraries, whose ids may be the same
    fn server_tag(&self) -> String {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.config.server.hash(&mut hasher);
        format!("{:08x}", hasher.finish() as u32)
    }

    /// The URL ffmpeg streams the song from
    pub async fn stream_url(&self, id: &str) -> Result<String> {
        let response = self
            .request("stream.view", &[("id", id.to_owned())])
            .timeout(STREAM_CHECK_TIMEOUT)
            .send()
            .await?
            .error_for_status()?;
        if is_error_body(&response) {
            let reason = response.text().await.unwrap_or_default();
            return Err(SubsonicError::Refused { id: id.into(), reason });
        }
        Ok(response.url().to_string())
    }

    /// Downloads the original file of a song
    pub async fn download_song(&self, id: &str, destination: &Path) -> Result<()> {
        let response = self
            .request("download", &[("id", id.to_owned())])
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await?
            .error_for_status()?;
        if is_error_body(&response) {
            return Err(SubsonicError::Refused { id: id.into(), reason: response.text().await.unwrap_or_default() });
        }
        write_body(response, destination).await
    }

    async fn download_cover(&self, cover_id: &str, target: &Path) -> Result<()> {
        let params = [("id", cover_id.to_owned()), ("size", COVER_SIZE.to_string())];
        let response = self.request("getCoverArt", &params).send().await?.error_for_status()?;
        if !content_type(&response).starts_with("image/") {
            return Err(SubsonicError::Refused { id: cover_id.into(), reason: "not an image".into() });
        }
        write_body(response, target).await
    }

    async fn get<T: DeserializeOwned>(&self, endpoint: &str, params: &[(&str, String)]) -> Result<T> {
        let envelope: Envelope<T> = self.request(endpoint, params).send().await?.error_for_status()?.json().await?;
        envelope.into_result()
    }

    fn request(&self, endpoint: &str, params: &[(&str, String)]) -> reqwest::RequestBuilder {
        let url = format!("{}/rest/{endpoint}", self.config.server);
        self.http.get(url).query(&self.auth_params()).query(params)
    }

    /// Sends MD5(password + salt) as the token, as the Subsonic API requires
    fn auth_params(&self) -> Vec<(&'static str, String)> {
        let mut params = vec![
            ("u", self.config.user.clone()),
            ("c", CLIENT_NAME.into()),
            ("f", "json".into()),
            ("v", API_VERSION.into()),
        ];
        let salt = Alphanumeric.sample_string(&mut rand::rng(), 16);
        let token = Md5::digest(format!("{}{salt}", self.config.password.expose()));
        params.push(("t", hex(&token)));
        params.push(("s", salt));
        params
    }
}

fn content_type(response: &Response) -> &str {
    response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("")
}

fn is_error_body(response: &Response) -> bool {
    let content_type = content_type(response);
    ERROR_CONTENT_TYPES.iter().any(|error_type| content_type.starts_with(error_type))
}

/// Writes to a temporary file first, so an interrupted download never leaves a truncated file behind.
async fn write_body(response: Response, destination: &Path) -> Result<()> {
    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let partial = destination.with_extension("part");
    let mut file = tokio::fs::File::create(&partial).await?;
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        file.write_all(&chunk?).await?;
    }
    file.flush().await?;
    tokio::fs::rename(&partial, destination).await?;
    Ok(())
}

fn sanitize_id(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
