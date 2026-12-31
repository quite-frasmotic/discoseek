//! Fetches single songs: from the cache, or else through the daemon (Soulseek, then YouTube). Results are
//! copied into the cache.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use super::cache::{CacheMeta, SongCache};
use super::daemon::{Daemon, Download, Downloads, InputKind, Job, SearchMode, StreamTo, Watchers};
use super::deezer::{Deezer, KnownSong};
use super::media::{ArtworkFinder, Probe, cover_of};
use super::song::SongState;
use super::status::{FetchStatus, StatusSender};
use super::youtube::Video;
use super::{FetchedSong, LinkKind, Origin, Result, SockseekError, spotify};
use crate::audio::{Loudness, Normalizer};
use crate::config::SockseekConfig;
use crate::inflight::{Inflight, SharedTask};

/// Songs that are added as they finish downloading
/// A song of a playlist or album, and where it belongs in the album when that is known
pub struct CollectionSong {
    pub song: Arc<FetchedSong>,
    pub album_position: Option<u32>,
}

pub type SongStream = mpsc::Receiver<Result<CollectionSong>>;

const CACHE_DIR: &str = "data/cache";

type DownloadTask = SharedTask<Result<Option<PathBuf>>>;

pub struct Fetcher {
    pub(super) http: reqwest::Client,
    pub(super) daemon: Arc<Daemon>,
    pub(super) settings: FetchSettings,
    cache: SongCache,
    /// Identifies search strings, so that only files of the song are downloaded
    deezer: Deezer,
    artwork: ArtworkFinder,
    normalizer: Normalizer,
    downloads: Inflight<Result<Option<PathBuf>>>,
    measurements: Inflight<Option<Loudness>>,
}

/// A downloaded file, and its job, which keeps the file's directory until it is dropped
struct Found {
    download: Download,
    job: Downloads,
}

/// A song to download: its cache key, what is searched, and who watches the download
struct SongRequest {
    key: String,
    target: Target,
    waiter: Waiter,
}

/// A search string or playlist link, and the video it was read from
struct Target {
    query: String,
    kind: InputKind,
    video: Option<Video>,
}

impl Target {
    fn search(text: &str) -> Self {
        Self { query: clean_query(text), kind: InputKind::Search, video: None }
    }

    fn cache_key(&self) -> String {
        SongCache::key_of(&self.video.as_ref().map_or_else(|| self.query.clone(), Video::url))
    }
}

/// Who follows a download, and how long it may take
struct Waiter {
    status: StatusSender,
    timeout: Duration,
}

pub(super) struct FetchSettings {
    pub stream: bool,
    pub song_timeout: Duration,
    pub playlist_max_songs: usize,
    pub playlist_idle_timeout: Duration,
}

impl Fetcher {
    pub fn new(http: reqwest::Client, config: &SockseekConfig, normalizer: Normalizer) -> Arc<Self> {
        Arc::new(Self {
            daemon: Arc::new(Daemon::new(http.clone(), config)),
            settings: FetchSettings {
                stream: config.stream,
                song_timeout: config.song_timeout,
                playlist_max_songs: config.playlist_max_songs,
                playlist_idle_timeout: config.playlist_idle_timeout,
            },
            cache: SongCache::new(CACHE_DIR, config.cache_max_bytes),
            deezer: Deezer { http: http.clone() },
            artwork: ArtworkFinder { deezer: Deezer { http: http.clone() } },
            http,
            normalizer,
            downloads: Inflight::new(),
            measurements: Inflight::new(),
        })
    }

    /// One song (cache, Soulseek, then YouTube), or `None` when nothing was found. `link` is the kind of
    /// link the query is (a playlist link gives its first song), or `None` for a search string. `status`
    /// follows the download.
    pub async fn fetch_song(
        self: &Arc<Self>,
        query: &str,
        link: Option<LinkKind>,
        status: &StatusSender,
    ) -> Result<Option<Arc<FetchedSong>>> {
        let waiter = Waiter { status: status.clone(), timeout: self.settings.song_timeout };
        self.fetch(query, link, waiter).await
    }

    /// Like `fetch_song`, for a song that plays later in the queue: its download may take twice as long
    pub async fn fetch_queued_song(
        self: &Arc<Self>,
        query: &str,
        link: Option<LinkKind>,
        status: &StatusSender,
    ) -> Result<Option<Arc<FetchedSong>>> {
        let waiter = Waiter { status: status.clone(), timeout: self.settings.song_timeout * 2 };
        self.fetch(query, link, waiter).await
    }

    async fn fetch(
        self: &Arc<Self>,
        query: &str,
        link: Option<LinkKind>,
        waiter: Waiter,
    ) -> Result<Option<Arc<FetchedSong>>> {
        let target = self.target_of(query, link).await?;
        if target.query.is_empty() {
            return Ok(None);
        }
        let key = target.cache_key();
        let Some(path) = self.cache.lookup(&key) else {
            return self.downloaded_song(SongRequest { key, target, waiter }).await;
        };
        SongCache::mark_used(&path);
        let probe = Probe::read(&path).await;
        Ok(Some(self.cached_song(key, target.query, path, true, &probe)))
    }

    /// Another version of a Soulseek song: it is searched again, without the users who shared wrong versions.
    /// `None` when there is no other version.
    pub async fn other_version(
        self: &Arc<Self>,
        song: &FetchedSong,
        status: &StatusSender,
    ) -> Result<Option<Arc<FetchedSong>>> {
        if !song.is_settled() {
            status.send_replace(FetchStatus::Joining);
            song.settled().await;
        }
        if self.cache.read_meta(&song.key).user.is_none() {
            return Err(SockseekError::new("the Soulseek user who shared this song is not known"));
        }
        self.cache.reject(&song.key).map_err(io_error)?;
        let request = SongRequest {
            key: song.key.clone(),
            target: Target { query: song.query.clone(), kind: InputKind::Search, video: None },
            waiter: Waiter { status: status.clone(), timeout: self.settings.song_timeout },
        };
        self.downloaded_song(request).await
    }

    /// Whether another version can be looked for: the song comes from a known Soulseek user (or is still
    /// downloading)
    pub fn has_other_versions(&self, song: &FetchedSong) -> bool {
        song.origin != Origin::YouTube && (!song.is_settled() || self.cache.read_meta(&song.key).user.is_some())
    }

    /// The song of a download button: from the cache, or fetched again when it was evicted
    pub async fn song_by_key(self: &Arc<Self>, key: &str) -> Result<Option<Arc<FetchedSong>>> {
        let meta = self.cache.read_meta(key);
        if let Some(path) = self.cache.lookup(key) {
            let probe = Probe::read(&path).await;
            return Ok(Some(self.cached_song(key.into(), meta.query, path, true, &probe)));
        }
        if meta.query.is_empty() { Ok(None) } else { self.fetch_song(&meta.query, None, &unwatched()).await }
    }

    /// The file of a song, fetched again when it was evicted from the cache
    pub async fn file_of(self: &Arc<Self>, song: &FetchedSong) -> Result<Option<PathBuf>> {
        song.settled().await;
        if let Some(path) = song.file().filter(|path| path.exists()) {
            return Ok(Some(path));
        }
        let Some(refetched) = self.fetch_queued_song(&song.query, None, &unwatched()).await? else {
            return Ok(None);
        };
        refetched.settled().await;
        Ok(refetched.file().inspect(|path| song.set_file(path.clone())))
    }

    /// Deletes the least recently used files beyond the size limit, except those in use
    pub fn evict(&self, in_use: &HashSet<PathBuf>) {
        self.cache.evict(in_use);
    }

    /// Spotify and YouTube video links become "Artist - Title" search strings (a Spotify playlist/album link
    /// gives its first track); a search string is cleaned
    async fn target_of(&self, query: &str, link: Option<LinkKind>) -> Result<Target> {
        match link {
            None => Ok(Target::search(query)),
            Some(LinkKind::Spotify) => {
                let first = spotify::search_strings(&self.http, query, 1).await?.remove(0);
                Ok(Target::search(&first))
            }
            Some(LinkKind::YouTube) => self.youtube_target(query.trim()).await,
        }
    }

    async fn youtube_target(&self, link: &str) -> Result<Target> {
        let Some(video) = Video::of_link(link) else {
            return Ok(Target { query: link.into(), kind: InputKind::YouTube, video: None });
        };
        let title = video.search_string(&self.http).await?;
        Ok(Target { video: Some(video), ..Target::search(&title) })
    }

    /// Downloads a song; with streaming on, returns it as soon as it can be played while it downloads
    async fn downloaded_song(self: &Arc<Self>, request: SongRequest) -> Result<Option<Arc<FetchedSong>>> {
        let (stream_to, mut stream) = mpsc::channel(1);
        let stream_to = self.settings.stream.then_some(stream_to);
        let (key, query, status) = (request.key.clone(), request.target.query.clone(), request.waiter.status.clone());
        let (task, started) = self.downloads.join_or_start(&key, || {
            let fetcher = self.clone();
            async move { fetcher.download(request, stream_to).await }
        });
        if !started {
            status.send_replace(FetchStatus::Joining);
        }
        tokio::select! {
            biased;
            downloaded = task.clone() => self.song_from_download(key, query, downloaded).await,
            Some(partial) = stream.recv() => Ok(Some(self.streamed_song(key, query, partial, task))),
        }
    }

    async fn song_from_download(
        self: &Arc<Self>,
        key: String,
        query: String,
        downloaded: Option<Result<Option<PathBuf>>>,
    ) -> Result<Option<Arc<FetchedSong>>> {
        let Some(path) = downloaded.ok_or_else(|| SockseekError::new("the download failed unexpectedly"))?? else {
            return Ok(None);
        };
        let probe = Probe::read(&path).await;
        Ok(Some(self.cached_song(key, query, path, false, &probe)))
    }

    /// A song that plays from its file while it downloads, and continues from the cache when it is done
    fn streamed_song(
        self: &Arc<Self>,
        key: String,
        query: String,
        partial: PathBuf,
        download: DownloadTask,
    ) -> Arc<FetchedSong> {
        let state = SongState {
            info: Probe::default().track_info(&query, Origin::Soulseek),
            stream: Some(partial),
            ..SongState::default()
        };
        let song = Arc::new(FetchedSong::new(key, query, Origin::Soulseek, false, state, false));
        tokio::spawn(self.clone().finalize(song.clone(), Some(download)));
        song
    }

    /// A song for a file in the cache; a file that is not measured yet is measured in the background
    pub(super) fn cached_song(
        self: &Arc<Self>,
        key: String,
        query: String,
        path: PathBuf,
        cached: bool,
        probe: &Probe,
    ) -> Arc<FetchedSong> {
        let meta = self.cache.read_meta(&key);
        let state = SongState {
            info: probe.track_info(&query, meta.origin),
            cover: cover_of(&path),
            file: Some(path),
            loudness: meta.loudness,
            stream: None,
        };
        let settled = !self.normalizer.measures() || meta.loudness.is_some();
        let song = Arc::new(FetchedSong::new(key, query, meta.origin, cached, state, settled));
        if !settled {
            tokio::spawn(self.clone().finalize(song.clone(), None));
        }
        song
    }

    /// Waits for a streamed song's download, then measures the loudness of a new file
    async fn finalize(self: Arc<Self>, song: Arc<FetchedSong>, download: Option<DownloadTask>) {
        if let Some(download) = download {
            match download.await {
                Some(Ok(Some(path))) => self.complete(&song, path).await,
                Some(Err(error)) => {
                    tracing::error!("downloading {:?} failed: {error}", song.query);
                    return song.settle(false);
                }
                _ => return song.settle(false),
            }
        }
        if let Some(path) = song.file().filter(|_| self.normalizer.measures() && song.loudness().is_none()) {
            song.set_loudness(self.measure(&song.key, path).await);
        }
        song.settle(true);
    }

    async fn complete(&self, song: &FetchedSong, path: PathBuf) {
        let probe = Probe::read(&path).await;
        let origin = self.cache.read_meta(&song.key).origin;
        song.complete(path.clone(), probe.track_info(&song.query, origin), cover_of(&path));
    }

    /// The loudness of a cached file; simultaneous requests for one file share one measurement
    async fn measure(self: &Arc<Self>, key: &str, path: PathBuf) -> Option<Loudness> {
        let (task, _) = self.measurements.join_or_start(key, || {
            let fetcher = self.clone();
            let key = key.to_owned();
            async move {
                let measured = fetcher.normalizer.measure(path.as_os_str()).await;
                let measured =
                    measured.inspect_err(|error| tracing::warn!("measuring {} failed: {error}", path.display()));
                let measured = measured.ok()?;
                let meta = CacheMeta { loudness: Some(measured), ..fetcher.cache.read_meta(&key) };
                if let Err(error) = fetcher.cache.write_meta(&key, &meta) {
                    tracing::warn!("saving the loudness of {} failed: {error}", path.display());
                }
                Some(measured)
            }
        });
        task.await.flatten()
    }

    async fn download(self: Arc<Self>, request: SongRequest, stream_to: Option<StreamTo>) -> Result<Option<PathBuf>> {
        let Some(Found { download, job: _job }) = self.find_download(&request, stream_to).await? else {
            tracing::info!("nothing found for {:?}", request.target.query);
            return Ok(None);
        };
        request.waiter.status.send_replace(FetchStatus::Storing);
        let probe = Probe::read(&download.path).await;
        Ok(Some(self.ingest(&request.key, &request.target.query, &download, &probe).await?))
    }

    /// A file of the song Deezer identifies the search string as, or else of the plain search string. A video
    /// is not identified: it may be another version of the song, such as a live one.
    async fn find_download(&self, request: &SongRequest, stream_to: Option<StreamTo>) -> Result<Option<Found>> {
        let target = &request.target;
        let song = match (target.kind, &target.video) {
            (InputKind::Search, None) => self.deezer.identify(&target.query).await,
            _ => None,
        };
        if let Some(song) = song {
            if let Some(found) = self.first_download(request, Some(song.clone()), stream_to.clone()).await? {
                return Ok(Some(found));
            }
            let (artist, title, length) = (&song.artist, &song.title, song.length);
            tracing::info!("no file of {artist} - {title} lasts {length} s; searching {:?} freely", target.query);
        }
        self.first_download(request, None, stream_to).await
    }

    async fn first_download(
        &self,
        request: &SongRequest,
        song: Option<KnownSong>,
        stream_to: Option<StreamTo>,
    ) -> Result<Option<Found>> {
        let job = Job {
            input: request.target.query.clone(),
            kind: request.target.kind,
            mode: SearchMode::Song,
            max_tracks: 1,
            timeout: request.waiter.timeout,
            idle_timeout: request.waiter.timeout,
            banned_users: self.cache.read_meta(&request.key).rejected_users,
            song,
            video: request.target.video.clone(),
        };
        let watchers = Watchers { stream_to, status: Some(request.waiter.status.clone()) };
        let mut downloads = self.daemon.start(job, watchers).await?;
        let download = downloads.recv().await.transpose()?;
        Ok(download.map(|download| Found { download, job: downloads }))
    }

    /// Moves a downloaded file into the cache, with its artwork and metadata
    pub(super) async fn ingest(&self, key: &str, query: &str, download: &Download, probe: &Probe) -> Result<PathBuf> {
        let extension = download.path.extension().and_then(|extension| extension.to_str()).unwrap_or("audio");
        let destination = self.cache.path_for(key, extension).map_err(io_error)?;
        move_file(&download.path, &destination).await.map_err(io_error)?;
        self.artwork.store_cover(query, &destination, probe).await;
        let meta = CacheMeta {
            origin: download.origin,
            query: query.into(),
            loudness: None,
            user: download.user.clone(),
            rejected_users: self.cache.read_meta(key).rejected_users,
        };
        self.cache.write_meta(key, &meta).map_err(io_error)?;
        Ok(destination)
    }
}

/// Copies through a temporary file, so the cache never holds a partial file
async fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let partial = to.with_extension("part");
    tokio::fs::copy(from, &partial).await?;
    tokio::fs::rename(&partial, to).await?;
    let _ = tokio::fs::remove_file(from).await;
    Ok(())
}

/// A status nobody watches
pub(super) fn unwatched() -> StatusSender {
    StatusSender::default()
}

fn io_error(error: std::io::Error) -> SockseekError {
    SockseekError::new(format!("storing the download failed: {error}"))
}

/// Whitespace collapsed; no "=" (sockseek reads "key=value" pairs), no quotes or backslashes (sockseek puts
/// the text in a quoted yt-dlp argument) and no leading "-" (it would look like an option)
pub(super) fn clean_query(text: &str) -> String {
    let collapsed = text.replace(['=', '"', '\\'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_start_matches(['-', ' ']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_queries() {
        assert_eq!(clean_query("  -- artist=x   song "), "artist x song");
        assert_eq!(clean_query(r#"song" --exec "a\"#), "song --exec a");
    }
}
