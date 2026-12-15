//! All settings, read from the environment or `data.env` (see `data.env.example` and the README).

use std::env;
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
pub struct Config {
    pub discord: DiscordConfig,
    pub sockseek: Option<SockseekConfig>,
    pub loudness: LoudnessConfig,
    pub download: DownloadConfig,
}

pub struct DiscordConfig {
    pub token: String,
}

/// The sockseek daemon (Soulseek, then YouTube) and the cache of the songs it fetched.
pub struct SockseekConfig {
    pub url: String,
    /// Sent as X-API-Key; not needed when the daemon runs with --no-auth
    pub api_key: Option<String>,
    /// The download folder as the daemon sees it
    pub remote_dir: String,
    /// The download folder as the bot sees it
    pub local_dir: String,
    pub fast_search: bool,
    pub stream: bool,
    pub cache_max_bytes: u64,
    /// For a song that plays at once; a song that waits in the queue gets twice as long
    pub song_timeout: Duration,
    pub playlist_max_songs: usize,
    pub playlist_idle_timeout: Duration,
}

#[derive(Clone, Copy)]
pub struct LoudnessConfig {
    /// Whether every song is measured and brought to the target loudness, instead of only applying
    /// ReplayGain tags
    pub always_normalised: bool,
}

pub struct DownloadConfig {
    /// Larger downloads go to the server's file host
    pub upload_limit: u64,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let _ = dotenvy::from_filename("data.env");
        Ok(Self {
            discord: DiscordConfig::from_env()?,
            sockseek: SockseekConfig::from_env()?,
            loudness: LoudnessConfig::from_env()?,
            download: DownloadConfig::from_env()?,
        })
    }
}

impl DiscordConfig {
    fn from_env() -> anyhow::Result<Self> {
        Ok(Self { token: required("DISCORD_BOT_TOKEN")? })
    }
}

impl SockseekConfig {
    /// `None` when `SOCKSEEK_URL` is not set, which turns Soulseek, YouTube and Spotify off.
    fn from_env() -> anyhow::Result<Option<Self>> {
        let url = base_url("SOCKSEEK_URL", "")?;
        if url.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            url,
            api_key: optional("SOCKSEEK_API_KEY")?,
            remote_dir: base_url("SOCKSEEK_REMOTE_DIR", "/data/discoseek")?,
            local_dir: base_url("SOCKSEEK_LOCAL_DIR", "/sockseek")?,
            fast_search: flag("SOCKSEEK_FAST_SEARCH", true),
            stream: flag("SOCKSEEK_STREAM", false),
            cache_max_bytes: megabytes("SOCKSEEK_CACHE_MAX_MB", 500.0)?,
            song_timeout: seconds("SOCKSEEK_SONG_TIMEOUT_S", 60.0)?,
            playlist_max_songs: number("PLAYLIST_MAX_SONGS", 100)?,
            playlist_idle_timeout: seconds("PLAYLIST_IDLE_TIMEOUT_S", 300.0)?,
        }))
    }
}

impl LoudnessConfig {
    fn from_env() -> anyhow::Result<Self> {
        Ok(Self { always_normalised: flag("ALWAYS_NORMALISED", true) })
    }
}

impl DownloadConfig {
    fn from_env() -> anyhow::Result<Self> {
        Ok(Self { upload_limit: megabytes("DISCORD_UPLOAD_LIMIT_MB", 20.0)? })
    }
}

fn text(name: &str, default: &str) -> String {
    env::var(name).ok().filter(|value| !value.is_empty()).unwrap_or_else(|| default.into())
}

fn required(name: &str) -> anyhow::Result<String> {
    env::var(name).ok().filter(|value| !value.is_empty()).with_context(|| format!("{name} is not set"))
}

fn base_url(name: &str, default: &str) -> anyhow::Result<String> {
    Ok(text(name, default).trim_end_matches('/').to_owned())
}

fn optional<T: FromStr>(name: &str) -> anyhow::Result<Option<T>> {
    let Some(value) = env::var(name).ok().filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    value.trim().parse().map(Some).map_err(|_| anyhow::anyhow!("{name} has an invalid value: {value:?}"))
}

fn number<T: FromStr>(name: &str, default: T) -> anyhow::Result<T> {
    Ok(optional(name)?.unwrap_or(default))
}

fn seconds(name: &str, default: f64) -> anyhow::Result<Duration> {
    Ok(Duration::from_secs_f64(number(name, default)?.max(0.0)))
}

fn megabytes(name: &str, default: f64) -> anyhow::Result<u64> {
    Ok((number(name, default)?.max(0.0) * 1_000_000.0) as u64)
}

fn flag(name: &str, default: bool) -> bool {
    match env::var(name) {
        Ok(value) if !value.trim().is_empty() => {
            !matches!(value.trim().to_lowercase().as_str(), "0" | "false" | "no" | "off")
        }
        _ => default,
    }
}
