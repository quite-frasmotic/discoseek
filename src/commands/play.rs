//! Commands that add music to the queue.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use tokio::sync::watch;

use serenity::all::GuildId;

use super::Invocation;
use super::status::with_status;
use crate::app::App;
use crate::audio::Normalisation;
use crate::library_loudness::{self, LibrarySource};
use rand::seq::SliceRandom;

use crate::player::{NewCollection, Player};
use crate::sockseek::{CollectionKind, Fetcher, Link, LinkKind, SongStream};
use crate::subsonic::{SearchCounts, Subsonic};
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
    if let Some((link, kind)) = link.and_then(|link| link.collection.map(|kind| (link, kind))) {
        let shuffled = kind == CollectionKind::Playlist && player.settings().shuffle_playlists;
        let collection = NewCollection { description: format!("a playlist: {}", query.trim()), shuffled };
        let songs = |fetcher: &Arc<Fetcher>| fetcher.fetch_collection(query, link.kind);
        return start_collection(invocation, &player, songs, collection).await;
    }
    if link.is_none()
        && let Some(terms) = album_search_terms(query)
    {
        return queue_album(invocation, &player, &terms).await;
    }
    let Some(track) = find_track(invocation, query, link).await? else { return Ok(()) };
    player.enqueue([track.clone()]);
    let queue_position = shown_position(&player, player.queue_len());
    track_added(invocation, &player, Addition { track, action: "added a track to queue", queue_position }).await;
    Ok(())
}

/// A track placed next in the queue
pub async fn play_next(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(player) = invocation.join_for_playback().await else { return Ok(()) };
    let query = invocation.text_option("query");
    let Some(track) = find_track(invocation, query, Link::parse(query)).await? else { return Ok(()) };
    player.enqueue_next(track.clone());
    let queue_position = shown_position(&player, 1);
    track_added(invocation, &player, Addition { track, action: "added a track to queue", queue_position }).await;
    Ok(())
}

/// The queue position of an added track; `None` for a track that starts at once, as nothing plays
fn shown_position(player: &Player, position: usize) -> Option<usize> {
    let starts_now = position == 1 && player.current().is_none();
    (!starts_now).then_some(position)
}

pub async fn discography(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(player) = invocation.join_for_playback().await else { return Ok(()) };
    let artist = invocation.text_option("artist");
    let Some(library) = invocation.require_library().await else { return Ok(()) };
    let albums = library.discography(artist).await?;
    let Some(first) = albums.first() else {
        return invocation.refuse(format!("No discography found for **{artist}**.")).await;
    };
    let cover = library.cover_file(first.cover_id.as_deref()).await;
    player.enqueue(albums.iter().flat_map(|album| album.songs.iter().cloned().map(Track::Library)));
    invocation.responder.send(ui::discography_added(invocation.user_name(), artist, &albums, cover)).await;
    player.play_next(invocation.app).await;
    Ok(())
}

pub async fn playlist(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(player) = invocation.join_for_playback().await else { return Ok(()) };
    let name = invocation.text_option("query");
    let Some(subsonic) = invocation.require_library().await else { return Ok(()) };
    let Some(found) = subsonic.playlists().await?.into_iter().find(|playlist| playlist.name == name) else {
        return invocation.refuse(format!("No playlist found for **{name}**.")).await;
    };
    let playlist = subsonic.playlist(&found.id).await?;
    let cover = subsonic.cover_file(playlist.cover_id.as_deref()).await;
    let mut songs = playlist.songs.clone();
    let shuffled = invocation.bool_option("shuffle").unwrap_or_else(|| player.settings().shuffle_playlists);
    if shuffled {
        songs.shuffle(&mut rand::rng());
    }
    player.enqueue(songs.into_iter().map(Track::Library));
    let action = if shuffled { "added a playlist to queue, shuffled" } else { "added a playlist to queue" };
    let title = format!("{} {action}", invocation.user_name());
    invocation.responder.send(ui::playlist_added(title, &playlist, cover)).await;
    player.play_next(invocation.app).await;
    Ok(())
}

/// A link goes to sockseek; a search string is looked up in the library, then on Soulseek/YouTube.
/// `None` after telling the user why there is no track.
async fn find_track(invocation: &Invocation<'_>, query: &str, link: Option<Link>) -> anyhow::Result<Option<Track>> {
    if let Some(link) = link {
        return Ok(fetch_external(invocation, query.trim(), Some(link.kind)).await);
    }
    if let Some(library) = invocation.library()
        && let Some(song) = library.first_song(query).await?
    {
        return Ok(Some(Track::Library(song)));
    }
    if invocation.app.fetcher.is_none() {
        invocation.responder.error(format!("No track found for **{query}**.")).await;
        return Ok(None);
    }
    Ok(fetch_external(invocation, query, None).await)
}

/// A search string or link fetched through sockseek (Soulseek, then YouTube); a song that will wait in the
/// queue may take longer
async fn fetch_external(invocation: &Invocation<'_>, query: &str, link: Option<LinkKind>) -> Option<Track> {
    let Some(fetcher) = &invocation.app.fetcher else {
        invocation.responder.error(SOCKSEEK_DISABLED_MESSAGE).await;
        return None;
    };
    let (status, updates) = watch::channel(Default::default());
    let title = format!("Looking for {query}");
    let queued = invocation.player().current().is_some();
    let fetching = async {
        if queued {
            fetcher.fetch_queued_song(query, link, &status).await
        } else {
            fetcher.fetch_song(query, link, &status).await
        }
    };
    match with_status(&invocation.responder, &title, updates, fetching).await {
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
    let library = invocation.library();
    let found = match &library {
        Some(library) => library.search(terms, SearchCounts { albums: 1, ..Default::default() }).await?.albums,
        None => Vec::new(),
    };
    let (Some(subsonic), Some(first)) = (&library, found.first()) else {
        if invocation.app.fetcher.is_none() {
            return invocation.refuse(format!("No album found for **{terms}**.")).await;
        }
        let songs = |fetcher: &Arc<Fetcher>| fetcher.fetch_album(terms);
        let collection = NewCollection { description: format!("an album: {terms}"), shuffled: false };
        return start_collection(invocation, player, songs, collection).await;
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
    collection: NewCollection,
) -> anyhow::Result<()> {
    let Some(fetcher) = &invocation.app.fetcher else {
        return invocation.refuse(SOCKSEEK_DISABLED_MESSAGE).await;
    };
    if player.is_adding_collection() {
        return invocation.refuse("A playlist or album is still being added. Use /clear to stop it.").await;
    }
    let order = if collection.shuffled { " in random order" } else { "" };
    let reply = Reply::new(format!("{} started adding {}", invocation.user_name(), collection.description))
        .description(format!("Songs are added to the queue{order} as they finish downloading."));
    invocation.responder.send(reply).await;
    player.start_collection(invocation.app, songs(fetcher), collection);
    Ok(())
}

/// A track that was queued: how, and where in the queue when it does not start at once
pub struct Addition<'a> {
    pub track: Track,
    pub action: &'a str,
    pub queue_position: Option<usize>,
}

/// Tells that a track was queued, and starts it when nothing plays
pub async fn track_added(invocation: &Invocation<'_>, player: &Arc<Player>, addition: Addition<'_>) {
    let (app, guild) = (invocation.app, invocation.guild);
    let Addition { track, action, queue_position } = addition;
    let source = library_source(app, guild, &track);
    if let Some(source) = &source {
        library_loudness::start_measuring(app, source);
    }
    let title = format!("{} {action}", invocation.user_name());
    let card = TrackCard { title, queue_position, ..track_card(app, guild, track).await };
    invocation.responder.send(card.reply()).await;
    if card.normalisation == Some(Normalisation::Measuring) || is_downloading(&card.track) {
        let editor = AnswerEditor::new(invocation.ctx.http.clone(), invocation.command.token.to_string());
        tokio::spawn(update_as_known(editor, CardUpdate { app: app.clone(), guild, card, source }));
    }
    app.evict_cache();
    player.play_next(app).await;
}

/// A message about the track (without a title), with its cover and how its loudness is normalised
pub async fn track_card(app: &App, guild: GuildId, track: Track) -> TrackCard {
    TrackCard {
        title: String::new(),
        cover: cover_of(app.library(guild).as_ref(), &track).await,
        progress: None,
        queue_position: None,
        normalisation: app.normalisation_of(&track),
        track,
    }
}

/// A track card to bring up to date, and where its song comes from
struct CardUpdate {
    app: Arc<App>,
    guild: GuildId,
    card: TrackCard,
    source: Option<LibrarySource>,
}

/// Updates the card once the download is done (its tags, cover and format are known), then once the song is
/// measured
async fn update_as_known(editor: AnswerEditor, update: CardUpdate) {
    let CardUpdate { app, guild, card, source } = update;
    if let Track::Fetched(song) = &card.track
        && song.is_downloading()
    {
        song.downloaded().await;
        editor.edit(&refreshed(&app, guild, &card).await.reply()).await;
    }
    wait_until_measured(&app, &card.track, source).await;
    editor.edit(&refreshed(&app, guild, &card).await.reply()).await;
}

async fn refreshed(app: &App, guild: GuildId, card: &TrackCard) -> TrackCard {
    let fresh = track_card(app, guild, card.track.clone()).await;
    TrackCard { title: card.title.clone(), queue_position: card.queue_position, ..fresh }
}

fn is_downloading(track: &Track) -> bool {
    matches!(track, Track::Fetched(song) if song.is_downloading())
}

/// Waits until the song is measured (and downloaded)
async fn wait_until_measured(app: &Arc<App>, track: &Track, source: Option<LibrarySource>) {
    match (track, source) {
        (Track::Fetched(song), _) => drop(song.settled().await),
        (Track::Library(_), Some(source)) => drop(library_loudness::measure(app, &source).await),
        (Track::Library(_), None) => {}
    }
}

/// Where a library song is streamed from: the server's library
fn library_source(app: &App, guild: GuildId, track: &Track) -> Option<LibrarySource> {
    let Track::Library(song) = track else { return None };
    Some(LibrarySource { library: app.library(guild)?, id: song.id.clone() })
}

async fn cover_of(library: Option<&Subsonic>, track: &Track) -> PathBuf {
    match (track, library) {
        (Track::Library(song), Some(library)) => library.cover_file(song.cover_id.as_deref()).await,
        (Track::Library(_), None) => PathBuf::from(crate::track::COVER_NOT_FOUND),
        (Track::Fetched(song), _) => song.cover_file(),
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
