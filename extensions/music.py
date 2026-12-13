''' The music playback commands '''

import asyncio
import logging
import random
import re
from typing import AsyncIterator

import discord
from discord import Interaction, app_commands
from discord.ext import commands

import config
import guilds
import subsonic
import trackfile
import ui
from audio.player import AutoplayMode, Player
from sockseek import client as sockseek_client, fetch, links
from sockseek.song import LocalSong
from subsonic import Song

logger = logging.getLogger(__name__)

ALBUM_TERMS = re.compile(r"\b(?:full\s+)?album\b", re.IGNORECASE)
ALONE_DISCONNECT_DELAY_S = 10
VOICE_CONNECT_TIMEOUT_S = 10
API_ERROR_MESSAGE = "An API error has occurred and has been logged to console. Please contact an administrator."
UNKNOWN_ERROR_MESSAGE = "An unknown error has occurred and has been logged to console. Please contact an administrator."
SOCKSEEK_DISABLED_MESSAGE = "Soulseek is not configured (SOCKSEEK_URL is not set)."


def album_search_terms(query: str) -> str | None:
    ''' The query without "album" / "full album" when it asks for a whole album, otherwise None '''
    if not ALBUM_TERMS.search(query):
        return None
    return " ".join(ALBUM_TERMS.sub(" ", query).split()) or None


def _song_choice(song: Song) -> app_commands.Choice[str]:
    return app_commands.Choice(name=f"{song.artist} - {song.title}", value=f"{song.artist} {song.title}")


def _album_choice(album: subsonic.Album) -> app_commands.Choice[str]:
    return app_commands.Choice(name=f"{album.artist} - {album.name} (album)",
                               value=f"{album.artist} {album.name} album")


class MusicCog(commands.Cog):

    def __init__(self, bot: commands.Bot) -> None:
        self.bot = bot

    async def cog_app_command_error(self, interaction: Interaction, error: app_commands.AppCommandError) -> None:
        cause = getattr(error, "original", error)
        command = interaction.command.name if interaction.command else "unknown"
        logger.error("Command /%s failed", command, exc_info=cause)
        if isinstance(cause, subsonic.APIError):
            await ui.error(interaction, API_ERROR_MESSAGE)
        else:
            await ui.error(interaction, f"{UNKNOWN_ERROR_MESSAGE} {cause}")

    # ---- voice --------------------------------------------------------------------------------

    def _voice_client(self, guild: discord.Guild) -> discord.VoiceClient | None:
        return discord.utils.get(self.bot.voice_clients, guild=guild)

    async def _connected_voice_client(self, interaction: Interaction) -> discord.VoiceClient | None:
        ''' The voice client of the guild; None after telling the user the bot is not in a voice channel '''
        voice_client = self._voice_client(interaction.guild)
        if voice_client is None:
            await ui.error(interaction, "Not currently connected to a voice channel.")
        return voice_client

    async def _connect(self, interaction: Interaction) -> discord.VoiceClient | None:
        ''' Joins the user's voice channel unless the bot is in one; None after telling the user why it cannot '''
        voice_client = self._voice_client(interaction.guild)
        if voice_client is not None:
            return voice_client
        channel = interaction.user.voice.channel
        permissions = channel.permissions_for(interaction.guild.me)
        if not permissions.connect or not permissions.speak:
            await ui.error(interaction, "I don't have permission to join or speak in your voice channel.")
            return None
        try:
            return await channel.connect(timeout=VOICE_CONNECT_TIMEOUT_S, reconnect=True)
        except asyncio.TimeoutError:
            await ui.error(interaction, "Timed out while trying to connect to voice channel. Please try again.")
        except discord.ClientException as e:
            await ui.error(interaction, f"Error connecting to voice channel: {e}")
        return None

    async def _join_for_playback(self, interaction: Interaction) -> tuple[Player, discord.VoiceClient] | None:
        ''' Defers the reply (fetching a song can take over a minute) and joins the user's voice channel.
        Returns the guild's player and voice client, or None after telling the user why not '''
        if interaction.user.voice is None or interaction.user.voice.channel is None:
            await ui.error(interaction, "You are not connected to a voice channel.")
            return None
        await interaction.response.defer()
        voice_client = await self._connect(interaction)
        if voice_client is None:
            return None
        player = guilds.player(interaction.guild_id)
        player.channel = interaction.channel
        return player, voice_client

    # ---- finding music ------------------------------------------------------------------------

    async def _fetch_external(self, interaction: Interaction, query: str,
                              input_type: str = "String") -> LocalSong | None:
        ''' Fetches a search string, or a Spotify/YouTube link, through sockseek (Soulseek, then YouTube).
        None after telling the user why there is no song '''
        if not sockseek_client.enabled():
            await ui.error(interaction, SOCKSEEK_DISABLED_MESSAGE)
            return None
        try:
            song = await fetch.fetch_song(query, input_type)
        except sockseek_client.SockseekError as e:
            logger.error("Fetching %s through sockseek failed: %s", query, e)
            await ui.error(interaction, f"sockseek failed: {e}")
            return None
        if song is None:
            await ui.error(interaction, f"Nothing found on Soulseek or YouTube for **{query}**.")
        return song

    async def _find_track(self, interaction: Interaction, query: str) -> Song | None:
        ''' A Spotify/YouTube link goes to sockseek; a search string is looked up in the library, then on
        Soulseek/YouTube. None after telling the user why there is no song '''
        link = links.parse(query)
        if link is not None:
            return await self._fetch_external(interaction, query.strip(), link.input_type)
        songs = (await subsonic.search(query, song_count=1)).songs
        if songs:
            return songs[0]
        if not sockseek_client.enabled():
            await ui.error(interaction, f"No track found for **{query}**.")
            return None
        return await self._fetch_external(interaction, query)

    async def _start_collection(self, interaction: Interaction, player: Player, voice_client: discord.VoiceClient,
                                songs: AsyncIterator[Song], description: str) -> None:
        ''' Starts adding the songs of a playlist or album as they finish downloading '''
        if not sockseek_client.enabled():
            await ui.error(interaction, SOCKSEEK_DISABLED_MESSAGE)
            return
        if player.is_adding_collection():
            await ui.error(interaction, "A playlist or album is still being added. Use /clear to stop it.")
            return
        await ui.reply(interaction, f"{interaction.user.display_name} started adding {description}",
                       "Songs are added to the queue as they finish downloading.")
        player.start_adding_collection(songs, description, voice_client)

    async def _queue_album(self, interaction: Interaction, player: Player, voice_client: discord.VoiceClient,
                           terms: str) -> None:
        ''' Queues the library album best matching the terms, or else downloads the album from Soulseek '''
        albums = (await subsonic.search(terms, album_count=1)).albums
        if not albums and not sockseek_client.enabled():
            await ui.error(interaction, f"No album found for **{terms}**.")
            return
        if not albums:
            await self._start_collection(interaction, player, voice_client, fetch.fetch_album(terms),
                                         f"an album: {terms}")
            return
        album = await subsonic.get_album(albums[0].album_id)
        player.queue.extend(album.songs)
        await ui.album_added(interaction, album)
        await player.play_next(voice_client)

    async def _song_added(self, interaction: Interaction, song: Song) -> None:
        await ui.song_added(interaction, song, trackfile.DownloadView(song))

    # ---- autocomplete -------------------------------------------------------------------------

    async def _track_autocomplete(self, _interaction: Interaction, current: str) -> list[app_commands.Choice[str]]:
        count = config.BOT_SEARCH_SUGGESTION_COUNT
        album_terms = album_search_terms(current)
        if album_terms is not None:
            return [_album_choice(album) for album in (await subsonic.search(album_terms, album_count=count)).albums]
        if current == "":
            return [_song_choice(song) for song in await subsonic.get_random_songs(count)]
        return [_song_choice(song) for song in (await subsonic.search(current, song_count=count)).songs]

    async def _artist_autocomplete(self, _interaction: Interaction, current: str) -> list[app_commands.Choice[str]]:
        found = await subsonic.search(current, artist_count=config.BOT_SEARCH_SUGGESTION_COUNT)
        return [app_commands.Choice(name=name, value=name) for name in found.artist_names]

    async def _playlist_autocomplete(self, _interaction: Interaction, current: str) -> list[app_commands.Choice[str]]:
        playlists = await subsonic.get_playlists()
        names = [playlist.name for playlist in playlists if current.lower() in playlist.name.lower()]
        return [app_commands.Choice(name=name, value=name) for name in names[:config.BOT_SEARCH_SUGGESTION_COUNT]]

    # ---- commands -----------------------------------------------------------------------------

    @app_commands.command(name="play", description="Plays a track, a whole album (say \"album\" in the query) "
                                                   "or a Spotify/YouTube link")
    @app_commands.describe(query="A search query, or a Spotify/YouTube link; "
                                 "add \"album\" or \"full album\" to queue a whole album")
    @app_commands.autocomplete(query=_track_autocomplete)
    async def play(self, interaction: Interaction, query: str) -> None:
        ''' A track (library, then Soulseek/YouTube), an album when the query asks for one (library, then Soulseek),
        or a Spotify/YouTube link; playlist and album links add their songs as they finish downloading '''
        joined = await self._join_for_playback(interaction)
        if joined is None:
            return
        player, voice_client = joined
        link = links.parse(query)
        if link is not None and link.is_collection:
            songs = fetch.fetch_collection(query, link.input_type)
            await self._start_collection(interaction, player, voice_client, songs, f"a playlist: {query.strip()}")
            return
        album_terms = album_search_terms(query)
        if link is None and album_terms is not None:
            await self._queue_album(interaction, player, voice_client, album_terms)
            return
        song = await self._find_track(interaction, query)
        if song is None:
            return
        player.queue.append(song)
        await self._song_added(interaction, song)
        await player.play_next(voice_client)

    @app_commands.command(name="next", description="Searches for a track and places it next in the queue")
    @app_commands.describe(query="A search query, or a Spotify/YouTube link (a playlist link gives its first song)")
    @app_commands.autocomplete(query=_track_autocomplete)
    async def play_after_current(self, interaction: Interaction, query: str) -> None:
        joined = await self._join_for_playback(interaction)
        if joined is None:
            return
        player, voice_client = joined
        song = await self._find_track(interaction, query)
        if song is None:
            return
        player.queue.insert(0, song)
        await self._song_added(interaction, song)
        await player.play_next(voice_client)

    @app_commands.command(name="pause", description="Pause the current track")
    async def pause(self, interaction: Interaction) -> None:
        voice_client = await self._connected_voice_client(interaction)
        if voice_client is None:
            return
        if voice_client.is_paused():
            await ui.error(interaction, "Already paused.")
        elif not voice_client.is_playing():
            await ui.error(interaction, "No track is playing.")
        else:
            voice_client.pause()
            await ui.reply(interaction, f"Paused by {interaction.user.display_name}")

    @app_commands.command(name="resume", description="Resume the paused track")
    async def resume(self, interaction: Interaction) -> None:
        voice_client = await self._connected_voice_client(interaction)
        if voice_client is None:
            return
        if not voice_client.is_paused():
            await ui.error(interaction, "Nothing is paused.")
            return
        voice_client.resume()
        await ui.reply(interaction, f"Resumed by {interaction.user.display_name}")

    @app_commands.command(name="skip", description="Skip the current track")
    async def skip(self, interaction: Interaction) -> None:
        voice_client = await self._connected_voice_client(interaction)
        if voice_client is None:
            return
        if not (voice_client.is_playing() or voice_client.is_paused()):
            await ui.error(interaction, "No track is playing.")
            return
        guilds.player(interaction.guild_id).channel = interaction.channel
        voice_client.stop()  # the next song starts when playback finishes
        await ui.reply(interaction, f"Skipped by {interaction.user.display_name}")

    @app_commands.command(name="download", description="Download the audio file of the current track")
    async def download(self, interaction: Interaction) -> None:
        song = guilds.player(interaction.guild_id).current_song
        if song is None:
            await ui.error(interaction, "No track is playing.")
            return
        await trackfile.send_track_file(interaction, song)

    @app_commands.command(name="queue", description="View the current queue")
    async def show_queue(self, interaction: Interaction) -> None:
        player = guilds.player(interaction.guild_id)
        now_playing = f"**Now Playing:**\n{player.current_song.summary}\n\n" if player.current_song else ""
        output = ui.numbered_list([song.summary for song in player.queue], now_playing)
        await ui.reply(interaction, "Queue", output or "Queue is empty!")

    @app_commands.command(name="clear", description="Clear the current queue")
    async def clear_queue(self, interaction: Interaction) -> None:
        guilds.player(interaction.guild_id).clear()
        await ui.reply(interaction, f"{interaction.user.display_name} cleared the queue")

    @app_commands.command(name="shuffle", description="Shuffles the current queue")
    async def shuffle(self, interaction: Interaction) -> None:
        random.shuffle(guilds.player(interaction.guild_id).queue)
        await ui.reply(interaction, "Queue shuffled!")

    @app_commands.command(name="autoplay", description="Toggles autoplay")
    @app_commands.describe(mode="Determines the method to use when autoplaying")
    @app_commands.choices(mode=[
        app_commands.Choice(name="None", value="none"),
        app_commands.Choice(name="Random", value="random"),
        app_commands.Choice(name="Similar", value="similar"),
    ])
    async def autoplay(self, interaction: Interaction, mode: app_commands.Choice[str]) -> None:
        player = guilds.player(interaction.guild_id)
        player.autoplay_mode = AutoplayMode[mode.value.upper()]
        if player.autoplay_mode is AutoplayMode.NONE:
            await ui.reply(interaction, f"Autoplay disabled by {interaction.user.display_name}")
            return
        await ui.reply(interaction, f"Autoplay enabled by {interaction.user.display_name}",
                       f"Autoplay mode: **{mode.name}**")
        voice_client = self._voice_client(interaction.guild)
        if voice_client is not None:
            player.channel = interaction.channel
            await player.play_next(voice_client)

    @app_commands.command(name="disco", description="Plays the artist's entire discography")
    @app_commands.describe(artist="The artist to play")
    @app_commands.autocomplete(artist=_artist_autocomplete)
    async def disco(self, interaction: Interaction, artist: str) -> None:
        joined = await self._join_for_playback(interaction)
        if joined is None:
            return
        player, voice_client = joined
        albums = await subsonic.get_discography(artist)
        if not albums:
            await ui.error(interaction, f"No discography found for **{artist}**.")
            return
        for album in albums:
            player.queue.extend(album.songs)
        await ui.discography_added(interaction, artist, albums)
        await player.play_next(voice_client)

    @app_commands.command(name="playlists", description="List all playlists")
    async def list_playlists(self, interaction: Interaction) -> None:
        playlists = await subsonic.get_playlists()
        entries = [f"**{p.name}**\n{p.song_count} songs - {subsonic.printable_duration(p.duration)}" for p in playlists]
        await ui.reply(interaction, "Available playlists", ui.numbered_list(entries) or "No playlists found.")

    @app_commands.command(name="playlist", description="Plays a playlist from the library")
    @app_commands.describe(query="The name of a library playlist")
    @app_commands.autocomplete(query=_playlist_autocomplete)
    async def playlist(self, interaction: Interaction, query: str) -> None:
        joined = await self._join_for_playback(interaction)
        if joined is None:
            return
        player, voice_client = joined
        playlist_id = next((p.playlist_id for p in await subsonic.get_playlists() if p.name == query), None)
        if playlist_id is None:
            await ui.error(interaction, f"No playlist found for **{query}**.")
            return
        playlist = await subsonic.get_playlist(playlist_id)
        player.queue.extend(playlist.songs)
        await ui.playlist_added(interaction, playlist)
        await player.play_next(voice_client)

    # ---- events -------------------------------------------------------------------------------

    @commands.Cog.listener()
    async def on_voice_state_update(self, member: discord.Member, _before: discord.VoiceState,
                                    _after: discord.VoiceState) -> None:
        ''' Leaves the voice channel, and clears the queue, when the bot has been alone there for a while '''
        voice_client = self._voice_client(member.guild)
        if voice_client is None or not self._is_alone(voice_client):
            return
        await asyncio.sleep(ALONE_DISCONNECT_DELAY_S)
        if not self._is_alone(voice_client):
            return
        await voice_client.disconnect()
        player = guilds.player(member.guild.id)
        player.clear()
        player.current_song = None
        logger.info("Disconnected and cleared the queue as nobody else is in the voice channel.")

    @staticmethod
    def _is_alone(voice_client: discord.VoiceClient) -> bool:
        return len(voice_client.channel.members) == 1


async def setup(bot: commands.Bot) -> None:
    await bot.add_cog(MusicCog(bot))
