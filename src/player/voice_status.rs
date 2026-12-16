//! The playing track shown as the status of the voice channel, when the server turned that on.

use std::sync::Arc;

use serde_json::json;

use super::Player;
use crate::app::App;
use crate::sockseek::FetchedSong;
use crate::track::Track;

const STATUS_LIMIT: usize = 500;

impl Player {
    /// Shows the playing track in the voice channel's status, or empties it when nothing plays. Does nothing
    /// when the setting is off.
    pub async fn show_track_in_voice_status(&self, app: &App) {
        if self.settings().voice_status {
            let text = self.current().map(|track| status_text(&track)).unwrap_or_default();
            self.set_voice_status(app, &text).await;
        }
    }

    /// Shows a streamed song's tags in the status once its download is done, if it still plays
    pub fn refresh_voice_status_when_downloaded(self: &Arc<Self>, app: &Arc<App>, song: Arc<FetchedSong>) {
        if !song.is_downloading() {
            return;
        }
        let (player, app) = (self.clone(), app.clone());
        tokio::spawn(async move {
            song.downloaded().await;
            if matches!(player.current(), Some(Track::Fetched(playing)) if Arc::ptr_eq(&playing, &song)) {
                player.show_track_in_voice_status(&app).await;
            }
        });
    }

    pub async fn clear_voice_status(&self, app: &App) {
        self.set_voice_status(app, "").await;
    }

    async fn set_voice_status(&self, app: &App, text: &str) {
        let Some(http) = self.state().notifier.as_ref().map(|notifier| notifier.http.clone()) else { return };
        let Some(channel) = app.voice_channel(self.guild).await else { return };
        if let Err(error) = http.edit_voice_status(channel, &json!({ "status": text }), None).await {
            tracing::warn!("setting the voice channel status failed (is Set Voice Channel Status allowed?): {error}");
        }
    }
}

/// Discord collapses repeated spaces, so a wider (en) space keeps the emoji apart from the text
const EMOJI_SPACE: char = '\u{2002}';

fn status_text(track: &Track) -> String {
    let info = track.info();
    format!("🎶{EMOJI_SPACE}{}", info.heading()).chars().take(STATUS_LIMIT).collect()
}
