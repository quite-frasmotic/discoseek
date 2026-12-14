//! Joining the voice channel of the user, and leaving when nobody else is there.

use std::sync::Arc;
use std::time::Duration;

use serenity::all::{ChannelId, Context, GuildId, Permissions, UserId};

use super::Invocation;
use crate::app::App;
use crate::player::Player;

const ALONE_DISCONNECT_DELAY: Duration = Duration::from_secs(10);

impl Invocation<'_> {
    /// Defers the answer (fetching a song can take over a minute) and joins the user's voice channel.
    /// Returns the guild's player, or `None` after telling the user why not.
    pub async fn join_for_playback(&self) -> Option<Arc<Player>> {
        let Some(channel) = self.user_voice_channel() else {
            self.responder.error("You are not connected to a voice channel.").await;
            return None;
        };
        self.responder.defer().await;
        let player = self.player_for_playback();
        if self.app.voice_channel(self.guild).await.is_none() {
            if !self.join(channel).await {
                return None;
            }
            player.forget_track();
        }
        Some(player)
    }

    /// True when the bot is in a voice channel; otherwise tells the user
    pub async fn require_voice(&self) -> bool {
        let connected = self.app.voice_channel(self.guild).await.is_some();
        if !connected {
            self.responder.error("Not currently connected to a voice channel.").await;
        }
        connected
    }

    async fn join(&self, channel: ChannelId) -> bool {
        if !self.can_join(channel) {
            self.responder.error("I don't have permission to join or speak in your voice channel.").await;
            return false;
        }
        match self.app.songbird.join(self.guild, channel).await {
            Ok(call) => {
                self.app.jammers.listen(self.guild, &mut *call.lock().await);
                true
            }
            Err(error) => {
                tracing::error!("joining the voice channel failed: {error}");
                let _ = self.app.songbird.remove(self.guild).await;
                self.responder.error(format!("Error connecting to voice channel: {error}")).await;
                false
            }
        }
    }

    fn user_voice_channel(&self) -> Option<ChannelId> {
        let guild = self.ctx.cache.guild(self.guild)?;
        guild.voice_states.get(&self.command.user.id)?.channel_id
    }

    /// Whether the bot may connect and speak in the channel (true when the cache cannot tell)
    fn can_join(&self, channel: ChannelId) -> bool {
        let bot = self.ctx.cache.current_user().id;
        let Some(guild) = self.ctx.cache.guild(self.guild) else { return true };
        let (Some(channel), Some(member)) = (guild.viewable_channels.get(&channel), guild.members.get(&bot)) else {
            return true;
        };
        guild.user_permissions_in(channel, member).contains(Permissions::CONNECT | Permissions::SPEAK)
    }
}

/// Leaves the voice channel, and clears the queue, when the bot has been alone there for a while
pub async fn leave_when_alone(app: Arc<App>, ctx: Context, guild: GuildId) {
    if !is_alone(&app, &ctx, guild).await {
        return;
    }
    tokio::time::sleep(ALONE_DISCONNECT_DELAY).await;
    if !is_alone(&app, &ctx, guild).await {
        return;
    }
    let player = app.players.get(guild);
    player.reset();
    player.show_track_in_voice_status(&app).await;
    if let Some(call) = app.songbird.get(guild) {
        app.jammers.stop(guild, &mut *call.lock().await);
    }
    if let Err(error) = app.songbird.remove(guild).await {
        tracing::error!("leaving the voice channel failed: {error}");
    }
    tracing::info!("disconnected and cleared the queue as nobody else is in the voice channel");
}

async fn is_alone(app: &App, ctx: &Context, guild: GuildId) -> bool {
    let Some(channel) = app.voice_channel(guild).await else { return false };
    listeners(ctx, guild, channel, ctx.cache.current_user().id) == 0
}

fn listeners(ctx: &Context, guild: GuildId, channel: ChannelId, bot: UserId) -> usize {
    let Some(guild) = ctx.cache.guild(guild) else { return 0 };
    guild.voice_states.iter().filter(|state| state.channel_id == Some(channel) && state.user_id != bot).count()
}
