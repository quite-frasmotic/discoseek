//! The loudness a song's ReplayGain (or Opus R128) tags give. They are read with ffprobe from the start of
//! the file, so a song being downloaded or streamed has them too, unless its tags are at its end.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::process::Command;

use super::Loudness;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// ReplayGain 2.0 gains bring a song to this loudness
const REPLAYGAIN_REFERENCE_LUFS: f64 = -18.0;
/// Opus R128 gains bring a song to this loudness
const R128_REFERENCE_LUFS: f64 = -23.0;
/// R128 gains are in 1/256 dB
const R128_STEPS_PER_DB: f64 = 256.0;
/// Without a peak tag, the song is taken to peak at full scale
const FULL_SCALE_DB: f64 = 0.0;

type Tags = HashMap<String, String>;

#[derive(Deserialize)]
struct ProbeJson {
    #[serde(default)]
    format: Tagged,
    #[serde(default)]
    streams: Vec<Tagged>,
}

#[derive(Default, Deserialize)]
struct Tagged {
    #[serde(default)]
    tags: Tags,
}

/// The loudness the track gain tags of a file or URL give; `None` when it has none or cannot be read
pub async fn read_loudness(input: &OsStr) -> Option<Loudness> {
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-of", "json", "-select_streams", "a:0"])
        .args(["-show_entries", "format_tags:stream_tags", "-i"])
        .arg(input)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(PROBE_TIMEOUT, probe).await.ok()?.ok()?;
    let probed: ProbeJson = serde_json::from_slice(&output.stdout).ok()?;
    loudness_of(&lowercase_tags(probed))
}

fn lowercase_tags(probed: ProbeJson) -> Tags {
    let all = probed.streams.into_iter().chain([probed.format]).flat_map(|tagged| tagged.tags);
    all.map(|(key, value)| (key.to_lowercase(), value)).collect()
}

fn loudness_of(tags: &Tags) -> Option<Loudness> {
    replaygain(tags).or_else(|| r128(tags))
}

/// "REPLAYGAIN_TRACK_GAIN=-3.21 dB" and "REPLAYGAIN_TRACK_PEAK=0.987" (linear)
fn replaygain(tags: &Tags) -> Option<Loudness> {
    let gain = leading_number(tags.get("replaygain_track_gain")?)?;
    let peak = tags.get("replaygain_track_peak").and_then(|peak| leading_number(peak)).filter(|&peak| peak > 0.0);
    let tp = peak.map_or(FULL_SCALE_DB, |peak| 20.0 * peak.log10());
    Some(Loudness { i: REPLAYGAIN_REFERENCE_LUFS - gain, tp })
}

/// "R128_TRACK_GAIN=-1234", in 1/256 dB
fn r128(tags: &Tags) -> Option<Loudness> {
    let gain = tags.get("r128_track_gain")?.trim().parse::<i32>().ok()?;
    Some(Loudness { i: R128_REFERENCE_LUFS - f64::from(gain) / R128_STEPS_PER_DB, tp: FULL_SCALE_DB })
}

fn leading_number(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok().filter(|number: &f64| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    #[test]
    fn reads_replaygain() {
        let loudness = loudness_of(&tags(&[("replaygain_track_gain", "-3.50 dB"), ("replaygain_track_peak", "1.0")]));
        assert_eq!(loudness, Some(Loudness { i: -14.5, tp: 0.0 }));
    }

    #[test]
    fn reads_opus_r128_gain() {
        assert_eq!(loudness_of(&tags(&[("r128_track_gain", "-512")])), Some(Loudness { i: -21.0, tp: 0.0 }));
    }

    #[tokio::test]
    async fn reads_the_tags_of_a_file() {
        let path = std::env::temp_dir().join(format!("discoseek-tags-{}.flac", std::process::id()));
        let created = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=1"])
            .args(["-metadata", "REPLAYGAIN_TRACK_GAIN=-2.00 dB", "-metadata", "REPLAYGAIN_TRACK_PEAK=0.5"])
            .arg(&path)
            .status()
            .await;
        if !created.is_ok_and(|status| status.success()) {
            return;
        }
        let loudness = read_loudness(path.as_os_str()).await.unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loudness.i, -16.0);
        assert!((loudness.tp - -6.02).abs() < 0.01, "peak {}", loudness.tp);
    }

    #[test]
    fn ignores_missing_and_broken_tags() {
        assert_eq!(loudness_of(&tags(&[("replaygain_album_gain", "-3 dB")])), None);
        assert_eq!(loudness_of(&tags(&[("replaygain_track_gain", "loud")])), None);
    }
}
