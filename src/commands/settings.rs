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
use crate::ui::{Block, Reply, Responder};

/// Components of the settings message have ids "settings:<setting id>"
pub const ID_PREFIX: &str = "settings:";
const AUTOPLAY_ID: &str = "settings:autoplay";
const BLACKLIST_ID: &str = "settings:jammer_blacklist";
/// The most users a Discord user menu can hold
const MAX_BLACKLISTED: u8 = 25;
/// Each mode, its menu value and how the menu shows it
const AUTOPLAY_MODES: [(AutoplayMode, &str, &str); 3] = [
    (AutoplayMode::None, "None", "Off"),
    (AutoplayMode::Random, "Random", "Random songs from the library"),
    (AutoplayMode::Similar, "Similar", "Similar songs from the library"),
];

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
    AUTOPLAY_MODES.into_iter().find(|(_, name, _)| Some(*name) == value).map_or(AutoplayMode::None, |(mode, ..)| mode)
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
    let reply = Reply::new("Settings").description("-# Changes apply immediately").ephemeral();
    let toggles = Setting::ALL.into_iter().map(|setting| toggle_block(setting, settings));
    let playback = group("Playback").into_iter().chain(toggles).chain([
        Block::Text(named(
            "Default autoplay",
            "What to do when the queue runs out (override per session with /autoplay)",
        )),
        Block::Menu(autoplay_menu(settings.default_autoplay)),
    ]);
    let connections = group("Connections").into_iter().chain(connections::blocks(settings));
    let jammer = group("Jammer").into_iter().chain([
        Block::Text(named("Blacklist", "Users immune to /jammer")),
        Block::Menu(blacklist_menu(&settings.jammer_blacklist)),
    ]);
    playback.chain(connections).chain(jammer).fold(reply, Reply::block)
}

/// The start of a group of settings, divided from the one above
fn group(name: &str) -> [Block; 2] {
    [Block::Separator, Block::Text(format!("### {name}"))]
}

/// A setting's name and what it does
fn named(name: &str, hint: &str) -> String {
    format!("**{name}**\n-# {hint}")
}

fn toggle_block(setting: Setting, settings: &GuildSettings) -> Block {
    let (label, style) =
        if setting.is_on(settings) { ("On", ButtonStyle::Success) } else { ("Off", ButtonStyle::Secondary) };
    let button = CreateButton::new(format!("{ID_PREFIX}{}", setting.id())).label(label).style(style);
    Block::WithButton(named(setting.label(), setting.description()), button)
}

fn autoplay_menu(current: AutoplayMode) -> CreateSelectMenu<'static> {
    let options: Vec<_> = AUTOPLAY_MODES
        .into_iter()
        .map(|(mode, name, label)| CreateSelectMenuOption::new(label, name).default_selection(mode == current))
        .collect();
    CreateSelectMenu::new(AUTOPLAY_ID, CreateSelectMenuKind::String { options: options.into() })
}

fn blacklist_menu(blacklist: &[UserId]) -> CreateSelectMenu<'static> {
    let default_users = Some(blacklist.to_vec().into());
    CreateSelectMenu::new(BLACKLIST_ID, CreateSelectMenuKind::User { default_users })
        .placeholder("Nobody")
        .min_values(0)
        .max_values(MAX_BLACKLISTED)
}
