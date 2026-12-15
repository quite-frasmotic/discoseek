//! Commands that control playback and show the queue.

use std::time::UNIX_EPOCH;

use serenity::all::GuildId;
use songbird::tracks::{PlayMode, TrackState};

use super::Invocation;
use crate::app::App;
use crate::player::{AutoplayMode, CollectionProgress};
use crate::track::{Track, duration};
use crate::ui::{self, Block, Reply, TrackCard};

/// Characters of the /nowplaying progress bar
const PROGRESS_BAR_WIDTH: usize = 20;

const NOTHING_PLAYING_MESSAGE: &str = "No track is playing.";

pub async fn pause(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if !invocation.require_voice().await {
        return Ok(());
    }
    let Some(handle) = invocation.player().track_handle() else {
        return invocation.refuse(NOTHING_PLAYING_MESSAGE).await;
    };
    if handle.get_info().await?.playing == PlayMode::Pause {
        return invocation.refuse("Already paused.").await;
    }
    handle.pause()?;
    invocation.responder.send(Reply::new(format!("Paused by {}", invocation.user_name()))).await;
    Ok(())
}

pub async fn resume(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if !invocation.require_voice().await {
        return Ok(());
    }
    let handle = invocation.player().track_handle();
    let paused = match &handle {
        Some(handle) => handle.get_info().await?.playing == PlayMode::Pause,
        None => false,
    };
    let Some(handle) = handle.filter(|_| paused) else {
        return invocation.refuse("Nothing is paused.").await;
    };
    handle.play()?;
    invocation.responder.send(Reply::new(format!("Resumed by {}", invocation.user_name()))).await;
    Ok(())
}

pub async fn skip(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if !invocation.require_voice().await {
        return Ok(());
    }
    let Some(handle) = invocation.player_for_playback().track_handle() else {
        return invocation.refuse(NOTHING_PLAYING_MESSAGE).await;
    };
    handle.stop()?;
    invocation.responder.send(Reply::new(format!("Skipped by {}", invocation.user_name()))).await;
    Ok(())
}

/// /replay: the current track starts again from the beginning
pub async fn replay(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if !invocation.require_voice().await {
        return Ok(());
    }
    let player = invocation.player_for_playback();
    let Some(track) = player.current().filter(|_| player.track_handle().is_some()) else {
        return invocation.refuse(NOTHING_PLAYING_MESSAGE).await;
    };
    let title = track.info().title.clone();
    player.play_instead(track);
    invocation.responder.send(Reply::new(format!("{} restarted **{title}**", invocation.user_name()))).await;
    Ok(())
}

/// The playing track, where playback is, and its details
pub async fn now_playing(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let player = invocation.player();
    let Some(track) = player.current() else {
        return invocation.refuse(NOTHING_PLAYING_MESSAGE).await;
    };
    let progress = match player.track_handle() {
        Some(handle) => Some(progress_line(&handle.get_info().await?, track.info().duration)),
        None => Some("Starting...".into()),
    };
    let card = super::play::track_card(invocation.app, invocation.guild, track).await;
    invocation.responder.send(TrackCard { title: "Now playing".into(), progress, ..card }.reply()).await;
    Ok(())
}

/// e.g. "▶ `1:23 [======>-------------] 4:05`"
fn progress_line(state: &TrackState, total_seconds: u32) -> String {
    let symbol = if state.playing == PlayMode::Pause { "⏸" } else { "▶" };
    let elapsed_seconds = state.position.as_secs() as u32;
    let elapsed = duration(elapsed_seconds);
    if total_seconds == 0 {
        return format!("{symbol} `{elapsed}`");
    }
    let bar = progress_bar(elapsed_seconds, total_seconds);
    format!("{symbol} `{elapsed} {bar} {}`", duration(total_seconds))
}

fn progress_bar(elapsed_seconds: u32, total_seconds: u32) -> String {
    let fraction = (f64::from(elapsed_seconds) / f64::from(total_seconds)).min(1.0);
    let done = (fraction * PROGRESS_BAR_WIDTH as f64).round() as usize;
    let rest = PROGRESS_BAR_WIDTH - done;
    let head = if rest > 0 { ">" } else { "" };
    format!("[{}{head}{}]", "=".repeat(done), "-".repeat(rest.saturating_sub(1)))
}

pub async fn download(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(track) = invocation.player().current() else {
        return invocation.refuse(NOTHING_PLAYING_MESSAGE).await;
    };
    crate::download::send_track_file(invocation.app, &invocation.responder, &track, invocation.destination()).await;
    Ok(())
}

pub async fn show_queue(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let player = invocation.player();
    let reply = match player.current() {
        Some(track) => {
            let card = super::play::track_card(invocation.app, invocation.guild, track).await;
            Reply::new("Now playing").description(card.track.info().summary()).thumbnail(card.cover)
        }
        None => Reply::new("Queue").description("Nothing is playing."),
    };
    let queue: Vec<String> = player.queue().iter().map(|track| track.info().summary()).collect();
    let up_next = match queue.len() {
        0 => "**Up next**\nThe queue is empty.".to_owned(),
        count => ui::numbered_list(&queue, &format!("**Up next** · {}\n", ui::songs(count))),
    };
    let reply = reply.block(Block::Separator).block(Block::Text(up_next));
    let reply = match player.collection_progress() {
        Some(progress) => reply.block(Block::Separator).block(Block::Text(collection_status(&progress))),
        None => reply,
    };
    invocation.responder.send(reply).await;
    Ok(())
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

pub async fn clear(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    invocation.player().clear();
    invocation.responder.send(Reply::new(format!("{} cleared the queue", invocation.user_name()))).await;
    Ok(())
}

pub async fn shuffle(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    invocation.player().shuffle();
    invocation.responder.send(Reply::new("Queue shuffled!")).await;
    Ok(())
}

pub async fn autoplay(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let (mode, label) = match invocation.text_option("mode") {
        "random" => (AutoplayMode::Random, "Random"),
        "similar" => (AutoplayMode::Similar, "Similar"),
        _ => (AutoplayMode::None, "None"),
    };
    let player = invocation.player();
    player.set_autoplay(mode);
    if mode == AutoplayMode::None {
        let reply = Reply::new(format!("Autoplay disabled by {}", invocation.user_name()));
        invocation.responder.send(reply).await;
        return Ok(());
    }
    let reply = Reply::new(format!("Autoplay enabled by {}", invocation.user_name()))
        .description(format!("Autoplay mode: **{label}**"));
    invocation.responder.send(reply).await;
    if invocation.app.songbird.get(invocation.guild).is_some() {
        invocation.player_for_playback().play_next(invocation.app).await;
    }
    Ok(())
}

/// The track of a download button id (see [`Track::download_id`])
pub async fn track_of_download_id(app: &App, guild: GuildId, id: &str) -> anyhow::Result<Option<Track>> {
    if let Some(song_id) = id.strip_prefix("lib:") {
        let Some(library) = app.library(guild) else { return Ok(None) };
        return Ok(Some(Track::Library(library.song(song_id).await?)));
    }
    let (Some(key), Some(fetcher)) = (id.strip_prefix("fetched:"), &app.fetcher) else { return Ok(None) };
    Ok(fetcher.song_by_key(key).await?.map(Track::Fetched))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_the_progress_bar() {
        assert_eq!(progress_bar(0, 100), "[>-------------------]");
        assert_eq!(progress_bar(50, 100), "[==========>---------]");
        assert_eq!(progress_bar(120, 100), "[====================]");
    }
}
