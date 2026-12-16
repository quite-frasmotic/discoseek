//! Sends a track's audio file, for the "Download" button and the /download command.
//!
//! Up to the upload limit (`DISCORD_UPLOAD_LIMIT_MB`, or the server's limit when that is lower) the file is posted in
//! a new message. Larger files are uploaded to the server's file host (set in /settings) and the link is
//! posted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use parking_lot::Mutex;
use regex::Regex;
use serenity::all::{CreateAttachment, GuildId, UserId};
use unicode_normalization::UnicodeNormalization;

use crate::app::App;
use crate::file_host::Upload;
use crate::track::{Track, TrackInfo};
use crate::ui::{Reply, Responder};

const TEMP_DIR: &str = "cache/dl";
const FILE_NAME_LIMIT: usize = 120;

static UNSAFE_FILE_NAME_CHARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\\/:*?"<>|\x00-\x1f]"#).unwrap());
static UNSAFE_EXTENSION_CHARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9.]").unwrap());

/// Ids of the tracks being prepared, so that clicking twice prepares one file
static PREPARING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// The file of a track: a library song is downloaded to a temporary file that is deleted afterwards
struct AudioFile {
    path: PathBuf,
    temporary: bool,
}

impl Drop for AudioFile {
    fn drop(&mut self) {
        if self.temporary {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The server a file is sent to
#[derive(Clone, Copy)]
pub struct Destination {
    pub guild: GuildId,
    /// Its upload limit, which boosts raise
    pub upload_limit: u64,
    /// Who asked for the file
    pub requester: UserId,
}

/// Posts the track's audio file in a new message, or a download link when it is too large
pub async fn send_track_file(app: &App, responder: &Responder<'_>, track: &Track, destination: Destination) {
    responder.defer().await;
    let id = track.download_id();
    if !preparing(&id, true) {
        return responder.error("This track is already being prepared; try again in a moment.").await;
    }
    match audio_file(app, destination.guild, track).await {
        Ok(Some(file)) => send_file(app, responder, &track.info(), &file.path, destination).await,
        Ok(None) => responder.error("Could not get the file for this track.").await,
        Err(error) => {
            tracing::error!("preparing the download failed: {error:#}");
            responder.error(format!("Preparing the download failed: {error}")).await;
        }
    }
    preparing(&id, false);
}

/// Marks the id as being prepared, or as done; false when it already was being prepared
fn preparing(id: &str, started: bool) -> bool {
    let mut ids = PREPARING.lock();
    if started { ids.insert(id.to_owned()) } else { ids.remove(id) }
}

async fn audio_file(app: &App, guild: GuildId, track: &Track) -> anyhow::Result<Option<AudioFile>> {
    match track {
        Track::Fetched(song) => {
            let fetcher = app.fetcher.as_ref().ok_or_else(|| anyhow::anyhow!("sockseek is not configured"))?;
            let path = fetcher.file_of(song).await?;
            Ok(path.map(|path| AudioFile { path, temporary: false }))
        }
        Track::Library(song) => {
            let extension = if song.info.format.codec.is_empty() { "audio" } else { &song.info.format.codec };
            let path = Path::new(TEMP_DIR).join(format!("{}.{extension}", uuid::Uuid::new_v4().simple()));
            let file = AudioFile { path, temporary: true };
            let library = app.library(guild).ok_or_else(|| anyhow::anyhow!("this server has no music library"))?;
            library.download_song(&song.id, &file.path).await?;
            Ok(Some(file))
        }
    }
}

async fn send_file(app: &App, responder: &Responder<'_>, info: &TrackInfo, path: &Path, destination: Destination) {
    let extension = path.extension().map(|extension| format!(".{}", extension.to_string_lossy())).unwrap_or_default();
    let name = file_name(info, &extension);
    let size = path.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    if size <= destination.upload_limit.min(app.config.download.upload_limit) {
        return match tokio::fs::read(path).await {
            Ok(bytes) => responder.follow_up_file(CreateAttachment::bytes(bytes, name)).await,
            Err(error) => responder.error(format!("Reading the file failed: {error}")).await,
        };
    }
    let Some(host) = app.file_host(destination.guild) else {
        let message = "The file is too large for Discord, and no file host is set up in /settings.";
        return responder.send(too_large_error(destination.requester, message)).await;
    };
    let link = match host.upload(&app.http, Upload { path, name: upload_name(&name) }).await {
        Ok(link) => link,
        Err(error) => {
            tracing::error!("uploading {name} to the file host failed: {error:#}");
            let message = "The file is too large for Discord and the upload to the file host failed.";
            return responder.send(too_large_error(destination.requester, message)).await;
        }
    };
    let expiry = host.expiry();
    let text = format!(
        "{}\n{:.1} MB is too large for Discord. Download link (expires in {expiry}): {link}",
        info.heading(),
        size as f64 / 1_000_000.0
    );
    responder.follow_up_text(text).await;
}

fn too_large_error(requester: UserId, message: &str) -> Reply {
    let mut reply = Reply::error(message);
    reply.title = format!("<@{requester}> - error when trying to send the song download");
    reply
}

fn file_name(info: &TrackInfo, extension: &str) -> String {
    let name = UNSAFE_FILE_NAME_CHARS.replace_all(&info.heading(), "_").into_owned();
    let name: String = name.trim_matches([' ', '.']).chars().take(FILE_NAME_LIMIT).collect();
    if name.is_empty() { format!("track{extension}") } else { name + extension }
}

/// The name a file host stores: plain ASCII with spaces kept, since the multipart encoding would turn
/// anything else into %XX text that Zipline stores literally
fn upload_name(name: &str) -> String {
    let path = Path::new(name);
    let stem = path.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_default();
    let extension = path.extension().map(|extension| format!(".{}", extension.to_string_lossy())).unwrap_or_default();
    let ascii: String = stem.nfkd().filter(char::is_ascii).collect();
    let stem = UNSAFE_FILE_NAME_CHARS.replace_all(&ascii, " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let stem = if stem.is_empty() { "track".to_owned() } else { stem };
    stem + &UNSAFE_EXTENSION_CHARS.replace_all(&extension, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_files() {
        let info = TrackInfo { artist: "AC/DC".into(), title: "T.N.T.".into(), ..TrackInfo::default() };
        assert_eq!(file_name(&info, ".flac"), "AC_DC - T.N.T.flac");
        assert_eq!(upload_name("Beyoncé - Halo?.flac"), "Beyonce - Halo.flac");
    }
}
