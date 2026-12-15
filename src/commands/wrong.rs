//! /wrong: when the current Soulseek song is the wrong version, plays another one.

use tokio::sync::watch;

use super::Invocation;
use super::play::{Addition, SOCKSEEK_DISABLED_MESSAGE, track_added};
use super::status::with_status;
use crate::track::Track;

const NOT_FETCHED_MESSAGE: &str = "The current track is not from Soulseek.";
const NO_SOURCE_MESSAGE: &str =
    "Another version can only be found for songs downloaded from Soulseek since /wrong exists (not from YouTube).";

pub async fn wrong(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if !invocation.require_voice().await {
        return Ok(());
    }
    let player = invocation.player_for_playback();
    let Some(Track::Fetched(song)) = player.current() else {
        return invocation.refuse(NOT_FETCHED_MESSAGE).await;
    };
    let Some(fetcher) = &invocation.app.fetcher else {
        return invocation.refuse(SOCKSEEK_DISABLED_MESSAGE).await;
    };
    if !fetcher.has_other_versions(&song) {
        return invocation.refuse(NO_SOURCE_MESSAGE).await;
    }
    invocation.responder.defer().await;
    let (status, updates) = watch::channel(Default::default());
    let title = format!("Looking for another version of {}", song.info().title);
    match with_status(&invocation.responder, &title, updates, fetcher.other_version(&song, &status)).await {
        Ok(Some(other)) => {
            player.play_instead(Track::Fetched(other.clone()));
            let addition =
                Addition { track: Track::Fetched(other), action: "found another version", queue_position: None };
            track_added(invocation, &player, addition).await;
        }
        Ok(None) => invocation.responder.error(format!("No other version of **{}** was found.", song.query)).await,
        Err(error) => {
            tracing::error!("finding another version of {:?} failed: {error}", song.query);
            invocation.responder.error(format!("sockseek failed: {error}")).await;
        }
    }
    Ok(())
}
