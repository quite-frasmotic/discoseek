//! All settings, read from the environment or `data.env` (see `data.env.example` and the README).

use std::env;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, bail};
use serenity::all::GuildId;

pub struct Config {
    pub discord: DiscordConfig,
    pub subsonic: SubsonicConfig,
    pub sockseek: Option<SockseekConfig>,
    pub loudness: LoudnessConfig,
    pub download: DownloadConfig,
}

pub struct DiscordConfig {
    pub token: String,
    pub test_guild: Option<GuildId>,
    pub status: String,
    pub suggestion_count: usize,
}

#[derive(Clone)]
pub struct SubsonicConfig {
    pub server: String,
    pub user: String,
    pub password: String,
    pub auth: AuthMode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    Token,
    Plaintext,
}

/// The sockseek daemon (Soulseek, then YouTube) and the cache of the songs it fetched.
pub struct SockseekConfig {
    pub url: String,
    /// Sent as X-API-Key; not needed when the daemon runs with --no-auth
    pub api_key: Option<String>,
    pub output_dir: String,
    pub output_mount: String,
    pub poll_interval: Duration,
    pub fast_search: bool,
    pub stream: bool,
    pub cache_dir: String,
    pub cache_max_bytes: u64,
    pub song_timeout: Duration,
    pub playlist_max_songs: usize,
    pub playlist_idle_timeout: Duration,
    pub artwork_timeout: Duration,
    pub deezer_api: String,
    pub read_spotify_links: bool,
    pub spotify_concurrency: usize,
}

#[derive(Clone, Copy)]
pub struct LoudnessConfig {
    pub normalize: bool,
    pub integrated: f64,
    pub true_peak: f64,
    pub range: f64,
}

pub struct DownloadConfig {
    pub max_bytes: u64,
    pub zipline_url: String,
    pub zipline_token: String,
    pub zipline_expiry: String,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let _ = dotenvy::from_filename("data.env");
        Ok(Self {
            discord: DiscordConfig::from_env()?,
            subsonic: SubsonicConfig::from_env()?,
            sockseek: SockseekConfig::from_env()?,
            loudness: LoudnessConfig::from_env()?,
            download: DownloadConfig::from_env()?,
        })
    }
}

impl DiscordConfig {
    fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            token: required("DISCORD_BOT_TOKEN")?,
            test_guild: optional::<u64>("DISCORD_TEST_GUILD")?.map(GuildId::new),
            status: text("BOT_STATUS", ""),
            suggestion_count: number("BOT_SEARCH_SUGGESTION_COUNT", 5)?,
        })
    }
}

impl SubsonicConfig {
    fn from_env() -> anyhow::Result<Self> {
        let auth = match text("SUBSONIC_AUTH_MODE", "token").as_str() {
            "token" => AuthMode::Token,
            "plaintext" => AuthMode::Plaintext,
            other => bail!("SUBSONIC_AUTH_MODE must be 'token' or 'plaintext', got {other:?}"),
        };
        Ok(Self {
            server: base_url("SUBSONIC_SERVER", "")?,
            user: required("SUBSONIC_USER")?,
            password: required("SUBSONIC_PASSWORD")?,
            auth,
        })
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
            output_dir: text("SOCKSEEK_OUTPUT_DIR", "/data/discoseek").trim_end_matches('/').into(),
            output_mount: text("SOCKSEEK_OUTPUT_MOUNT", "/sockseek").trim_end_matches('/').into(),
            poll_interval: seconds("SOCKSEEK_POLL_S", 0.5)?,
            fast_search: flag("SOCKSEEK_FAST_SEARCH", true),
            stream: flag("SOCKSEEK_STREAM", false),
            cache_dir: text("SLSK_CACHE_DIR", "cache/songs"),
            cache_max_bytes: megabytes("SLSK_CACHE_MAX_MB", 500.0)?,
            song_timeout: seconds("SLSK_TIMEOUT_S", 150.0)?,
            playlist_max_songs: number("PLAYLIST_MAX_SONGS", 100)?,
            playlist_idle_timeout: seconds("PLAYLIST_IDLE_TIMEOUT_S", 300.0)?,
            artwork_timeout: seconds("ARTWORK_TIMEOUT_S", 3.0)?,
            deezer_api: base_url("DEEZER_API", "https://api.deezer.com")?,
            read_spotify_links: flag("SPOTAPI", true),
            spotify_concurrency: number::<usize>("SPOTAPI_CONCURRENCY", 3)?.max(1),
        }))
    }
}

impl LoudnessConfig {
    fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            normalize: flag("NORMALIZE_AUDIO", true),
            integrated: number("LOUDNORM_I", -16.0)?,
            true_peak: number("LOUDNORM_TP", -1.0)?,
            range: number("LOUDNORM_LRA", 20.0)?,
        })
    }
}

impl DownloadConfig {
    fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            max_bytes: megabytes("DOWNLOAD_MAX_MB", 20.0)?,
            zipline_url: base_url("ZIPLINE_URL", "https://ephemeral.frasmotic.io")?,
            zipline_token: text("ZIPLINE_TOKEN", ""),
            zipline_expiry: text("ZIPLINE_EXPIRY", "1d"),
        })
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
