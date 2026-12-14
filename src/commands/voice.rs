//! Joining voice channels, and leaving when nobody else is there.

use std::sync::Arc;
use std::time::Duration;

use serenity::all::{ChannelId, Context, GuildId, Permissions, UserId};

use super::Invocation;
use crate::app::App;
use crate::player::Player;
use crate::ui::Reply;

const ALONE_DISCONNECT_DELAY: Duration = Duration::from_secs(10);

impl Invocation<'_> {
    /// Defers the answer (fetching a song can take over a minute) and joins the user's voice channel.
    /// Returns the guild's player, or `None` after telling the user why not.
    pub async fn join_for_playback(&self) -> Option<Arc<Player>> {
        let Some(channel) = self.voice_channel_of(self.command.user.id) else {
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
            player.keep_queue();
            player.use_default_autoplay();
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

    /// Connects to `channel` unless the bot is there already. The bot only moves from another channel when
    /// nothing plays there. False after telling the user why not.
    pub async fn connect_to(&self, channel: ChannelId) -> bool {
        let player = self.player_for_playback();
        match self.app.voice_channel(self.guild).await {
            Some(current) if current == channel => true,
            Some(_) if player.current().is_some() => {
                self.responder.error("I'm playing music in another voice channel.").await;
                false
            }
            _ if self.join(channel).await => {
                player.forget_track();
                player.keep_queue();
                player.use_default_autoplay();
                true
            }
            _ => false,
        }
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

    /// The voice channel a member of the guild is in
    pub fn voice_channel_of(&self, user: UserId) -> Option<ChannelId> {
        let guild = self.ctx.cache.guild(self.guild)?;
        guild.voice_states.get(&user)?.channel_id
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

/// /join: joins the user's voice channel; it only plays a queue kept after /stop
pub async fn join(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some(channel) = invocation.voice_channel_of(invocation.command.user.id) else {
        return invocation.refuse("You are not connected to a voice channel.").await;
    };
    invocation.responder.defer().await;
    if invocation.connect_to(channel).await {
        invocation.responder.send(Reply::new("Joined the voice channel").description(format!("<#{channel}>"))).await;
        let player = invocation.player();
        if !player.queue().is_empty() {
            player.play_next(invocation.app).await;
        }
    }
    Ok(())
}

/// /stop: stops the track and leaves; the queue is kept for a while in case the bot is called back
pub async fn stop(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if !invocation.require_voice().await {
        return Ok(());
    }
    let player = invocation.player();
    player.stop_and_keep();
    leave(invocation.app, invocation.guild).await;
    player.clear_later(invocation.app);
    let reply = Reply::new(format!("Stopped by {}", invocation.user_name()))
        .description("The queue is kept for 2 minutes: bring me back with /join or /play to continue it.");
    invocation.responder.send(reply).await;
    Ok(())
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
    app.players.get(guild).reset();
    leave(&app, guild).await;
    tracing::info!("disconnected and cleared the queue as nobody else is in the voice channel");
}

/// Leaves the voice channel, emptying its status and stopping the jammer
async fn leave(app: &App, guild: GuildId) {
    app.players.get(guild).show_track_in_voice_status(app).await;
    app.jammers.stop(guild);
    if let Err(error) = app.songbird.remove(guild).await {
        tracing::error!("leaving the voice channel failed: {error}");
    }
}

async fn is_alone(app: &App, ctx: &Context, guild: GuildId) -> bool {
    let Some(channel) = app.voice_channel(guild).await else { return false };
    listeners(ctx, guild, channel, ctx.cache.current_user().id) == 0
}

fn listeners(ctx: &Context, guild: GuildId, channel: ChannelId, bot: UserId) -> usize {
    let Some(guild) = ctx.cache.guild(guild) else { return 0 };
    guild.voice_states.iter().filter(|state| state.channel_id == Some(channel) && state.user_id != bot).count()
}
