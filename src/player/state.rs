//! The queues and autoplay modes are saved to disk on shutdown and loaded on start.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serenity::all::GuildId;

use super::{AutoplayMode, Players};
use crate::track::Track;

#[derive(Serialize, Deserialize)]
struct SavedPlayer {
    queue: Vec<Track>,
    autoplay: AutoplayMode,
}

impl Players {
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let saved: HashMap<GuildId, SavedPlayer> = self
            .all()
            .iter()
            .map(|player| (player.guild, SavedPlayer { queue: player.queue(), autoplay: player.autoplay() }))
            .collect();
        std::fs::write(path, serde_json::to_vec(&saved)?)?;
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
        }
        Ok(players)
    }
}
