//! Fetches the songs of a playlist or album link, or of a Soulseek album search, and hands each one over as
//! soon as it is downloaded (in no particular order), with its place in the album when it is known.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio::sync::mpsc;

use super::cache::SongCache;
use super::daemon::{Download, Downloads, InputKind, Job, SearchMode, Watchers};
use super::fetch::{CollectionSong, SongStream, clean_query, unwatched};
use super::media::Probe;
use super::{FetchedSong, Fetcher, LinkKind, Result, spotify};

const ONE_HOUR: Duration = Duration::from_secs(3600);
const SONG_BUFFER: usize = 4;

type SongSender = mpsc::Sender<Result<CollectionSong>>;

impl Fetcher {
    /// The songs of a Spotify/YouTube playlist or album link, at most `PLAYLIST_MAX_SONGS`
    pub fn fetch_collection(self: &Arc<Self>, link: &str, kind: LinkKind) -> SongStream {
        let (sender, receiver) = mpsc::channel(SONG_BUFFER);
        let (fetcher, link) = (self.clone(), link.trim().to_owned());
        tokio::spawn(async move {
            if kind == LinkKind::Spotify && fetcher.settings.read_spotify_links {
                fetcher.send_spotify_songs(&link, &sender).await;
            } else {
                let input_kind = if kind == LinkKind::Spotify { InputKind::Spotify } else { InputKind::YouTube };
                let job = fetcher.collection_job(link.clone(), input_kind, SearchMode::Song);
                fetcher.send_downloads(job, &link, &sender).await;
            }
        });
        receiver
    }

    /// The songs of the Soulseek album best matching the search terms (sockseek picks one folder)
    pub fn fetch_album(self: &Arc<Self>, terms: &str) -> SongStream {
        let (sender, receiver) = mpsc::channel(SONG_BUFFER);
        let (fetcher, query) = (self.clone(), clean_query(terms));
        tokio::spawn(async move {
            let job =
                Job { max_tracks: 1, ..fetcher.collection_job(query.clone(), InputKind::Search, SearchMode::Album) };
            fetcher.send_downloads(job, &format!("album|{query}"), &sender).await;
        });
        receiver
    }

    fn collection_job(&self, input: String, kind: InputKind, mode: SearchMode) -> Job {
        Job {
            input,
            kind,
            mode,
            max_tracks: self.settings.playlist_max_songs,
            timeout: ONE_HOUR,
            idle_timeout: self.settings.playlist_idle_timeout,
            banned_users: Vec::new(),
            song: None,
        }
    }

    /// Each file of the job is ingested into the cache and sent on. `origin` (the link or search) keys the
    /// cache entries of its files.
    async fn send_downloads(self: &Arc<Self>, job: Job, origin: &str, sender: &SongSender) {
        let ordered_by_tags = job.kind == InputKind::Search;
        let mut downloads = match self.daemon.start(job, Watchers::default()).await {
            Ok(downloads) => downloads,
            Err(error) => return drop(sender.send(Err(error)).await),
        };
        let mut sent = 0;
        while sent < self.settings.playlist_max_songs {
            let Some(download) = next_download(&mut downloads, sender).await else { return };
            let song = match download {
                Ok(download) => self.ingested_song(origin, &download).await,
                Err(error) => Err(error),
            };
            let song =
                song.map(|song| CollectionSong { album_position: song.1.filter(|_| ordered_by_tags), song: song.0 });
            let failed = song.is_err();
            if sender.send(song).await.is_err() || failed {
                return;
            }
            sent += 1;
        }
    }

    /// A song of a collection, named after its tags, and its place in its album by the tags
    async fn ingested_song(
        self: &Arc<Self>,
        origin: &str,
        download: &Download,
    ) -> Result<(Arc<FetchedSong>, Option<u32>)> {
        let file_name = download.path.file_name().unwrap_or_default().to_string_lossy();
        let key = SongCache::key_of(&format!("{origin}|{file_name}"));
        let probe = Probe::read(&download.path).await;
        let stem = download.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let query = probe.search_string().unwrap_or(stem);
        let path = self.ingest(&key, &query, download, &probe).await?;
        Ok((self.cached_song(key, query, path, false, &probe), probe.album_position))
    }

    /// The tracks of a Spotify playlist/album are searched a few at a time. Tracks that are not found are
    /// skipped; the first error is reported when no song could be fetched.
    async fn send_spotify_songs(self: &Arc<Self>, link: &str, sender: &SongSender) {
        let queries = match spotify::search_strings(&self.http, link, self.settings.playlist_max_songs).await {
            Ok(queries) => queries,
            Err(error) => return drop(sender.send(Err(error)).await),
        };
        let mut songs = futures::stream::iter(queries.into_iter().zip(1..))
            .map(|(query, position)| self.settled_song(query, position))
            .buffer_unordered(self.settings.spotify_concurrency);
        let (mut sent, mut first_error) = (0, None);
        loop {
            let next = tokio::select! {
                () = sender.closed() => return,
                next = songs.next() => next,
            };
            match next {
                None => break,
                Some(Ok(Some(song))) => {
                    if sender.send(Ok(song)).await.is_err() {
                        return;
                    }
                    sent += 1;
                }
                Some(Ok(None)) => {}
                Some(Err(error)) => _ = first_error.get_or_insert(error),
            }
        }
        if let Some(error) = first_error.filter(|_| sent == 0) {
            let _ = sender.send(Err(error)).await;
        }
    }

    /// A song that is completely downloaded, so it holds its place in the concurrency limit until then
    async fn settled_song(self: &Arc<Self>, query: String, position: u32) -> Result<Option<CollectionSong>> {
        let song = self.fetch_song(&query, None, &unwatched()).await?;
        let Some(song) = song else { return Ok(None) };
        Ok(song.settled().await.then_some(CollectionSong { song, album_position: Some(position) }))
    }
}

/// The next download, or `None` when the job ended or nobody listens any more
async fn next_download(downloads: &mut Downloads, sender: &SongSender) -> Option<Result<Download>> {
    tokio::select! {
        () = sender.closed() => None,
        download = downloads.recv() => download,
    }
}
