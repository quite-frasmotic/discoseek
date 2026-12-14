//! The services the bot shares between its commands and players.

use std::path::Path;
use std::sync::Arc;

use serenity::all::{ChannelId, GuildId};
use songbird::Songbird;

use crate::audio::Normalizer;
use crate::config::Config;
use crate::jammer::Jammers;
use crate::player::Players;
use crate::sockseek::Fetcher;
use crate::subsonic::Subsonic;

const STATE_FILE: &str = "guild_state.json";

pub struct App {
    pub config: Config,
    pub http: reqwest::Client,
    pub subsonic: Subsonic,
    /// `None` when sockseek is not configured
    pub fetcher: Option<Arc<Fetcher>>,
    pub normalizer: Normalizer,
    pub songbird: Arc<Songbird>,
    pub players: Players,
    pub jammers: Arc<Jammers>,
}

impl App {
    pub fn new(config: Config) -> anyhow::Result<Arc<Self>> {
        let http = reqwest::Client::builder().build()?;
        let normalizer = Normalizer::new(config.loudness);
        let fetcher = config.sockseek.as_ref().map(|sockseek| Fetcher::new(http.clone(), sockseek, normalizer));
        let players = Players::load(Path::new(STATE_FILE)).unwrap_or_else(|error| {
            tracing::error!("loading the saved queues failed, starting with empty queues: {error:#}");
            Players::default()
        });
        Ok(Arc::new(Self {
            subsonic: Subsonic::new(http.clone(), config.subsonic.clone()),
            config,
            http,
            fetcher,
            normalizer,
            songbird: Songbird::serenity(),
            players,
            jammers: Arc::default(),
        }))
    }

    pub fn save_state(&self) {
        match self.players.save(Path::new(STATE_FILE)) {
            Ok(()) => tracing::info!("queues saved"),
            Err(error) => tracing::error!("saving the queues failed: {error:#}"),
        }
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
