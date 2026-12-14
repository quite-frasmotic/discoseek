<div align="center">

# <img src="resources/discoseek.png" width="32" height="32" alt=""> Discoseek

**A self-hosted Discord music bot for your own library, Soulseek and more.**

[![License](https://img.shields.io/github/license/quite-frasmotic/discoseek.svg)](LICENSE)
[![Issues](https://img.shields.io/github/issues/quite-frasmotic/discoseek.svg)](https://github.com/quite-frasmotic/discoseek/issues)

</div>

Discoseek plays music in Discord voice channels. It plays songs from your Subsonic library (Navidrome, Gonic,
Airsonic and others). When a song isn't there, it gets it from Soulseek or YouTube through a
[sockseek](https://github.com/fiso64/sockseek) daemon. It's written in Rust and runs as a single Docker container.

## Features

- **Your library first.** `/play` searches the server's Subsonic library and only goes elsewhere when the song
  isn't in it. Albums, playlists and whole discographies can be queued in one command.
- **Soulseek and YouTube fallback.** Searches are matched against Deezer first, so the bot only downloads
  files with the right title and length. Spotify and YouTube links work too, including playlists and albums.
- **Even loudness.** Every song is measured once (EBU R128) and played at the same loudness, without clipping.
- **Downloads.** Any track can be downloaded from Discord. Files that are too large for Discord are uploaded to
  Zipline or Litterbox.
- **Per-server settings.** Each server picks its own music library, file host, default autoplay mode and more
  in `/settings`. Passwords and tokens are stored encrypted.
- **Autoplay.** When the queue runs out, the bot keeps playing similar songs or random ones from the library.
- **Speech jammer.** `/jammer` plays a user's voice back to them with a short delay.

## Commands

| Command | What it does |
|---------|--------------|
| `/play <query>` | Queue a song, a whole album (add "album" to the query) or a Spotify/YouTube link |
| `/next <query>` | Queue a song to play next |
| `/disco <artist>` | Queue an artist's discography from the library |
| `/playlist <name>` | Queue a library playlist |
| `/nowplaying` | Show the current song, its progress and its audio format |
| `/queue` | Show the queue |
| `/history` | Show the last 10 songs, each with a download button |
| `/skip`, `/pause`, `/resume`, `/replay` | Control the current song |
| `/move <from to>` | Move a song in the queue: `5 2` or `52` moves song 5 to position 2 |
| `/remove <positions>` | Remove songs from the queue: `3` or `1-3` |
| `/shuffle`, `/clear` | Shuffle or empty the queue |
| `/autoplay <mode>` | What plays when the queue runs out: nothing, random songs or similar songs |
| `/download` | Download the current song's audio file |
| `/wrong` | The Soulseek file is the wrong song: get another one from someone else |
| `/join` | Join your voice channel |
| `/stop` | Stop and leave. The queue is kept for 2 minutes in case you call the bot back |
| `/jammer <user>` | Toggle the speech jammer on a user (needs Mute Members) |
| `/settings` | This server's settings (needs Manage Server) |

## Getting started

### 1. Create the Discord bot

1. In the [Discord Developer Portal](https://discord.com/developers/applications), create an application.
2. On the **Bot** page, reset the token and copy it.
3. Optionally, turn on **Server Members Intent** on the same page. The bot's status, "Listening to
   *someone*", then picks from all members of its servers instead of only those it has seen in voice channels.

### 2. Run it with Docker Compose

Copy `compose.yaml` and `data.env.example` from this repository into a folder, and rename `data.env.example` to
`.env`. In `.env`:

- set `DISCORD_BOT_TOKEN`
- set `DOCKER_DATA_DIR`, the folder on the host where the bot keeps its data

Then start the bot:

```sh
docker compose up -d
```

On start, the bot registers its slash commands and logs an invite link. Open the link to add the bot to your
server.

### 3. Set up your server

Run `/settings` in your server to:

- connect your **music library**: the Subsonic server's URL, username and password
- pick a **file host** for downloads that are too large for Discord: Litterbox needs no account, Zipline needs
  your own instance and its API token
- choose the default autoplay mode, show the current song as the voice channel's status, and list users who
  can't be jammed

Both the library and Soulseek are optional, but the bot needs at least one of them to find music.

### 4. Optional: Soulseek and YouTube

The bot gets songs that aren't in the library from a [sockseek](https://github.com/fiso64/sockseek) daemon
(4.0.0-beta.9 or later). `compose.yaml` has a commented-out `sockseek` service you can turn on. It needs these
values in `.env` (commented out in the example):

- `SLSK_USER` and `SLSK_PASS`: the Soulseek login
- `PUID` and `PGID`: the user and group that own the files
- `SOCKSEEK_URL="http://sockseek:5030"`

The daemon downloads into `${DOCKER_DATA_DIR}/sockseek/discoseek`, and the bot reads that folder as `/sockseek`.
With the paths in `compose.yaml`, the defaults of `SOCKSEEK_OUTPUT_DIR` and `SOCKSEEK_OUTPUT_MOUNT` already
match.

> [!WARNING]
> The example service runs the daemon with `--no-auth`. Don't publish its port 5030 outside the Compose network.
> Otherwise, remove `--no-auth`, create a key with `sockseek auth keys create discoseek` and set it as
> `SOCKSEEK_API_KEY`.

## Configuration

The bot reads its environment, or a `data.env` file in its working folder. Everything per server is set in
`/settings` instead.

### General

| Variable | Description | Default |
|----------|-------------|---------|
| `DISCORD_BOT_TOKEN` | The bot's token (required) | |
| `DISCORD_TEST_GUILD` | A server ID to also register the commands in. They update there at once, but appear twice | |
| `BOT_SEARCH_SUGGESTION_COUNT` | Suggestions shown while typing a query | `5` |
| `ENCRYPTION_KEY` | Key for the passwords and tokens set in `/settings`: 64 hex characters, e.g. from `openssl rand -hex 32` | generated |
| `RUST_LOG` | Log filter | `info,serenity=warn,songbird=warn,…` |

If `ENCRYPTION_KEY` isn't set, a key is generated in `data/secret.key`. Setting it keeps the key out of the
data folder, so a copy of that folder alone doesn't reveal any passwords. If the key changes, passwords and tokens
have to be entered again.

### Soulseek, YouTube and Spotify

| Variable | Description | Default |
|----------|-------------|---------|
| `SOCKSEEK_URL` | The sockseek daemon. Setting it turns these features on | |
| `SOCKSEEK_API_KEY` | The daemon's API key. Not needed with `--no-auth` | |
| `SOCKSEEK_OUTPUT_DIR` | The shared download folder, as the daemon sees it | `/data/discoseek` |
| `SOCKSEEK_OUTPUT_MOUNT` | The same folder, as the bot sees it | `/sockseek` |
| `SOCKSEEK_FAST_SEARCH` | `1` downloads the first good result instead of waiting for all of them | `1` |
| `SOCKSEEK_STREAM` | Experimental: `1` starts playing a Soulseek song while it downloads | `0` |
| `SOCKSEEK_POLL_S` | How often a download is checked, in seconds | `0.5` |
| `SOCKSEEK_SONG_TIMEOUT_S` | Time limit for getting one song, in seconds | `150` |
| `SOCKSEEK_CACHE_DIR` | Where downloaded songs are cached | `data/cache/songs` |
| `SOCKSEEK_CACHE_MAX_MB` | Size limit of the cache | `500` |
| `PLAYLIST_MAX_SONGS` | The most songs added from one playlist or album link | `100` |
| `PLAYLIST_IDLE_TIMEOUT_S` | A playlist is given up when no song finishes for this many seconds | `300` |
| `ARTWORK_TIMEOUT_S` | Time limit for finding a downloaded song's cover online, in seconds | `3` |
| `DEEZER_API` | The API used to identify songs and find covers | `https://api.deezer.com` |
| `SPOTIFY_API` | `1` reads Spotify links from Spotify's public pages: no account needed, at most 100 songs per playlist. `0` passes the links to sockseek, which needs Spotify credentials | `1` |
| `SPOTIFY_API_CONCURRENCY` | Songs of a Spotify playlist searched at the same time | `3` |

A search is first looked up on Deezer. When the search names one song exactly, only Soulseek files with that
song's title and a length within 5 seconds are downloaded. If none match, or Deezer doesn't know the song, the
search runs exactly as typed.

### Audio and downloads

| Variable | Description | Default |
|----------|-------------|---------|
| `NORMALIZE_AUDIO` | `1` evens out loudness (EBU R128). `0` uses only ReplayGain tags | `1` |
| `LOUDNORM_I` | Target loudness, in LUFS | `-16` |
| `LOUDNORM_TP` | True peak limit, in dBTP | `-1` |
| `LOUDNORM_LRA` | Loudness range kept while a song is normalised on the fly | `20` |
| `DOWNLOAD_MAX_MB` | Larger downloads go to the file host instead of Discord | `20` |

Each song is measured the first time it plays and normalised on the fly until then. Library measurements are
saved in `data/library_loudness.json`. A song is only made louder as far as its peaks allow.

## Data

The bot keeps everything it needs between restarts in `data/` (the `/data` volume in the container):

- `guild_state.json`: queues and server settings, with passwords and tokens encrypted
- `secret.key`: the generated encryption key, when `ENCRYPTION_KEY` isn't set
- `library_loudness.json`: loudness measurements of library songs
- `cache/songs/`: songs downloaded through sockseek, up to `SOCKSEEK_CACHE_MAX_MB`

## Building from source

You'll need:

- Rust 1.95 or later
- CMake and a C/C++ compiler
- FFmpeg (`ffmpeg` and `ffprobe` on your `PATH`)

```sh
cargo build --release
cp data.env.example data.env   # then fill it in
./target/release/discoseek
```

## License

[GPL-3.0](LICENSE).

Discoseek started as a fork of [Discodrome](https://github.com/7eventy7/discodrome) by 7eventy7, itself a fork of
[Submeister](https://github.com/Gimzie/submeister) by Gimzie. It has since been rewritten in Rust.
