//! Reads the tags of downloaded files and finds their artwork: the picture embedded in the file first, then an
//! online lookup on Deezer (no key needed).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::process::Command;

use super::Origin;
use crate::track::{AudioFormat, TrackInfo};

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const DEEZER_RESULTS: &str = "10";

static BRACKETED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\(\[][^\)\]]*[\)\]]").unwrap());
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());

/// The tags and audio properties of a file
#[derive(Default)]
pub struct Probe {
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
    /// The disc and track numbers of the tags, as one number that sorts the album
    pub album_position: Option<u32>,
    pub duration: u32,
    pub format: AudioFormat,
}

impl Probe {
    /// Reads a file with ffprobe; empty when it cannot be read
    pub async fn read(path: &Path) -> Self {
        let output = Command::new("ffprobe")
            .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = match tokio::time::timeout(PROBE_TIMEOUT, output).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => return unreadable(path, &error.to_string()),
            Err(_) => return unreadable(path, "ffprobe timed out"),
        };
        match serde_json::from_slice::<ProbeJson>(&output.stdout) {
            Ok(probed) if probed.has_audio() => Self::from_json(probed),
            _ => {
                let error = String::from_utf8_lossy(&output.stderr);
                unreadable(path, Some(error.trim()).filter(|error| !error.is_empty()).unwrap_or("no audio stream"))
            }
        }
    }

    /// "Artist - Title" from the tags, when there is either
    pub fn search_string(&self) -> Option<String> {
        let parts: Vec<&str> = [&self.artist, &self.title].into_iter().flatten().map(String::as_str).collect();
        (!parts.is_empty()).then(|| parts.join(" - "))
    }

    /// The tags, or else the search string and where the song came from
    pub fn track_info(&self, query: &str, origin: Origin) -> TrackInfo {
        TrackInfo {
            title: self.title.clone().unwrap_or_else(|| query.into()),
            artist: self.artist.clone().unwrap_or_else(|| origin.label().into()),
            album: self.album.clone().unwrap_or_else(|| origin.label().into()),
            duration: self.duration,
            format: self.format.clone(),
        }
    }

    fn from_json(probed: ProbeJson) -> Self {
        let stream = probed.streams.into_iter().find(is_audio).unwrap_or_default();
        let container = probed.format;
        let tags = merged_tags(&stream, &container);
        let tag = |name: &str| tags.get(name).cloned();
        Self {
            artist: tag("artist").or_else(|| tag("album_artist")),
            title: tag("title"),
            album: tag("album"),
            album_position: album_position(tag("disc").as_deref(), tag("track").as_deref()),
            duration: number(&container, "duration").or_else(|| number(&stream, "duration")).unwrap_or(0.0) as u32,
            format: AudioFormat {
                codec: codec_name(text(&stream, "codec_name")),
                bitrate: (number(&stream, "bit_rate").or_else(|| number(&container, "bit_rate")).unwrap_or(0.0)
                    / 1000.0) as u32,
                bit_depth: [number(&stream, "bits_per_raw_sample"), number(&stream, "bits_per_sample")]
                    .into_iter()
                    .flatten()
                    .find(|depth| *depth > 0.0)
                    .unwrap_or(0.0) as u32,
                sampling_rate: number(&stream, "sample_rate").unwrap_or(0.0) as u32,
                channels: number(&stream, "channels").unwrap_or(0.0) as u32,
                size: number(&container, "size").unwrap_or(0.0) as u64,
            },
        }
    }
}

#[derive(Deserialize)]
struct ProbeJson {
    #[serde(default)]
    streams: Vec<Map<String, Value>>,
    #[serde(default)]
    format: Map<String, Value>,
}

impl ProbeJson {
    fn has_audio(&self) -> bool {
        self.streams.iter().any(is_audio)
    }
}

fn unreadable(path: &Path, reason: &str) -> Probe {
    tracing::warn!("cannot read the audio of {}: {reason}", path.display());
    Probe::default()
}

fn is_audio(stream: &Map<String, Value>) -> bool {
    text(stream, "codec_type") == "audio"
}

fn text<'a>(object: &'a Map<String, Value>, name: &str) -> &'a str {
    object.get(name).and_then(Value::as_str).unwrap_or("")
}

/// Tracks of disc 2 come after those of disc 1; tags read "3" or "3/12"
fn album_position(disc: Option<&str>, track: Option<&str>) -> Option<u32> {
    const TRACKS_PER_DISC: u32 = 1000;
    let leading_number = |tag: &str| tag.split('/').next()?.trim().parse::<u32>().ok();
    let track = leading_number(track?)?;
    let disc = disc.and_then(leading_number).unwrap_or(1);
    Some(disc * TRACKS_PER_DISC + track)
}

fn number(object: &Map<String, Value>, name: &str) -> Option<f64> {
    match object.get(name)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn merged_tags(stream: &Map<String, Value>, container: &Map<String, Value>) -> HashMap<String, String> {
    [stream, container]
        .into_iter()
        .filter_map(|object| object.get("tags")?.as_object())
        .flat_map(|tags| tags.iter())
        .filter_map(|(key, value)| Some((key.to_lowercase(), value.as_str()?.to_owned())))
        .collect()
}

fn codec_name(codec: &str) -> String {
    let name = match codec {
        "vorbis" => "ogg",
        "wmav2" | "wmapro" => "wma",
        pcm if pcm.starts_with("pcm") => "wav",
        other => other,
    };
    name.to_owned()
}

/// The artwork stored next to a cached file, if any
pub fn cover_of(path: &Path) -> Option<PathBuf> {
    Some(path.with_extension("jpg")).filter(|cover| cover.exists())
}

/// Finds the artwork of a song: embedded in its file, or else on Deezer.
pub struct ArtworkFinder {
    pub http: reqwest::Client,
    pub deezer_api: String,
    pub timeout: Duration,
}

impl ArtworkFinder {
    /// Stores the artwork of a cached file next to it, when one is found
    pub async fn store_cover(&self, query: &str, path: &Path, probe: &Probe) {
        let destination = path.with_extension("jpg");
        if extract_cover(path, &destination).await {
            return;
        }
        let lookup = self.online_cover(query, probe, &destination);
        if tokio::time::timeout(self.timeout, lookup).await.is_err() {
            tracing::info!("artwork lookup for {query:?} took longer than {:?}", self.timeout);
        }
    }

    async fn online_cover(&self, query: &str, probe: &Probe, destination: &Path) {
        if let Err(error) = self.try_online_cover(query, probe, destination).await {
            tracing::info!("artwork lookup failed for {query:?}: {error}");
        }
    }

    async fn try_online_cover(&self, query: &str, probe: &Probe, destination: &Path) -> anyhow::Result<()> {
        let known = words(&format!("{query} {}", probe.search_string().unwrap_or_default()));
        let search = match (&probe.artist, &probe.title) {
            (Some(artist), Some(title)) => format!("artist:\"{artist}\" track:\"{title}\""),
            _ => query.to_owned(),
        };
        let url = format!("{}/search", self.deezer_api);
        let found: DeezerSearch =
            self.http.get(url).query(&[("q", search.as_str()), ("limit", DEEZER_RESULTS)]).send().await?.json().await?;
        let Some(cover_url) = matching_cover_url(&found.data, &known) else {
            return Ok(());
        };
        let image = self.http.get(cover_url).send().await?.error_for_status()?.bytes().await?;
        tokio::fs::write(destination, image).await?;
        Ok(())
    }
}

async fn extract_cover(path: &Path, destination: &Path) -> bool {
    let extraction = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-an", "-frames:v", "1", "-vf", "scale='min(600,iw)':-2"])
        .arg(destination)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status();
    let _ = tokio::time::timeout(PROBE_TIMEOUT, extraction).await;
    let found = destination.metadata().is_ok_and(|metadata| metadata.len() > 0);
    if !found {
        let _ = tokio::fs::remove_file(destination).await;
    }
    found
}

#[derive(Deserialize)]
struct DeezerSearch {
    #[serde(default)]
    data: Vec<DeezerTrack>,
}

#[derive(Deserialize)]
struct DeezerTrack {
    title: Option<String>,
    artist: Option<DeezerArtist>,
    album: Option<DeezerAlbum>,
}

#[derive(Deserialize)]
struct DeezerArtist {
    name: Option<String>,
}

#[derive(Deserialize)]
struct DeezerAlbum {
    cover_big: Option<String>,
    cover_medium: Option<String>,
}

/// The words of a text, without bracketed parts such as "(Remastered 2011)"
fn words(text: &str) -> HashSet<String> {
    let text = BRACKETED.replace_all(text, " ").to_lowercase();
    WORD.find_iter(&text).map(|word| word.as_str().to_owned()).collect()
}

/// The cover of the first result whose title and artist words all occur in what is known about the song
fn matching_cover_url<'a>(results: &'a [DeezerTrack], known: &HashSet<String>) -> Option<&'a str> {
    results.iter().find_map(|track| {
        let title = words(track.title.as_deref()?);
        let artist = words(track.artist.as_ref()?.name.as_deref()?);
        let matches = !title.is_empty() && !artist.is_empty() && title.is_subset(known) && artist.is_subset(known);
        let album = track.album.as_ref().filter(|_| matches)?;
        album.cover_big.as_deref().or(album.cover_medium.as_deref())
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn orders_album_tracks_by_disc_and_number() {
        assert_eq!(album_position(None, Some("3/12")), Some(1003));
        assert!(album_position(Some("2"), Some("1")) > album_position(Some("1/2"), Some("14")));
        assert_eq!(album_position(Some("1"), None), None);
    }

    use super::*;

    #[test]
    fn matches_covers_by_words() {
        let track = DeezerTrack {
            title: Some("Around the World (Radio Edit)".into()),
            artist: Some(DeezerArtist { name: Some("Daft Punk".into()) }),
            album: Some(DeezerAlbum { cover_big: Some("big".into()), cover_medium: None }),
        };
        let results = [track];
        assert_eq!(matching_cover_url(&results, &words("daft punk - around the world")), Some("big"));
        assert_eq!(matching_cover_url(&results, &words("daft punk - one more time")), None);
    }

    #[test]
    fn reads_streams_with_missing_fields() {
        let probed: ProbeJson = serde_json::from_value(serde_json::json!({
            "streams": [{"codec_type": "video"}, {"codec_type": "audio", "sample_rate": "44100"}],
        }))
        .unwrap();
        let probe = Probe::from_json(probed);
        assert_eq!((probe.format.codec.as_str(), probe.format.sampling_rate), ("", 44100));
    }

    #[tokio::test]
    async fn ignores_files_without_audio() {
        let probe = Probe::read(Path::new(env!("CARGO_MANIFEST_PATH"))).await;
        assert!(probe.title.is_none() && probe.duration == 0);
    }
}
