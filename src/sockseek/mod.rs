//! Songs that are not in the library, fetched through the sockseek daemon: Soulseek first, then YouTube
//! (the daemon's yt-dlp fallback). Spotify and YouTube video links are read here and searched as
//! "Artist - Title".

mod api;
mod cache;
mod collection;
mod daemon;
mod deezer;
mod fetch;
mod links;
mod media;
mod song;
mod spotify;
mod status;
mod youtube;

pub use fetch::{CollectionSong, Fetcher, SongStream};
pub use links::{CollectionKind, Link, LinkKind};
pub use song::{FetchedSong, Origin};
pub use status::FetchStatus;

/// The daemon could not be reached or could not process the input.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct SockseekError(String);

impl SockseekError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

pub type Result<T> = std::result::Result<T, SockseekError>;
