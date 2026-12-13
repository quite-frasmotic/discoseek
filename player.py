''' A player object that handles playback and data for its respective guild '''

import asyncio
import discord

import data
import logging

import loudness
import slsk
from swappable_source import FRAME_S, SwappableSource
from subsonic import Song, APIError, get_random_songs, get_similar_songs, stream

logger = logging.getLogger(__name__)

STREAM_STALL_S = 20  # a song streamed from Soulseek ends when its download makes no progress for this long

class Player():
    ''' Class that represents an audio player '''
    def __init__(self) -> None:
        self._data = {
            "current-song": None,
            "current-position": 0,
            "queue": [],
            "channel": None,
        }
        self._player_loop = None
        self._stopped = False
        self.playlist_task = None  # asyncio task that adds a Spotify/YouTube playlist to the queue

    @property
    def current_song(self) -> Song:
        '''The current song'''
        return self._data["current-song"]

    @current_song.setter
    def current_song(self, song: Song) -> None:
        self._data["current-song"] = song

    @property
    def current_position(self) -> int:
        ''' The current position for the current song, in seconds. '''
        return self._data["current-position"]

    @current_position.setter
    def current_position(self, position: int) -> None:
        ''' Set the current position for the current song, in seconds. '''
        self._data["current-position"] = position

    @property
    def queue(self) -> list[Song]:
        ''' The current audio queue. '''
        return self._data["queue"]

    @queue.setter
    def queue(self, value: list) -> None:
        self._data["queue"] = value

    @property
    def player_loop(self) -> asyncio.AbstractEventLoop:
        ''' The player loop '''
        return self._player_loop
    
    @player_loop.setter
    def player_loop(self, loop: asyncio.AbstractEventLoop) -> None:
        self._player_loop = loop

    @property
    def channel(self) -> discord.TextChannel:
        ''' The text channel to send player notifications to '''
        return self._data["channel"]

    @channel.setter
    def channel(self, channel: discord.TextChannel) -> None:
        self._data["channel"] = channel

    async def _send(self, title: str, description: str = None, thumbnail: str = None) -> None:
        ''' Sends a notification embed to the player's channel '''
        if self.channel is None:
            logger.warning("Cannot send player notification: no channel set")
            return
        embed = discord.Embed(color=discord.Color(0x50C470), title=title, description=description)
        file = discord.utils.MISSING
        if thumbnail is not None:
            try:
                file = discord.File(thumbnail, filename="image.png")
                embed.set_thumbnail(url="attachment://image.png")
            except Exception as e:
                logger.error(f"Failed to attach thumbnail: {e}")
        await self.channel.send(file=file, embed=embed)





    async def stream_track(self, song: Song, voice_client: discord.VoiceClient) -> None:
        ''' Streams a track from the Subsonic server to a connected voice channel, and updates guild data accordingly '''

        # Make sure the voice client is available and connected
        if voice_client is None:
            await self._send("Error", "Not currently connected to a voice channel.")
            return

        # Check if the voice client is still connected
        if not voice_client.is_connected():
            logger.error("Voice client is not connected")
            await self._send("Error", "Voice connection was lost. Please try again.")
            return

        # Make sure the bot isn't already playing music
        if voice_client.is_playing():
            await self._send("Error", "Already playing.")
            return

        # Get the stream from the Subsonic server, using the provided song's ID
        ffmpeg_options = {"before_options": "-reconnect 1 -reconnect_streamed 1 -reconnect_delay_max 5",
                           "options": f"-filter:a {loudness.stream_filter()}"}
        try:
            if slsk.is_local(song):
                # fetched from Soulseek/YouTube: play the cached file, or the download in progress
                audio_src = await self._local_source(song)
                if audio_src is None:
                    await self._send("Error", f"**{song.title}** is no longer in the cache and was skipped.")
                    await self.play_audio_queue(voice_client)
                    return
            else:
                stream_url = await stream(song.song_id)
                if not stream_url:
                    logger.error("Failed to get stream URL")
                    await self._send("Error", "Failed to get audio stream. Please try again.")
                    return

                audio_src = discord.FFmpegOpusAudio(stream_url, **ffmpeg_options)
        except APIError as err:
            logger.error(f"API Error streaming song, Code {err.errorcode}: {err.message}")
            await self._send("Error", f"API error while streaming song: {err.message}")
            return
        except Exception as e:
            logger.error(f"Unexpected error getting audio stream: {e}")
            await self._send("Error", "An error occurred while preparing the audio. Please try again.")
            return

        # Begin playing the song
        loop = asyncio.get_running_loop()
        self.player_loop = loop

        # Handle playback finished
        async def playback_finished(error):
            if error:
                logger.error(f"An error occurred while playing the audio: {error}")
                return

            if self._stopped:
                logger.debug("Playback stopped intentionally, not advancing queue.")
                self._stopped = False
                return

            logger.debug("Playback finished.")
            try:
                # Only proceed if voice client is still connected
                if voice_client and voice_client.is_connected():
                    await self.play_audio_queue(voice_client)
                else:
                    logger.warning("Voice client disconnected, cannot continue queue playback")
            except Exception as e:
                logger.error(f"Failed to schedule play_audio_queue: {e}")

        # Try to play the audio with retry logic
        max_attempts = 3
        attempt = 0

        while attempt < max_attempts:
            try:
                # Check again if voice client is still connected before playing
                if not voice_client.is_connected():
                    logger.error("Voice client disconnected before playing")
                    await self._send("Error", "Voice connection was lost. Please try again.")
                    return

                voice_client.play(audio_src, after=lambda e: loop.create_task(playback_finished(e)))
                logger.info(f"Started playing: {song.title} by {song.artist}")
                if slsk.is_local(song):
                    loop.create_task(self._continue_from_finished_file(song, audio_src, voice_client))
                return  # Success, exit the function
            except discord.ClientException as e:
                logger.error(f"Discord client exception while playing audio (attempt {attempt+1}): {e}")
                attempt += 1
                if attempt >= max_attempts:
                    await self._send("Error", "Failed to play audio after multiple attempts. Please try again.")
                    return
                await asyncio.sleep(1)  # Wait before retrying
            except Exception as err:
                logger.error(f"An error occurred while playing the audio: {err}")
                await self._send("Error", "An error occurred while playing the audio. Please try again.")
                return


    @staticmethod
    async def _local_source(song: slsk.LocalSong) -> SwappableSource | None:
        ''' The cached file of a fetched song; while it is still streamed, the download in progress, read as it
        grows and normalised in a single pass. None when the file is gone from the cache. '''
        stream = getattr(song, "stream", None)
        if song.path is None and stream is not None and stream.exists():
            return SwappableSource(discord.FFmpegOpusAudio(
                str(stream), before_options=f"-follow 1 -rw_timeout {STREAM_STALL_S * 1_000_000}",
                options=f"-vn -filter:a {loudness.stream_filter()}"))
        if song.path is None:
            await slsk.settled(song)  # the download is about to finish
        if song.path is None or not song.path.exists():
            return None
        return SwappableSource(discord.FFmpegOpusAudio(str(song.path), options=f"-vn -filter:a {loudness.file_filter(song.loudness)}"))

    async def _continue_from_finished_file(self, song: slsk.LocalSong, source: SwappableSource,
                                           voice_client: discord.VoiceClient) -> None:
        ''' A song that started before it was downloaded or measured continues from its file, with its
        measured loudness, once both are ready '''
        if getattr(song, "ready", None) is None or song.ready.done():
            return  # it is already playing from the finished file
        try:
            downloaded = await slsk.settled(song)
        except Exception as e:
            logger.error(f"Finishing {song.title} failed: {e}")
            downloaded = False
        if not downloaded or voice_client.source is not source:
            return  # the download failed (the stream has ended), or the song is over
        start = source.frames
        finished_file = discord.FFmpegOpusAudio(str(song.path), before_options=f"-ss {start * FRAME_S:.2f}",
                                                options=f"-vn -filter:a {loudness.file_filter(song.loudness)}")
        await asyncio.to_thread(source.swap, finished_file, start)
        logger.debug(f"{song.title} continues from its finished file at {start * FRAME_S:.1f}s")

    async def handle_autoplay(self, prev_song_id: str=None) -> bool:
        ''' Handles populating the queue when autoplay is enabled '''

        autoplay_mode = data.guild_properties(self.channel.guild.id).autoplay_mode
        queue = data.guild_data(self.channel.guild.id).player.queue
        logger.debug("Handling autoplay...")
        logger.debug(f"Autoplay mode: {autoplay_mode}")
        logger.debug(f"Queue: {queue}")
        # If queue is notempty or autoplay is disabled, don't handle autoplay
        if queue != [] or autoplay_mode is data.AutoplayMode.NONE:
            return False

        # If there was no previous song provided, we default back to selecting a random song
        if prev_song_id is None:
            autoplay_mode = data.AutoplayMode.RANDOM
            logging.info("No previous song ID provided. Defaulting to random.")

        songs = []

        try:
            match autoplay_mode:
                case data.AutoplayMode.RANDOM:
                    songs = await get_random_songs(size=1)
                case data.AutoplayMode.SIMILAR:
                    logger.debug(f"Prev song ID: {prev_song_id}")
                    songs = await get_similar_songs(song_id=prev_song_id, count=1)

        except APIError as err:
            logging.error(f"API Error fetching song for autoplay, Code {err.errorcode}: {err.message}")
        
        logger.debug(f"Autoplay song: {songs}")

        # If there's no match, throw an error
        if len(songs) == 0:
            await self._send("Error", "Failed to obtain a song for autoplay.")
            return False
        
        self.queue.append(songs[0])
        return True


    async def play_audio_queue(self, voice_client: discord.VoiceClient) -> None:
        ''' Plays the audio queue '''

        # Check if the bot is connected to a voice channel; it's the caller's responsibility to open a voice channel
        if voice_client is None:
            await self._send("Error", "Not currently connected to a voice channel.")
            return

        # Check if the bot is already playing something (a paused track counts: it continues on /resume)
        if voice_client.is_playing() or voice_client.is_paused():
            return

        # Check if the queue contains songs
        if self.queue != []:
            # Pop the first item from the queue and stream the track
            song = self.queue.pop(0)
            self.current_song = song
            await self.stream_track(song, voice_client)
        else:
            logger.debug("Queue is empty.")
            logger.debug("Current song: %s", self.current_song)
            if getattr(self, "playlist_task", None) is not None and not self.playlist_task.done():
                # more songs of a playlist are still being downloaded; they start playing when they arrive
                self.current_song = None
                return
            if self.current_song is not None:
                # similar-song autoplay needs a Subsonic id; cached Soulseek/YouTube songs have none
                prev_song_id = None if slsk.is_local(self.current_song) else self.current_song.song_id
                self.current_song = None
            else:
                prev_song_id = None
            # Handle autoplay if queue is empty
            if await self.handle_autoplay(prev_song_id=prev_song_id):
                await self.play_audio_queue(voice_client)
                return
            # If the queue is empty, playback has ended; we should let the user know
            await self._send("Playback ended")


    def stop(self, voice_client: discord.VoiceClient) -> None:
        ''' Stops playback without advancing the queue '''
        self._stopped = True
        self.current_song = None
        voice_client.stop()

    async def skip_track(self, voice_client: discord.VoiceClient, announce: bool=True) -> None:
        ''' Skips the current track and plays the next one in the queue '''

        # Check if the bot is connected to a voice channel; it's the caller's responsibility to open a voice channel
        if voice_client is None:
            await self._send("Error", "Not currently connected to a voice channel.")
            return
        logger.debug("Skipping track...")
        # Check if the bot is already playing something
        if voice_client.is_playing() or voice_client.is_paused():
            voice_client.stop()
            if announce:
                await self._send("Skipped track")
        else:
            await self._send("Error", "No track is playing.")


