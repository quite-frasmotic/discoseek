//! The bot's status: "Listening to <someone>", a random member of the servers it is in, changed every
//! 30 minutes.

use std::collections::HashMap;
use std::time::Duration;

use rand::seq::IteratorRandom;
use serenity::all::{ActivityData, Context, GuildId, User, UserId};
use serenity::nonmax::NonMaxU16;

const CHANGE_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Discord lists at most this many members per request
const MEMBERS_PER_REQUEST: u16 = 1000;

/// Changes the status now and every 30 minutes
pub async fn rotate(ctx: Context) {
    let mut interval = tokio::time::interval(CHANGE_INTERVAL);
    loop {
        interval.tick().await;
        if let Some(user) = random_member(&ctx).await {
            ctx.set_activity(Some(ActivityData::custom(format!("Listening to {}", user.display_name()))));
        }
    }
}

async fn random_member(ctx: &Context) -> Option<User> {
    let mut members = HashMap::new();
    for guild in ctx.cache.guilds() {
        for user in guild_members(ctx, guild).await {
            members.insert(user.id, user);
        }
    }
    members.into_values().filter(|user| !user.bot()).choose(&mut rand::rng())
}

/// The members of a guild; without the Server Members Intent only those the bot saw in voice channels
async fn guild_members(ctx: &Context, guild: GuildId) -> Vec<User> {
    let limit = NonMaxU16::new(MEMBERS_PER_REQUEST);
    match guild.members(&ctx.http, limit, None).await {
        Ok(members) => members.into_iter().map(|member| member.user).collect(),
        Err(error) => {
            tracing::debug!("listing the members of {guild} failed (is the Server Members Intent on?): {error}");
            voice_members(ctx, guild)
        }
    }
}

fn voice_members(ctx: &Context, guild: GuildId) -> Vec<User> {
    let Some(guild) = ctx.cache.guild(guild) else { return Vec::new() };
    let in_voice: Vec<UserId> = guild.voice_states.iter().map(|state| state.user_id).collect();
    in_voice.iter().filter_map(|user| guild.members.get(user)).map(|member| member.user.clone()).collect()
}
