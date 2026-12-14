//! The queues, autoplay modes and settings are saved to disk when the settings change and on shutdown, and
//! loaded on start.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serenity::all::GuildId;

use super::{AutoplayMode, Players};
use crate::settings::GuildSettings;
use crate::track::Track;

#[derive(Serialize, Deserialize)]
struct SavedPlayer {
    queue: Vec<Track>,
    autoplay: AutoplayMode,
    #[serde(default)]
    settings: GuildSettings,
}

impl Players {
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let saved: HashMap<GuildId, SavedPlayer> =
            self.all().iter().map(|player| (player.guild, saved(player))).collect();
        // Written whole, then renamed over the old file: a crash while writing cannot lose the settings
        let partial = path.with_extension("json.partial");
        std::fs::write(&partial, serde_json::to_vec(&saved)?)?;
        std::fs::rename(&partial, path)?;
        Ok(())
    }

    /// Loads the saved players; there are none when nothing was saved
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let players = Self::default();
        if !path.exists() {
            return Ok(players);
        }
        let saved: HashMap<GuildId, SavedPlayer> = serde_json::from_slice(&std::fs::read(path)?)?;
        for (guild, saved) in saved {
            let player = players.get(guild);
            player.enqueue(saved.queue);
            player.set_autoplay(saved.autoplay);
            player.set_settings(saved.settings);
        }
        Ok(players)
    }
}

fn saved(player: &super::Player) -> SavedPlayer {
    SavedPlayer { queue: player.queue(), autoplay: player.autoplay(), settings: player.settings() }
}
