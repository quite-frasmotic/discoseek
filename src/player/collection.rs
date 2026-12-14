//! The songs of a playlist or album are added to the queue as they finish downloading.

use std::sync::Arc;

use super::Player;
use crate::app::App;
use crate::sockseek::SongStream;
use crate::track::Track;

impl Player {
    /// Adds the songs to the queue in the background, until they are all there or the queue is cleared
    pub fn start_collection(self: &Arc<Self>, app: &Arc<App>, songs: SongStream, description: String) {
        let task = tokio::spawn(self.clone().add_collection(app.clone(), songs, description));
        self.state().collection = Some(task.abort_handle());
    }

    async fn add_collection(self: Arc<Self>, app: Arc<App>, mut songs: SongStream, description: String) {
        let mut added = 0;
        while let Some(song) = songs.recv().await {
            if app.songbird.get(self.guild).is_none() {
                return;
            }
            match song {
                Ok(song) => {
                    self.enqueue([Track::Fetched(song)]);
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
}
