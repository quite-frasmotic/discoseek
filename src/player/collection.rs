//! The songs of a playlist or album are added to the queue as they finish downloading, each placed among
//! the collection's songs still queued by its place in the album (or playlist) when that is known, or at a
//! random place among them when the collection is shuffled.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use rand::Rng;
use tokio::task::AbortHandle;

use super::Player;
use crate::app::App;
use crate::sockseek::{CollectionSong, SongStream};
use crate::track::Track;

/// The place of each song of a collection, by song key (0 for all songs of a shuffled collection)
type Positions = HashMap<String, u32>;

/// A playlist or album whose songs are being added
pub(super) struct Collection {
    pub(super) task: AbortHandle,
    progress: CollectionProgress,
}

/// A playlist or album to add
pub struct NewCollection {
    /// Such as "an album: <search>"
    pub description: String,
    pub shuffled: bool,
}

/// How far the songs of a playlist or album have been added
#[derive(Clone)]
pub struct CollectionProgress {
    /// Such as "an album: <search>"
    pub description: String,
    pub added: usize,
    pub failed: usize,
    pub started: SystemTime,
}

impl Player {
    /// Adds the songs to the queue in the background, until they are all there or the queue is cleared
    pub fn start_collection(self: &Arc<Self>, app: &Arc<App>, songs: SongStream, collection: NewCollection) {
        let description = collection.description.clone();
        let progress = CollectionProgress { description, added: 0, failed: 0, started: SystemTime::now() };
        // Locked while the task starts, so that it finds the collection to record its progress in
        let mut state = self.state();
        let task = tokio::spawn(self.clone().add_collection(app.clone(), songs, collection));
        state.collection = Some(Collection { task: task.abort_handle(), progress });
    }

    /// The playlist or album being added, if any
    pub fn collection_progress(&self) -> Option<CollectionProgress> {
        let state = self.state();
        let collection = state.collection.as_ref().filter(|collection| !collection.task.is_finished())?;
        Some(collection.progress.clone())
    }

    fn record_collection_song(&self, added: bool) {
        if let Some(collection) = self.state().collection.as_mut() {
            let count = if added { &mut collection.progress.added } else { &mut collection.progress.failed };
            *count += 1;
        }
    }

    async fn add_collection(self: Arc<Self>, app: Arc<App>, mut songs: SongStream, collection: NewCollection) {
        let NewCollection { description, shuffled } = collection;
        let (mut added, mut positions) = (0, Positions::new());
        while let Some(song) = songs.recv().await {
            if app.songbird.get(self.guild).is_none() {
                return;
            }
            match song {
                Ok(song) => {
                    self.record_collection_song(true);
                    if shuffled {
                        self.enqueue_shuffled(song, &mut positions);
                    } else {
                        self.enqueue_in_place(song, &mut positions);
                    }
                    added += 1;
                    app.evict_cache();
                    self.play_next(&app).await;
                }
                Err(error) => {
                    self.record_collection_song(false);
                    tracing::error!("adding {description} failed: {error}");
                    if added == 0 {
                        return self.notify("Error", Some(&format!("sockseek failed: {error}"))).await;
                    }
                }
            }
        }
        if added == 0 && app.songbird.get(self.guild).is_some() {
            self.notify("Download", Some(&format!("Nothing could be downloaded for {description}."))).await;
        }
    }

    /// Queues the song before the first queued song of the collection that comes after it
    fn enqueue_in_place(&self, song: CollectionSong, positions: &mut Positions) {
        let Some(position) = song.album_position else {
            return self.enqueue([Track::Fetched(song.song)]);
        };
        positions.insert(song.song.key.clone(), position);
        let mut state = self.state();
        let place_of = |track: &Track| match track {
            Track::Fetched(queued) => positions.get(&queued.key).copied(),
            Track::Library(_) => None,
        };
        let later = state.queue.iter().position(|track| place_of(track).is_some_and(|place| place > position));
        let after_last = state.queue.iter().rposition(|track| place_of(track).is_some()).map(|index| index + 1);
        let index = later.or(after_last).unwrap_or(state.queue.len());
        state.queue.insert(index, Track::Fetched(song.song));
    }

    /// Queues the song at a random place among the queued songs of the collection, or last when there are none
    fn enqueue_shuffled(&self, song: CollectionSong, positions: &mut Positions) {
        let mut state = self.state();
        let is_collected =
            |track: &Track| matches!(track, Track::Fetched(queued) if positions.contains_key(&queued.key));
        let end = state.queue.len();
        let first = state.queue.iter().position(is_collected).unwrap_or(end);
        let after_last = state.queue.iter().rposition(is_collected).map_or(end, |index| index + 1);
        let index = rand::rng().random_range(first..=after_last);
        positions.insert(song.song.key.clone(), 0);
        state.queue.insert(index, Track::Fetched(song.song));
    }
}
