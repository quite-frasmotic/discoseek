//! A message that shows the lyrics of the playing track as they are sung, and follows the next tracks until
//! playback stops.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use parking_lot::Mutex;
use serenity::all::{GenericChannelId, GuildId, Http, Message, MessageId};
use tokio::task::AbortHandle;

use super::{Line, Lyrics};
use crate::app::App;
use crate::player::Player;
use crate::track::Track;
use crate::ui::{self, Block, Reply};

/// Sung lines shown above the current one, and lines to come below it
const LINES_BEFORE: usize = 2;
const LINES_AFTER: usize = 3;
/// Discord limits how often a message can be edited
const MIN_EDIT_INTERVAL: Duration = Duration::from_secs(1);
/// How often a new track, a seek or a pause is noticed between lines
const MAX_WAIT: Duration = Duration::from_secs(3);
/// Lines are shown this early, as an edit takes a moment to reach the listeners
const SHOW_EARLY: Duration = Duration::from_millis(300);
const PLAIN_LIMIT: usize = 3000;
const BREAK: &str = "♪";

/// The live message of each guild
static FOLLOWERS: LazyLock<Mutex<HashMap<GuildId, AbortHandle>>> = LazyLock::new(Mutex::default);

/// A message the bot posted, which it keeps editing
pub struct LiveMessage {
    http: Arc<Http>,
    channel: GenericChannelId,
    id: MessageId,
}

impl LiveMessage {
    pub fn new(http: Arc<Http>, message: &Message) -> Self {
        Self { http, channel: message.channel_id, id: message.id }
    }

    /// False when the message cannot be edited, such as after it was deleted
    async fn show(&self, reply: &Reply) -> bool {
        let edited = self.channel.edit_message(&self.http, self.id, reply.edit()).await;
        edited.inspect_err(|error| tracing::info!("the live lyrics stopped: {error}")).is_ok()
    }
}

/// Keeps the message showing the lyrics of the guild's playing track, in place of its previous live message
pub fn follow(app: Arc<App>, guild: GuildId, message: LiveMessage) {
    let task = tokio::spawn(run(app, guild, message));
    if let Some(previous) = FOLLOWERS.lock().insert(guild, task.abort_handle()) {
        previous.abort();
    }
}

async fn run(app: Arc<App>, guild: GuildId, message: LiveMessage) {
    let player = app.players.get(guild);
    while let Some(track) = player.current() {
        let lyrics = super::find(&app, guild, &track).await;
        if !follow_track(&player, &track, lyrics.as_ref(), &message).await {
            return;
        }
    }
    message.show(&Reply::new("Lyrics").description("Playback ended.")).await;
}

/// Shows the lyrics while the track plays; false when the message is gone
async fn follow_track(player: &Player, track: &Track, lyrics: Option<&Lyrics>, message: &LiveMessage) -> bool {
    let mut shown = String::new();
    while is_playing(player, track) {
        let (text, until_next_line) = view(lyrics, position(player).await + SHOW_EARLY);
        if text != shown {
            if !message.show(&lyrics_reply(track, &text)).await {
                return false;
            }
            shown = text;
        }
        tokio::time::sleep(until_next_line.unwrap_or(MAX_WAIT).clamp(MIN_EDIT_INTERVAL, MAX_WAIT)).await;
    }
    true
}

fn is_playing(player: &Player, track: &Track) -> bool {
    player.current().is_some_and(|current| current.download_id() == track.download_id())
}

async fn position(player: &Player) -> Duration {
    let Some(handle) = player.track_handle() else { return Duration::ZERO };
    handle.get_info().await.map(|info| info.position).unwrap_or_default()
}

fn lyrics_reply(track: &Track, text: &str) -> Reply {
    Reply::new("Lyrics").description(track.info().heading()).block(Block::Separator).block(Block::Text(text.into()))
}

/// What the message shows at `position`, and how long until the next line starts
fn view(lyrics: Option<&Lyrics>, position: Duration) -> (String, Option<Duration>) {
    match lyrics {
        Some(Lyrics::Synced(lines)) => {
            let started = lines.partition_point(|line| line.start <= position);
            (window(lines, started), lines.get(started).map(|next| next.start - position))
        }
        Some(Lyrics::Plain(text)) => (format!("-# Not synced\n{}", ui::truncate(text, PLAIN_LIMIT)), None),
        None => ("No lyrics were found for this song.".into(), None),
    }
}

/// The current line as a heading between the lines around it; before the first line, a break
fn window(lines: &[Line], started: usize) -> String {
    let Some(current) = started.checked_sub(1) else {
        let coming = lines.iter().take(LINES_AFTER).map(|line| text_of(line).to_owned());
        return std::iter::once(format!("## {BREAK}")).chain(coming).collect::<Vec<_>>().join("\n");
    };
    let first = current.saturating_sub(LINES_BEFORE);
    let shown = lines.iter().enumerate().skip(first).take(current - first + 1 + LINES_AFTER);
    let rows = shown.map(|(index, line)| match index.cmp(&current) {
        std::cmp::Ordering::Less => format!("-# {}", text_of(line)),
        std::cmp::Ordering::Equal => format!("## {}", text_of(line)),
        std::cmp::Ordering::Greater => text_of(line).to_owned(),
    });
    rows.collect::<Vec<_>>().join("\n")
}

/// A line without words is an instrumental break
fn text_of(line: &Line) -> &str {
    if line.text.is_empty() { BREAK } else { &line.text }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<Line> {
        ["a", "b", "", "d", "e", "f", "g"]
            .iter()
            .zip(0..)
            .map(|(text, second)| Line { start: Duration::from_secs(10 + second), text: (*text).into() })
            .collect()
    }

    #[test]
    fn shows_a_break_and_the_first_lines_before_singing() {
        let (text, until_next) = view(Some(&Lyrics::Synced(lines())), Duration::from_secs(4));
        assert_eq!(text, "## ♪\na\nb\n♪");
        assert_eq!(until_next, Some(Duration::from_secs(6)));
    }

    #[test]
    fn shows_the_current_line_between_the_lines_around_it() {
        let (text, until_next) = view(Some(&Lyrics::Synced(lines())), Duration::from_millis(13_500));
        assert_eq!(text, "-# b\n-# ♪\n## d\ne\nf\ng");
        assert_eq!(until_next, Some(Duration::from_millis(500)));
    }

    #[test]
    fn has_no_next_line_after_the_last() {
        let (text, until_next) = view(Some(&Lyrics::Synced(lines())), Duration::from_secs(60));
        assert_eq!(text, "-# e\n-# f\n## g");
        assert_eq!(until_next, None);
    }
}
