//! The services the bot shares between its commands and players.

use std::path::Path;
use std::sync::Arc;

use serenity::all::{ChannelId, GuildId};
use songbird::Songbird;

use crate::audio::{Normalisation, Normalizer};
use crate::config::Config;
use crate::file_host::FileHost;
use crate::jammer::Jammers;
use crate::library_loudness::LibraryLoudness;
use crate::player::Players;
use crate::sockseek::Fetcher;
use crate::subsonic::Subsonic;
use crate::track::Track;

/// Where the bot keeps what it saves; in Docker, /app/data links to the /data volume
pub const DATA_DIR: &str = "data";
const STATE_FILE: &str = "data/guild_state.json";

pub struct App {
    pub config: Config,
    pub http: reqwest::Client,
    /// `None` when sockseek is not configured
    pub fetcher: Option<Arc<Fetcher>>,
    pub normalizer: Normalizer,
    pub songbird: Arc<Songbird>,
    pub players: Players,
    pub jammers: Arc<Jammers>,
    pub library_loudness: LibraryLoudness,
}

impl App {
    pub fn new(config: Config) -> anyhow::Result<Arc<Self>> {
        let http = reqwest::Client::builder().build()?;
        let normalizer = Normalizer::new(config.loudness);
        let fetcher = config.sockseek.as_ref().map(|sockseek| Fetcher::new(http.clone(), sockseek, normalizer));
        let players = load_players();
        Ok(Arc::new(Self {
            config,
            http,
            fetcher,
            normalizer,
            songbird: Songbird::serenity_from_config(crate::jammer::voice_config()),
            players,
            jammers: Arc::default(),
            library_loudness: LibraryLoudness::load(),
        }))
    }

    pub fn save_state(&self) {
        let saved = std::fs::create_dir_all(DATA_DIR).map_err(anyhow::Error::from);
        match saved.and_then(|()| self.players.save(Path::new(STATE_FILE))) {
            Ok(()) => tracing::info!("saved the queues and settings"),
            Err(error) => tracing::error!("saving the queues and settings failed: {error:#}"),
        }
    }

    /// How the track's loudness is normalised; `None` when normalisation is off
    pub fn normalisation_of(&self, track: &Track) -> Option<Normalisation> {
        if !self.normalizer.measures() {
            return None;
        }
        let state = match track {
            Track::Fetched(song) if !song.is_settled() => Normalisation::Measuring,
            Track::Fetched(song) if song.loudness().is_some() => Normalisation::Full,
            Track::Library(song) if self.library_loudness.get(&song.id).is_some() => Normalisation::Full,
            Track::Library(song) if self.library_loudness.is_measuring(&song.id) => Normalisation::Measuring,
            _ => Normalisation::Unmeasured,
        };
        Some(state)
    }

    /// The server's music library, set in /settings
    pub fn library(&self, guild: GuildId) -> Option<Subsonic> {
        let login = self.players.get(guild).settings().library?;
        Some(Subsonic::new(self.http.clone(), login))
    }

    /// Where the server's downloads too large for Discord are uploaded, set in /settings
    pub fn file_host(&self, guild: GuildId) -> Option<FileHost> {
        self.players.get(guild).settings().file_host
    }

    /// The voice channel the bot is connected to in the guild
    pub async fn voice_channel(&self, guild: GuildId) -> Option<ChannelId> {
        let call = self.songbird.get(guild)?;
        let channel = call.lock().await.current_channel()?;
        Some(ChannelId::new(channel.get()))
    }

    /// Keeps the cache of fetched songs within its limit, sparing the songs that are queued or playing
    pub fn evict_cache(&self) {
        let Some(fetcher) = self.fetcher.clone() else { return };
        let in_use = self.players.fetched_files();
        tokio::task::spawn_blocking(move || fetcher.evict(&in_use));
    }
}

/// The saved players; an unreadable file is kept aside rather than overwritten by the next save
fn load_players() -> Players {
    let path = Path::new(STATE_FILE);
    Players::load(path).unwrap_or_else(|error| {
        let kept = path.with_extension("json.unreadable");
        tracing::error!("loading {STATE_FILE} failed, starting empty; it is kept as {}: {error:#}", kept.display());
        if let Err(error) = std::fs::rename(path, &kept) {
            tracing::error!("keeping the unreadable {STATE_FILE} aside failed: {error}");
        }
        Players::default()
    })
}
