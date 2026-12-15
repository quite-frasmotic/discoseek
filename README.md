# Discoseek

A self-hosted Discord music bot. It plays from a Subsonic library (such as Navidrome) and falls back
to Soulseek and YouTube through a [sockseek](https://github.com/fiso64/sockseek) daemon.

- Full library playback, falls back to Soulseek or YouTube when a song isn't found there
- Spotify and YouTube links, including playlists and albums (up to 100 songs from Spotify)
- Proper loudness normalisation: one fixed volume per song, measured ahead of time, to -18 LUFS
  (the ReplayGain reference)
- Downloads from Discord, with large files sent to Litterbox or a self-hosted Zipline instance
- Autoplay of random or similar songs when the queue ends
- Per-server settings in `/settings`, with secrets encrypted at rest

## Commands

| Command | Description |
|---------|-------------|
| `/play <query>` | Queue a song, an album (add "album" to the query) or a Spotify/YouTube link |
| `/next <query>` | Queue a song to play next |
| `/playlist <name> [shuffle]` | Queue a library playlist |
| `/disco <artist>` | Queue an artist's discography from the library |
| `/nowplaying`, `/queue`, `/history` | Show the current song, the queue, or recent songs |
| `/skip`, `/pause`, `/resume`, `/replay` | Control the current song |
| `/move <from to>`, `/remove <positions>` | Edit the queue |
| `/shuffle`, `/clear` | Shuffle or empty the queue |
| `/autoplay <mode>` | Play nothing, random or similar songs when the queue ends |
| `/download` | Download the current song |
| `/wrong` | Replace a wrong Soulseek file with another user's |
| `/join`, `/stop` | Join or leave the voice channel (the queue is kept for 2 minutes) |
| `/jammer <user>` | Toggle a speech jammer on a user |
| `/settings` | Server settings (needs Manage Server) |

## Setup

1. Create an application in the [Discord Developer Portal](https://discord.com/developers/applications) and copy
   its bot token. Optionally enable **Server Members Intent**.
2. Copy `compose.yaml` and `data.env.example` into a folder and rename the latter to `.env`.
3. Set `DISCORD_BOT_TOKEN` and `DOCKER_DATA_DIR` in `.env`.
4. Run `docker compose up -d` and open the invite link from the logs.
5. Run `/settings` in your server to connect a Subsonic library and a file host.

The bot needs a library, sockseek, or both.

### Sockseek (optional)

Uncomment the `sockseek` service in `compose.yaml` and set `SLSK_USER`, `SLSK_PASS`, `PUID`, `PGID` and
`SOCKSEEK_URL="http://sockseek:5030"` in `.env`. Requires sockseek 4.0.0-beta.9 or later.

The example service runs with `--no-auth`. Don't expose port 5030 outside the Compose network, or remove
`--no-auth` and set `SOCKSEEK_API_KEY` to a key from `sockseek auth keys create discoseek`.

## Configuration

Read from the environment or `data.env`.

| Variable | Default | Description |
|----------|---------|-------------|
| `DISCORD_BOT_TOKEN` | | Required |
| `DISCORD_UPLOAD_LIMIT_MB` | `20` | Larger downloads go to the file host |
| `ENCRYPTION_KEY` | generated | 64 hex characters, e.g. from `openssl rand -hex 32` |
| `SOCKSEEK_URL` | | Sockseek daemon; enables Soulseek, YouTube and Spotify |
| `SOCKSEEK_API_KEY` | | Daemon API key |
| `SOCKSEEK_REMOTE_DIR` | `/data/discoseek` | Download folder as the daemon sees it |
| `SOCKSEEK_LOCAL_DIR` | `/sockseek` | Download folder as the bot sees it |
| `SOCKSEEK_FAST_SEARCH` | `1` | Take the first good result instead of waiting for all |
| `SOCKSEEK_STREAM` | `0` | Experimental: play songs while they download |
| `SOCKSEEK_SONG_TIMEOUT_S` | `60` | Time limit for one song, doubled when it waits in the queue |
| `SOCKSEEK_CACHE_MAX_MB` | `500` | Song cache size |
| `PLAYLIST_MAX_SONGS` | `100` | Limit of songs taken from one playlist or album link |
| `PLAYLIST_IDLE_TIMEOUT_S` | `300` | Give up on a playlist after this long without a new song |
| `ALWAYS_NORMALISED` | `1` | `0` uses ReplayGain tags only |

## Data

Stored in `data/` (`/data` in the container): queues and settings, the encryption key (`secret.key`), library
loudness measurements, and the song cache (`cache/`).

## Building

Requires Rust 1.95+, CMake, a C/C++ compiler and FFmpeg.

```sh
cargo build --release
cp data.env.example data.env
./target/release/discoseek
```

## License

[GPL-3.0](LICENSE). Originally a fork of [Discodrome](https://github.com/7eventy7/discodrome), which itself is a fork of
[Submeister](https://github.com/Gimzie/submeister).
