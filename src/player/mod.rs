//! The player of each guild: its queue, the track it plays and its autoplay mode.

mod collection;
mod playback;
mod state;
mod voice_status;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use serenity::all::{GenericChannelId, GuildId, Http};
use songbird::tracks::TrackHandle;
use tokio::task::AbortHandle;

use crate::settings::GuildSettings;
use crate::track::Track;
use crate::ui;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoplayMode {
    #[default]
    None,
    Random,
    Similar,
}

/// Where the player posts what happens outside of commands: the channel it was last used from
#[derive(Clone)]
pub struct Notifier {
    pub http: Arc<Http>,
    pub channel: GenericChannelId,
}

pub struct Player {
    guild: GuildId,
    state: Mutex<PlayerState>,
}

#[derive(Default)]
struct PlayerState {
    queue: VecDeque<Track>,
    playback: Playback,
    /// The track that played last, to find a similar one for autoplay
    previous: Option<Track>,
    autoplay: AutoplayMode,
    settings: GuildSettings,
    notifier: Option<Notifier>,
    collection: Option<AbortHandle>,
}

#[derive(Default)]
enum Playback {
    #[default]
    Idle,
    /// The audio of the track is being prepared
    Starting(Track),
    Playing(Track, TrackHandle),
}

impl Player {
    fn new(guild: GuildId) -> Self {
        Self { guild, state: Mutex::new(PlayerState::default()) }
    }

    pub fn enqueue(&self, tracks: impl IntoIterator<Item = Track>) {
        self.state().queue.extend(tracks);
    }

    pub fn enqueue_next(&self, track: Track) {
        self.state().queue.push_front(track);
    }

    /// Plays `track` in place of the current track
    pub fn play_instead(&self, track: Track) {
        self.enqueue_next(track);
        if let Some(handle) = self.track_handle()
            && let Err(error) = handle.stop()
        {
            tracing::warn!("stopping the current track failed: {error}");
        }
    }

    /// Empties the queue and stops adding the songs of a playlist or album
    pub fn clear(&self) {
        let mut state = self.state();
        state.queue.clear();
        if let Some(collection) = state.collection.take() {
            collection.abort();
        }
    }

    pub fn shuffle(&self) {
        self.state().queue.make_contiguous().shuffle(&mut rand::rng());
    }

    pub fn queue(&self) -> Vec<Track> {
        self.state().queue.iter().cloned().collect()
    }

    pub fn current(&self) -> Option<Track> {
        match &self.state().playback {
            Playback::Idle => None,
            Playback::Starting(track) | Playback::Playing(track, _) => Some(track.clone()),
        }
    }

    /// The handle of the track that plays, or is paused
    pub fn track_handle(&self) -> Option<TrackHandle> {
        match &self.state().playback {
            Playback::Playing(_, handle) => Some(handle.clone()),
            _ => None,
        }
    }

    pub fn autoplay(&self) -> AutoplayMode {
        self.state().autoplay
    }

    pub fn set_autoplay(&self, mode: AutoplayMode) {
        self.state().autoplay = mode;
    }

    pub fn settings(&self) -> GuildSettings {
        self.state().settings.clone()
    }

    /// Starts over with the server's default autoplay mode
    pub fn use_default_autoplay(&self) {
        let mut state = self.state();
        state.autoplay = state.settings.default_autoplay;
    }

    pub fn set_settings(&self, settings: GuildSettings) {
        self.state().settings = settings;
    }

    pub fn set_notifier(&self, notifier: Notifier) {
        self.state().notifier = Some(notifier);
    }

    pub fn is_adding_collection(&self) -> bool {
        self.state().collection.as_ref().is_some_and(|collection| !collection.is_finished())
    }

    /// Forgets (and stops) the track that played in a voice connection that is gone
    pub fn forget_track(&self) {
        if let Playback::Playing(_, handle) = std::mem::take(&mut self.state().playback) {
            let _ = handle.stop();
        }
    }

    /// Forgets the queue and the track when the bot left the voice channel
    pub fn reset(&self) {
        self.clear();
        self.forget_track();
        self.state().previous = None;
    }

    /// Posts a message to the channel the player was last used from
    pub async fn notify(&self, title: &str, description: Option<&str>) {
        let Some(notifier) = self.state().notifier.clone() else {
            tracing::warn!("cannot send player notification {title:?}: no channel set");
            return;
        };
        let message = serenity::all::CreateMessage::new().embed(ui::embed(title, description));
        if let Err(error) = notifier.channel.send_message(&notifier.http, message).await {
            tracing::error!("sending player notification {title:?} failed: {error}");
        }
    }

    fn fetched_files(&self) -> impl Iterator<Item = PathBuf> {
        let state = self.state();
        let current = match &state.playback {
            Playback::Idle => None,
            Playback::Starting(track) | Playback::Playing(track, _) => track.fetched_file(),
        };
        let queued: Vec<PathBuf> = state.queue.iter().filter_map(Track::fetched_file).collect();
        current.into_iter().chain(queued)
    }

    fn state(&self) -> MutexGuard<'_, PlayerState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The players of all guilds
#[derive(Default)]
pub struct Players {
    players: Mutex<HashMap<GuildId, Arc<Player>>>,
}

impl Players {
    pub fn get(&self, guild: GuildId) -> Arc<Player> {
        let mut players = self.players.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        players.entry(guild).or_insert_with(|| Arc::new(Player::new(guild))).clone()
    }

    /// The cached files of the current and queued songs of all guilds
    pub fn fetched_files(&self) -> HashSet<PathBuf> {
        self.all().iter().flat_map(|player| player.fetched_files().collect::<Vec<_>>()).collect()
    }

    fn all(&self) -> Vec<Arc<Player>> {
        self.players.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values().cloned().collect()
    }
}
