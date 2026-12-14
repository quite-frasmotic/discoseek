//! The messages the bot sends, formatted as embeds, and the answers to interactions.

use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use serenity::all::{
    ButtonStyle, Colour, CreateActionRow, CreateAttachment, CreateButton, CreateComponent, CreateEmbed,
    CreateInteractionResponse, CreateInteractionResponseFollowup, CreateInteractionResponseMessage, CreateModal,
    CreateSelectMenu, EditInteractionResponse, Http, InteractionId,
};

use crate::audio::Normalisation;
use crate::subsonic::{Album, Playlist};
use crate::track::{Track, duration};

const EMBED_COLOUR: Colour = Colour::new(0x50C470);
const TITLE_LIMIT: usize = 256;
const DESCRIPTION_LIMIT: usize = 4096;
const MORE_SUFFIX_RESERVE: usize = "**And 999 more...**".len();
const THUMBNAIL_NAME: &str = "cover.jpg";
pub const DOWNLOAD_EMOJI: char = '⬇';
/// Discord fits at most 5 buttons in a row
const BUTTONS_PER_ROW: usize = 5;

pub fn embed(title: &str, description: Option<&str>) -> CreateEmbed<'static> {
    let embed = CreateEmbed::new().colour(EMBED_COLOUR).title(truncate(title, TITLE_LIMIT));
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
    pub buttons: Vec<CreateButton<'static>>,
    /// Each in its own row, above the buttons
    pub menus: Vec<CreateSelectMenu<'static>>,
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

    pub fn button(mut self, button: CreateButton<'static>) -> Self {
        self.buttons.push(button);
        self
    }

    pub fn menu(mut self, menu: CreateSelectMenu<'static>) -> Self {
        self.menus.push(menu);
        self
    }

    fn components(&self) -> Vec<CreateComponent<'static>> {
        let menus = self.menus.iter().map(|menu| CreateActionRow::SelectMenu(menu.clone()));
        let buttons = self.buttons.chunks(BUTTONS_PER_ROW).map(|row| CreateActionRow::buttons(row.to_vec()));
        menus.chain(buttons).map(CreateComponent::ActionRow).collect()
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    None,
    /// The answer shows that the bot is thinking, or a status, until the reply replaces it
    Deferred,
    Sent,
}

/// Answers an interaction, or follows it up once it was answered
pub struct Responder<'a> {
    http: &'a Http,
    id: InteractionId,
    token: &'a str,
    answer: Mutex<Answer>,
}

impl<'a> Responder<'a> {
    pub fn new(http: &'a Http, id: InteractionId, token: &'a str) -> Self {
        Self { http, id, token, answer: Mutex::new(Answer::None) }
    }

    fn answer(&self) -> Answer {
        *self.answer.lock()
    }

    /// Marks the interaction as deferred; false when it was already answered
    fn start_deferring(&self) -> bool {
        let mut answer = self.answer.lock();
        let unanswered = *answer == Answer::None;
        if unanswered {
            *answer = Answer::Deferred;
        }
        unanswered
    }

    /// Records how the interaction is answered now; returns how it was answered before
    fn set_answer(&self, answer: Answer) -> Answer {
        std::mem::replace(&mut *self.answer.lock(), answer)
    }

    /// Shows that the bot is thinking: fetching a song can take over a minute
    pub async fn defer(&self) {
        self.defer_as(CreateInteractionResponseMessage::new()).await;
    }

    /// Shows only to the user that the bot is thinking; the reply that follows is only shown to them too
    pub async fn defer_privately(&self) {
        self.defer_as(CreateInteractionResponseMessage::new().ephemeral(true)).await;
    }

    async fn defer_as(&self, message: CreateInteractionResponseMessage<'_>) {
        if !self.start_deferring() {
            return;
        }
        let defer = CreateInteractionResponse::Defer(message);
        if let Err(error) = defer.execute(self.http, self.id, self.token).await {
            tracing::error!("deferring the answer failed: {error}");
        }
    }

    /// Shows what the bot is doing in the deferred answer, until the reply replaces it
    pub async fn show_status(&self, title: &str, status: &str) {
        if self.answer() != Answer::Deferred {
            return;
        }
        let message = EditInteractionResponse::new().embed(embed(title, Some(status)));
        if let Err(error) = message.execute(self.http, self.token).await {
            tracing::warn!("showing the status {status:?} failed: {error}");
        }
    }

    pub async fn send(&self, reply: Reply) {
        let result = match self.set_answer(Answer::Sent) {
            Answer::None => self.respond(&reply).await,
            Answer::Deferred => edit_answer(self.http, self.token, &reply).await,
            Answer::Sent => self.follow_up(&reply).await,
        };
        if let Err(error) = result {
            tracing::error!("sending the message {:?} failed: {error}", reply.title);
        }
    }

    pub async fn error(&self, message: impl Into<String>) {
        self.send(Reply::error(message)).await;
    }

    /// Answers with a form to fill in
    pub async fn show_form(&self, form: CreateModal<'static>) {
        self.set_answer(Answer::Sent);
        if let Err(error) = CreateInteractionResponse::Modal(form).execute(self.http, self.id, self.token).await {
            tracing::error!("opening the form failed: {error}");
        }
    }

    /// Replaces the message of the button that was pressed
    pub async fn update_message(&self, reply: Reply) {
        self.set_answer(Answer::Sent);
        let (embed, _) = reply.parts().await;
        let message = CreateInteractionResponseMessage::new().embed(embed).components(reply.components());
        let update = CreateInteractionResponse::UpdateMessage(message);
        if let Err(error) = update.execute(self.http, self.id, self.token).await {
            tracing::error!("updating the message {:?} failed: {error}", reply.title);
        }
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

/// Edits the answer to an interaction later, from another task (Discord allows it for 15 minutes)
pub struct AnswerEditor {
    http: Arc<Http>,
    token: String,
}

impl AnswerEditor {
    pub fn new(http: Arc<Http>, token: String) -> Self {
        Self { http, token }
    }

    pub async fn edit(&self, reply: &Reply) {
        if let Err(error) = edit_answer(&self.http, &self.token, reply).await {
            tracing::warn!("updating the message {:?} failed: {error}", reply.title);
        }
    }
}

async fn edit_answer(http: &Http, token: &str, reply: &Reply) -> serenity::Result<()> {
    let (embed, thumbnail) = reply.parts().await;
    let mut message = EditInteractionResponse::new().embed(embed).components(reply.components()).clear_attachments();
    if let Some(thumbnail) = thumbnail {
        message = message.new_attachment(thumbnail);
    }
    message.execute(http, token).await.map(drop)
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

/// A message about a track: its details, cover, loudness normalisation and "Download" button
pub struct TrackCard {
    pub title: String,
    pub track: Track,
    pub cover: PathBuf,
    /// Where playback is, for the playing track
    pub progress: Option<String>,
    pub normalisation: Option<Normalisation>,
}

impl TrackCard {
    pub fn reply(&self) -> Reply {
        let info = self.track.info();
        let lines = [
            info.summary(),
            self.progress.clone().unwrap_or_default(),
            self.track.quality(),
            self.normalisation.map(normalisation_line).unwrap_or_default().into(),
        ];
        let description = lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
        let download = CreateButton::new(self.track.download_id())
            .label("Download")
            .emoji(DOWNLOAD_EMOJI)
            .style(ButtonStyle::Secondary);
        Reply::new(self.title.clone()).description(description).thumbnail(self.cover.clone()).button(download)
    }
}

fn normalisation_line(normalisation: Normalisation) -> &'static str {
    match normalisation {
        Normalisation::Measuring => "🔊 Normalising the loudness on the fly while it is measured...",
        Normalisation::Full => "🔊 Fully normalised",
        Normalisation::OnTheFly => "🔊 The loudness could not be measured: normalised on the fly",
    }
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
