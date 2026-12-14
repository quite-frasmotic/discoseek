//! The messages the bot sends, formatted as embeds, and the answers to interactions.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use serenity::all::{
    ButtonStyle, Colour, CreateActionRow, CreateAttachment, CreateButton, CreateComponent, CreateEmbed,
    CreateInteractionResponse, CreateInteractionResponseFollowup, CreateInteractionResponseMessage, Http,
    InteractionId,
};

use crate::subsonic::{Album, Playlist};
use crate::track::{Track, duration};

const EMBED_COLOUR: Colour = Colour::new(0x50C470);
const DESCRIPTION_LIMIT: usize = 4096;
const MORE_SUFFIX_RESERVE: usize = "**And 999 more...**".len();
const THUMBNAIL_NAME: &str = "cover.jpg";
const DOWNLOAD_EMOJI: char = '⬇';

pub fn embed(title: &str, description: Option<&str>) -> CreateEmbed<'static> {
    let embed = CreateEmbed::new().colour(EMBED_COLOUR).title(title.to_owned());
    match description {
        Some(description) => embed.description(truncate(description, DESCRIPTION_LIMIT)),
        None => embed,
    }
}

/// An answer to an interaction
#[derive(Default)]
pub struct Reply {
    pub title: String,
    pub description: Option<String>,
    pub thumbnail: Option<PathBuf>,
    pub ephemeral: bool,
    /// The id of a "Download" button
    pub download: Option<String>,
}

impl Reply {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into(), ..Self::default() }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self { ephemeral: true, ..Self::new("Error").description(message) }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn thumbnail(mut self, path: PathBuf) -> Self {
        self.thumbnail = Some(path);
        self
    }

    fn components(&self) -> Vec<CreateComponent<'static>> {
        let Some(id) = &self.download else { return Vec::new() };
        let button =
            CreateButton::new(id.clone()).label("Download").emoji(DOWNLOAD_EMOJI).style(ButtonStyle::Secondary);
        vec![CreateComponent::ActionRow(CreateActionRow::buttons(vec![button]))]
    }

    async fn parts(&self) -> (CreateEmbed<'static>, Option<CreateAttachment<'static>>) {
        let embed = embed(&self.title, self.description.as_deref());
        let Some(path) = &self.thumbnail else { return (embed, None) };
        match tokio::fs::read(path).await {
            Ok(image) => (
                embed.thumbnail(format!("attachment://{THUMBNAIL_NAME}"), None),
                Some(CreateAttachment::bytes(image, THUMBNAIL_NAME)),
            ),
            Err(error) => {
                tracing::warn!("reading the thumbnail {} failed: {error}", path.display());
                (embed, None)
            }
        }
    }
}

/// Answers an interaction, or follows it up once it was answered (or deferred)
pub struct Responder<'a> {
    http: &'a Http,
    id: InteractionId,
    token: &'a str,
    answered: AtomicBool,
}

impl<'a> Responder<'a> {
    pub fn new(http: &'a Http, id: InteractionId, token: &'a str) -> Self {
        Self { http, id, token, answered: AtomicBool::new(false) }
    }

    /// Shows that the bot is thinking: fetching a song can take over a minute
    pub async fn defer(&self) {
        if self.answered.swap(true, Ordering::Relaxed) {
            return;
        }
        let defer = CreateInteractionResponse::Defer(CreateInteractionResponseMessage::new());
        if let Err(error) = defer.execute(self.http, self.id, self.token).await {
            tracing::error!("deferring the answer failed: {error}");
        }
    }

    pub async fn send(&self, reply: Reply) {
        let result = if self.answered.swap(true, Ordering::Relaxed) {
            self.follow_up(&reply).await
        } else {
            self.respond(&reply).await
        };
        if let Err(error) = result {
            tracing::error!("sending the message {:?} failed: {error}", reply.title);
        }
    }

    pub async fn error(&self, message: impl Into<String>) {
        self.send(Reply::error(message)).await;
    }

    /// Posts a file, or a plain text, in a new message
    pub async fn follow_up_with(&self, content: String, file: Option<CreateAttachment<'static>>, ephemeral: bool) {
        self.defer().await;
        let mut message = CreateInteractionResponseFollowup::new().content(content).ephemeral(ephemeral);
        if let Some(file) = file {
            message = message.add_file(file);
        }
        if let Err(error) = message.execute(self.http, None, self.token).await {
            tracing::error!("sending the follow-up failed: {error}");
        }
    }

    async fn respond(&self, reply: &Reply) -> serenity::Result<()> {
        let (embed, thumbnail) = reply.parts().await;
        let mut message = CreateInteractionResponseMessage::new()
            .embed(embed)
            .ephemeral(reply.ephemeral)
            .components(reply.components());
        if let Some(thumbnail) = thumbnail {
            message = message.add_file(thumbnail);
        }
        CreateInteractionResponse::Message(message).execute(self.http, self.id, self.token).await
    }

    async fn follow_up(&self, reply: &Reply) -> serenity::Result<()> {
        let (embed, thumbnail) = reply.parts().await;
        let mut message = CreateInteractionResponseFollowup::new()
            .embed(embed)
            .ephemeral(reply.ephemeral)
            .components(reply.components());
        if let Some(thumbnail) = thumbnail {
            message = message.add_file(thumbnail);
        }
        message.execute(self.http, None, self.token).await.map(drop)
    }
}

/// The entries numbered, as many as fit in an embed, then how many more there are
pub fn numbered_list(entries: &[String], heading: &str) -> String {
    let mut output = heading.to_owned();
    for (index, entry) in entries.iter().enumerate() {
        let line = format!("{}. {entry}\n\n", index + 1);
        if output.len() + line.len() > DESCRIPTION_LIMIT - MORE_SUFFIX_RESERVE {
            return output + &format!("**And {} more...**", entries.len() - index);
        }
        output += &line;
    }
    output
}

pub fn track_added(user: &str, track: &Track, cover: PathBuf) -> Reply {
    let info = track.info();
    let quality = track.quality();
    let description = if quality.is_empty() { info.summary() } else { format!("{}\n{quality}", info.summary()) };
    Reply { download: Some(track.download_id()), ..Reply::new(format!("{user} added track to queue")) }
        .description(description)
        .thumbnail(cover)
}

pub fn album_added(user: &str, album: &Album, cover: PathBuf) -> Reply {
    let description =
        format!("**{}** - *{}*\n{} songs ({})", album.name, album.artist, album.song_count, duration(album.duration));
    Reply::new(format!("{user} added album to queue")).description(description).thumbnail(cover)
}

pub fn playlist_added(user: &str, playlist: &Playlist, cover: PathBuf) -> Reply {
    let description = format!("**{}**\n{}", playlist.name, songs_and_duration(playlist.song_count, playlist.duration));
    Reply::new(format!("{user} added playlist to queue")).description(description).thumbnail(cover)
}

pub fn discography_added(user: &str, artist: &str, albums: &[Album], cover: PathBuf) -> Reply {
    let entries: Vec<String> = albums
        .iter()
        .map(|album| format!("**{}**\n{}", album.name, songs_and_duration(album.song_count, album.duration)))
        .collect();
    let heading = format!("**{artist}**\n{} albums\n\n", albums.len());
    Reply::new(format!("{user} added discography to queue"))
        .description(numbered_list(&entries, &heading))
        .thumbnail(cover)
}

pub fn songs_and_duration(song_count: u32, seconds: u32) -> String {
    format!("{song_count} songs ({})", duration(seconds))
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let kept: String = text.chars().take(limit - 3).collect();
    kept + "..."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_what_fits() {
        let entries = vec!["x".repeat(1000); 10];
        let list = numbered_list(&entries, "");
        assert!(list.len() <= DESCRIPTION_LIMIT);
        assert!(list.ends_with("**And 6 more...**"));
    }
}
