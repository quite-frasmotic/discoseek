//! /settings: the server's settings, switched with buttons.

use std::sync::Arc;

use serenity::all::{ButtonStyle, ComponentInteraction, CreateButton};

use super::Invocation;
use crate::app::App;
use crate::settings::{GuildSettings, Setting};
use crate::ui::{Reply, Responder};

/// Buttons that switch a setting have ids "settings:<setting id>"
pub const BUTTON_PREFIX: &str = "settings:";

pub async fn show(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    invocation.responder.send(settings_reply(invocation.player().settings())).await;
    Ok(())
}

/// Switches a setting from its button, and applies it at once
pub async fn toggle(app: &Arc<App>, responder: &Responder<'_>, component: &ComponentInteraction, setting: Setting) {
    let Some(guild) = component.guild_id else { return };
    let player = app.players.get(guild);
    let settings = setting.toggled(player.settings());
    player.set_settings(settings);
    responder.update_message(settings_reply(settings)).await;
    match setting {
        Setting::VoiceStatus if settings.voice_status => player.show_track_in_voice_status(app).await,
        Setting::VoiceStatus => player.clear_voice_status(app).await,
    }
}

fn settings_reply(settings: GuildSettings) -> Reply {
    let description = Setting::ALL
        .into_iter()
        .map(|setting| {
            let state = if setting.is_on(settings) { "On" } else { "Off" };
            format!("**{}**: {state}\n{}", setting.label(), setting.description())
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let reply = Reply { ephemeral: true, ..Reply::new("Settings").description(description) };
    Setting::ALL.into_iter().fold(reply, |reply, setting| reply.button(toggle_button(setting, settings)))
}

fn toggle_button(setting: Setting, settings: GuildSettings) -> CreateButton<'static> {
    let (action, style) =
        if setting.is_on(settings) { ("Turn off", ButtonStyle::Secondary) } else { ("Turn on", ButtonStyle::Success) };
    CreateButton::new(format!("{BUTTON_PREFIX}{}", setting.id()))
        .label(format!("{action}: {}", setting.label()))
        .style(style)
}
