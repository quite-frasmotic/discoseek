//! Loudness normalisation (EBU R128 loudnorm).
//!
//! A song is measured once in the background: a fetched song after it is downloaded, a library song from a
//! second stream while it plays. Until then it is normalised on the fly (single pass), then playback continues
//! from the same position with the measurement (two-pass loudnorm, linear gain).

use std::ffi::OsStr;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::config::LoudnessConfig;

const MEASURE_TIMEOUT: Duration = Duration::from_secs(180);
const REPLAYGAIN_FILTER: &str = "volume=replaygain=track";

static JSON_BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[^{}]*\}").unwrap());

/// The first loudnorm pass over a file
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    pub i: f64,
    pub tp: f64,
    pub lra: f64,
    pub thresh: f64,
    pub offset: f64,
}

#[derive(Deserialize)]
struct LoudnormReport {
    input_i: String,
    input_tp: String,
    input_lra: String,
    input_thresh: String,
    target_offset: String,
}

/// How a song's loudness is normalised
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Normalisation {
    /// On the fly, until the song is measured
    Measuring,
    /// With the song's measurement
    Full,
    /// On the fly, as the song could not be measured
    OnTheFly,
}

#[derive(Clone, Copy)]
pub struct Normalizer {
    config: LoudnessConfig,
}

impl Normalizer {
    pub fn new(config: LoudnessConfig) -> Self {
        Self { config }
    }

    /// Whether files are measured for two-pass normalisation
    pub fn measures(&self) -> bool {
        self.config.normalize
    }

    /// The ffmpeg audio filter for a stream that cannot be measured beforehand (single pass)
    pub fn stream_filter(&self) -> String {
        if self.config.normalize { format!("loudnorm={}", self.target()) } else { REPLAYGAIN_FILTER.into() }
    }

    /// The ffmpeg audio filter for a file; two-pass when its measurement is known
    pub fn file_filter(&self, measured: Option<Loudness>) -> String {
        match measured.filter(|_| self.config.normalize) {
            None => self.stream_filter(),
            Some(m) => format!(
                "loudnorm={}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true",
                self.target(),
                m.i,
                m.tp,
                m.lra,
                m.thresh,
                m.offset
            ),
        }
    }

    /// Measures a file or URL; an error when that failed or the song is silent
    pub async fn measure(&self, input: &OsStr) -> anyhow::Result<Loudness> {
        let measured = self.loudnorm_report(input).await?;
        anyhow::ensure!(measured.is_finite(), "the song is silent");
        Ok(measured)
    }

    async fn loudnorm_report(&self, input: &OsStr) -> anyhow::Result<Loudness> {
        let measurement = Command::new("ffmpeg")
            .args(["-hide_banner", "-nostats", "-nostdin", "-i"])
            .arg(input)
            .args(["-vn", "-af", &format!("loudnorm={}:print_format=json", self.target()), "-f", "null", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(MEASURE_TIMEOUT, measurement).await??;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let report = JSON_BLOCK.find_iter(&stderr).last().ok_or_else(|| anyhow::anyhow!("no loudnorm report"))?;
        Loudness::try_from(serde_json::from_str::<LoudnormReport>(report.as_str())?)
    }

    fn target(&self) -> String {
        format!("I={}:TP={}:LRA={}", self.config.integrated, self.config.true_peak, self.config.range)
    }
}

impl Loudness {
    fn is_finite(&self) -> bool {
        [self.i, self.tp, self.lra, self.thresh, self.offset].iter().all(|value| value.is_finite())
    }
}

impl TryFrom<LoudnormReport> for Loudness {
    type Error = anyhow::Error;

    fn try_from(report: LoudnormReport) -> anyhow::Result<Self> {
        Ok(Self {
            i: report.input_i.parse()?,
            tp: report.input_tp.parse()?,
            lra: report.input_lra.parse()?,
            thresh: report.input_thresh.parse()?,
            offset: report.target_offset.parse()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalizer() -> Normalizer {
        Normalizer::new(LoudnessConfig { normalize: true, integrated: -16.0, true_peak: -1.5, range: 11.0 })
    }

    #[test]
    fn builds_filters() {
        assert_eq!(normalizer().stream_filter(), "loudnorm=I=-16:TP=-1.5:LRA=11");
        let measured = Loudness { i: -9.5, tp: 0.2, lra: 4.0, thresh: -19.6, offset: 0.1 };
        assert!(normalizer().file_filter(Some(measured)).ends_with("offset=0.1:linear=true"));
    }

    #[test]
    fn silent_files_have_no_measurement() {
        let report = LoudnormReport {
            input_i: "-inf".into(),
            input_tp: "-inf".into(),
            input_lra: "0.00".into(),
            input_thresh: "-70.00".into(),
            target_offset: "inf".into(),
        };
        assert!(!Loudness::try_from(report).unwrap().is_finite());
    }
}
