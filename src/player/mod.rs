//! The player of each guild: its queue, the track it plays and its autoplay mode.

mod collection;
mod measuring;
mod playback;
mod state;
mod voice_status;

pub use collection::{CollectionProgress, NewCollection};

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Mutex, MutexGuard};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use serenity::all::{GenericChannelId, GuildId, Http};
use songbird::tracks::TrackHandle;
use tokio::task::AbortHandle;

use crate::app::App;
use crate::settings::GuildSettings;
use crate::track::Track;
use crate::ui;

/// Recently played tracks kept for /history
const HISTORY_LENGTH: usize = 10;
/// After /stop, the queue is kept this long for the bot to come back
const STOP_GRACE_PERIOD: Duration = Duration::from_secs(120);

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
    collection: Option<collection::Collection>,
    /// Played tracks, the latest first
    history: VecDeque<Track>,
    /// Clears the queue when the bot does not come back after /stop
    clear_after_stop: Option<AbortHandle>,
    /// Measures the queued library songs
    measuring_queue: Option<AbortHandle>,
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
            collection.task.abort();
        }
    }

    /// Moves the queued track at `from` to `to` (both from 0); `None` when either is outside the queue
    pub fn move_track(&self, from: usize, to: usize) -> Option<Track> {
        let mut state = self.state();
        if to >= state.queue.len() {
            return None;
        }
        let track = state.queue.remove(from)?;
        state.queue.insert(to, track.clone());
        Some(track)
    }

    /// Removes the queued tracks at these places (from 0); empty when the range is outside the queue
    pub fn remove(&self, places: RangeInclusive<usize>) -> Vec<Track> {
        let mut state = self.state();
        if *places.end() >= state.queue.len() {
            return Vec::new();
        }
        state.queue.drain(places).collect()
    }

    /// Recently played tracks, the latest first
    pub fn history(&self) -> Vec<Track> {
        self.state().history.iter().cloned().collect()
    }

    /// The ids of the recently played library songs
    fn recently_played_ids(&self) -> HashSet<String> {
        let state = self.state();
        let library_ids = state.history.iter().filter_map(|track| match track {
            Track::Library(song) => Some(song.id.clone()),
            Track::Fetched(_) => None,
        });
        library_ids.collect()
    }

    fn remember_played(&self, track: &Track) {
        let mut state = self.state();
        state.history.retain(|played| played.download_id() != track.download_id());
        state.history.push_front(track.clone());
        state.history.truncate(HISTORY_LENGTH);
    }

    /// The queue is cleared in a while unless the bot joins a voice channel again before
    pub fn clear_later(self: &Arc<Self>, app: &Arc<App>) {
        let (player, app) = (self.clone(), app.clone());
        let task = tokio::spawn(async move {
            tokio::time::sleep(STOP_GRACE_PERIOD).await;
            if app.voice_channel(player.guild).await.is_none() {
                player.reset();
            }
        });
        if let Some(previous) = self.state().clear_after_stop.replace(task.abort_handle()) {
            previous.abort();
        }
    }

    /// Keeps the queue that was to be cleared after /stop
    pub fn keep_queue(&self) {
        if let Some(pending) = self.state().clear_after_stop.take() {
            pending.abort();
        }
    }

    /// Stops the track and puts it back first in the queue
    pub fn stop_and_keep(&self) {
        let track = self.current();
        self.forget_track();
        if let Some(track) = track {
            self.enqueue_next(track);
        }
    }

    pub fn shuffle(&self) {
        self.state().queue.make_contiguous().shuffle(&mut rand::rng());
    }

    pub fn queue(&self) -> Vec<Track> {
        self.state().queue.iter().cloned().collect()
    }

    pub fn queue_len(&self) -> usize {
        self.state().queue.len()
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
        self.state().collection.as_ref().is_some_and(|collection| !collection.task.is_finished())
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
        let message = ui::Reply::notice(title, description).message();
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
        self.state.lock()
    }
}

/// The players of all guilds
#[derive(Default)]
pub struct Players {
    players: Mutex<HashMap<GuildId, Arc<Player>>>,
}

impl Players {
    pub fn get(&self, guild: GuildId) -> Arc<Player> {
        let mut players = self.players.lock();
        players.entry(guild).or_insert_with(|| Arc::new(Player::new(guild))).clone()
    }

    /// The cached files of the current and queued songs of all guilds
    pub fn fetched_files(&self) -> HashSet<PathBuf> {
        self.all().iter().flat_map(|player| player.fetched_files().collect::<Vec<_>>()).collect()
    }

    fn all(&self) -> Vec<Arc<Player>> {
        self.players.lock().values().cloned().collect()
    }
}
