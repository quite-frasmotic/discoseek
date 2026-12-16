//! The messages the bot sends, as Discord's message components (a panel with an accent colour, its heading,
//! text, buttons and menus), and the answers to interactions.

use std::iter::once;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use serenity::all::{
    ButtonStyle, Colour, CreateActionRow, CreateAttachment, CreateButton, CreateComponent, CreateContainer,
    CreateContainerComponent, CreateInteractionResponse, CreateInteractionResponseFollowup,
    CreateInteractionResponseMessage, CreateMessage, CreateModal, CreateSection, CreateSectionAccessory,
    CreateSectionComponent, CreateSelectMenu, CreateSeparator, CreateTextDisplay, CreateThumbnail,
    CreateUnfurledMediaItem, EditInteractionResponse, EditMessage, Http, InteractionId, Message, MessageFlags,
};

use crate::audio::Normalisation;
use crate::subsonic::{Album, Playlist};
use crate::track::{Track, duration};

/// Every message is sent as @silent: it notifies nobody
const SILENT: MessageFlags = MessageFlags::SUPPRESS_NOTIFICATIONS;

const ACCENT: Colour = Colour::new(0xE60B63);
const ERROR_ACCENT: Colour = Colour::new(0x7A0A0A);
/// Discord allows 4000 characters of text in a message; some are kept for the heading
const TEXT_LIMIT: usize = 3700;
/// Lists leave room for the rest of their message
const LIST_LIMIT: usize = 3000;
const MORE_SUFFIX_RESERVE: usize = "**And 999 more...**".len();
const THUMBNAIL_NAME: &str = "cover.jpg";
pub const DOWNLOAD_EMOJI: char = '⬇';
/// Discord fits at most 5 buttons in a row
const BUTTONS_PER_ROW: usize = 5;

/// A part of a message, below its heading
pub enum Block {
    Text(String),
    /// Text with a button beside it
    WithButton(String, CreateButton<'static>),
    Separator,
    Menu(CreateSelectMenu<'static>),
}

impl Block {
    fn component(&self) -> CreateContainerComponent<'static> {
        match self {
            Self::Text(text) => CreateContainerComponent::TextDisplay(CreateTextDisplay::new(text.clone())),
            Self::WithButton(text, button) => CreateContainerComponent::Section(CreateSection::new(
                vec![CreateSectionComponent::TextDisplay(CreateTextDisplay::new(text.clone()))],
                CreateSectionAccessory::Button(button.clone()),
            )),
            Self::Separator => CreateContainerComponent::Separator(CreateSeparator::new().divider(true)),
            Self::Menu(menu) => CreateContainerComponent::ActionRow(CreateActionRow::SelectMenu(menu.clone())),
        }
    }
}

/// An answer to an interaction, or a message the bot posts
pub struct Reply {
    pub title: String,
    pub description: Option<String>,
    /// A picture beside the heading
    pub thumbnail: Option<PathBuf>,
    pub ephemeral: bool,
    accent: Colour,
    blocks: Vec<Block>,
    /// In rows at the bottom
    buttons: Vec<CreateButton<'static>>,
    /// Small text under everything else, with a button beside it
    footer: Option<Block>,
}

impl Reply {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: None,
            thumbnail: None,
            ephemeral: false,
            accent: ACCENT,
            blocks: Vec::new(),
            buttons: Vec::new(),
            footer: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self { ephemeral: true, accent: ERROR_ACCENT, ..Self::new("Error").description(message) }
    }

    /// A message the player posts by itself; errors stand out
    pub fn notice(title: &str, description: Option<&str>) -> Self {
        let accent = if title == "Error" { ERROR_ACCENT } else { ACCENT };
        let reply = Self { accent, ..Self::new(title) };
        match description {
            Some(description) => reply.description(description),
            None => reply,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn thumbnail(mut self, path: PathBuf) -> Self {
        self.thumbnail = Some(path);
        self
    }

    pub fn ephemeral(mut self) -> Self {
        self.ephemeral = true;
        self
    }

    pub fn button(mut self, button: CreateButton<'static>) -> Self {
        self.buttons.push(button);
        self
    }

    /// Small text under everything else, with the button on its right; without text, the button goes in the
    /// bottom row instead
    pub fn footer(mut self, text: String, button: CreateButton<'static>) -> Self {
        if text.is_empty() {
            return self.button(button);
        }
        self.footer = Some(Block::WithButton(format!("-# {text}"), button));
        self
    }

    pub fn block(mut self, block: Block) -> Self {
        self.blocks.push(block);
        self
    }

    fn flags(&self) -> MessageFlags {
        let ephemeral = if self.ephemeral { MessageFlags::EPHEMERAL } else { MessageFlags::empty() };
        MessageFlags::IS_COMPONENTS_V2 | SILENT | ephemeral
    }

    /// The panel; `thumbnail` says whether the picture is attached as [`THUMBNAIL_NAME`]
    fn components(&self, thumbnail: bool) -> Vec<CreateComponent<'static>> {
        let heading = CreateTextDisplay::new(self.heading());
        let heading = if thumbnail {
            let picture = CreateThumbnail::new(CreateUnfurledMediaItem::new(format!("attachment://{THUMBNAIL_NAME}")));
            let section = vec![CreateSectionComponent::TextDisplay(heading)];
            CreateContainerComponent::Section(CreateSection::new(section, CreateSectionAccessory::Thumbnail(picture)))
        } else {
            CreateContainerComponent::TextDisplay(heading)
        };
        let rows = self
            .buttons
            .chunks(BUTTONS_PER_ROW)
            .map(|row| CreateContainerComponent::ActionRow(CreateActionRow::buttons(row.to_vec())));
        let blocks = self.blocks.iter().map(Block::component);
        let footer = self.footer.iter().flat_map(|footer| [Block::Separator.component(), footer.component()]);
        let parts: Vec<_> = once(heading).chain(blocks).chain(rows).chain(footer).collect();
        vec![CreateComponent::Container(CreateContainer::new(parts).accent_colour(self.accent))]
    }

    fn heading(&self) -> String {
        let title = format!("### {}", self.title);
        match &self.description {
            Some(description) => format!("{title}\n{}", truncate(description, TEXT_LIMIT)),
            None => title,
        }
    }

    /// The panel, and the picture it shows when there is one
    async fn parts(&self) -> (Vec<CreateComponent<'static>>, Option<CreateAttachment<'static>>) {
        let Some(path) = &self.thumbnail else { return (self.components(false), None) };
        match tokio::fs::read(path).await {
            Ok(image) => (self.components(true), Some(CreateAttachment::bytes(image, THUMBNAIL_NAME))),
            Err(error) => {
                tracing::warn!("reading the thumbnail {} failed: {error}", path.display());
                (self.components(false), None)
            }
        }
    }

    /// The edit that makes a posted message show this reply (without a picture)
    pub fn edit(&self) -> EditMessage<'static> {
        EditMessage::new().components(self.components(false))
    }

    /// The message to post in a channel (without a picture)
    pub fn message(&self) -> CreateMessage<'static> {
        CreateMessage::new().flags(MessageFlags::IS_COMPONENTS_V2 | SILENT).components(self.components(false))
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
        self.defer_as(CreateInteractionResponseMessage::new().flags(SILENT)).await;
    }

    /// Shows only to the user that the bot is thinking; the reply that follows is only shown to them too
    pub async fn defer_privately(&self) {
        self.defer_as(CreateInteractionResponseMessage::new().flags(SILENT).ephemeral(true)).await;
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
        let reply = Reply::new(title).description(status);
        let message =
            EditInteractionResponse::new().flags(MessageFlags::IS_COMPONENTS_V2).components(reply.components(false));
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

    /// The message that answered the interaction
    pub async fn sent_message(&self) -> Option<Message> {
        let message = self.http.get_original_interaction_response(self.token).await;
        message.inspect_err(|error| tracing::error!("getting the answer message failed: {error}")).ok()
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
        let (components, thumbnail) = reply.parts().await;
        let message =
            CreateInteractionResponseMessage::new().flags(reply.flags()).components(components).files(thumbnail);
        let update = CreateInteractionResponse::UpdateMessage(message);
        if let Err(error) = update.execute(self.http, self.id, self.token).await {
            tracing::error!("updating the message {:?} failed: {error}", reply.title);
        }
    }

    /// Posts a plain text in a new message
    pub async fn follow_up_text(&self, content: String) {
        self.send_follow_up(CreateInteractionResponseFollowup::new().content(content)).await;
    }

    /// Posts a file in a new message
    pub async fn follow_up_file(&self, file: CreateAttachment<'static>) {
        self.send_follow_up(CreateInteractionResponseFollowup::new().add_file(file)).await;
    }

    async fn send_follow_up(&self, message: CreateInteractionResponseFollowup<'_>) {
        self.defer().await;
        if let Err(error) = message.flags(SILENT).execute(self.http, None, self.token).await {
            tracing::error!("sending the follow-up failed: {error}");
        }
    }

    async fn respond(&self, reply: &Reply) -> serenity::Result<()> {
        let (components, thumbnail) = reply.parts().await;
        let mut message = CreateInteractionResponseMessage::new().flags(reply.flags()).components(components);
        if let Some(thumbnail) = thumbnail {
            message = message.add_file(thumbnail);
        }
        CreateInteractionResponse::Message(message).execute(self.http, self.id, self.token).await
    }

    async fn follow_up(&self, reply: &Reply) -> serenity::Result<()> {
        let (components, thumbnail) = reply.parts().await;
        let mut message = CreateInteractionResponseFollowup::new().flags(reply.flags()).components(components);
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
    let (components, thumbnail) = reply.parts().await;
    let mut message =
        EditInteractionResponse::new().flags(MessageFlags::IS_COMPONENTS_V2).components(components).clear_attachments();
    if let Some(thumbnail) = thumbnail {
        message = message.new_attachment(thumbnail);
    }
    message.execute(http, token).await.map(drop)
}

/// The entries numbered, as many as fit in a message, then how many more there are
pub fn numbered_list(entries: &[String], heading: &str) -> String {
    let mut output = heading.to_owned();
    for (index, entry) in entries.iter().enumerate() {
        let line = format!("{}. {entry}\n\n", index + 1);
        if output.len() + line.len() > LIST_LIMIT - MORE_SUFFIX_RESERVE {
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
    /// Where an added track is in the queue
    pub queue_position: Option<usize>,
    pub normalisation: Option<Normalisation>,
}

impl TrackCard {
    pub fn reply(&self) -> Reply {
        let info = self.track.info();
        let lines = [
            info.summary(),
            self.queue_position.map(|position| format!("Position {position} in the queue")).unwrap_or_default(),
            self.normalisation.map(normalisation_line).unwrap_or_default().into(),
            self.progress.clone().unwrap_or_default(),
        ];
        let description = lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
        let download = CreateButton::new(self.track.download_id())
            .label("Download")
            .emoji(DOWNLOAD_EMOJI)
            .style(ButtonStyle::Secondary);
        let reply = Reply::new(self.title.clone()).description(description).thumbnail(self.cover.clone());
        reply.footer(self.track.quality(), download)
    }
}

fn normalisation_line(normalisation: Normalisation) -> &'static str {
    match normalisation {
        Normalisation::Measuring => "🔊 Measuring the loudness...",
        Normalisation::Full => "🔊 Fully normalised",
        Normalisation::Unmeasured => "🔊 The loudness could not be measured: normalised from its tags, if any",
    }
}

pub fn album_added(user: &str, album: &Album, cover: PathBuf) -> Reply {
    let description =
        format!("{} - {}\n{} songs ({})", album.artist, album.name, album.song_count, duration(album.duration));
    Reply::new(format!("{user} added an album to queue")).description(description).thumbnail(cover)
}

pub fn playlist_added(title: String, playlist: &Playlist, cover: PathBuf) -> Reply {
    let description = format!("**{}**\n{}", playlist.name, songs_and_duration(playlist.song_count, playlist.duration));
    Reply::new(title).description(description).thumbnail(cover)
}

pub fn discography_added(user: &str, artist: &str, albums: &[Album], cover: PathBuf) -> Reply {
    let entries: Vec<String> = albums
        .iter()
        .map(|album| format!("{}\n{}", album.name, songs_and_duration(album.song_count, album.duration)))
        .collect();
    let heading = format!("{artist}\n{} albums\n\n", albums.len());
    Reply::new(format!("{user} added a discography to queue"))
        .description(numbered_list(&entries, &heading))
        .thumbnail(cover)
}

/// "1 song", "2 songs"
pub fn songs(count: usize) -> String {
    if count == 1 { "1 song".into() } else { format!("{count} songs") }
}

pub fn songs_and_duration(song_count: u32, seconds: u32) -> String {
    format!("{song_count} songs ({})", duration(seconds))
}

pub fn truncate(text: &str, limit: usize) -> String {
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
        assert!(list.len() <= LIST_LIMIT);
        assert!(list.ends_with("**And 8 more...**"));
    }
}
