//! A size-limited cache of fetched songs. Each audio file `<key>.<ext>` has its artwork `<key>.jpg` and its
//! metadata `<key>.json` (origin, search string and loudness measurement) next to it.

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::Origin;
use crate::audio::Loudness;

pub const AUDIO_EXTENSIONS: [&str; 9] = ["mp3", "flac", "m4a", "ogg", "opus", "wav", "aac", "wma", "webm"];
const KEY_LENGTH: usize = 16;

#[derive(Default, Serialize, Deserialize)]
pub struct CacheMeta {
    #[serde(rename = "source", default)]
    pub origin: Origin,
    #[serde(default)]
    pub query: String,
    pub loudness: Option<Loudness>,
    /// The Soulseek user who shared the file
    #[serde(default)]
    pub user: Option<String>,
    /// Soulseek users whose versions of the song were wrong
    #[serde(default)]
    pub rejected_users: Vec<String>,
}

pub struct SongCache {
    dir: PathBuf,
    max_bytes: u64,
}

impl SongCache {
    pub fn new(dir: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self { dir: dir.into(), max_bytes }
    }

    pub fn key_of(text: &str) -> String {
        let digest = Sha1::digest(text.to_lowercase());
        digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()[..KEY_LENGTH].to_owned()
    }

    pub fn path_for(&self, key: &str, extension: &str) -> std::io::Result<PathBuf> {
        fs::create_dir_all(&self.dir)?;
        Ok(self.dir.join(format!("{key}.{}", extension.to_lowercase())))
    }

    /// The audio file of the key, if it is in the cache
    pub fn lookup(&self, key: &str) -> Option<PathBuf> {
        AUDIO_EXTENSIONS.iter().map(|extension| self.dir.join(format!("{key}.{extension}"))).find(|path| path.is_file())
    }

    pub fn read_meta(&self, key: &str) -> CacheMeta {
        fs::read(self.meta_path(key)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn write_meta(&self, key: &str, meta: &CacheMeta) -> std::io::Result<()> {
        fs::write(self.meta_path(key), serde_json::to_vec(meta)?)
    }

    /// Removes the file of a song that is the wrong version, and remembers who shared it so that the next
    /// download of the song comes from someone else
    pub fn reject(&self, key: &str) -> std::io::Result<()> {
        let mut meta = self.read_meta(key);
        meta.rejected_users.extend(meta.user.take());
        self.write_meta(key, &meta)?;
        if let Some(path) = self.lookup(key) {
            fs::remove_file(&path)?;
            let _ = fs::remove_file(path.with_extension("jpg"));
        }
        Ok(())
    }

    /// Eviction deletes the least recently used files first
    pub fn mark_used(path: &Path) {
        if let Ok(file) = File::options().append(true).open(path) {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    /// Deletes the least recently used files until the cache is within its limit. Files that are queued or
    /// playing are kept, so the cache can exceed the limit while they alone are larger.
    pub fn evict(&self, in_use: &HashSet<PathBuf>) {
        let mut files = self.audio_files();
        let mut total: u64 = files.iter().map(|file| file.size).sum();
        files.sort_by_key(|file| file.modified);
        for file in files {
            if total <= self.max_bytes {
                break;
            }
            if in_use.contains(&file.path) {
                continue;
            }
            total = total.saturating_sub(file.size);
            remove_with_companions(&file.path);
        }
    }

    fn audio_files(&self) -> Vec<CachedFile> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        entries.filter_map(Result::ok).filter_map(|entry| CachedFile::read(entry.path())).collect()
    }

    fn meta_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }
}

struct CachedFile {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl CachedFile {
    fn read(path: PathBuf) -> Option<Self> {
        if !is_audio(&path) {
            return None;
        }
        let metadata = path.metadata().ok().filter(fs::Metadata::is_file)?;
        Some(Self { size: metadata.len(), modified: metadata.modified().ok()?, path })
    }
}

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| AUDIO_EXTENSIONS.contains(&extension.to_lowercase().as_str()))
}

fn remove_with_companions(path: &Path) {
    for companion in [path.to_path_buf(), path.with_extension("json"), path.with_extension("jpg")] {
        let _ = fs::remove_file(companion);
    }
    tracing::debug!("cache: evicted {}", path.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_ignore_case() {
        assert_eq!(SongCache::key_of("Artist - Song"), SongCache::key_of("artist - song"));
        assert_eq!(SongCache::key_of("x").len(), KEY_LENGTH);
    }

    #[test]
    fn rejects_the_user_of_a_wrong_version() {
        let dir = std::env::temp_dir().join(format!("discoseek-cache-{}", std::process::id()));
        let cache = SongCache::new(&dir, u64::MAX);
        let audio = cache.path_for("key", "flac").unwrap();
        fs::write(&audio, b"audio").unwrap();
        let meta =
            CacheMeta { user: Some("peer".into()), rejected_users: vec!["first".into()], ..CacheMeta::default() };
        cache.write_meta("key", &meta).unwrap();
        cache.reject("key").unwrap();
        let meta = cache.read_meta("key");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!((meta.user, meta.rejected_users), (None, vec!["first".to_owned(), "peer".to_owned()]));
        assert!(!audio.exists());
    }
}
