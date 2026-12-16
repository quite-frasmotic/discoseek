//! /lyrics: a message that shows the lyrics of the playing track as they are sung.

use super::Invocation;
use crate::lyrics::{self, LiveMessage};
use crate::ui::Reply;

pub async fn lyrics(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if invocation.player().current().is_none() {
        return invocation.refuse("No track is playing.").await;
    }
    invocation.responder.send(Reply::new("Lyrics").description("Looking for the lyrics...")).await;
    let Some(message) = invocation.responder.sent_message().await else { return Ok(()) };
    let message = LiveMessage::new(invocation.ctx.http.clone(), &message);
    lyrics::follow(invocation.app.clone(), invocation.guild, message);
    Ok(())
}
