//! /jammer: toggles the speech jammer on a user in the bot's voice channel.

use serenity::all::{ResolvedValue, User};

use super::Invocation;
use crate::jammer::Toggled;
use crate::ui::Reply;

/// Toggles the jammer on a user; the bot joins their voice channel when it is in none
pub async fn jammer(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let Some((target, name)) = invocation.user_option("user") else {
        return invocation.refuse("Choose a user to jam.").await;
    };
    if target.bot() {
        return invocation.refuse("Bots cannot be jammed.").await;
    }
    let jammers = &invocation.app.jammers;
    if !jammers.is_jamming(invocation.guild, target.id) {
        if invocation.player().settings().jammer_blacklist.contains(&target.id) {
            return invocation.refuse(format!("**{name}** is on this server's jammer blacklist.")).await;
        }
        let Some(channel) = invocation.voice_channel_of(target.id) else {
            return invocation.refuse(format!("**{name}** is not in a voice channel.")).await;
        };
        invocation.responder.defer_privately().await;
        if !invocation.connect_to(channel).await {
            return Ok(());
        }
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
}
