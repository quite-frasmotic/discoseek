//! What Discord shows of the slash commands.

use serenity::all::{CommandOptionType, CreateCommand, CreateCommandOption, Permissions};

const PLAY_QUERY: &str =
    "A search query, or a Spotify/YouTube link; add \"album\" or \"full album\" to queue a whole album";

pub fn definitions() -> Vec<CreateCommand<'static>> {
    vec![
        command("play", "Plays a track, a whole album (say \"album\" in the query) or a Spotify/YouTube link")
            .add_option(text_option("query", PLAY_QUERY)),
        command("next", "Searches for a track and places it next in the queue").add_option(text_option(
            "query",
            "A search query, or a Spotify/YouTube link (a playlist link gives its first song)",
        )),
        command("disco", "Plays the artist's entire discography")
            .add_option(text_option("artist", "The artist to play")),
        command("playlist", "Plays a playlist from the library")
            .add_option(text_option("query", "The name of a library playlist")),
        command("join", "Join your voice channel"),
        command("stop", "Stop the current track and leave; the queue is kept for 2 minutes"),
        command("replay", "Start the current track again from the beginning"),
        command("pause", "Pause the current track"),
        command("resume", "Resume the paused track"),
        command("skip", "Skip the current track"),
        command("download", "Download the audio file of the current track"),
        command("nowplaying", "Show the current track and its details"),
        command("queue", "View the current queue"),
        command("history", "View recently played tracks, with download buttons"),
        command("move", "Move a track in the queue").add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "positions",
                "From and to, such as \"5 2\" or \"52\" to move track 5 to position 2",
            )
            .required(true),
        ),
        command("remove", "Remove tracks from the queue").add_option(
            CreateCommandOption::new(CommandOptionType::String, "positions", "A position, such as \"3\", or \"1-3\"")
                .required(true),
        ),
        command("clear", "Clear the current queue"),
        command("shuffle", "Shuffles the current queue"),
        command("autoplay", "Toggles autoplay").add_option(
            CreateCommandOption::new(
                CommandOptionType::String,
                "mode",
                "Determines the method to use when autoplaying",
            )
            .required(true)
            .add_string_choice("None", "none")
            .add_string_choice("Random", "random")
            .add_string_choice("Similar", "similar"),
        ),
        command("wrong", "The current Soulseek song is the wrong version: play another one"),
        command("settings", "Change the bot's settings for this server")
            .default_member_permissions(Permissions::MANAGE_GUILD),
        command("jammer", "Toggles speech jammer on a user")
            .add_option(CreateCommandOption::new(CommandOptionType::User, "user", "The user to jam").required(true))
            .default_member_permissions(Permissions::MUTE_MEMBERS),
    ]
}

fn command(name: &'static str, description: &'static str) -> CreateCommand<'static> {
    CreateCommand::new(name).description(description)
}

/// A required text with suggestions
fn text_option(name: &'static str, description: &'static str) -> CreateCommandOption<'static> {
    CreateCommandOption::new(CommandOptionType::String, name, description).required(true).set_autocomplete(true)
}
