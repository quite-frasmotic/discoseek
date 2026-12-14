//! The answers of the sockseek daemon's HTTP API that the bot reads (4.0.0-beta.9). Values the bot does not
//! act on are read as `Other`, so that new ones do not break it.

use serde::Deserialize;

/// A job, as listed (`JobSummaryDto`)
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSummary {
    pub job_id: String,
    pub display: Display,
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub discovery: Discovery,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Display {
    pub workflow_id: String,
    pub kind: JobKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum JobKind {
    Extract,
    Song,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lifecycle {
    pub lifecycle_state: LifecycleState,
    pub activity_phase: ActivityPhase,
    pub terminal_outcome: Outcome,
    pub failure_message: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum LifecycleState {
    Running,
    Terminal,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ActivityPhase {
    WaitingForSearchConcurrency,
    SearchRateLimited,
    Searching,
    ProcessingSearchResults,
    Downloading,
    Organizing,
    RunningOnComplete,
    RunningFallback,
    SearchingFallback,
    DownloadingFallback,
    ProcessingFallback,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
pub enum Outcome {
    Succeeded,
    PartialSuccess,
    Failed,
    Cancelled,
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovery {
    pub raw_result_count: Option<u64>,
}

/// A page of the job list
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub items: Vec<JobSummary>,
    pub next_cursor: Option<String>,
}

/// One job in detail; the bot only reads the details of song jobs
#[derive(Deserialize)]
pub struct JobDetail {
    #[serde(default)]
    pub payload: Option<SongPayload>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongPayload {
    #[serde(default)]
    pub file: FileState,
    pub resolved: Option<PeerFile>,
    #[serde(default)]
    pub download_source: DownloadSource,
}

impl SongPayload {
    /// The Soulseek user whose file the job downloads
    pub fn peer_username(&self) -> Option<String> {
        self.resolved.as_ref().map(|resolved| resolved.peer.username.clone())
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileState {
    pub download_path: Option<String>,
    pub progress_percent: Option<f64>,
}

#[derive(Deserialize)]
pub struct PeerFile {
    pub peer: Peer,
}

#[derive(Deserialize)]
pub struct Peer {
    pub username: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub enum DownloadSource {
    Soulseek,
    /// yt-dlp
    Fallback,
    #[default]
    #[serde(other)]
    None,
}

#[derive(Deserialize)]
pub struct WorkflowDetail {
    pub summary: WorkflowSummary,
}

#[derive(Deserialize)]
pub struct WorkflowSummary {
    pub state: WorkflowState,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum WorkflowState {
    Active,
    #[serde(other)]
    Ended,
}

/// The body of an error answer
#[derive(Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_job_summaries() {
        let job: JobSummary = serde_json::from_value(json!({
            "jobId": "j1",
            "revision": 3,
            "display": {"displayId": 1, "workflowId": "w1", "kind": "SongGroups"},
            "lifecycle": {
                "lifecycleState": "Terminal",
                "activityPhase": "None",
                "terminalOutcome": "PartialSuccess",
                "failureMessage": null,
            },
            "discovery": {"rawResultCount": 12},
        }))
        .unwrap();
        assert!(job.display.kind == JobKind::Other && job.lifecycle.lifecycle_state == LifecycleState::Terminal);
        assert_eq!(job.lifecycle.terminal_outcome, Outcome::PartialSuccess);
        assert_eq!(job.discovery.raw_result_count, Some(12));
    }

    #[test]
    fn reads_song_payloads() {
        let detail: JobDetail = serde_json::from_value(json!({
            "summary": {},
            "payload": {
                "kind": "Song",
                "file": {"downloadPath": "/data/a.flac", "bytesTransferred": 1, "progressPercent": 50.0},
                "resolved": {"target": {"username": "peer", "filename": "a.flac"}, "peer": {"username": "peer"}},
                "downloadSource": "Soulseek",
            },
        }))
        .unwrap();
        let payload = detail.payload.unwrap();
        assert_eq!(payload.peer_username().as_deref(), Some("peer"));
        assert!(payload.download_source == DownloadSource::Soulseek);
        assert_eq!(payload.file.download_path.as_deref(), Some("/data/a.flac"));
    }
}
