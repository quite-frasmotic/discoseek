//! Queued library songs are measured ahead, one at a time in queue order, so that they play with their
//! measured loudness from the start. Fetched songs are measured as soon as they are downloaded.

use std::sync::Arc;

use super::Player;
use crate::app::App;
use crate::library_loudness::{self, LibrarySource};
use crate::track::Track;

impl Player {
    /// Starts measuring the queued library songs that are not measured yet, unless that is under way
    pub(super) fn measure_queue(self: &Arc<Self>, app: &Arc<App>) {
        if !app.normalizer.measures() {
            return;
        }
        let mut state = self.state();
        if state.measuring_queue.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let task = tokio::spawn(self.clone().measure_queued_songs(app.clone()));
        state.measuring_queue = Some(task.abort_handle());
    }

    async fn measure_queued_songs(self: Arc<Self>, app: Arc<App>) {
        while let Some(song) = self.first_unmeasured(&app) {
            library_loudness::measure(&app, &song).await;
        }
    }

    fn first_unmeasured(&self, app: &App) -> Option<LibrarySource> {
        let library = app.library(self.guild)?;
        let id = self.state().queue.iter().find_map(|track| match track {
            Track::Library(song) if app.library_loudness.awaits_measuring(&song.id) => Some(song.id.clone()),
            _ => None,
        })?;
        Some(LibrarySource { library, id })
    }
}
