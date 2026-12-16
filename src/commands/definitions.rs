//! The slash commands: what Discord shows of each, and what runs it.

use futures::future::BoxFuture;
use serenity::all::{CommandOptionType, CreateCommand, CreateCommandOption, Permissions};

use super::{Invocation, control, jammer, lyrics, play, queue, queue_view, settings, voice, wrong};

const PLAY_QUERY: &str =
    "A search query, or a Spotify/YouTube link; add \"album\" or \"full album\" to queue a whole album";

type Run = for<'a> fn(&'a Invocation<'a>) -> BoxFuture<'a, anyhow::Result<()>>;

struct Entry {
    name: &'static str,
    describe: fn(CreateCommand<'static>) -> CreateCommand<'static>,
    run: Run,
}

const COMMANDS: &[Entry] = &[
    Entry {
        name: "play",
        describe: |command| {
            command
                .description("Plays a track, a whole album (say \"album\" in the query) or a Spotify/YouTube link")
                .add_option(text_option("query", PLAY_QUERY))
        },
        run: |invocation| Box::pin(play::play(invocation)),
    },
    Entry {
        name: "next",
        describe: |command| {
            command.description("Searches for a track and places it next in the queue").add_option(text_option(
                "query",
                "A search query, or a Spotify/YouTube link (a playlist link gives its first song)",
            ))
        },
        run: |invocation| Box::pin(play::play_next(invocation)),
    },
    Entry {
        name: "disco",
        describe: |command| {
            command
                .description("Plays the artist's entire discography")
                .add_option(text_option("artist", "The artist to play"))
        },
        run: |invocation| Box::pin(play::discography(invocation)),
    },
    Entry {
        name: "playlist",
        describe: |command| {
            command
                .description("Plays a playlist from the library")
                .add_option(text_option("query", "The name of a library playlist"))
                .add_option(CreateCommandOption::new(
                    CommandOptionType::Boolean,
                    "shuffle",
                    "Add the songs in random order (default: the server's \"Shuffle playlists\" setting)",
                ))
        },
        run: |invocation| Box::pin(play::playlist(invocation)),
    },
    Entry {
        name: "join",
        describe: |command| command.description("Join your voice channel"),
        run: |invocation| Box::pin(voice::join(invocation)),
    },
    Entry {
        name: "stop",
        describe: |command| command.description("Stop the current track and leave; the queue is kept for 2 minutes"),
        run: |invocation| Box::pin(voice::stop(invocation)),
    },
    Entry {
        name: "replay",
        describe: |command| command.description("Start the current track again from the beginning"),
        run: |invocation| Box::pin(control::replay(invocation)),
    },
    Entry {
        name: "pause",
        describe: |command| command.description("Pause the current track"),
        run: |invocation| Box::pin(control::pause(invocation)),
    },
    Entry {
        name: "resume",
        describe: |command| command.description("Resume the paused track"),
        run: |invocation| Box::pin(control::resume(invocation)),
    },
    Entry {
        name: "skip",
        describe: |command| command.description("Skip the current track"),
        run: |invocation| Box::pin(control::skip(invocation)),
    },
    Entry {
        name: "download",
        describe: |command| command.description("Download the audio file of the current track"),
        run: |invocation| Box::pin(control::download(invocation)),
    },
    Entry {
        name: "nowplaying",
        describe: |command| command.description("Show the current track and its details"),
        run: |invocation| Box::pin(control::now_playing(invocation)),
    },
    Entry {
        name: "lyrics",
        describe: |command| command.description("Show the lyrics of the current track live, as they are sung"),
        run: |invocation| Box::pin(lyrics::lyrics(invocation)),
    },
    Entry {
        name: "queue",
        describe: |command| command.description("View the current queue"),
        run: |invocation| Box::pin(queue_view::show_queue(invocation)),
    },
    Entry {
        name: "history",
        describe: |command| command.description("View recently played tracks, with download buttons"),
        run: |invocation| Box::pin(queue::history(invocation)),
    },
    Entry {
        name: "move",
        describe: |command| {
            command.description("Move a track in the queue").add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "positions",
                    "From and to, such as \"5 2\" or \"52\" to move track 5 to position 2",
                )
                .required(true),
            )
        },
        run: |invocation| Box::pin(queue::move_track(invocation)),
    },
    Entry {
        name: "remove",
        describe: |command| {
            command.description("Remove tracks from the queue").add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "positions",
                    "A position, such as \"3\", or \"1-3\"",
                )
                .required(true),
            )
        },
        run: |invocation| Box::pin(queue::remove(invocation)),
    },
    Entry {
        name: "clear",
        describe: |command| command.description("Clear the current queue"),
        run: |invocation| Box::pin(control::clear(invocation)),
    },
    Entry {
        name: "shuffle",
        describe: |command| command.description("Shuffles the current queue"),
        run: |invocation| Box::pin(control::shuffle(invocation)),
    },
    Entry {
        name: "autoplay",
        describe: |command| {
            command.description("Toggles autoplay").add_option(
                CreateCommandOption::new(
                    CommandOptionType::String,
                    "mode",
                    "Determines the method to use when autoplaying",
                )
                .required(true)
                .add_string_choice("None", "none")
                .add_string_choice("Random", "random")
                .add_string_choice("Similar", "similar"),
            )
        },
        run: |invocation| Box::pin(control::autoplay(invocation)),
    },
    Entry {
        name: "wrong",
        describe: |command| command.description("The current Soulseek song is the wrong version: play another one"),
        run: |invocation| Box::pin(wrong::wrong(invocation)),
    },
    Entry {
        name: "settings",
        describe: |command| {
            command
                .description("Change the bot's settings for this server")
                .default_member_permissions(Permissions::MANAGE_GUILD)
        },
        run: |invocation| Box::pin(settings::show(invocation)),
    },
    Entry {
        name: "jammer",
        describe: |command| {
            command
                .description("Toggles speech jammer on a user")
                .add_option(CreateCommandOption::new(CommandOptionType::User, "user", "The user to jam").required(true))
                .default_member_permissions(Permissions::MUTE_MEMBERS)
        },
        run: |invocation| Box::pin(jammer::jammer(invocation)),
    },
];

pub fn definitions() -> Vec<CreateCommand<'static>> {
    COMMANDS.iter().map(|entry| (entry.describe)(CreateCommand::new(entry.name))).collect()
}

pub async fn dispatch(invocation: &Invocation<'_>) -> anyhow::Result<()> {
    let name = invocation.command.data.name.as_str();
    let Some(entry) = COMMANDS.iter().find(|entry| entry.name == name) else {
        anyhow::bail!("unknown command /{name}");
    };
    (entry.run)(invocation).await
}

/// A required text with suggestions
fn text_option(name: &'static str, description: &'static str) -> CreateCommandOption<'static> {
    CreateCommandOption::new(CommandOptionType::String, name, description).required(true).set_autocomplete(true)
}
