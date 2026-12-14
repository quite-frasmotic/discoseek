//! Commands that add music to the queue.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use tokio::sync::watch;

use super::Invocation;
use super::status::with_status;
use crate::app::App;
use crate::audio::Normalisation;
use crate::library_loudness;
use crate::player::Player;
use crate::sockseek::{Fetcher, Link, LinkKind, SongStream};
use crate::subsonic::SearchCounts;
use crate::track::Track;
use crate::ui::{self, AnswerEditor, Reply, TrackCard};

pub const SOCKSEEK_DISABLED_MESSAGE: &str = "Soulseek is not configured (SOCKSEEK_URL is not set).";

static ALBUM_TERMS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:full\s+)?album\b").unwrap());

/// The query without "album" / "full album" when it asks for a whole album
pub fn album_search_terms(query: &str) -> Option<String> {
    if !ALBUM_TERMS.is_match(query) {
        return None;
    }
    let terms = ALBUM_TERMS.replace_all(query, " ").split_whitespace().collect::<Vec<_>>().join(" ");
    (!terms.is_empty()).then_some(terms)
}

/// A track (library, then Soulseek/YouTube), an album when the query asks for one (library, then Soulseek),
/// or a Spotify/YouTube link; playlist and album links add their songs as they finish downloading
pub async fn play(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(player) = invocation.join_for_playback().await else { return Ok(()) };
    let query = invocation.text_option("query");
    let link = Link::parse(query);
    if let Some(link) = link.filter(|link| link.is_collection) {
        let description = format!("a playlist: {}", query.trim());
        let songs = |fetcher: &Arc<Fetcher>| fetcher.fetch_collection(query, link.kind);
        return start_collection(invocation, &player, songs, description).await;
    }
    if link.is_none()
        && let Some(terms) = album_search_terms(query)
    {
        return queue_album(invocation, &player, &terms).await;
    }
    let Some(track) = find_track(invocation, query, link).await? else { return Ok(()) };
    player.enqueue([track.clone()]);
    track_added(invocation, &player, track, "added track to queue").await;
    Ok(())
}

/// A track placed next in the queue
pub async fn play_next(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(player) = invocation.join_for_playback().await else { return Ok(()) };
    let query = invocation.text_option("query");
    let Some(track) = find_track(invocation, query, Link::parse(query)).await? else { return Ok(()) };
    player.enqueue_next(track.clone());
    track_added(invocation, &player, track, "added track to queue").await;
    Ok(())
}

pub async fn discography(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(player) = invocation.join_for_playback().await else { return Ok(()) };
    let artist = invocation.text_option("artist");
    let albums = invocation.app.subsonic.discography(artist).await?;
    let Some(first) = albums.first() else {
        return invocation.refuse(format!("No discography found for **{artist}**.")).await;
    };
    let cover = invocation.app.subsonic.cover_file(first.cover_id.as_deref()).await;
    player.enqueue(albums.iter().flat_map(|album| album.songs.iter().cloned().map(Track::Library)));
    invocation.responder.send(ui::discography_added(invocation.user_name(), artist, &albums, cover)).await;
    player.play_next(invocation.app).await;
    Ok(())
}

pub async fn playlist(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(player) = invocation.join_for_playback().await else { return Ok(()) };
    let name = invocation.text_option("query");
    let subsonic = &invocation.app.subsonic;
    let Some(found) = subsonic.playlists().await?.into_iter().find(|playlist| playlist.name == name) else {
        return invocation.refuse(format!("No playlist found for **{name}**.")).await;
    };
    let playlist = subsonic.playlist(&found.id).await?;
    let cover = subsonic.cover_file(playlist.cover_id.as_deref()).await;
    player.enqueue(playlist.songs.iter().cloned().map(Track::Library));
    invocation.responder.send(ui::playlist_added(invocation.user_name(), &playlist, cover)).await;
    player.play_next(invocation.app).await;
    Ok(())
}

/// A link goes to sockseek; a search string is looked up in the library, then on Soulseek/YouTube.
/// `None` after telling the user why there is no track.
async fn find_track(invocation: &Invocation<'_>, query: &str, link: Option<Link>) -> anyhow::Result<Option<Track>> {
    if let Some(link) = link {
        return Ok(fetch_external(invocation, query.trim(), Some(link.kind)).await);
    }
    if let Some(song) = invocation.app.subsonic.first_song(query).await? {
        return Ok(Some(Track::Library(song)));
    }
    if invocation.app.fetcher.is_none() {
        invocation.responder.error(format!("No track found for **{query}**.")).await;
        return Ok(None);
    }
    Ok(fetch_external(invocation, query, None).await)
}

/// A search string or link fetched through sockseek (Soulseek, then YouTube)
async fn fetch_external(invocation: &Invocation<'_>, query: &str, link: Option<LinkKind>) -> Option<Track> {
    let Some(fetcher) = &invocation.app.fetcher else {
        invocation.responder.error(SOCKSEEK_DISABLED_MESSAGE).await;
        return None;
    };
    let (status, updates) = watch::channel(Default::default());
    let title = format!("Looking for {query}");
    match with_status(&invocation.responder, &title, updates, fetcher.fetch_song(query, link, &status)).await {
        Ok(Some(song)) => Some(Track::Fetched(song)),
        Ok(None) => {
            invocation.responder.error(format!("Nothing found on Soulseek or YouTube for **{query}**.")).await;
            None
        }
        Err(error) => {
            tracing::error!("fetching {query:?} through sockseek failed: {error}");
            invocation.responder.error(format!("sockseek failed: {error}")).await;
            None
        }
    }
}

/// Queues the library album best matching the terms, or else downloads the album from Soulseek
async fn queue_album(invocation: &Invocation<'_>, player: &Arc<Player>, terms: &str) -> anyhow::Result<()> {
    let subsonic = &invocation.app.subsonic;
    let found = subsonic.search(terms, SearchCounts { albums: 1, ..Default::default() }).await?;
    let Some(first) = found.albums.first() else {
        if invocation.app.fetcher.is_none() {
            return invocation.refuse(format!("No album found for **{terms}**.")).await;
        }
        let songs = |fetcher: &Arc<Fetcher>| fetcher.fetch_album(terms);
        return start_collection(invocation, player, songs, format!("an album: {terms}")).await;
    };
    let album = subsonic.album(&first.id).await?;
    let cover = subsonic.cover_file(album.cover_id.as_deref()).await;
    player.enqueue(album.songs.iter().cloned().map(Track::Library));
    invocation.responder.send(ui::album_added(invocation.user_name(), &album, cover)).await;
    player.play_next(invocation.app).await;
    Ok(())
}

/// Starts adding the songs of a playlist or album as they finish downloading
async fn start_collection(
    invocation: &Invocation<'_>,
    player: &Arc<Player>,
    songs: impl FnOnce(&Arc<Fetcher>) -> SongStream,
    description: String,
) -> anyhow::Result<()> {
    let Some(fetcher) = &invocation.app.fetcher else {
        return invocation.refuse(SOCKSEEK_DISABLED_MESSAGE).await;
    };
    if player.is_adding_collection() {
        return invocation.refuse("A playlist or album is still being added. Use /clear to stop it.").await;
    }
    let reply = Reply::new(format!("{} started adding {description}", invocation.user_name()))
        .description("Songs are added to the queue as they finish downloading.");
    invocation.responder.send(reply).await;
    player.start_collection(invocation.app, songs(fetcher), description);
    Ok(())
}

/// Tells that a track was queued (`action` says how), and starts it when nothing plays
pub async fn track_added(invocation: &Invocation<'_>, player: &Arc<Player>, track: Track, action: &str) {
    let app = invocation.app;
    if let Track::Library(song) = &track {
        library_loudness::start_measuring(app, &song.id);
    }
    let card = track_card(app, format!("{} {action}", invocation.user_name()), track).await;
    invocation.responder.send(card.reply()).await;
    if card.normalisation == Some(Normalisation::Measuring) {
        let editor = AnswerEditor::new(invocation.ctx.http.clone(), invocation.command.token.to_string());
        tokio::spawn(update_when_measured(editor, app.clone(), card));
    }
    app.evict_cache();
    player.play_next(app).await;
}

/// A message about the track, with its cover and how its loudness is normalised
pub async fn track_card(app: &App, title: String, track: Track) -> TrackCard {
    TrackCard {
        title,
        cover: cover_of(app, &track).await,
        progress: None,
        normalisation: app.normalisation_of(&track),
        track,
    }
}

/// Updates the message once the song is measured (and downloaded)
async fn update_when_measured(editor: AnswerEditor, app: Arc<App>, card: TrackCard) {
    match &card.track {
        Track::Fetched(song) => drop(song.settled().await),
        Track::Library(song) => drop(library_loudness::measure(&app, &song.id).await),
    }
    let card = track_card(&app, card.title, card.track).await;
    editor.edit(&card.reply()).await;
}

async fn cover_of(app: &App, track: &Track) -> PathBuf {
    match track {
        Track::Library(song) => app.subsonic.cover_file(song.cover_id.as_deref()).await,
        Track::Fetched(song) => song.cover_file(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_album_requests() {
        assert_eq!(album_search_terms("Daft Punk Discovery full album").as_deref(), Some("Daft Punk Discovery"));
        assert_eq!(album_search_terms("Discovery Album").as_deref(), Some("Discovery"));
        assert_eq!(album_search_terms("albums of the year"), None);
        assert_eq!(album_search_terms("album"), None);
    }
}
