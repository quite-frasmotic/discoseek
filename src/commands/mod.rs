//! The slash commands: their definitions, and running them.

mod autocomplete;
mod connections;
mod control;
mod definitions;
mod jammer;
mod lyrics;
mod play;
mod queue;
mod queue_view;
mod settings;
mod status;
mod voice;
mod wrong;

pub use voice::leave_when_alone;

use std::sync::Arc;

use serenity::all::{CommandInteraction, ComponentInteraction, Context, GuildId, ModalInteraction, ResolvedValue};

pub use autocomplete::autocomplete;
pub use definitions::definitions;
use definitions::dispatch;

use crate::app::App;
use crate::download::Destination;
use crate::player::{Notifier, Player};
use crate::subsonic::Subsonic;
use crate::ui::Responder;

const GUILD_ONLY_MESSAGE: &str = "Commands can only be used in a server.";
const NO_LIBRARY_MESSAGE: &str =
    "This server has no music library: someone with Manage Server can add one in /settings.";
/// Discord's upload limit for servers without boosts
const BASE_UPLOAD_LIMIT: u64 = 10 * 1024 * 1024;

/// A slash command being run
pub struct Invocation<'a> {
    pub app: &'a Arc<App>,
    pub ctx: &'a Context,
    pub command: &'a CommandInteraction,
    pub guild: GuildId,
    pub responder: Responder<'a>,
}

impl Invocation<'_> {
    pub fn player(&self) -> Arc<Player> {
        self.app.players.get(self.guild)
    }

    /// The player posts what happens later to the channel of this command
    pub fn player_for_playback(&self) -> Arc<Player> {
        let player = self.player();
        player.set_notifier(Notifier { http: self.ctx.http.clone(), channel: self.command.channel_id });
        player
    }

    pub fn user_name(&self) -> &str {
        self.command.member.as_ref().map_or_else(|| self.command.user.display_name(), |member| member.display_name())
    }

    pub fn text_option(&self, name: &str) -> &str {
        let options = self.command.data.options();
        let value = options.into_iter().find(|option| option.name == name).map(|option| option.value);
        match value {
            Some(ResolvedValue::String(text)) => text,
            _ => "",
        }
    }

    pub fn bool_option(&self, name: &str) -> Option<bool> {
        let options = self.command.data.options();
        options.into_iter().find(|option| option.name == name).and_then(|option| match option.value {
            ResolvedValue::Boolean(value) => Some(value),
            _ => None,
        })
    }

    /// Tells the user why the command does nothing
    pub async fn refuse(&self, message: impl Into<String>) -> anyhow::Result<()> {
        self.responder.error(message).await;
        Ok(())
    }

    /// The server's music library, or the bot's default
    pub fn library(&self) -> Option<Subsonic> {
        self.app.library(self.guild)
    }

    /// The music library; `None` after telling the user that the server has none
    pub async fn require_library(&self) -> Option<Subsonic> {
        let library = self.library();
        if library.is_none() {
            self.responder.error(NO_LIBRARY_MESSAGE).await;
        }
        library
    }

    /// This server, as the destination of a file
    pub fn destination(&self) -> Destination {
        Destination {
            guild: self.guild,
            upload_limit: upload_limit(self.ctx, self.guild),
            requester: self.command.user.id,
        }
    }
}

pub async fn run(app: &Arc<App>, ctx: &Context, command: &CommandInteraction) {
    let responder = Responder::new(&ctx.http, command.id, &command.token);
    let Some(guild) = command.guild_id else {
        return responder.error(GUILD_ONLY_MESSAGE).await;
    };
    let invocation = Invocation { app, ctx, command, guild, responder };
    if let Err(error) = dispatch(&invocation).await {
        tracing::error!("command /{} failed: {error:#}", command.data.name);
        invocation.responder.error(format!("Something went wrong: {error}")).await;
    }
}

/// A submitted form: a connection of /settings
pub async fn run_form(app: &Arc<App>, ctx: &Context, modal: &ModalInteraction) {
    let responder = Responder::new(&ctx.http, modal.id, &modal.token);
    if modal.data.custom_id.starts_with(connections::FORM_PREFIX) {
        settings::save_form(app, &responder, modal).await;
    }
}

/// A button or menu: "Download" on a track, or one that changes a setting
pub async fn run_component(app: &Arc<App>, ctx: &Context, component: &ComponentInteraction) {
    let responder = Responder::new(&ctx.http, component.id, &component.token);
    let id = component.data.custom_id.as_str();
    if let Some(download_id) = id.strip_prefix("dl:") {
        return download_button(app, ctx, component, &responder, download_id).await;
    }
    if id.starts_with(settings::ID_PREFIX) {
        return settings::change(app, &responder, component).await;
    }
    if id.starts_with(queue_view::PAGE_PREFIX) {
        let Some(guild) = component.guild_id else { return responder.error(GUILD_ONLY_MESSAGE).await };
        queue_view::turn_page(app, guild, &responder, id).await;
    }
}

async fn download_button(
    app: &Arc<App>,
    ctx: &Context,
    component: &ComponentInteraction,
    responder: &Responder<'_>,
    download_id: &str,
) {
    let Some(guild) = component.guild_id else {
        return responder.error(GUILD_ONLY_MESSAGE).await;
    };
    let destination = Destination { guild, upload_limit: upload_limit(ctx, guild), requester: component.user.id };
    responder.defer().await;
    match control::track_of_download_id(app, guild, download_id).await {
        Ok(Some(track)) => crate::download::send_track_file(app, responder, &track, destination).await,
        Ok(None) => responder.error("This track is no longer available.").await,
        Err(error) => {
            tracing::error!("finding the track to download failed: {error:#}");
            responder.error(format!("Finding the track failed: {error}")).await;
        }
    }
}

fn upload_limit(ctx: &Context, guild: GuildId) -> u64 {
    use serenity::all::PremiumTier;
    let tier = ctx.cache.guild(guild).map(|guild| guild.premium_tier);
    match tier {
        Some(PremiumTier::Tier2) => 50 * 1024 * 1024,
        Some(PremiumTier::Tier3) => 100 * 1024 * 1024,
        _ => BASE_UPLOAD_LIMIT,
    }
}
