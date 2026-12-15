//! Loudness measurements of library songs. A song is measured from a second Subsonic stream while it plays,
//! and the measurement is saved, so each song is measured once.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::Arc;

use crate::app::{App, DATA_DIR};
use crate::audio::Loudness;
use crate::inflight::{Inflight, SharedTask};
use crate::subsonic::Subsonic;
use parking_lot::{Mutex, MutexGuard};

const STORE_FILE: &str = "data/library_loudness.json";

pub struct LibraryLoudness {
    path: PathBuf,
    /// Measurements by song id
    measured: Mutex<HashMap<String, Loudness>>,
    /// Songs whose measurement failed since the bot started; they are not measured ahead again
    failed: Mutex<HashSet<String>>,
    measuring: Inflight<Option<Loudness>>,
}

impl LibraryLoudness {
    /// The saved measurements; none when there are none yet
    pub fn load() -> Self {
        let path = PathBuf::from(STORE_FILE);
        let saved = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let measured = Mutex::new(saved.unwrap_or_default());
        Self { path, measured, failed: Mutex::default(), measuring: Inflight::new() }
    }

    pub fn get(&self, id: &str) -> Option<Loudness> {
        self.measured().get(id).copied()
    }

    pub fn is_measuring(&self, id: &str) -> bool {
        self.measuring.is_running(id)
    }

    /// Whether the song is to be measured ahead: it is not measured, and its measurement has not failed
    pub fn awaits_measuring(&self, id: &str) -> bool {
        self.get(id).is_none() && !self.failed.lock().contains(id)
    }

    fn remember(&self, id: &str, loudness: Loudness) {
        let mut measured = self.measured();
        measured.insert(id.to_owned(), loudness);
        let json = serde_json::to_vec(&*measured).map_err(std::io::Error::from);
        let saved = std::fs::create_dir_all(DATA_DIR).and(json).and_then(|json| std::fs::write(&self.path, json));
        if let Err(error) = saved {
            tracing::warn!("saving the library loudness measurements failed: {error}");
        }
    }

    fn measured(&self) -> MutexGuard<'_, HashMap<String, Loudness>> {
        self.measured.lock()
    }
}

/// A song of a server's library
#[derive(Clone)]
pub struct LibrarySource {
    pub library: Subsonic,
    pub id: String,
}

impl LibrarySource {
    pub async fn stream_url(&self) -> crate::subsonic::Result<String> {
        self.library.stream_url(&self.id).await
    }
}

/// Starts measuring a library song, unless it is measured or being measured
pub fn start_measuring(app: &Arc<App>, song: &LibrarySource) -> Option<SharedTask<Option<Loudness>>> {
    if app.library_loudness.get(&song.id).is_some() || !app.normalizer.measures() {
        return None;
    }
    let (task, _) = app.library_loudness.measuring.join_or_start(&song.id, || {
        let (app, song) = (app.clone(), song.clone());
        async move { measure_now(&app, &song).await }
    });
    Some(task)
}

/// The loudness of a library song, measured now when it is not known yet
pub async fn measure(app: &Arc<App>, song: &LibrarySource) -> Option<Loudness> {
    match start_measuring(app, song) {
        Some(task) => task.await.flatten(),
        None => app.library_loudness.get(&song.id),
    }
}

async fn measure_now(app: &App, song: &LibrarySource) -> Option<Loudness> {
    let id = &song.id;
    match measure_stream(app, song).await {
        Ok(measured) => {
            app.library_loudness.remember(id, measured);
            Some(measured)
        }
        Err(error) => {
            tracing::warn!("measuring library song {id} failed: {error:#}");
            app.library_loudness.failed.lock().insert(id.clone());
            None
        }
    }
}

async fn measure_stream(app: &App, song: &LibrarySource) -> anyhow::Result<Loudness> {
    let url = song.stream_url().await?;
    app.normalizer.measure(OsStr::new(&url)).await
}
