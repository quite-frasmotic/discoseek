//! A song fetched from Soulseek or YouTube, which lives in the local cache.

use std::path::PathBuf;

use parking_lot::{Mutex, MutexGuard};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::audio::Loudness;
use crate::track::{COVER_NOT_FOUND, TrackInfo};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Soulseek,
    YouTube,
    #[default]
    Cache,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Soulseek => "Soulseek",
            Self::YouTube => "YouTube",
            Self::Cache => "Cache",
        }
    }
}

/// While the song is streamed, `file` is `None` and `stream` is the file being downloaded. The song is
/// settled once its file is in the cache and its loudness is measured (or its download failed).
#[derive(Deserialize)]
#[serde(from = "SavedSong")]
pub struct FetchedSong {
    pub key: String,
    /// The search string, to fetch the file again when it was evicted from the cache
    pub query: String,
    pub origin: Origin,
    pub cached: bool,
    state: Mutex<SongState>,
    progress: watch::Sender<Progress>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    /// Streamed from the file being downloaded: its tags, cover and format are not known yet
    Downloading,
    Downloaded,
    /// In the cache and measured; `downloaded` is false when its download failed
    Settled {
        downloaded: bool,
    },
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SongState {
    pub info: TrackInfo,
    pub file: Option<PathBuf>,
    #[serde(skip)]
    pub stream: Option<PathBuf>,
    pub cover: Option<PathBuf>,
    pub loudness: Option<Loudness>,
}

/// What is saved of a song with the queue: the download in progress is not.
#[derive(Clone, Serialize, Deserialize)]
struct SavedSong {
    key: String,
    query: String,
    origin: Origin,
    #[serde(flatten)]
    state: SongState,
}

impl FetchedSong {
    /// A song that is settled when `settled` is true, or once [`Self::settle`] is called.
    pub fn new(key: String, query: String, origin: Origin, cached: bool, state: SongState, settled: bool) -> Self {
        let progress = match (settled, state.file.is_some()) {
            (true, _) => Progress::Settled { downloaded: true },
            (false, true) => Progress::Downloaded,
            (false, false) => Progress::Downloading,
        };
        let (progress, _) = watch::channel(progress);
        Self { key, query, origin, cached, state: Mutex::new(state), progress }
    }

    pub fn info(&self) -> TrackInfo {
        self.state().info.clone()
    }

    pub fn file(&self) -> Option<PathBuf> {
        self.state().file.clone()
    }

    pub fn loudness(&self) -> Option<Loudness> {
        self.state().loudness
    }

    /// The file being downloaded, while the song plays from it
    pub fn growing_file(&self) -> Option<PathBuf> {
        let state = self.state();
        if state.file.is_some() {
            return None;
        }
        state.stream.clone().filter(|path| path.exists())
    }

    pub fn cover_file(&self) -> PathBuf {
        self.state().cover.clone().filter(|path| path.exists()).unwrap_or_else(|| PathBuf::from(COVER_NOT_FOUND))
    }

    pub fn origin_label(&self) -> String {
        let label = self.origin.label();
        if self.cached { format!("{label}, cached") } else { label.into() }
    }

    /// The download of a streamed song finished
    pub fn complete(&self, file: PathBuf, info: TrackInfo, cover: Option<PathBuf>) {
        {
            let mut state = self.state();
            state.file = Some(file);
            state.info = info;
            state.cover = cover;
        }
        self.progress.send_if_modified(|progress| {
            let downloading = *progress == Progress::Downloading;
            if downloading {
                *progress = Progress::Downloaded;
            }
            downloading
        });
    }

    pub fn set_file(&self, file: PathBuf) {
        self.state().file = Some(file);
    }

    pub fn set_loudness(&self, loudness: Option<Loudness>) {
        self.state().loudness = loudness;
    }

    pub fn settle(&self, downloaded: bool) {
        self.progress.send_replace(Progress::Settled { downloaded });
    }

    /// Waits until the song is in the cache and measured; false when its download failed
    pub async fn settled(&self) -> bool {
        let mut receiver = self.progress.subscribe();
        let settled = receiver.wait_for(|progress| matches!(progress, Progress::Settled { .. })).await;
        settled.is_ok_and(|progress| *progress == Progress::Settled { downloaded: true })
    }

    pub fn is_settled(&self) -> bool {
        matches!(*self.progress.borrow(), Progress::Settled { .. })
    }

    /// True while the song plays from its download, before its tags, cover and format are known
    pub fn is_downloading(&self) -> bool {
        *self.progress.borrow() == Progress::Downloading
    }

    /// Waits until the download is done (or failed)
    pub async fn downloaded(&self) {
        let mut receiver = self.progress.subscribe();
        let _ = receiver.wait_for(|progress| *progress != Progress::Downloading).await;
    }

    fn state(&self) -> MutexGuard<'_, SongState> {
        self.state.lock()
    }
}

impl From<SavedSong> for FetchedSong {
    fn from(saved: SavedSong) -> Self {
        Self::new(saved.key, saved.query, saved.origin, true, saved.state, true)
    }
}

impl Serialize for FetchedSong {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let saved = SavedSong {
            key: self.key.clone(),
            query: self.query.clone(),
            origin: self.origin,
            state: self.state().clone(),
        };
        saved.serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tells_when_a_streamed_song_is_downloaded_then_settled() {
        let song = FetchedSong::new("k".into(), "q".into(), Origin::Soulseek, false, SongState::default(), false);
        assert!(song.is_downloading());
        song.complete(PathBuf::from("song.flac"), TrackInfo::default(), None);
        song.downloaded().await;
        assert!(!song.is_downloading() && !song.is_settled());
        song.settle(true);
        assert!(song.settled().await);
    }
}
