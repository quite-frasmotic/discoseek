//! The settings each server can change with /settings.

use serde::{Deserialize, Serialize};
use serenity::all::UserId;

use crate::config::{SubsonicConfig, ZiplineConfig};
use crate::player::AutoplayMode;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildSettings {
    /// The playing track is shown as the status of the voice channel
    #[serde(default)]
    pub voice_status: bool,
    /// The autoplay mode the bot starts with when it joins a voice channel
    #[serde(default)]
    pub default_autoplay: AutoplayMode,
    /// Users who cannot be jammed
    #[serde(default)]
    pub jammer_blacklist: Vec<UserId>,
    /// The server's music library; the bot's default when not set
    #[serde(default)]
    pub library: Option<SubsonicConfig>,
    /// The server's file host for large downloads; the bot's default when not set
    #[serde(default)]
    pub zipline: Option<ZiplineConfig>,
}

/// A setting that is on or off
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    VoiceStatus,
}

impl Setting {
    pub const ALL: [Self; 1] = [Self::VoiceStatus];

    /// The setting's part of a button id
    pub fn id(self) -> &'static str {
        match self {
            Self::VoiceStatus => "voice_status",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|setting| setting.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::VoiceStatus => "Track in voice channel status",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::VoiceStatus => "Shows the playing track as the status of the voice channel",
        }
    }

    pub fn is_on(self, settings: &GuildSettings) -> bool {
        match self {
            Self::VoiceStatus => settings.voice_status,
        }
    }

    /// The settings with this one switched
    pub fn toggle(self, settings: &mut GuildSettings) {
        match self {
            Self::VoiceStatus => settings.voice_status = !settings.voice_status,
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
