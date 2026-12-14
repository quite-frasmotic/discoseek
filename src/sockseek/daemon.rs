//! Client for the sockseek daemon's HTTP API (https://github.com/fiso64/sockseek, docs/api.md).
//!
//! The daemon does the searching and downloading. The bot submits an "extract" job (a search string, or a
//! Spotify/YouTube link), polls the workflow, and reads each finished file from a directory shared between the
//! two containers (the API does not serve file content).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::{Client, Method};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use super::cache::is_audio;
use super::{Origin, Result, SockseekError};
use crate::config::SockseekConfig;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const ERROR_TEXT_LIMIT: usize = 300;
const RESULT_BUFFER: usize = 8;
/// Formats that can be decoded from the start while they grow
const STREAMABLE_EXTENSIONS: [&str; 5] = ["mp3", "flac", "ogg", "opus", "wav"];
/// sockseek writes "x.flac.incomplete" and renames it to "x.flac" when done
const INCOMPLETE_EXTENSION: &str = "incomplete";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Search,
    Spotify,
    YouTube,
}

/// What a search string looks for
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    Song,
    Album,
}

pub struct Job {
    pub input: String,
    pub kind: InputKind,
    pub mode: SearchMode,
    pub max_tracks: usize,
    pub timeout: Duration,
    /// The job ends when no song finishes for this long
    pub idle_timeout: Duration,
}

/// A downloaded file, as the bot sees it
pub struct Download {
    pub path: PathBuf,
    pub origin: Origin,
}

pub type Downloads = mpsc::Receiver<Result<Download>>;

pub struct Daemon {
    http: Client,
    url: String,
    output_dir: String,
    output_mount: String,
    poll_interval: Duration,
    fast_search: bool,
}

impl Daemon {
    pub fn new(http: Client, config: &SockseekConfig) -> Self {
        Self {
            http,
            url: config.url.clone(),
            output_dir: config.output_dir.clone(),
            output_mount: config.output_mount.clone(),
            poll_interval: config.poll_interval,
            fast_search: config.fast_search,
        }
    }

    /// Starts a job; its files arrive as they finish downloading. The job is cancelled when it ends or the
    /// receiver is dropped; its directory is deleted once the receiver is dropped, so the files can be moved
    /// away first. `stream_to`, if given, receives the file being written as soon as a song starts downloading
    /// from Soulseek.
    pub async fn start(
        self: &std::sync::Arc<Self>,
        job: Job,
        stream_to: Option<oneshot::Sender<PathBuf>>,
    ) -> Result<Downloads> {
        let job_dir = format!("{}/{}", self.output_dir, &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let workflow_id = self.submit(&job, &job_dir).await?;
        let (sender, receiver) = mpsc::channel(RESULT_BUFFER);
        let poll = Poll {
            daemon: self.clone(),
            workflow_id,
            job_dir: self.to_local(&job_dir)?,
            deadline: Deadline::new(job.timeout, job.idle_timeout),
            stream_to,
            sender,
        };
        tokio::spawn(poll.run(job.kind == InputKind::Search && job.mode == SearchMode::Album));
        Ok(receiver)
    }

    async fn submit(&self, job: &Job, job_dir: &str) -> Result<String> {
        let body = json!({
            "input": job.input,
            "inputType": match job.kind {
                InputKind::Search => "String",
                InputKind::Spotify => "Spotify",
                InputKind::YouTube => "YouTube",
            },
            "autoStartExtractedResult": true,
            "options": {
                "outputParentDir": job_dir,
                "downloadSettings": { "operations": self.settings(job) },
            },
        });
        let response = self.request(Method::POST, "/api/jobs/extract", Some(body)).await?;
        response["workflowid"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| SockseekError::new("the sockseek daemon did not return a workflow id"))
    }

    fn settings(&self, job: &Job) -> Vec<Value> {
        let mut settings = vec![
            ("Output.WriteIndex", json!(false)),
            ("Skip.SkipExisting", json!(false)),
            ("Extraction.MaxTracks", json!(job.max_tracks)),
            ("YtDlp.UseYtdlp", json!(true)),
        ];
        if job.kind == InputKind::Search {
            let mode = if job.mode == SearchMode::Album { "Album" } else { "Song" };
            settings.push(("Extraction.RequestedMode", json!(mode)));
            if job.mode == SearchMode::Song {
                settings.push(("Search.FastSearch", json!(self.fast_search)));
            }
        }
        settings.into_iter().map(|(path, value)| json!({"path": path, "value": value, "operation": "Set"})).collect()
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut request = self.http.request(method, format!("{}{path}", self.url)).timeout(REQUEST_TIMEOUT);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|error| self.unreachable(&error))?;
        let status = response.status();
        let text = response.text().await.map_err(|error| self.unreachable(&error))?;
        if status.is_client_error() || status.is_server_error() {
            return Err(SockseekError::new(format!(
                "sockseek daemon returned HTTP {}: {}",
                status.as_u16(),
                error_text(&text)
            )));
        }
        Ok(serde_json::from_str(&text).map(lower_keys).unwrap_or(Value::Null))
    }

    fn unreachable(&self, error: &reqwest::Error) -> SockseekError {
        if error.is_timeout() {
            return SockseekError::new("the sockseek daemon did not answer in time");
        }
        SockseekError::new(format!("cannot reach the sockseek daemon at {}: {error}", self.url))
    }

    /// Maps a path reported by the daemon to the shared directory as mounted in this container
    fn to_local(&self, daemon_path: &str) -> Result<PathBuf> {
        let path = daemon_path.replace('\\', "/");
        let relative = path.strip_prefix(&self.output_dir).filter(|rest| rest.is_empty() || rest.starts_with('/'));
        relative.map(|rest| PathBuf::from(format!("{}{rest}", self.output_mount))).ok_or_else(|| {
            SockseekError::new(format!(
                "the daemon wrote {daemon_path}, outside SOCKSEEK_OUTPUT_DIR ({})",
                self.output_dir
            ))
        })
    }

    async fn cancel(&self, workflow_id: &str) {
        if let Err(error) = self.request(Method::POST, &format!("/api/workflows/{workflow_id}/cancel"), None).await {
            tracing::debug!("cancelling workflow {workflow_id} failed: {error}");
        }
    }

    /// The downloaded file of a finished song job, or `None` when it found nothing
    async fn song_result(&self, job: &Value) -> Result<Option<Download>> {
        if !matches!(enum_value(&job["terminaloutcome"]).as_str(), "succeeded" | "partialsuccess") {
            return Ok(None);
        }
        let job_id = job["jobid"].as_str().unwrap_or_default();
        let detail = self.request(Method::GET, &format!("/api/jobs/{job_id}"), None).await?;
        let payload = &detail["payload"];
        let Some(daemon_path) = payload["downloadpath"].as_str().filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        let path = self.to_local(daemon_path)?;
        if !path.is_file() {
            return Err(SockseekError::new(format!(
                "{} is not visible to the bot; check that the daemon's SOCKSEEK_OUTPUT_DIR is mounted at \
                 SOCKSEEK_OUTPUT_MOUNT",
                path.display()
            )));
        }
        let origin =
            if enum_value(&payload["downloadsource"]) == "fallback" { Origin::YouTube } else { Origin::Soulseek };
        Ok(Some(Download { path, origin }))
    }
}

/// Polls a workflow and sends its files until it is done, the deadline passes or nobody listens any more.
struct Poll {
    daemon: std::sync::Arc<Daemon>,
    workflow_id: String,
    job_dir: PathBuf,
    deadline: Deadline,
    stream_to: Option<oneshot::Sender<PathBuf>>,
    sender: mpsc::Sender<Result<Download>>,
}

#[derive(Default)]
struct Progress {
    seen_jobs: HashSet<String>,
    seen_files: HashSet<PathBuf>,
    sent: usize,
    extract_error: Option<String>,
}

impl Poll {
    async fn run(mut self, collect_folder: bool) {
        let mut progress = Progress::default();
        if let Err(error) = self.poll(&mut progress, collect_folder).await {
            let _ = self.sender.send(Err(error)).await;
        } else if let Some(error) = progress.extract_error.filter(|_| progress.sent == 0) {
            let _ = self.sender.send(Err(SockseekError::new(error))).await;
        }
        self.daemon.cancel(&self.workflow_id).await;
        self.sender.closed().await;
        let _ = tokio::fs::remove_dir_all(&self.job_dir).await;
    }

    async fn poll(&mut self, progress: &mut Progress, collect_folder: bool) -> Result<()> {
        loop {
            let workflow =
                self.daemon.request(Method::GET, &format!("/api/workflows/{}", self.workflow_id), None).await?;
            let finished = enum_value(&workflow["summary"]["state"]) != "active";
            let jobs_path = format!("/api/jobs?workflowId={}&includeAll=true", self.workflow_id);
            let jobs = self.daemon.request(Method::GET, &jobs_path, None).await?;
            self.offer_stream();
            if collect_folder {
                self.send_finished_files(progress).await;
            } else {
                self.send_song_results(jobs.as_array().map_or(&[][..], Vec::as_slice), progress).await?;
            }
            if finished || self.sender.is_closed() {
                return Ok(());
            }
            if self.deadline.expired() {
                tracing::info!("workflow {} timed out", self.workflow_id);
                return Ok(());
            }
            tokio::time::sleep(self.daemon.poll_interval).await;
        }
    }

    async fn send_song_results(&mut self, jobs: &[Value], progress: &mut Progress) -> Result<()> {
        for job in jobs.iter().filter(|job| enum_value(&job["lifecyclestate"]) == "terminal") {
            progress.extract_error = progress.extract_error.take().or_else(|| extract_error(job));
            let job_id = job["jobid"].as_str().unwrap_or_default().to_owned();
            if enum_value(&job["kind"]) != "song" || !progress.seen_jobs.insert(job_id) {
                continue;
            }
            self.deadline.progress();
            if let Some(download) = self.daemon.song_result(job).await? {
                self.send(download, progress).await;
            }
        }
        Ok(())
    }

    /// The files of a downloaded folder (an album) are sent as they finish
    async fn send_finished_files(&mut self, progress: &mut Progress) {
        for path in finished_files(&self.job_dir) {
            if progress.seen_files.insert(path.clone()) {
                self.deadline.progress();
                self.send(Download { path, origin: Origin::Soulseek }, progress).await;
            }
        }
    }

    async fn send(&self, download: Download, progress: &mut Progress) {
        if self.sender.send(Ok(download)).await.is_ok() {
            progress.sent += 1;
        }
    }

    /// Hands over the first download in progress that can be played while it grows
    fn offer_stream(&mut self) {
        if self.stream_to.as_ref().is_none_or(oneshot::Sender::is_closed) {
            return;
        }
        if let Some(partial) = partial_download(&self.job_dir) {
            let _ = self.stream_to.take().map(|sender| sender.send(partial));
        }
    }
}

/// Ends a workflow after `total`, or `idle` without a finished song
struct Deadline {
    total: Duration,
    idle: Duration,
    start: Instant,
    last_progress: Instant,
}

impl Deadline {
    fn new(total: Duration, idle: Duration) -> Self {
        let now = Instant::now();
        Self { total, idle, start: now, last_progress: now }
    }

    fn progress(&mut self) {
        self.last_progress = Instant::now();
    }

    fn expired(&self) -> bool {
        self.start.elapsed() > self.total || self.last_progress.elapsed() > self.idle
    }
}

/// Lower-cases all JSON keys so the code does not depend on the daemon's casing
fn lower_keys(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object.into_iter().map(|(key, value)| (key.to_lowercase(), lower_keys(value))).collect::<Map<_, _>>(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(lower_keys).collect()),
        other => other,
    }
}

/// An enum value of the daemon, compared without case, "-" and "_"
fn enum_value(value: &Value) -> String {
    value.as_str().unwrap_or("").replace(['-', '_'], "").to_lowercase()
}

fn error_text(body: &str) -> String {
    let parsed = serde_json::from_str(body).map(lower_keys).ok();
    let error = parsed.as_ref().and_then(|value| value["error"].as_str()).unwrap_or(body);
    error.chars().take(ERROR_TEXT_LIMIT).collect()
}

/// Why the daemon could not read the input, when this is the failed extract job
fn extract_error(job: &Value) -> Option<String> {
    let failed = matches!(enum_value(&job["terminaloutcome"]).as_str(), "failed" | "cancelled");
    if enum_value(&job["kind"]) != "extract" || !failed {
        return None;
    }
    let reason = job["failuremessage"].as_str().or_else(|| job["failuredetail"].as_str());
    Some(reason.unwrap_or("the input could not be read").to_owned())
}

/// Complete audio files under a job directory, by name (unfinished ones end in ".incomplete")
fn finished_files(directory: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = files_under(directory).into_iter().filter(|path| is_audio(path)).collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files
}

/// A Soulseek download still being written, in a format that plays while it grows
fn partial_download(directory: &Path) -> Option<PathBuf> {
    files_under(directory).into_iter().find(|path| {
        let is_incomplete = path.extension().is_some_and(|extension| extension == INCOMPLETE_EXTENSION);
        let inner_extension = path.file_stem().map(Path::new).and_then(Path::extension).and_then(|e| e.to_str());
        let streamable =
            inner_extension.is_some_and(|extension| STREAMABLE_EXTENSIONS.contains(&extension.to_lowercase().as_str()));
        is_incomplete && streamable && path.metadata().is_ok_and(|metadata| metadata.len() > 0)
    })
}

fn files_under(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(std::result::Result::ok) {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(path),
                Ok(kind) if kind.is_file() => files.push(path),
                _ => {}
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_daemon_values() {
        assert_eq!(enum_value(&json!("Partial_Success")), "partialsuccess");
        assert_eq!(lower_keys(json!({"WorkflowId": "1"}))["workflowid"], "1");
    }

    #[test]
    fn reads_extract_errors() {
        let job = json!({"kind": "Extract", "terminaloutcome": "Failed", "failuremessage": "bad link"});
        assert_eq!(extract_error(&job).as_deref(), Some("bad link"));
    }
}
