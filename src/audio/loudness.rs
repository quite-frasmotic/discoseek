//! Loudness normalisation like Apple's Sound Check: a song gets one fixed volume change that brings it to the
//! target loudness (-18 LUFS, the ReplayGain reference), lowered to keep its peaks under -1 dBTP. It is never
//! compressed.
//!
//! A song is measured once in the background (EBU R128): a fetched song after it is downloaded, a library song
//! while it waits in the queue or plays. Until then, it plays with the volume change of its ReplayGain tags, or
//! without tags on the fly, only kept from being too loud; once measured, it continues from the same position.

use std::ffi::OsStr;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::tags;
use crate::config::LoudnessConfig;

/// The ReplayGain reference loudness, so tagged and measured songs play equally loud
const TARGET_LUFS: f64 = -18.0;
/// The true peak limit of EBU R128 and AES streaming practice, which leaves lossy encoders headroom
const TRUE_PEAK_LIMIT_DBTP: f64 = -1.0;
const MEASURE_TIMEOUT: Duration = Duration::from_secs(180);
const REPLAYGAIN_FILTER: &str = "volume=replaygain=track";
/// The on-the-fly fallback only lowers what is louder than this much under the target, so loud songs end up
/// a little under it and quieter ones are left as they are
const FALLBACK_THRESHOLD_UNDER_TARGET_DB: f64 = 2.0;
/// EBU R128 gates out everything quieter, so a song measured at this loudness is silent
const SILENCE_LUFS: f64 = -70.0;

static SUMMARY_VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s+(I|Peak):\s+(-?(?:inf|[\d.]+))").unwrap());

/// A song's loudness: measured, or read from its tags
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    /// Integrated loudness, in LUFS
    pub i: f64,
    /// True peak, in dBTP
    pub tp: f64,
}

/// How a song's loudness is normalised
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Normalisation {
    /// From its tags or on the fly, until the song is measured
    Measuring,
    /// With the song's measurement
    Full,
    /// From its tags or on the fly, as the song could not be measured
    Unmeasured,
}

#[derive(Clone, Copy)]
pub struct Normalizer {
    config: LoudnessConfig,
}

impl Normalizer {
    pub fn new(config: LoudnessConfig) -> Self {
        Self { config }
    }

    /// Whether songs are measured and normalised
    pub fn measures(&self) -> bool {
        self.config.always_normalised
    }

    /// The measured loudness, or else the loudness the tags of `input` (a file or URL) give
    pub async fn known_or_tagged(&self, measured: Option<Loudness>, input: &OsStr) -> Option<Loudness> {
        if measured.is_some() || !self.config.always_normalised {
            return measured;
        }
        tags::read_loudness(input).await
    }

    /// The ffmpeg audio filter: a fixed volume change when the loudness is known, else the on-the-fly fallback
    pub fn filter(&self, loudness: Option<Loudness>) -> String {
        if !self.config.always_normalised {
            return REPLAYGAIN_FILTER.into();
        }
        match loudness {
            Some(loudness) => format!("volume={:.2}dB", Self::gain(loudness)),
            None => Self::fallback_filter(),
        }
    }

    /// The change that brings the song to the target loudness, lowered to keep its peaks under the limit
    fn gain(loudness: Loudness) -> f64 {
        let to_target = TARGET_LUFS - loudness.i;
        let to_peak_limit = TRUE_PEAK_LIMIT_DBTP - loudness.tp;
        to_target.min(to_peak_limit)
    }

    /// Slowly turns down whatever is louder than the target; never turns anything up
    fn fallback_filter() -> String {
        let threshold = TARGET_LUFS - FALLBACK_THRESHOLD_UNDER_TARGET_DB;
        format!("acompressor=detection=rms:threshold={threshold:.1}dB:ratio=20:attack=500:release=2000:knee=4")
    }

    /// Measures a file or URL; an error when that failed or the song is silent
    pub async fn measure(&self, input: &OsStr) -> anyhow::Result<Loudness> {
        let measurement = Command::new("ffmpeg")
            .args(["-hide_banner", "-nostats", "-nostdin", "-i"])
            .arg(input)
            .args(["-vn", "-af", "ebur128=peak=true:framelog=quiet", "-f", "null", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(MEASURE_TIMEOUT, measurement).await??;
        let measured = parse_summary(&String::from_utf8_lossy(&output.stderr))?;
        anyhow::ensure!(measured.i > SILENCE_LUFS && measured.tp.is_finite(), "the song is silent");
        Ok(measured)
    }
}

/// The integrated loudness and true peak of ffmpeg's ebur128 summary
fn parse_summary(log: &str) -> anyhow::Result<Loudness> {
    let summary = log.rsplit_once("Summary:").ok_or_else(|| anyhow::anyhow!("no loudness summary"))?.1;
    let value = |name: &str| {
        let found = SUMMARY_VALUE.captures_iter(summary).find(|captures| &captures[1] == name);
        found.and_then(|captures| captures[2].parse().ok()).ok_or_else(|| anyhow::anyhow!("no {name} in the summary"))
    };
    Ok(Loudness { i: value("I")?, tp: value("Peak")? })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalizer() -> Normalizer {
        Normalizer::new(LoudnessConfig { always_normalised: true })
    }

    #[test]
    fn loud_songs_are_lowered_to_the_target() {
        assert_eq!(normalizer().filter(Some(Loudness { i: -9.5, tp: 0.2 })), "volume=-8.50dB");
    }

    #[test]
    fn quiet_songs_are_raised_only_up_to_the_peak_limit() {
        assert_eq!(normalizer().filter(Some(Loudness { i: -24.0, tp: -4.0 })), "volume=3.00dB");
    }

    #[test]
    fn unknown_loudness_is_only_turned_down() {
        assert!(normalizer().filter(None).starts_with("acompressor=detection=rms:threshold=-20.0dB"));
    }

    #[test]
    fn reads_the_ebur128_summary() {
        let log = "[Parsed_ebur128_0 @ 0x1] Summary:\n\n  Integrated loudness:\n    I:         -13.7 LUFS\n    \
                   Threshold: -24.0 LUFS\n\n  True peak:\n    Peak:        0.1 dBFS\n";
        assert_eq!(parse_summary(log).unwrap(), Loudness { i: -13.7, tp: 0.1 });
        let silent = "Summary:\n    I:         -70.0 LUFS\n    Peak:       -inf dBFS\n";
        assert!(parse_summary(silent).unwrap().tp.is_infinite());
    }

    #[test]
    fn reads_measurements_saved_by_older_versions() {
        let old = r#"{"i":-9.5,"tp":0.2,"lra":4.0,"thresh":-19.6,"offset":0.1}"#;
        assert_eq!(serde_json::from_str::<Loudness>(old).unwrap(), Loudness { i: -9.5, tp: 0.2 });
    }
}
