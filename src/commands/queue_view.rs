//! /queue: the playing track, then the queue a page at a time, with buttons to turn the pages.

use std::time::UNIX_EPOCH;

use serenity::all::{ButtonStyle, CreateButton, GuildId};

use super::Invocation;
use crate::app::App;
use crate::player::CollectionProgress;
use crate::track::{Track, duration};
use crate::ui::{self, Block, Reply, Responder};

/// The id of a page button, followed by the page it shows (from 0)
pub const PAGE_PREFIX: &str = "queue:page:";
const PAGE_SIZE: usize = 25;
/// Long entries are cut, so a full page fits in a message
const ENTRY_LIMIT: usize = 120;

pub async fn show_queue(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    invocation.responder.send(queue_reply(invocation.app, invocation.guild, 0).await).await;
    Ok(())
}

/// Shows the page of a pressed page button
pub async fn turn_page(app: &App, guild: GuildId, responder: &Responder<'_>, id: &str) {
    let page = id.strip_prefix(PAGE_PREFIX).and_then(|page| page.parse().ok()).unwrap_or(0);
    responder.update_message(queue_reply(app, guild, page).await).await;
}

async fn queue_reply(app: &App, guild: GuildId, page: usize) -> Reply {
    let player = app.players.get(guild);
    let reply = match player.current() {
        Some(track) => {
            let card = super::play::track_card(app, guild, track).await;
            Reply::new("Now playing").description(card.track.info().summary()).thumbnail(card.cover)
        }
        None => Reply::new("Queue").description("Nothing is playing."),
    };
    let queue = player.queue();
    let page = page.min(last_page(queue.len()));
    let reply = reply.block(Block::Separator).block(Block::Text(up_next(&queue, page)));
    let reply = match player.collection_progress() {
        Some(progress) => reply.block(Block::Separator).block(Block::Text(collection_status(&progress))),
        None => reply,
    };
    page_buttons(reply, page, last_page(queue.len()))
}

fn last_page(queued: usize) -> usize {
    queued.saturating_sub(1) / PAGE_SIZE
}

/// The heading, then one line per track of the page
fn up_next(queue: &[Track], page: usize) -> String {
    if queue.is_empty() {
        return "**Up next**\nThe queue is empty.".to_owned();
    }
    let total: u32 = queue.iter().map(|track| track.info().duration).sum();
    let mut text = format!("**Up next** · {} · {}", ui::songs(queue.len()), duration(total));
    if last_page(queue.len()) > 0 {
        text += &format!(" · page {} of {}", page + 1, last_page(queue.len()) + 1);
    }
    let start = page * PAGE_SIZE;
    for (track, number) in queue.iter().skip(start).take(PAGE_SIZE).zip(start + 1..) {
        text += &format!("\n`{number}` {}", entry(track));
    }
    text
}

/// "Artist - Title · *Album* · `03:45`"
fn entry(track: &Track) -> String {
    let info = track.info();
    let length = format!(" · `{}`", duration(info.duration));
    let name = ui::truncate(&format!("{} · *{}*", info.heading(), info.album), ENTRY_LIMIT - length.len());
    name + &length
}

/// Buttons to the previous and next pages, when there are several
fn page_buttons(reply: Reply, page: usize, last_page: usize) -> Reply {
    if last_page == 0 {
        return reply;
    }
    let button = |target: usize, label: &str| {
        CreateButton::new(format!("{PAGE_PREFIX}{target}")).label(label.to_owned()).style(ButtonStyle::Secondary)
    };
    reply
        .button(button(page.saturating_sub(1), "◀ Previous").disabled(page == 0))
        .button(button((page + 1).min(last_page), "Next ▶").disabled(page == last_page))
}

/// How far the playlist or album being added is
fn collection_status(progress: &CollectionProgress) -> String {
    let started = progress.started.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let failed = match progress.failed {
        0 => String::new(),
        failed => format!(", {failed} could not be downloaded"),
    };
    format!(
        "**Adding {}**\n{} added so far{failed} · started <t:{started}:R>\n-# Songs join the queue as they finish \
         downloading; /clear stops it",
        progress.description,
        ui::songs(progress.added),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_pages() {
        assert_eq!(last_page(0), 0);
        assert_eq!(last_page(25), 0);
        assert_eq!(last_page(26), 1);
        assert_eq!(last_page(50), 1);
    }
}
