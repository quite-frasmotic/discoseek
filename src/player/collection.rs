//! The songs of a playlist or album are added to the queue as they finish downloading, each placed among
//! the collection's songs still queued by its place in the album (or playlist) when that is known.

use std::collections::HashMap;
use std::sync::Arc;

use super::Player;
use crate::app::App;
use crate::sockseek::{CollectionSong, SongStream};
use crate::track::Track;

/// The place of each song of a collection, by song key
type Positions = HashMap<String, u32>;

impl Player {
    /// Adds the songs to the queue in the background, until they are all there or the queue is cleared
    pub fn start_collection(self: &Arc<Self>, app: &Arc<App>, songs: SongStream, description: String) {
        let task = tokio::spawn(self.clone().add_collection(app.clone(), songs, description));
        self.state().collection = Some(task.abort_handle());
    }

    async fn add_collection(self: Arc<Self>, app: Arc<App>, mut songs: SongStream, description: String) {
        let (mut added, mut positions) = (0, Positions::new());
        while let Some(song) = songs.recv().await {
            if app.songbird.get(self.guild).is_none() {
                return;
            }
            match song {
                Ok(song) => {
                    self.enqueue_in_place(song, &mut positions);
                    added += 1;
                    app.evict_cache();
                    self.play_next(&app).await;
                }
                Err(error) => {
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
}
