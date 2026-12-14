//! Fetches single songs: from the cache, or else through the daemon (Soulseek, then YouTube). Results are
//! copied into the cache.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::cache::{CacheMeta, SongCache};
use super::daemon::{Daemon, Download, InputKind, Job, SearchMode};
use super::inflight::{Inflight, SharedTask};
use super::media::{ArtworkFinder, Probe, cover_of};
use super::song::SongState;
use super::{FetchedSong, LinkKind, Origin, Result, SockseekError, spotify};
use crate::audio::{Loudness, Normalizer};
use crate::config::SockseekConfig;

/// Songs that are added as they finish downloading
pub type SongStream = mpsc::Receiver<Result<Arc<FetchedSong>>>;

type DownloadTask = SharedTask<Result<Option<PathBuf>>>;

pub struct Fetcher {
    pub(super) http: reqwest::Client,
    pub(super) daemon: Arc<Daemon>,
    pub(super) settings: FetchSettings,
    cache: SongCache,
    artwork: ArtworkFinder,
    normalizer: Normalizer,
    downloads: Inflight<Result<Option<PathBuf>>>,
    measurements: Inflight<Option<Loudness>>,
}

pub(super) struct FetchSettings {
    pub stream: bool,
    pub song_timeout: Duration,
    pub playlist_max_songs: usize,
    pub playlist_idle_timeout: Duration,
    pub read_spotify_links: bool,
    pub spotify_concurrency: usize,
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
                read_spotify_links: config.read_spotify_links,
                spotify_concurrency: config.spotify_concurrency,
            },
            cache: SongCache::new(&config.cache_dir, config.cache_max_bytes),
            artwork: ArtworkFinder {
                http: http.clone(),
                deezer_api: config.deezer_api.clone(),
                timeout: config.artwork_timeout,
            },
            http,
            normalizer,
            downloads: Inflight::new(),
            measurements: Inflight::new(),
        })
    }

    /// One song (cache, Soulseek, then YouTube), or `None` when nothing was found. `link` is the kind of
    /// link the query is (a playlist link gives its first song), or `None` for a search string.
    pub async fn fetch_song(self: &Arc<Self>, query: &str, link: Option<LinkKind>) -> Result<Option<Arc<FetchedSong>>> {
        let (query, kind) = self.searchable(query, link).await?;
        if query.is_empty() {
            return Ok(None);
        }
        let key = SongCache::key_of(&query);
        let Some(path) = self.cache.lookup(&key) else {
            return self.downloaded_song(key, query, kind).await;
        };
        SongCache::mark_used(&path);
        let probe = Probe::read(&path).await;
        Ok(Some(self.cached_song(key, query, path, true, &probe)))
    }

    /// The song of a download button: from the cache, or fetched again when it was evicted
    pub async fn song_by_key(self: &Arc<Self>, key: &str) -> Result<Option<Arc<FetchedSong>>> {
        let meta = self.cache.read_meta(key);
        if let Some(path) = self.cache.lookup(key) {
            let probe = Probe::read(&path).await;
            return Ok(Some(self.cached_song(key.into(), meta.query, path, true, &probe)));
        }
        if meta.query.is_empty() { Ok(None) } else { self.fetch_song(&meta.query, None).await }
    }

    /// The file of a song, fetched again when it was evicted from the cache
    pub async fn file_of(self: &Arc<Self>, song: &FetchedSong) -> Result<Option<PathBuf>> {
        song.settled().await;
        if let Some(path) = song.file().filter(|path| path.exists()) {
            return Ok(Some(path));
        }
        let Some(refetched) = self.fetch_song(&song.query, None).await? else {
            return Ok(None);
        };
        refetched.settled().await;
        Ok(refetched.file().inspect(|path| song.set_file(path.clone())))
    }

    /// Deletes the least recently used files beyond the size limit, except those in use
    pub fn evict(&self, in_use: &HashSet<PathBuf>) {
        self.cache.evict(in_use);
    }

    /// A Spotify link becomes an "Artist - Title" search string (a playlist/album link gives its first track);
    /// a search string is cleaned
    async fn searchable(&self, query: &str, link: Option<LinkKind>) -> Result<(String, InputKind)> {
        match link {
            None => Ok((clean_query(query), InputKind::Search)),
            Some(LinkKind::Spotify) if self.settings.read_spotify_links => {
                let first = spotify::search_strings(&self.http, query, 1).await?.remove(0);
                Ok((clean_query(&first), InputKind::Search))
            }
            Some(LinkKind::Spotify) => Ok((query.trim().into(), InputKind::Spotify)),
            Some(LinkKind::YouTube) => Ok((query.trim().into(), InputKind::YouTube)),
        }
    }

    /// Downloads a song; with streaming on, returns it as soon as it can be played while it downloads
    async fn downloaded_song(
        self: &Arc<Self>,
        key: String,
        query: String,
        kind: InputKind,
    ) -> Result<Option<Arc<FetchedSong>>> {
        let (stream_to, stream) = oneshot::channel();
        let stream_to = self.settings.stream.then_some(stream_to);
        let (task, _) = self.downloads.join_or_start(&key, || {
            let fetcher = self.clone();
            let (key, query) = (key.clone(), query.clone());
            async move { fetcher.download(&key, &query, kind, stream_to).await }
        });
        tokio::select! {
            biased;
            downloaded = task.clone() => self.song_from_download(key, query, downloaded).await,
            Ok(partial) = stream => Ok(Some(self.streamed_song(key, query, partial, task))),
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
                let measured = fetcher.normalizer.measure(&path).await?;
                let meta = CacheMeta { loudness: Some(measured), ..fetcher.cache.read_meta(&key) };
                if let Err(error) = fetcher.cache.write_meta(&key, &meta) {
                    tracing::warn!("saving the loudness of {} failed: {error}", path.display());
                }
                Some(measured)
            }
        });
        task.await.flatten()
    }

    async fn download(
        self: Arc<Self>,
        key: &str,
        query: &str,
        kind: InputKind,
        stream_to: Option<oneshot::Sender<PathBuf>>,
    ) -> Result<Option<PathBuf>> {
        let job = Job {
            input: query.into(),
            kind,
            mode: SearchMode::Song,
            max_tracks: 1,
            timeout: self.settings.song_timeout,
            idle_timeout: self.settings.song_timeout,
        };
        let mut downloads = self.daemon.start(job, stream_to).await?;
        match downloads.recv().await {
            Some(download) => {
                let download = download?;
                let probe = Probe::read(&download.path).await;
                Ok(Some(self.ingest(key, query, &download, &probe).await?))
            }
            None => {
                tracing::info!("nothing found for {query:?}");
                Ok(None)
            }
        }
    }

    /// Moves a downloaded file into the cache, with its artwork and metadata
    pub(super) async fn ingest(&self, key: &str, query: &str, download: &Download, probe: &Probe) -> Result<PathBuf> {
        let extension = download.path.extension().and_then(|extension| extension.to_str()).unwrap_or("audio");
        let destination = self.cache.path_for(key, extension).map_err(io_error)?;
        move_file(&download.path, &destination).await.map_err(io_error)?;
        self.artwork.store_cover(query, &destination, probe).await;
        let meta = CacheMeta { origin: download.origin, query: query.into(), loudness: None };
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

fn io_error(error: std::io::Error) -> SockseekError {
    SockseekError::new(format!("storing the download failed: {error}"))
}

/// Whitespace collapsed; no "=" (sockseek reads "key=value" pairs) and no leading "-" (it would look like an
/// option)
pub(super) fn clean_query(text: &str) -> String {
    let collapsed = text.replace('=', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_start_matches(['-', ' ']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_queries() {
        assert_eq!(clean_query("  -- artist=x   song "), "artist x song");
    }
}
