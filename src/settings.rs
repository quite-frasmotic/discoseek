//! The settings each server can change with /settings.

use serde::{Deserialize, Serialize};
use serenity::all::UserId;

use crate::file_host::FileHost;
use crate::player::AutoplayMode;
use crate::subsonic::Login;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildSettings {
    /// The playing track is shown as the status of the voice channel
    #[serde(default)]
    pub voice_status: bool,
    /// Playlists are shuffled as they are added to the queue
    #[serde(default)]
    pub shuffle_playlists: bool,
    /// The autoplay mode the bot starts with when it joins a voice channel
    #[serde(default)]
    pub default_autoplay: AutoplayMode,
    /// Users who cannot be jammed
    #[serde(default)]
    pub jammer_blacklist: Vec<UserId>,
    #[serde(default)]
    pub library: Option<Login>,
    /// Where downloads too large for Discord are uploaded
    #[serde(default)]
    pub file_host: Option<FileHost>,
}

/// A setting that is on or off
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    VoiceStatus,
    ShufflePlaylists,
}

impl Setting {
    pub const ALL: [Self; 2] = [Self::VoiceStatus, Self::ShufflePlaylists];

    /// The setting's part of a button id
    pub fn id(self) -> &'static str {
        match self {
            Self::VoiceStatus => "voice_status",
            Self::ShufflePlaylists => "shuffle_playlists",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|setting| setting.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::VoiceStatus => "Track in voice channel status",
            Self::ShufflePlaylists => "Shuffle playlists",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::VoiceStatus => "Shows the playing track as the status of the voice channel",
            Self::ShufflePlaylists => {
                "Playlists are added to the queue in random order, unless /playlist says otherwise"
            }
        }
    }

    pub fn is_on(self, settings: &GuildSettings) -> bool {
        match self {
            Self::VoiceStatus => settings.voice_status,
            Self::ShufflePlaylists => settings.shuffle_playlists,
        }
    }

    /// The settings with this one switched
    pub fn toggle(self, settings: &mut GuildSettings) {
        match self {
            Self::VoiceStatus => settings.voice_status = !settings.voice_status,
            Self::ShufflePlaylists => settings.shuffle_playlists = !settings.shuffle_playlists,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_settings_by_id() {
        let setting = Setting::from_id(Setting::VoiceStatus.id()).unwrap();
        let mut settings = GuildSettings::default();
        setting.toggle(&mut settings);
        assert!(setting.is_on(&settings));
        assert_eq!(Setting::from_id("unknown"), None);
    }
}
