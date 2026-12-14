//! /settings: the server's settings, changed with buttons and menus.

use std::sync::Arc;

use serenity::all::{
    ButtonStyle, ComponentInteraction, ComponentInteractionDataKind, CreateButton, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption, GuildId, ModalInteraction, UserId,
};

use super::{Invocation, connections};
use crate::app::App;
use crate::player::{AutoplayMode, Player};
use crate::settings::{GuildSettings, Setting};
use crate::ui::{Reply, Responder};

/// Components of the settings message have ids "settings:<setting id>"
pub const ID_PREFIX: &str = "settings:";
const AUTOPLAY_ID: &str = "settings:autoplay";
const BLACKLIST_ID: &str = "settings:jammer_blacklist";
/// The most users a Discord user menu can hold
const MAX_BLACKLISTED: u8 = 25;
const AUTOPLAY_MODES: [(AutoplayMode, &str); 3] =
    [(AutoplayMode::None, "None"), (AutoplayMode::Random, "Random"), (AutoplayMode::Similar, "Similar")];

pub async fn show(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    invocation.responder.send(settings_reply(&invocation.player().settings())).await;
    Ok(())
}

/// Changes a setting from the settings message, and applies it at once
pub async fn change(app: &Arc<App>, responder: &Responder<'_>, component: &ComponentInteraction) {
    let Some(guild) = component.guild_id else { return };
    let player = app.players.get(guild);
    let mut settings = player.settings();
    if connections::open_form(responder, &settings, &component.data.custom_id).await {
        return;
    }
    let toggled = match &component.data.kind {
        ComponentInteractionDataKind::StringSelect { values } => {
            settings.default_autoplay = autoplay_mode(values.first().map(|value| value.as_str()));
            None
        }
        ComponentInteractionDataKind::UserSelect { values } => {
            settings.jammer_blacklist = values.to_vec();
            None
        }
        _ => toggle(&mut settings, &component.data.custom_id),
    };
    player.set_settings(settings.clone());
    app.save_state();
    responder.update_message(settings_reply(&settings)).await;
    if toggled == Some(Setting::VoiceStatus) {
        apply_voice_status(app, &player, settings.voice_status).await;
    }
    stop_jamming(app, guild, &settings.jammer_blacklist).await;
}

fn toggle(settings: &mut GuildSettings, id: &str) -> Option<Setting> {
    let setting = id.strip_prefix(ID_PREFIX).and_then(Setting::from_id)?;
    setting.toggle(settings);
    Some(setting)
}

async fn apply_voice_status(app: &App, player: &Player, on: bool) {
    if on {
        player.show_track_in_voice_status(app).await;
    } else {
        player.clear_voice_status(app).await;
    }
}

/// Stops the jams of users who were just blacklisted
async fn stop_jamming(app: &App, guild: GuildId, blacklist: &[UserId]) {
    let jammed: Vec<UserId> = blacklist.iter().copied().filter(|&user| app.jammers.is_jamming(guild, user)).collect();
    let Some(call) = app.songbird.get(guild).filter(|_| !jammed.is_empty()) else { return };
    let mut call = call.lock().await;
    for user in jammed {
        app.jammers.toggle(guild, user, &mut call);
    }
}

fn autoplay_mode(value: Option<&str>) -> AutoplayMode {
    AUTOPLAY_MODES.into_iter().find(|(_, name)| Some(*name) == value).map_or(AutoplayMode::None, |(mode, _)| mode)
}

fn autoplay_name(mode: AutoplayMode) -> &'static str {
    AUTOPLAY_MODES.into_iter().find(|(known, _)| *known == mode).map_or("None", |(_, name)| name)
}

/// Saves a submitted connection form and shows the settings with it
pub async fn save_form(app: &Arc<App>, responder: &Responder<'_>, modal: &ModalInteraction) {
    let Some(guild) = modal.guild_id else { return };
    let player = app.players.get(guild);
    match connections::save(app, modal, player.settings()).await {
        Ok(settings) => {
            player.set_settings(settings.clone());
            app.save_state();
            responder.update_message(settings_reply(&settings)).await;
        }
        Err(reason) => responder.error(reason).await,
    }
}

fn settings_reply(settings: &GuildSettings) -> Reply {
    let reply = Reply { ephemeral: true, ..Reply::new("Settings").description(description(settings)) };
    let reply = reply.menu(autoplay_menu(settings.default_autoplay)).menu(blacklist_menu(&settings.jammer_blacklist));
    let reply = Setting::ALL.into_iter().fold(reply, |reply, setting| reply.button(toggle_button(setting, settings)));
    connections::buttons().into_iter().fold(reply, Reply::button)
}

fn description(settings: &GuildSettings) -> String {
    let toggles = Setting::ALL.into_iter().map(|setting| {
        let state = if setting.is_on(settings) { "On" } else { "Off" };
        format!("**{}**: {state}\n{}", setting.label(), setting.description())
    });
    let blacklist = settings.jammer_blacklist.iter().map(|user| format!("<@{user}>")).collect::<Vec<_>>();
    let blacklist = if blacklist.is_empty() { "Nobody".to_owned() } else { blacklist.join(", ") };
    let menus = [
        format!(
            "**Default autoplay**: {}\nThe autoplay mode when the bot joins a voice channel",
            autoplay_name(settings.default_autoplay)
        ),
        format!("**Jammer blacklist**: {blacklist}\nUsers who cannot be jammed with /jammer"),
    ];
    toggles.chain(menus).chain(connections::describe(settings)).collect::<Vec<_>>().join("\n\n")
}

fn autoplay_menu(current: AutoplayMode) -> CreateSelectMenu<'static> {
    let options: Vec<_> = AUTOPLAY_MODES
        .into_iter()
        .map(|(mode, name)| CreateSelectMenuOption::new(name, name).default_selection(mode == current))
        .collect();
    CreateSelectMenu::new(AUTOPLAY_ID, CreateSelectMenuKind::String { options: options.into() })
        .placeholder("Default autoplay")
}

fn blacklist_menu(blacklist: &[UserId]) -> CreateSelectMenu<'static> {
    let default_users = Some(blacklist.to_vec().into());
    CreateSelectMenu::new(BLACKLIST_ID, CreateSelectMenuKind::User { default_users })
        .placeholder("Jammer blacklist: nobody")
        .min_values(0)
        .max_values(MAX_BLACKLISTED)
}

fn toggle_button(setting: Setting, settings: &GuildSettings) -> CreateButton<'static> {
    let (action, style) =
        if setting.is_on(settings) { ("Turn off", ButtonStyle::Secondary) } else { ("Turn on", ButtonStyle::Success) };
    CreateButton::new(format!("{ID_PREFIX}{}", setting.id()))
        .label(format!("{action}: {}", setting.label()))
        .style(style)
}
