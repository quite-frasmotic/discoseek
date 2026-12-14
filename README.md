<div align="center">
  
# <img src="resources/discoseek.png" width="32" height="32" alt="Discoseek Icon"> Discoseek

### Subsonic Compatible Discord Music Bot

[![GitHub issues](https://img.shields.io/github/issues/quite-frasmotic/discoseek.svg)](https://github.com/quite-frasmotic/discoseek/issues)
[![License](https://img.shields.io/github/license/quite-frasmotic/discoseek.svg)](https://github.com/quite-frasmotic/discoseek/blob/main/LICENSE)

A Discord music bot that seamlessly streams music from your personal music server directly to your voice channels. Works great with Navidrome and other Subsonic-compatible music servers.

</div>

---

## Commands

### Slash Commands

| Command | Description |
|---------|-------------|
| `/play` | Place a track at the end of the queue and start playing; the library is searched first, then Soulseek/YouTube. Add "album" or "full album" to the query to queue a whole album (library first, then Soulseek). Also takes a Spotify or YouTube link; a playlist or album link adds up to 100 songs as they finish downloading |
| `/next` | Place a track next in the queue and start playing (also takes a Spotify or YouTube link) |
| `/disco` | Play an artist's entire discography |
| `/queue` | View the current queue |
| `/history` | View the last 10 played tracks, with a download button for each |
| `/move` | Move a track in the queue: `5 2` (or `52`) moves track 5 to position 2 |
| `/remove` | Remove a track from the queue by position, or several: `1-3` |
| `/replay` | Start the current track again from the beginning |
| `/stop` | Stop the current track and leave; the queue is kept for 2 minutes in case the bot is called back |
| `/clear` | Clear the current queue |
| `/shuffle` | Shuffle the current queue |
| `/skip` | Skip the current track |
| `/pause` | Pause the current track |
| `/resume` | Resume the paused track |
| `/download` | Download the audio file of the current track |
| `/nowplaying` | Show the current track, where playback is, and its details |
| `/autoplay` | Toggle autoplay |
| `/playlist` | Play a library playlist (the picker lists them, up to 25) |
| `/wrong` | The current Soulseek song is the wrong version: play another one, shared by someone else |
| `/jammer` | Toggle a speech jammer on a user: their voice is played back to them as they speak. The bot joins their voice channel when it is in none. Several users can be jammed at once (needs the Mute Members permission) |
| `/join` | Join your voice channel without playing anything |
| `/settings` | Change the bot's settings for this server (needs the Manage Server permission): show the playing track as the voice channel's status, the default autoplay mode, users who cannot be jammed, the server's music library (Subsonic) and its file host for large downloads (Zipline). Passwords and tokens are stored as typed in `data/guild_state.json`, and are visible while typed in the form |

---

## Requirements

- Docker running on an x64 or ARM device

**For non-Docker deployment or development:**
- Rust 1.95 or later (`cargo build --release`, the binary is `target/release/discoseek`)
- CMake and a C/C++ compiler (for the Opus and TLS libraries)
- FFmpeg (`ffmpeg` and `ffprobe`) available in PATH

---

## Quick Start

### Step 1 — Create a Discord Bot

1. Go to the [Discord Developer Portal](https://discord.com/developers/applications)
2. Click **New Application** and give it a name
3. Navigate to the **Bot** tab and click **Add Bot**
4. Under the TOKEN section, click **Reset Token** and copy your new token
5. Optionally turn on **Server Members Intent** (Bot page): the bot's status, "Listening to <someone>", then picks from all members of its servers instead of only those it saw in voice channels. The slash commands are registered automatically on start
6. Once the bot is running, open the invite link it logs on start to add it to your server. It asks for the `bot` and
   `applications.commands` scopes with the `View Channels`, `Send Messages`, `Embed Links`, `Connect`, `Speak` and
   `Set Voice Channel Status` permissions

### Step 2 — Gather Required Information

- **Discord Bot Token** — from Step 1
- **Discord Server ID** — right-click your server icon and select **Copy ID** (requires Developer Mode enabled in Discord settings)
- **Subsonic Server Details** — URL, username, password and auth mode for your music server
  - Use token auth mode unless you have a good reason not to

### Step 3 — Deploy with Docker

Pull the Docker image:

```
docker pull ghcr.io/quite-frasmotic/discoseek:latest
```

Then run the container with the environment variables described in the Configuration section below.

---

## Configuration

### Environment Variables

All settings are read from the environment or from `data.env` (see `data.env.example`).

| Variable | Description | Required |
|----------|-------------|----------|
| `SUBSONIC_SERVER` | URL of the default Subsonic server (include http/https), for servers that set no library in `/settings` | No |
| `SUBSONIC_USER` | Username for the default Subsonic server | With `SUBSONIC_SERVER` |
| `SUBSONIC_PASSWORD` | Password for the default Subsonic server | With `SUBSONIC_SERVER` |
| `SUBSONIC_AUTH_MODE` | `token` (default, recommended) or `plaintext` | No |
| `DISCORD_BOT_TOKEN` | Your Discord bot token | Yes |
| `DISCORD_TEST_GUILD` | Guild ID for testing. The commands are also registered in this guild, where they update immediately (but appear twice) | No |
| `BOT_SEARCH_SUGGESTION_COUNT` | Number of items in the autocomplete menu (default 5) | No |
| `RUST_LOG` | Log filter, e.g. `debug` (default `info,serenity=warn,songbird=warn,songbird::driver::tasks::udp_rx=error`) | No |

#### Soulseek / YouTube / Spotify (through the sockseek daemon)

A search string is looked up on Deezer first. When it names one song exactly, only Soulseek files with that
song's title and a length within 5 seconds of it are downloaded; when none has them, or Deezer does not know
the song, the search string is searched as typed.

| Variable | Description | Default |
|----------|-------------|---------|
| `SOCKSEEK_URL` | URL of the sockseek daemon (4.0.0-beta.9 or later); setting it turns these features on | |
| `SOCKSEEK_API_KEY` | API key for the daemon, from `sockseek auth keys create discoseek`; not needed with `--no-auth` | |
| `SOCKSEEK_OUTPUT_DIR` | The shared download directory, as the daemon sees it | `/data/discoseek` |
| `SOCKSEEK_OUTPUT_MOUNT` | The same directory, as the bot sees it | `/sockseek` |
| `SOCKSEEK_POLL_S` | How often a job is checked, in seconds | `0.5` |
| `SOCKSEEK_FAST_SEARCH` | `1`: a song search downloads the first good result instead of waiting for all results | `1` |
| `SOCKSEEK_STREAM` | Experimental, `1`: a Soulseek song starts playing while it downloads | `0` |
| `SLSK_CACHE_DIR` | Cache directory of fetched songs | `cache/songs` |
| `SLSK_CACHE_MAX_MB` | Cache size limit | `500` |
| `SLSK_TIMEOUT_S` | Time limit for fetching one song | `150` |
| `PLAYLIST_MAX_SONGS` | Songs added at most from a playlist or album link | `100` |
| `PLAYLIST_IDLE_TIMEOUT_S` | A playlist is abandoned when no song finishes for this long | `300` |
| `ARTWORK_TIMEOUT_S` | Time limit for the online artwork lookup of a song | `3` |
| `DEEZER_API` | Song and artwork lookup API | `https://api.deezer.com` |
| `SPOTIFY_API` | `1`: Spotify links are read from Spotify's public embed pages (no Spotify credentials needed; at most 100 tracks of a playlist); `0`: they are given to sockseek as they are | `1` |
| `SPOTIFY_API_CONCURRENCY` | Tracks of a Spotify playlist that are searched at the same time | `3` |

#### Audio

| Variable | Description | Default |
|----------|-------------|---------|
| `NORMALIZE_AUDIO` | EBU R128 loudness normalisation: each song is measured once (library songs while they first play, saved in `data/library_loudness.json`) and normalised on the fly until then; `0` uses ReplayGain tags only | `1` |
| `LOUDNORM_I` | Target loudness in LUFS | `-16` |
| `LOUDNORM_TP` | True peak limit in dBTP; measured songs are only raised as far as their peaks allow | `-1` |
| `LOUDNORM_LRA` | Loudness range kept while a song is normalised on the fly | `20` |

#### Downloads (`/download` and the "Download" button)

| Variable | Description | Default |
|----------|-------------|---------|
| `DOWNLOAD_MAX_MB` | Larger files are uploaded to Zipline instead of Discord | `20` |
| `ZIPLINE_URL` | The default Zipline instance, for servers that set no file host in `/settings` | |
| `ZIPLINE_TOKEN` | Its API token (Zipline > Settings > User); without a file host large files cannot be sent | |
| `ZIPLINE_EXPIRY` | How long an upload is kept, e.g. `1h`, `1d`, `7d` | `1d` |

### Supported Subsonic Servers

- Navidrome
- Airsonic
- Subsonic
- Gonic
- Ampache (with Subsonic API enabled)
- Jellyfin (with Subsonic plugin)

---

## Contributing

Contributions are welcome. This includes:

- Reporting bugs
- Suggesting features
- Improving documentation
- Submitting fixes
- Adding new features

Please check the [GitHub Issues](https://github.com/quite-frasmotic/discoseek/issues) page before submitting new ones.

---

## License

GPL-3.0 — free to use for most purposes.

---

## Acknowledgments

This project is a fork of [Submeister](https://github.com/Gimzie/submeister) by Gimzie. Built upon their foundation with additional features and improvements while preserving the core functionality of the original.

---

<div align="center">
Forked with care by <a href="https://github.com/7eventy7">7eventy7</a>
</div>
