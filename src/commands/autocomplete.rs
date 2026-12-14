//! Suggestions while a command option is typed.

use std::sync::Arc;

use serenity::all::{
    AutocompleteChoice, CommandInteraction, Context, CreateAutocompleteResponse, CreateInteractionResponse,
};

use super::play::album_search_terms;
use crate::app::App;
use crate::subsonic::{SearchCounts, Subsonic};
use crate::track::LibrarySong;

pub async fn autocomplete(app: &Arc<App>, ctx: &Context, interaction: &CommandInteraction) {
    let Some(option) = interaction.data.autocomplete() else { return };
    let library = interaction.guild_id.and_then(|guild| app.library(guild));
    let choices = match (interaction.data.name.as_str(), &library) {
        ("play" | "next", Some(library)) => {
            track_choices(library, app.config.discord.suggestion_count, option.value).await
        }
        ("disco", Some(library)) => artist_choices(library, app.config.discord.suggestion_count, option.value).await,
        ("playlist", Some(library)) => playlist_choices(library, option.value).await,
        _ => Ok(Vec::new()),
    };
    let choices = choices.unwrap_or_else(|error| {
        tracing::warn!("autocomplete failed: {error}");
        Vec::new()
    });
    let response = CreateInteractionResponse::Autocomplete(CreateAutocompleteResponse::new().set_choices(choices));
    if let Err(error) = interaction.create_response(&ctx.http, response).await {
        tracing::debug!("sending suggestions failed: {error}");
    }
}

type Choices = crate::subsonic::Result<Vec<AutocompleteChoice<'static>>>;

/// Discord shows at most 25 suggestions
const MAX_CHOICES: usize = 25;

/// Albums when the text asks for one, otherwise songs (random ones while the text is empty)
async fn track_choices(library: &Subsonic, count: usize, current: &str) -> Choices {
    if let Some(terms) = album_search_terms(current) {
        let found = library.search(&terms, SearchCounts { albums: count, ..Default::default() }).await?;
        return Ok(found
            .albums
            .iter()
            .map(|album| {
                choice(
                    format!("{} - {} (album)", album.artist, album.name),
                    format!("{} {} album", album.artist, album.name),
                )
            })
            .collect());
    }
    let songs = if current.is_empty() {
        library.random_songs(count).await?
    } else {
        library.search(current, SearchCounts { songs: count, ..Default::default() }).await?.songs
    };
    Ok(songs.iter().map(song_choice).collect())
}

async fn artist_choices(library: &Subsonic, count: usize, current: &str) -> Choices {
    let found = library.search(current, SearchCounts { artists: count, ..Default::default() }).await?;
    Ok(found.artists.into_iter().map(|artist| choice(artist.name.clone(), artist.name)).collect())
}

async fn playlist_choices(library: &Subsonic, current: &str) -> Choices {
    let current = current.to_lowercase();
    let playlists = library.playlists().await?;
    Ok(playlists
        .into_iter()
        .filter(|playlist| playlist.name.to_lowercase().contains(&current))
        .take(MAX_CHOICES)
        .map(|playlist| choice(playlist.name.clone(), playlist.name))
        .collect())
}

fn song_choice(song: &LibrarySong) -> AutocompleteChoice<'static> {
    let info = &song.info;
    choice(format!("{} - {}", info.artist, info.title), format!("{} {}", info.artist, info.title))
}

/// Discord allows at most 100 characters in the name and the value of a choice
fn choice(name: String, value: String) -> AutocompleteChoice<'static> {
    AutocompleteChoice::new(limit(name), limit(value))
}

fn limit(text: String) -> String {
    const MAX_CHARS: usize = 100;
    if text.chars().count() <= MAX_CHARS { text } else { text.chars().take(MAX_CHARS).collect() }
}
