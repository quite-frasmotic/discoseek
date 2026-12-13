from typing import AsyncIterator, List

import discord
import logging
import asyncio
import contextlib
import re
from discord import app_commands, Interaction
from discord.ext import commands

from random import randint 
import data
import copy
import slsk
import subsonic
import trackfile
import ui

from discodrome import DiscodromeClient
from util import env

logger = logging.getLogger(__name__)

ALBUM_TERMS = re.compile(r"\b(?:full\s+)?album\b", re.IGNORECASE)


def album_search_terms(query: str) -> str | None:
    ''' The query without "album" / "full album" when it asks for a whole album, otherwise None '''
    if not ALBUM_TERMS.search(query):
        return None
    return " ".join(ALBUM_TERMS.sub(" ", query).split()) or None

class MusicCog(commands.Cog):
    ''' A Cog containing music playback commands '''

    bot : DiscodromeClient

    def __init__(self, bot: DiscodromeClient):
        self.bot = bot

    async def get_voice_client(self, interaction: Interaction, *, should_connect: bool=False) -> discord.VoiceClient:
        ''' Returns a voice client instance for the current guild '''

        # Get the voice client for the guild
        voice_client = discord.utils.get(self.bot.voice_clients, guild=interaction.guild)

        # Connect to a voice channel
        if voice_client is None and should_connect:
            try:
                # Check if user is in a voice channel
                if interaction.user.voice is None or interaction.user.voice.channel is None:
                    await ui.ErrMsg.user_not_in_voice_channel(interaction)
                    return None
                
                # Check if we have permission to join the voice channel
                permissions = interaction.user.voice.channel.permissions_for(interaction.guild.me)
                if not permissions.connect or not permissions.speak:
                    logger.error("Missing permissions to connect or speak in voice channel")
                    await ui.ErrMsg.msg(interaction, "I don't have permission to join or speak in your voice channel.")
                    return None
                
                # Add a small delay before connecting to avoid potential race conditions
                await asyncio.sleep(1)
                
                # Connect with timeout and retry logic
                try:
                    voice_client = await interaction.user.voice.channel.connect(timeout=10.0, reconnect=True)
                    logger.info(f"Successfully connected to voice channel {interaction.user.voice.channel.id}")
                except asyncio.TimeoutError:
                    logger.error("Timeout while connecting to voice channel")
                    await ui.ErrMsg.msg(interaction, "Timed out while trying to connect to voice channel. Please try again.")
                    return None
                except discord.ClientException as e:
                    logger.error(f"Client exception when connecting to voice: {e}")
                    await ui.ErrMsg.msg(interaction, f"Error connecting to voice channel: {e}")
                    return None
                
            except AttributeError as e:
                logger.error(f"Attribute error when connecting to voice: {e}")
                await ui.ErrMsg.cannot_connect_to_voice_channel(interaction)
            except Exception as e:
                logger.error(f"Unexpected error when connecting to voice: {e}")
                await ui.ErrMsg.msg(interaction, f"An unexpected error occurred while connecting to voice: {e}")
                
        return voice_client



    async def play_query_autocomplete(
        self,
        interaction: Interaction,
        current: str,
    ) -> List[str]:
        album_terms = album_search_terms(current)
        if album_terms is not None:
            albums = (await subsonic.search(album_terms, artist_count=0, album_count=env.BOT_SEARCH_SUGGESTION_COUNT, song_count=0)).albums
            return [
                app_commands.Choice(name=f"{album.artist} - {album.name} (album)", value=f"{album.artist} {album.name} album")
                for album in albums
            ]
        if current == "":
            songs = await subsonic.get_random_songs(size=env.BOT_SEARCH_SUGGESTION_COUNT)
        else:
            songs = (await subsonic.search(current, artist_count=0, album_count=0, song_count=env.BOT_SEARCH_SUGGESTION_COUNT)).songs
        return [
            app_commands.Choice(name=f"{song.artist} - {song.title}", value=f"{song.artist} {song.title}")
            for song in songs
        ]

    async def external_song(self, interaction: Interaction, query: str, input_type: str="String"):
        ''' Fetches a search string, or a Spotify/YouTube link, through sockseek (Soulseek, then YouTube).
        Returns a slsk.LocalSong, or None after telling the user why there is none '''
        if not slsk.enabled():
            await ui.ErrMsg.msg(interaction, "Soulseek is not configured (SOCKSEEK_URL is not set).")
            return None
        try:
            song = await slsk.fetch_song(query, input_type)
        except slsk.SockseekError as e:
            logger.error(f"Fetching {query} through sockseek failed: {e}")
            await ui.ErrMsg.msg(interaction, f"sockseek failed: {e}")
            return None
        except Exception as e:
            logger.error(f"Fetching {query} through sockseek failed: {e}")
            await ui.ErrMsg.msg(interaction, "Fetching the track failed and has been logged to console.")
            return None
        if song is None:
            await ui.ErrMsg.msg(interaction, f"Nothing found on Soulseek or YouTube for **{query}**.")
        return song

    async def find_track(self, interaction: Interaction, query: str):
        ''' Finds one track: a Spotify/YouTube link goes to sockseek; otherwise the Subsonic library is searched,
        and when it has no match the query is searched on Soulseek/YouTube as one string.
        Returns a Song or slsk.LocalSong, or None after telling the user why there is none '''
        link_kind = slsk.link_kind(query)
        if link_kind:
            return await self.external_song(interaction, query.strip(), slsk.INPUT_TYPES[link_kind])
        songs = (await subsonic.search(query, artist_count=0, album_count=0, song_count=1)).songs
        if songs == "Error":
            await ui.ErrMsg.msg(interaction, "An api error has occurred and has been logged to console. Please contact an administrator.")
            return None
        if len(songs) > 0:
            return songs[0]
        if not slsk.enabled():
            await ui.ErrMsg.msg(interaction, f"No track found for **{query}**.")
            return None
        return await self.external_song(interaction, query)

    async def queue_album(self, interaction: Interaction, player, voice_client, album_terms: str) -> None:
        ''' Queues the library album best matching the terms; when the library has none, the album is
        downloaded from Soulseek and its songs are added as they finish '''
        try:
            response = await subsonic.search(album_terms, artist_count=0, album_count=1, song_count=0)
        except subsonic.APIError as e:
            logger.error(f"An API error has occurred while searching for an album, code {e.code}: {e.message}")
            await ui.ErrMsg.msg(interaction, "An API error has occurred and has been logged to console. Please contact an administrator.")
            return
        if len(response.albums) == 0:
            if not slsk.enabled():
                await ui.ErrMsg.msg(interaction, f"No album found for **{album_terms}**.")
                return
            await self.start_download(interaction, player, voice_client, slsk.fetch_album(album_terms),
                                      f"an album: {album_terms}")
            return
        album = await subsonic.get_album(response.albums[0].id)
        player.queue.extend(album.songs)
        await ui.SysMsg.added_album_to_queue(interaction, album)
        await player.play_audio_queue(voice_client)

    async def queue_library_playlist(self, interaction: Interaction, player, name: str) -> bool:
        ''' Adds the songs of the library playlist with this name to the queue; False after telling the user why not '''
        playlists = await subsonic.get_user_playlists()
        playlist_id = next((p["id"] for p in playlists or [] if p["name"] == name), None)
        playlist = await subsonic.get_playlist(playlist_id) if playlist_id else None
        if playlist is None:
            await ui.ErrMsg.msg(interaction, f"No playlist found for **{name}**.")
            return False
        player.queue.extend(playlist.songs)
        await ui.SysMsg.added_playlist_to_queue(interaction, playlist)
        return True

    async def download_worker(self, player, voice_client, songs_to_add: AsyncIterator, what: str) -> None:
        ''' Adds the songs of a playlist or album to the queue as they finish downloading '''
        added = 0
        try:
            async with contextlib.aclosing(songs_to_add) as songs:
                async for song in songs:
                    if not voice_client.is_connected():
                        break
                    player.queue.append(song)
                    added += 1
                    await player.play_audio_queue(voice_client)  # starts the song unless one is playing
        except asyncio.CancelledError:
            raise
        except slsk.SockseekError as e:
            logger.error(f"Adding {what} failed: {e}")
            if added == 0:
                await player._send("Error", f"sockseek failed: {e}")
        except Exception as e:
            logger.error(f"Adding {what} failed: {e}")
        finally:
            player.playlist_task = None
        if added == 0 and voice_client.is_connected():
            await player._send("Download", f"Nothing could be downloaded for {what}.")

    async def start_download(self, interaction: Interaction, player, voice_client, songs: AsyncIterator, what: str) -> None:
        ''' Starts adding the songs of a playlist or album in the background; one message is sent, when it starts '''
        if not slsk.enabled():
            await ui.ErrMsg.msg(interaction, "Soulseek is not configured (SOCKSEEK_URL is not set).")
            return
        if player.playlist_task is not None and not player.playlist_task.done():
            await ui.ErrMsg.msg(interaction, "A playlist or album is still being added. Use /clear to stop it.")
            return
        await ui.SysMsg.msg(interaction, f"{interaction.user.display_name} started adding {what}",
                            "Songs are added to the queue as they finish downloading.")
        player.playlist_task = asyncio.create_task(self.download_worker(player, voice_client, songs, what))

    async def start_playlist(self, interaction: Interaction, player, voice_client, link: str) -> None:
        ''' Starts adding the songs of a Spotify/YouTube playlist or album link (up to PLAYLIST_MAX_SONGS) '''
        input_type = slsk.INPUT_TYPES[slsk.link_kind(link)]
        await self.start_download(interaction, player, voice_client, slsk.fetch_playlist(link.strip(), input_type),
                                  f"a playlist: {link.strip()}")

    async def join_for_playback(self, interaction: Interaction):
        ''' Defers the reply and connects to the user's voice channel.
        Returns the guild's player and voice client, or None after telling the user why not '''
        if interaction.user.voice is None:
            await ui.ErrMsg.user_not_in_voice_channel(interaction)
            return None
        # A Soulseek/YouTube fetch can take over a minute; Discord wants an answer within 3 seconds
        await interaction.response.defer()
        voice_client = await self.get_voice_client(interaction, should_connect=True)
        if voice_client is None:
            return None
        player = data.guild_data(interaction.guild_id).player
        player.channel = interaction.channel
        return player, voice_client

    @app_commands.command(name="play", description="Plays a track, a whole album (say \"album\" in the query) or a Spotify/YouTube link")
    @app_commands.describe(query="A search query, or a Spotify/YouTube link; add \"album\" or \"full album\" to queue a whole album")
    @app_commands.autocomplete(query=play_query_autocomplete)
    async def play(self, interaction: Interaction, query: str) -> None:
        ''' Plays a track (library, then Soulseek/YouTube), an album when the query asks for one (library, then
        Soulseek), or a Spotify/YouTube link; playlist and album links add their songs as they finish downloading '''
        joined = await self.join_for_playback(interaction)
        if joined is None:
            return
        player, voice_client = joined

        if slsk.is_playlist_link(query):
            await self.start_playlist(interaction, player, voice_client, query)
            return

        album_terms = album_search_terms(query)
        if album_terms is not None and not slsk.link_kind(query):
            await self.queue_album(interaction, player, voice_client, album_terms)
            return

        song = await self.find_track(interaction, query)
        if song is None:
            return
        player.queue.append(song)
        await ui.SysMsg.added_to_queue(interaction, song)
        await player.play_audio_queue(voice_client)

    @play.error
    async def play_error(self, ctx, error):
        if isinstance(error, subsonic.APIError):
            logging.error(f"An API error has occurred playing a track, code {error.code}: {error.message}")
            await ui.ErrMsg.msg(ctx, "An API error has occurred and has been logged to console. Please contact an administrator.")
        else:
            logging.error(f"An error occurred while playing a track: {error}")
            await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="next", description="Searches for a track and places it next in the queue")
    @app_commands.describe(query="A search query, or a Spotify/YouTube link (a playlist link gives its first song)")
    @app_commands.autocomplete(query=play_query_autocomplete)
    async def play_next(self, interaction: Interaction, query: str) -> None:
        ''' Search for a track and place it next in the queue '''
        joined = await self.join_for_playback(interaction)
        if joined is None:
            return
        player, voice_client = joined

        song = await self.find_track(interaction, query)
        if song is None:
            return

        player.queue.insert(0, song)
        await player.play_audio_queue(voice_client)

        await ui.SysMsg.added_to_queue(interaction, song)



    @app_commands.command(name="pause", description="Pause the current track")
    async def pause(self, interaction: Interaction) -> None:
        ''' Pause playback; /resume continues from the same position '''

        voice_client = await self.get_voice_client(interaction)

        # Check if our voice client is connected
        if voice_client is None:
            await ui.ErrMsg.bot_not_in_voice_channel(interaction)
            return

        if voice_client.is_paused():
            await ui.ErrMsg.msg(interaction, "Already paused.")
            return

        if not voice_client.is_playing():
            await ui.ErrMsg.not_playing(interaction)
            return

        voice_client.pause()
        await ui.SysMsg.msg(interaction, f"Paused by {interaction.user.display_name}")

    @pause.error
    async def pause_error(self, ctx, error):
        logging.error(f"An error occurred while pausing playback: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="resume", description="Resume the paused track")
    async def resume(self, interaction: Interaction) -> None:
        ''' Resume paused playback '''

        voice_client = await self.get_voice_client(interaction)

        if voice_client is None:
            await ui.ErrMsg.bot_not_in_voice_channel(interaction)
            return

        if not voice_client.is_paused():
            await ui.ErrMsg.msg(interaction, "Nothing is paused.")
            return

        voice_client.resume()
        await ui.SysMsg.msg(interaction, f"Resumed by {interaction.user.display_name}")

    @resume.error
    async def resume_error(self, ctx, error):
        logging.error(f"An error occurred while resuming playback: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="download", description="Download the audio file of the current track")
    async def download_current(self, interaction: Interaction) -> None:
        ''' Posts the audio file of the currently playing track (or a download link when it is large) '''
        song = data.guild_data(interaction.guild_id).player.current_song
        if song is None:
            await ui.ErrMsg.not_playing(interaction)
            return
        await trackfile.send_track_file(interaction, song)

    @download_current.error
    async def download_current_error(self, ctx, error):
        logging.error(f"An error occurred while downloading the current track: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="queue", description="View the current queue")
    async def show_queue(self, interaction: Interaction) -> None:
        ''' Show the current queue '''

        # Get the audio queue for the current guild
        queue = data.guild_data(interaction.guild_id).player.queue

        # Create a string to store the output of our queue
        output = ""

        # Add currently playing song to output if available
        if data.guild_data(interaction.guild_id).player.current_song is not None:
            song = data.guild_data(interaction.guild_id).player.current_song
            output += f"**Now Playing:**\n{song.title} - *{song.artist}*\n{song.album} ({song.duration_printable})\n\n"

        # Loop over our queue, adding each song into our output string
        for i, song in enumerate(queue):
            strtoadd = f"{i+1}. **{song.title}** - *{song.artist}*\n{song.album} ({song.duration_printable})\n\n"
            if len(output+strtoadd) < 4083:
                output += strtoadd
            else:
                remaining = len(queue) - i
                output += f"**And {remaining} more...**"
                break

        # Check if our output string is empty & update it accordingly
        if output == "":
            output = "Queue is empty!"

        # Show the user their queue
        await ui.SysMsg.msg(interaction, "Queue", output)

    @show_queue.error
    async def show_queue_error(self, ctx, error):
        logging.error(f"An error occurred while displaying the queue: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="clear", description="Clear the current queue")
    async def clear_queue(self, interaction: Interaction) -> None:
        '''Clear the queue'''
        player = data.guild_data(interaction.guild_id).player
        if player.playlist_task is not None and not player.playlist_task.done():
            player.playlist_task.cancel()  # stop adding the rest of a playlist
        player.queue.clear()

        # Let the user know that the queue has been cleared
        await ui.SysMsg.queue_cleared(interaction)

    @clear_queue.error
    async def clear_queue_error(self, ctx, error):
        logging.error(f"An error occurred while clearing the queue: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="skip", description="Skip the current track")
    async def skip(self, interaction: Interaction) -> None:
        ''' Skip the current track '''

        # Get the voice client instance
        voice_client = await self.get_voice_client(interaction)

        # Check if the bot is connected to a voice channel
        if voice_client is None:
            await ui.ErrMsg.bot_not_in_voice_channel(interaction)
            return

        # Check if the bot is playing music (a paused track can be skipped too)
        if not (voice_client.is_playing() or voice_client.is_paused()):
            await ui.ErrMsg.not_playing(interaction)
            return

        player = data.guild_data(interaction.guild_id).player
        player.channel = interaction.channel
        await player.skip_track(voice_client, announce=False)
        # answer the slash command itself (the channel message alone leaves it "not responding")
        await ui.SysMsg.msg(interaction, f"Skipped by {interaction.user.display_name}")

    @skip.error
    async def skip_error(self, ctx, error):
        logging.error(f"An error occurred while skipping a track: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="autoplay", description="Toggles autoplay")
    @app_commands.describe(mode="Determines the method to use when autoplaying")
    @app_commands.choices(mode=[
        app_commands.Choice(name="None", value="none"),
        app_commands.Choice(name="Random", value="random"),
        app_commands.Choice(name="Similar", value="similar"),
    ])
    async def autoplay(self, interaction: Interaction, mode: app_commands.Choice[str]) -> None:
        ''' Toggles autoplay '''

        logger.debug(f"Autoplay mode: {mode.value}")
        # Update the autoplay properties
        match mode.value:
            case "none":
                data.guild_properties(interaction.guild_id).autoplay_mode = data.AutoplayMode.NONE
            case "random":
                data.guild_properties(interaction.guild_id).autoplay_mode = data.AutoplayMode.RANDOM
            case "similar":
                data.guild_properties(interaction.guild_id).autoplay_mode = data.AutoplayMode.SIMILAR

        # Display message indicating new status of autoplay
        if mode.value == "none":
            await ui.SysMsg.msg(interaction, f"Autoplay disabled by {interaction.user.display_name}")
        else:
            await ui.SysMsg.msg(interaction, f"Autoplay enabled by {interaction.user.display_name}", f"Autoplay mode: **{mode.name}**")


        # If the bot is connected to a voice channel and autoplay is enabled, start queue playback
        voice_client = await self.get_voice_client(interaction)
        logger.debug(f"Voice client: {voice_client}")
        if voice_client:
            logger.debug(f"Is playing: {voice_client.is_playing()}")
        if voice_client is not None and not voice_client.is_playing() and not voice_client.is_paused():
            player = data.guild_data(interaction.guild_id).player
            player.channel = interaction.channel

            logger.debug(f"Queue: {player.queue}")
            try:
                logger.debug(f"Current song: {player.current_song.title}")
            except AttributeError:
                logger.debug("No current song")
                
            logger.debug("Playing audio queue...")
            await player.play_audio_queue(voice_client)
        
    @autoplay.error
    async def autoplay_error(self, ctx, error):
        if isinstance(error, subsonic.APIError):
            logging.error(f"An API error has occurred while toggling autoplay, code {error.code}: {error.message}")
            await ui.ErrMsg.msg(ctx, "An API error has occurred and has been logged to console. Please contact an administrator.")
        else:
            logging.error(f"An error occurred while toggling autoplay: {error}")
            await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="shuffle", description="Shuffles the current queue")
    async def shuffle(self, interaction: Interaction):
        ''' Randomize current queue using Fisher-Yates algorithm '''
        temporaryqueue = copy.deepcopy(data.guild_data(interaction.guild_id).player.queue)
        shuffledqueue = []
        while len(temporaryqueue) > 0:
            randomindex = randint(0, len(temporaryqueue) - 1)
            shuffledqueue.append(temporaryqueue.pop(randomindex))
        
        data.guild_data(interaction.guild_id).player.queue = shuffledqueue
        await ui.SysMsg.msg(interaction, "Queue shuffled!")

    @shuffle.error
    async def shuffle_error(self, ctx, error):
        logging.error(f"An error occurred while shuffling the queue: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    async def disco_artist_autocomplete(
        self,
        interaction: Interaction,
        current: str,
    ) -> List[str]:
        artists = (await subsonic.search(current, artist_count=env.BOT_SEARCH_SUGGESTION_COUNT, album_count=0, song_count=0)).artists
        return [
            app_commands.Choice(name=artist.name, value=artist.name)
            for artist in artists
        ]

    @app_commands.command(name="disco", description="Plays the artist's entire discography")
    @app_commands.describe(artist="The artist to play")
    @app_commands.autocomplete(artist=disco_artist_autocomplete)
    async def disco(self, interaction: Interaction, artist: str):
        ''' Play the artist's entire discography'''

        # Get a valid voice channel connection
        voice_client = await self.get_voice_client(interaction, should_connect=True)

        # Get the guild's player
        player = data.guild_data(interaction.guild_id).player
        player.channel = interaction.channel

        # Send our query to the subsonic API and retrieve list of albums in artist's discography
        albums = await subsonic.get_artist_discography(artist)
        if albums == None:
            await ui.ErrMsg.msg(interaction, f"No discography found for **{artist}**.")
            return
        
        # Add all songs from the artist's discography to the queue
        for album in albums:
            for song in album.songs:
                player.queue.append(song)
        
        # Display a message that discography was added to the queue
        await ui.SysMsg.added_discography_to_queue(interaction, artist, albums)

        # Begin playback of queue
        await player.play_audio_queue(voice_client)

    @disco.error
    async def disco_error(self, ctx, error):
        if isinstance(error, subsonic.APIError):
            logging.error(f"An API error has occurred while playing an artist's discography, code {error.code}: {error.message}")
            await ui.ErrMsg.msg(ctx, "An API error has occurred and has been logged to console. Please contact an administrator.")
        else:
            logging.error(f"An error occurred while playing an artist's discography: {error}")
            await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @app_commands.command(name="playlists", description="List all playlists")
    async def list_playlists(self, interaction):
        # Send query to subsonic API and retrieve a list of all playlists
        playlists = await subsonic.get_user_playlists()
        if playlists == None:
            await ui.ErrMsg.msg(interaction, "No playlists found.")
            return

        # Create a string to store the output
        output = ""

        # Loop over the list of playlists, adding each one into our output string
        for i, playlist in enumerate(playlists):
            strtoadd = f"{i+1}. **{playlist['name']}** \n{playlist['songCount']} songs - {(playlist['duration'] // 60):02d}m {(playlist['duration'] % 60):02d}s\n\n"
            if len(output+strtoadd) < 4083:
                output += strtoadd
            else:
                remaining = len(playlists) - i
                output += f"**And {remaining} more...**"
                break

        # Check if our output string is empty & update it accordingly
        if output == "":
            output = "No playlists found."

        # Show the user the list
        await ui.SysMsg.msg(interaction, "Available playlists", output)

    @list_playlists.error
    async def playlists_error(self, ctx, error):
        if isinstance(error, subsonic.APIError):
            logging.error(f"An API error has occurred while fetching playlists, code {error.code}: {error.message}")
            await ui.ErrMsg.msg(ctx, "An API error has occurred and has been logged to console. Please contact an administrator.")
        else:
            logging.error(f"An error occurred while fetching playlists: {error}")
            await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    async def playlist_query_autocomplete(
        self,
        interaction: Interaction,
        current: str,
    ) -> List[str]:
        playlists = await subsonic.get_user_playlists()
        playlists = [
            app_commands.Choice(name=playlist["name"], value=playlist["name"])
            for playlist in playlists if current.lower() in playlist["name"].lower()
        ]
        del playlists[env.BOT_SEARCH_SUGGESTION_COUNT:]
        return playlists

    @app_commands.command(name="playlist", description="Plays a playlist from the library")
    @app_commands.describe(query="The name of a library playlist")
    @app_commands.autocomplete(query=playlist_query_autocomplete)
    async def playlist(self, interaction: Interaction, query: str) -> None:
        ''' Adds the songs of a library playlist to the queue '''
        joined = await self.join_for_playback(interaction)
        if joined is None:
            return
        player, voice_client = joined

        if await self.queue_library_playlist(interaction, player, query):
            await player.play_audio_queue(voice_client)

    @playlist.error
    async def playlist_error(self, ctx, error):
        logging.error(f"An error occurred while queueing a playlist: {error}")
        await ui.ErrMsg.msg(ctx, f"An unknown error has occurred and has been logged to console. Please contact an administrator. {error}")



    @commands.Cog.listener()
    async def on_voice_state_update(self, member: discord.Member, before: discord.VoiceState, after: discord.VoiceState) -> None:
        ''' Event called when a user's voice state changes '''

        # Check if the bot is connected to a voice channel
        voice_client = discord.utils.get(self.bot.voice_clients, guild=member.guild)

        # Check if the bot is connected to a voice channel
        if voice_client is None:
            return

        # Check if the bot is alone in the voice channel
        if len(voice_client.channel.members) == 1:
            logger.debug("Bot is alone in voice channel, waiting 10 seconds before disconnecting...")
            # Wait for 10 seconds
            await asyncio.sleep(10)
            
            # Check again if there are still no users in the voice channel
            if len(voice_client.channel.members) == 1:
                # Disconnect the bot and clear the queue
                await voice_client.disconnect()
                player = data.guild_data(member.guild.id).player
                player.queue.clear()
                player.current_song = None
                logger.info("The bot has disconnected and cleared the queue as there are no users in the voice channel.")
            else:
                logger.debug("Bot is no longer alone in voice channel, aborting disconnect...")



async def setup(bot: DiscodromeClient):
    ''' Setup function for the music.py cog '''

    await bot.add_cog(MusicCog(bot))
