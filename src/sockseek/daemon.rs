//! Client for the sockseek daemon's HTTP API (https://github.com/fiso64/sockseek, written against
//! 4.0.0-beta.9; the API is not stable yet).
//!
//! The daemon does the searching and downloading. The bot submits an "extract" job (a search string, or a
//! YouTube playlist link) or a "song" job (a song Deezer identified), polls the workflow, and reads each
//! finished file from a directory shared between the two containers (the API does not serve file content).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::{Client, Method};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::api::{
    ActivityPhase, DownloadSource, ErrorBody, JobDetail, JobKind, JobSummary, LifecycleState, Outcome, Page,
    SongPayload, WorkflowDetail, WorkflowState,
};
use super::cache::is_audio;
use super::deezer::KnownSong;
use super::status::{FetchStatus, StatusSender};
use super::youtube::Video;
use super::{Origin, Result, SockseekError};
use crate::config::SockseekConfig;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const ERROR_TEXT_LIMIT: usize = 300;
const RESULT_BUFFER: usize = 8;
/// Jobs listed per request
const JOB_PAGE_SIZE: usize = 200;
/// Formats that can be decoded from the start while they grow
const STREAMABLE_EXTENSIONS: [&str; 5] = ["mp3", "flac", "ogg", "opus", "wav"];
/// sockseek writes "x.flac.incomplete" and renames it to "x.flac" when done
const INCOMPLETE_EXTENSION: &str = "incomplete";
/// How far, in seconds, the length of a file may be from the length of the identified song
const LENGTH_TOLERANCE: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Search,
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
    /// Soulseek users whose files are not downloaded
    pub banned_users: Vec<String>,
    /// The song the search string names: files must have its title and length
    pub song: Option<KnownSong>,
    /// The video the yt-dlp fallback downloads, instead of the first search result
    pub video: Option<Video>,
}

/// Who learns about a job while it runs
#[derive(Default)]
pub struct Watchers {
    /// Receives the file being written as soon as a song starts downloading from Soulseek
    pub stream_to: Option<StreamTo>,
    pub status: Option<StatusSender>,
}

/// A downloaded file, as the bot sees it
pub struct Download {
    pub path: PathBuf,
    pub origin: Origin,
    /// The Soulseek user who shared the file
    pub user: Option<String>,
}

pub type Downloads = mpsc::Receiver<Result<Download>>;
/// Where the first download that plays while it grows is handed over; the jobs of one song share it
pub type StreamTo = mpsc::Sender<PathBuf>;

pub struct Daemon {
    http: Client,
    url: String,
    api_key: Option<String>,
    remote_dir: String,
    local_dir: String,
    fast_search: bool,
}

impl Daemon {
    pub fn new(http: Client, config: &SockseekConfig) -> Self {
        Self {
            http,
            url: config.url.clone(),
            api_key: config.api_key.clone(),
            remote_dir: config.remote_dir.clone(),
            local_dir: config.local_dir.clone(),
            fast_search: config.fast_search,
        }
    }

    /// Starts a job; its files arrive as they finish downloading. The job is cancelled when it ends or the
    /// receiver is dropped; its directory is deleted once the receiver is dropped, so the files can be moved
    /// away first.
    pub async fn start(self: &std::sync::Arc<Self>, job: Job, watchers: Watchers) -> Result<Downloads> {
        let job_dir = format!("{}/{}", self.remote_dir, &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let workflow_id = self.submit(&job, &job_dir).await?;
        let (sender, receiver) = mpsc::channel(RESULT_BUFFER);
        let poll = Poll {
            daemon: self.clone(),
            workflow_id,
            job_dir: self.to_local(&job_dir)?,
            deadline: Deadline::new(job.timeout, job.idle_timeout),
            watchers,
            sender,
        };
        tokio::spawn(poll.run(job.kind == InputKind::Search && job.mode == SearchMode::Album));
        Ok(receiver)
    }

    async fn submit(&self, job: &Job, job_dir: &str) -> Result<String> {
        let body = json!({
            "job": draft(job),
            "options": { "outputParentDir": job_dir, "downloadSettings": self.settings(job) },
        });
        let created: JobSummary = self.request(Method::POST, "/api/jobs", Some(body)).await?;
        Ok(created.display.workflow_id)
    }

    /// The job's download settings, over the daemon's own
    fn settings(&self, job: &Job) -> Value {
        let mut settings = json!({
            "output": { "writeIndex": false },
            "skip": { "skipExisting": false },
            "extraction": { "maxTracks": job.max_tracks },
            "ytDlp": { "useYtdlp": true },
            "search": {},
        });
        if job.kind == InputKind::Search {
            let mode = if job.mode == SearchMode::Album { "Album" } else { "Song" };
            settings["extraction"]["requestedMode"] = json!(mode);
            if job.mode == SearchMode::Song {
                settings["search"]["fastSearch"] = json!(self.fast_search);
            }
        }
        if let Some(video) = &job.video {
            settings["ytDlp"]["ytdlpArgument"] = json!(ytdlp_argument(video));
        }
        let mut necessary = Map::new();
        if !job.banned_users.is_empty() {
            necessary.insert("bannedUsers".into(), json!({ "append": job.banned_users }));
        }
        if job.song.is_some() {
            necessary.insert("strictTitle".into(), json!(true));
            necessary.insert("lengthTolerance".into(), json!(LENGTH_TOLERANCE));
        }
        if !necessary.is_empty() {
            settings["search"]["necessaryCond"] = Value::Object(necessary);
        }
        settings
    }

    /// All jobs of a workflow
    async fn workflow_jobs(&self, workflow_id: &str) -> Result<Vec<JobSummary>> {
        let mut jobs = Vec::new();
        let mut cursor = String::new();
        loop {
            let path = format!(
                "/api/jobs?workflowId={workflow_id}&includeAll=true&limit={JOB_PAGE_SIZE}{}",
                if cursor.is_empty() { String::new() } else { format!("&cursor={cursor}") }
            );
            let page: Page = self.request(Method::GET, &path, None).await?;
            jobs.extend(page.items);
            match page.next_cursor.filter(|next| !next.is_empty()) {
                Some(next) => cursor = url::form_urlencoded::byte_serialize(next.as_bytes()).collect(),
                None => return Ok(jobs),
            }
        }
    }

    async fn request<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<Value>) -> Result<T> {
        let text = self.send(method, path, body).await?;
        serde_json::from_str(&text).map_err(|error| {
            SockseekError::new(format!("the sockseek daemon gave an unexpected answer to {path}: {error}"))
        })
    }

    /// The body of the daemon's answer
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<String> {
        let mut request = self.http.request(method, format!("{}{path}", self.url)).timeout(REQUEST_TIMEOUT);
        if let Some(key) = &self.api_key {
            request = request.header("X-API-Key", key);
        }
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
        Ok(text)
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
        let relative = path.strip_prefix(&self.remote_dir).filter(|rest| rest.is_empty() || rest.starts_with('/'));
        relative.map(|rest| PathBuf::from(format!("{}{rest}", self.local_dir))).ok_or_else(|| {
            SockseekError::new(format!(
                "the daemon wrote {daemon_path}, outside SOCKSEEK_REMOTE_DIR ({})",
                self.remote_dir
            ))
        })
    }

    async fn cancel(&self, workflow_id: &str) {
        if let Err(error) = self.send(Method::POST, &format!("/api/workflows/{workflow_id}/cancel"), None).await {
            tracing::debug!("cancelling workflow {workflow_id} failed: {error}");
        }
    }

    /// The downloaded file of a finished song job, or `None` when it found nothing
    async fn song_result(&self, job: &JobSummary) -> Result<Option<Download>> {
        let outcome = job.lifecycle.terminal_outcome;
        if !matches!(outcome, Outcome::Succeeded | Outcome::PartialSuccess) {
            let reason = job.lifecycle.failure_message.as_deref().unwrap_or_default();
            tracing::info!("sockseek song job ended without a download ({outcome:?}): {reason}");
            return Ok(None);
        }
        let payload = self.song_payload(job).await?;
        let Some(daemon_path) = payload.file.download_path.as_deref().filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        let path = self.to_local(daemon_path)?;
        if !path.is_file() {
            return Err(SockseekError::new(format!(
                "{} is not visible to the bot; check that the daemon's SOCKSEEK_REMOTE_DIR is mounted at \
                 SOCKSEEK_LOCAL_DIR",
                path.display()
            )));
        }
        let origin =
            if payload.download_source == DownloadSource::Fallback { Origin::YouTube } else { Origin::Soulseek };
        let user = payload.peer_username().filter(|_| origin == Origin::Soulseek);
        Ok(Some(Download { path, origin, user }))
    }

    async fn song_payload(&self, job: &JobSummary) -> Result<SongPayload> {
        let detail: JobDetail = self.request(Method::GET, &format!("/api/jobs/{}", job.job_id), None).await?;
        Ok(detail.payload.unwrap_or_default())
    }

    /// What the song job is doing; `None` when it is not running
    async fn song_status(&self, job: &JobSummary) -> Option<FetchStatus> {
        use ActivityPhase as Phase;
        let status = match job.lifecycle.activity_phase {
            Phase::WaitingForSearchConcurrency
            | Phase::SearchRateLimited
            | Phase::Searching
            | Phase::ProcessingSearchResults => {
                FetchStatus::Searching { results: job.discovery.raw_result_count.unwrap_or(0) }
            }
            Phase::Downloading => self.download_status(job).await,
            Phase::RunningFallback
            | Phase::SearchingFallback
            | Phase::DownloadingFallback
            | Phase::ProcessingFallback => FetchStatus::YouTube,
            Phase::Organizing | Phase::RunningOnComplete => FetchStatus::Storing,
            Phase::Other => return None,
        };
        Some(status)
    }

    async fn download_status(&self, job: &JobSummary) -> FetchStatus {
        let payload = self.song_payload(job).await.unwrap_or_default();
        FetchStatus::Downloading { user: payload.peer_username(), percent: payload.file.progress_percent }
    }
}

/// Polls a workflow and sends its files until it is done, the deadline passes or nobody listens any more.
struct Poll {
    daemon: std::sync::Arc<Daemon>,
    workflow_id: String,
    job_dir: PathBuf,
    deadline: Deadline,
    watchers: Watchers,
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
            let path = format!("/api/workflows/{}", self.workflow_id);
            let workflow: WorkflowDetail = self.daemon.request(Method::GET, &path, None).await?;
            let finished = workflow.summary.state != WorkflowState::Active;
            let jobs = self.daemon.workflow_jobs(&self.workflow_id).await?;
            self.offer_stream();
            self.report_status(&jobs).await;
            if collect_folder {
                self.send_finished_files(progress).await;
            } else {
                self.send_song_results(&jobs, progress).await?;
            }
            if finished || self.sender.is_closed() {
                return Ok(());
            }
            if self.deadline.expired() {
                tracing::info!("workflow {} timed out", self.workflow_id);
                return Ok(());
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    async fn send_song_results(&mut self, jobs: &[JobSummary], progress: &mut Progress) -> Result<()> {
        for job in jobs.iter().filter(|job| job.lifecycle.lifecycle_state == LifecycleState::Terminal) {
            progress.extract_error = progress.extract_error.take().or_else(|| extract_error(job));
            if job.display.kind != JobKind::Song || !progress.seen_jobs.insert(job.job_id.clone()) {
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
                self.send(Download { path, origin: Origin::Soulseek, user: None }, progress).await;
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
        if self.watchers.stream_to.as_ref().is_none_or(mpsc::Sender::is_closed) {
            return;
        }
        if let Some(partial) = partial_download(&self.job_dir) {
            let _ = self.watchers.stream_to.take().map(|sender| sender.try_send(partial));
        }
    }

    /// Tells the status watcher what the running song job does
    async fn report_status(&self, jobs: &[JobSummary]) {
        let Some(status) = &self.watchers.status else { return };
        let running = |job: &&JobSummary| {
            job.display.kind == JobKind::Song && job.lifecycle.lifecycle_state == LifecycleState::Running
        };
        let Some(job) = jobs.iter().find(running) else { return };
        if let Some(current) = self.daemon.song_status(job).await {
            status.send_if_modified(|shown| std::mem::replace(shown, current.clone()) != current);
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

fn error_text(body: &str) -> String {
    let error = serde_json::from_str::<ErrorBody>(body).map_or_else(|_| body.to_owned(), |answer| answer.error);
    error.chars().take(ERROR_TEXT_LIMIT).collect()
}

/// sockseek's default yt-dlp arguments, with the video in place of the search result's id
fn ytdlp_argument(video: &Video) -> String {
    format!(r#""{}" -f bestaudio/best -o "{{savepath-noext}}.%(ext)s" -x"#, video.url())
}

/// What the job looks for: the identified song, or else the input for sockseek to read
fn draft(job: &Job) -> Value {
    if let Some(song) = &job.song {
        return json!({
            "kind": "Song",
            "songQuery": { "artist": song.artist, "title": song.title, "length": song.length },
            "downloadBehavior": { "default": "Automatic" },
        });
    }
    let input_type = match job.kind {
        InputKind::Search => "String",
        InputKind::YouTube => "YouTube",
    };
    json!({
        "kind": "Extract",
        "input": job.input,
        "inputType": input_type,
        "resultDownloadBehavior": { "default": "Automatic" },
    })
}

/// Why the daemon could not read the input, when this is the failed extract job
fn extract_error(job: &JobSummary) -> Option<String> {
    let failed = matches!(job.lifecycle.terminal_outcome, Outcome::Failed | Outcome::Cancelled);
    if job.display.kind != JobKind::Extract || !failed {
        return None;
    }
    Some(job.lifecycle.failure_message.as_deref().unwrap_or("the input could not be read").to_owned())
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
    fn reads_extract_errors() {
        let job: JobSummary = serde_json::from_value(json!({
            "jobId": "j1",
            "display": {"workflowId": "w1", "kind": "Extract"},
            "lifecycle": {
                "lifecycleState": "Terminal",
                "activityPhase": "None",
                "terminalOutcome": "Failed",
                "failureMessage": "bad link",
            },
        }))
        .unwrap();
        assert_eq!(extract_error(&job).as_deref(), Some("bad link"));
    }

    /// The daemon reads a job's type from "kind", which has to come first
    #[test]
    fn sends_the_job_kind_first() {
        let song = KnownSong { artist: "a".into(), title: "t".into(), length: 1 };
        let job = Job {
            input: "a - t".into(),
            kind: InputKind::Search,
            mode: SearchMode::Song,
            max_tracks: 1,
            timeout: Duration::ZERO,
            idle_timeout: Duration::ZERO,
            banned_users: Vec::new(),
            song: Some(song),
            video: None,
        };
        assert!(draft(&job).to_string().starts_with(r#"{"kind":"Song""#));
        let job = Job { song: None, ..job };
        assert!(draft(&job).to_string().starts_with(r#"{"kind":"Extract""#));
    }

    #[test]
    fn sets_typed_download_settings() {
        let daemon = Daemon {
            http: Client::new(),
            url: String::new(),
            api_key: None,
            remote_dir: String::new(),
            local_dir: String::new(),
            fast_search: true,
        };
        let job = Job {
            input: "artist - title".into(),
            kind: InputKind::Search,
            mode: SearchMode::Song,
            max_tracks: 1,
            timeout: Duration::ZERO,
            idle_timeout: Duration::ZERO,
            banned_users: vec!["peer".into()],
            song: None,
            video: Video::of_link("https://youtu.be/hFYzggWH3ZY"),
        };
        let settings = daemon.settings(&job);
        assert_eq!(
            settings["ytDlp"]["ytdlpArgument"],
            r#""https://www.youtube.com/watch?v=hFYzggWH3ZY" -f bestaudio/best -o "{savepath-noext}.%(ext)s" -x"#
        );
        assert_eq!(settings["extraction"], json!({"maxTracks": 1, "requestedMode": "Song"}));
        assert_eq!(
            settings["search"],
            json!({"fastSearch": true, "necessaryCond": {"bannedUsers": {"append": ["peer"]}}})
        );
    }
}
