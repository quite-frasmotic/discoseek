//! Discord events: registering the commands, running them, and leaving empty voice channels.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serenity::all::{ApplicationId, Command, Context, EventHandler, FullEvent, Interaction, Permissions, VoiceState};

use crate::app::App;
use crate::commands;

/// What the bot does in a guild: post player notifications, play audio in voice channels and show the track
/// in the voice channel's status
const INVITE_PERMISSIONS: Permissions = Permissions::VIEW_CHANNEL
    .union(Permissions::SEND_MESSAGES)
    .union(Permissions::EMBED_LINKS)
    .union(Permissions::CONNECT)
    .union(Permissions::SPEAK)
    .union(Permissions::SET_VOICE_CHANNEL_STATUS);

#[derive(Default)]
pub struct Handler {
    commands_registered: AtomicBool,
    presence_started: AtomicBool,
}

#[serenity::async_trait]
impl EventHandler for Handler {
    async fn dispatch(&self, ctx: &Context, event: &FullEvent) {
        let app = ctx.data::<App>();
        match event {
            FullEvent::Ready { data_about_bot, .. } => {
                tracing::info!("logged in as {} in {} guilds", data_about_bot.user.name, data_about_bot.guilds.len());
                tracing::info!("invite link: {}", invite_link(data_about_bot.application.id));
                self.register_commands(&app, ctx).await;
                self.start_presence(ctx);
            }
            FullEvent::InteractionCreate { interaction, .. } => handle_interaction(&app, ctx, interaction).await,
            FullEvent::VoiceStateUpdate { new, .. } => watch_voice_channel(app, ctx, new),
            _ => {}
        }
    }
}

impl Handler {
    /// Starts changing the bot's status once per start (Ready comes again after reconnects)
    fn start_presence(&self, ctx: &Context) {
        if !self.presence_started.swap(true, Ordering::Relaxed) {
            tokio::spawn(crate::presence::rotate(ctx.clone()));
        }
    }

    /// Registers the commands once per start: globally, and in the test guild where they update immediately
    async fn register_commands(&self, app: &App, ctx: &Context) {
        if self.commands_registered.swap(true, Ordering::Relaxed) {
            return;
        }
        let definitions = commands::definitions();
        if let Err(error) = Command::set_global_commands(&ctx.http, &definitions).await {
            tracing::error!("registering the commands failed: {error}");
        }
        let Some(test_guild) = app.config.discord.test_guild else { return };
        if let Err(error) = test_guild.set_commands(&ctx.http, &definitions).await {
            tracing::error!("registering the commands in the test guild failed: {error}");
        }
    }
}

/// The bot needs no privileged gateway intents, so the link's scopes and permissions are all it takes to add it
fn invite_link(application: ApplicationId) -> String {
    format!(
        "https://discord.com/oauth2/authorize?client_id={application}&scope=bot+applications.commands&permissions={}",
        INVITE_PERMISSIONS.bits()
    )
}

async fn handle_interaction(app: &Arc<App>, ctx: &Context, interaction: &Interaction) {
    match interaction {
        Interaction::Command(command) => commands::run(app, ctx, command).await,
        Interaction::Autocomplete(command) => commands::autocomplete(app, ctx, command).await,
        Interaction::Component(component) => commands::run_component(app, ctx, component).await,
        Interaction::Modal(modal) => commands::run_form(app, ctx, modal).await,
        _ => {}
    }
}

/// The bot leaves a voice channel where it stays alone
fn watch_voice_channel(app: Arc<App>, ctx: &Context, state: &VoiceState) {
    let Some(guild) = state.guild_id else { return };
    tokio::spawn(commands::leave_when_alone(app, ctx.clone(), guild));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_link_asks_for_commands_and_voice_permissions() {
        let link = invite_link(ApplicationId::new(123));
        let expected = "client_id=123&scope=bot+applications.commands&permissions=281474979875840";
        assert_eq!(link, format!("https://discord.com/oauth2/authorize?{expected}"));
    }
}
