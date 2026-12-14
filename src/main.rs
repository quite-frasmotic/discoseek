//! Discoseek: a Discord music bot for Subsonic music libraries, with Soulseek, YouTube and Spotify through
//! the sockseek daemon.

mod app;
mod audio;
mod commands;
mod config;
mod download;
mod handler;
mod inflight;
mod jammer;
mod library_loudness;
mod logging;
mod player;
mod settings;
mod sockseek;
mod subsonic;
mod track;
mod ui;

use std::sync::Arc;

use serenity::all::{ActivityData, Client, GatewayIntents, Token};

use crate::app::App;
use crate::config::Config;
use crate::handler::Handler;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _log_guard = logging::init()?;
    let config = Config::from_env()?;
    let token: Token = config.discord.token.parse()?;
    let activity = Some(config.discord.status.clone()).filter(|status| !status.is_empty()).map(ActivityData::playing);
    let app = App::new(config)?;
    check_subsonic(&app).await;

    let intents = GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES;
    let mut builder = Client::builder(token, intents)
        .voice_manager(app.songbird.clone())
        .data(app.clone())
        .event_handler(Arc::new(Handler::default()));
    if let Some(activity) = activity {
        builder = builder.activity(activity);
    }
    let mut client = builder.await?;
    tokio::spawn(shut_down_on_signal(app, client.shard_manager.get_shutdown_trigger()));
    client.start().await?;
    tracing::info!("Discoseek shutdown complete");
    Ok(())
}

async fn check_subsonic(app: &App) {
    match app.subsonic.ping().await {
        Ok(()) => tracing::info!("Subsonic API is online"),
        Err(error) => tracing::error!("Subsonic API is unreachable: {error}"),
    }
}

/// Saves the queues and disconnects on SIGTERM or Ctrl+C
async fn shut_down_on_signal(app: Arc<App>, shut_down: impl FnOnce() -> bool) {
    wait_for_signal().await;
    app.save_state();
    shut_down();
}

#[cfg(unix)]
async fn wait_for_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut terminate) = signal(SignalKind::terminate()) else {
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = terminate.recv() => {},
        _ = tokio::signal::ctrl_c() => {},
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
