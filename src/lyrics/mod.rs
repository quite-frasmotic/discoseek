//! Lyrics of the playing track, from the music library or LRCLIB, shown live as they are sung.

mod live;
mod lrc;
mod lrclib;

pub use live::{LiveMessage, follow};

use std::time::Duration;

use serenity::all::GuildId;

use crate::app::App;
use crate::track::Track;

/// A line of synced lyrics, and when it starts being sung
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub start: Duration,
    pub text: String,
}

pub enum Lyrics {
    Synced(Vec<Line>),
    /// Lyrics without times
    Plain(String),
}

/// The track's lyrics, synced ones from either source first
pub async fn find(app: &App, guild: GuildId, track: &Track) -> Option<Lyrics> {
    let library = match track {
        Track::Library(song) => library_lyrics(app, guild, &song.id).await,
        Track::Fetched(_) => None,
    };
    if matches!(library, Some(Lyrics::Synced(_))) {
        return library;
    }
    match lrclib::find(&app.http, &track.info()).await {
        Some(found @ Lyrics::Synced(_)) => Some(found),
        found => library.or(found),
    }
}

async fn library_lyrics(app: &App, guild: GuildId, id: &str) -> Option<Lyrics> {
    let result = app.library(guild)?.lyrics(id).await;
    result.inspect_err(|error| tracing::warn!("getting lyrics from the library failed: {error}")).ok().flatten()
}
