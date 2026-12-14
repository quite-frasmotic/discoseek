//! Loudness measurements of library songs. A song is measured from a second Subsonic stream while it plays,
//! and the measurement is saved, so each song is measured once.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::app::{App, DATA_DIR};
use crate::audio::Loudness;
use crate::inflight::{Inflight, SharedTask};
use crate::subsonic::Subsonic;

const STORE_FILE: &str = "data/library_loudness.json";

pub struct LibraryLoudness {
    path: PathBuf,
    /// Measurements by song id
    measured: Mutex<HashMap<String, Loudness>>,
    measuring: Inflight<Option<Loudness>>,
}

impl LibraryLoudness {
    /// The saved measurements; none when there are none yet
    pub fn load() -> Self {
        let path = PathBuf::from(STORE_FILE);
        let saved = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self { path, measured: Mutex::new(saved.unwrap_or_default()), measuring: Inflight::new() }
    }

    pub fn get(&self, id: &str) -> Option<Loudness> {
        self.measured().get(id).copied()
    }

    pub fn is_measuring(&self, id: &str) -> bool {
        self.measuring.is_running(id)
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
        self.measured.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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
    let url = song.stream_url().await;
    let url = url.inspect_err(|error| tracing::warn!("streaming library song {id} to measure it failed: {error}"));
    let measured = app.normalizer.measure(OsStr::new(&url.ok()?)).await;
    let measured = measured.inspect_err(|error| tracing::warn!("measuring library song {id} failed: {error}")).ok()?;
    app.library_loudness.remember(id, measured);
    Some(measured)
}
