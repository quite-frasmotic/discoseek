//! /jammer: toggles the speech jammer on a user in the bot's voice channel.

use serenity::all::{ResolvedValue, User, UserId};

use super::Invocation;
use crate::jammer::Toggled;
use crate::ui::Reply;

pub async fn jammer(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    if !invocation.require_voice().await {
        return Ok(());
    }
    let Some((target, name)) = invocation.user_option("user") else {
        return invocation.refuse("Choose a user to jam.").await;
    };
    if target.bot() {
        return invocation.refuse("Bots cannot be jammed.").await;
    }
    let jammers = &invocation.app.jammers;
    if !jammers.is_jamming(invocation.guild, target.id) && !invocation.is_in_bot_channel(target.id).await {
        return invocation.refuse(format!("**{name}** is not in my voice channel.")).await;
    }
    let Some(call) = invocation.app.songbird.get(invocation.guild) else { return Ok(()) };
    let toggled = jammers.toggle(invocation.guild, target.id, &mut *call.lock().await);
    let reply = match toggled {
        Toggled::On => Reply::new(format!("Speech jammer on for {name}"))
            .description("Their voice is played back to them as they speak. Use /jammer on them again to stop."),
        Toggled::Off => Reply::new(format!("Speech jammer off for {name}")),
    };
    invocation.responder.send(Reply { ephemeral: true, ..reply }).await;
    Ok(())
}

impl Invocation<'_> {
    /// A user option, with their name in the server
    fn user_option(&self, name: &str) -> Option<(&User, String)> {
        let option = self.command.data.options().into_iter().find(|option| option.name == name)?;
        let ResolvedValue::User(user, member) = option.value else { return None };
        let nick = member.and_then(|member| member.nick.as_ref()).map(ToString::to_string);
        Some((user, nick.unwrap_or_else(|| user.display_name().to_owned())))
    }

    async fn is_in_bot_channel(&self, user: UserId) -> bool {
        let Some(channel) = self.app.voice_channel(self.guild).await else { return false };
        let guild = self.ctx.cache.guild(self.guild);
        guild.is_some_and(|guild| guild.voice_states.get(&user).is_some_and(|state| state.channel_id == Some(channel)))
    }
}
