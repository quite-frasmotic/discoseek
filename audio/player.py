''' The audio player of a guild: its queue, playback and autoplay '''

import asyncio
import contextlib
import logging
from enum import Enum
from typing import AsyncIterator

import discord

import ui
from audio import loudness
from audio.source import FRAME_S, SwappableSource
from sockseek.client import SockseekError
from sockseek.song import LocalSong, is_local
from subsonic import APIError, Song, get_random_songs, get_similar_songs, stream_url

logger = logging.getLogger(__name__)

STREAM_STALL_S = 20  # a song streamed from Soulseek ends when its download makes no progress for this long
RECONNECT_OPTIONS = "-reconnect 1 -reconnect_streamed 1 -reconnect_delay_max 5"


class AutoplayMode(Enum):
    NONE = 0
    RANDOM = 1
    SIMILAR = 2


def _library_source(url: str) -> discord.AudioSource:
    return discord.FFmpegOpusAudio(url, before_options=RECONNECT_OPTIONS,
                                   options=f"-filter:a {loudness.stream_filter()}")


def _file_source(song: LocalSong, start_frame: int = 0) -> discord.FFmpegOpusAudio:
    return discord.FFmpegOpusAudio(str(song.path), before_options=f"-ss {start_frame * FRAME_S:.2f}",
                                   options=f"-vn -filter:a {loudness.file_filter(song.loudness)}")


def _growing_file_source(song: LocalSong) -> discord.FFmpegOpusAudio:
    ''' The download in progress, read as it grows and normalised in a single pass '''
    return discord.FFmpegOpusAudio(str(song.stream),
                                   before_options=f"-follow 1 -rw_timeout {STREAM_STALL_S * 1_000_000}",
                                   options=f"-vn -filter:a {loudness.stream_filter()}")


async def _local_source(song: LocalSong) -> SwappableSource | None:
    ''' The cached file of a fetched song, or its download in progress; None when the file left the cache '''
    if song.is_streaming():
        return SwappableSource(_growing_file_source(song))
    if song.path is None:
        await song.settled()  # the download is about to finish
    if song.path is None or not song.path.exists():
        return None
    return SwappableSource(_file_source(song))


async def _audio_source(song: Song) -> discord.AudioSource | None:
    if is_local(song):
        return await _local_source(song)
    return _library_source(await stream_url(song.song_id))


class Player:

    def __init__(self) -> None:
        self.queue: list[Song] = []
        self.current_song: Song | None = None
        self.autoplay_mode = AutoplayMode.NONE
        self.channel: discord.abc.Messageable | None = None
        self._collection_task: asyncio.Task | None = None
        self._swap_task: asyncio.Task | None = None

    async def notify(self, title: str, description: str | None = None) -> None:
        ''' Sends a message to the channel the player was last used from '''
        if self.channel is None:
            logger.warning("Cannot send player notification %r: no channel set", title)
            return
        await ui.post(self.channel, title, description)

    async def play_next(self, voice_client: discord.VoiceClient) -> None:
        ''' Starts the next song of the queue, unless a song is playing (or paused) '''
        if voice_client.is_playing() or voice_client.is_paused():
            return
        if self.queue:
            self.current_song = self.queue.pop(0)
            await self._play(self.current_song, voice_client)
            return
        previous, self.current_song = self.current_song, None
        if self.is_adding_collection():
            return  # the next song starts when it is downloaded
        if await self._queue_autoplay_song(previous):
            await self.play_next(voice_client)
            return
        await self.notify("Playback ended")

    def clear(self) -> None:
        ''' Empties the queue and stops adding the songs of a playlist or album '''
        if self.is_adding_collection():
            self._collection_task.cancel()
        self.queue.clear()

    def is_adding_collection(self) -> bool:
        return self._collection_task is not None and not self._collection_task.done()

    def start_adding_collection(self, songs: AsyncIterator[Song], description: str,
                                voice_client: discord.VoiceClient) -> None:
        ''' Adds the songs of a playlist or album to the queue as they finish downloading, in the background '''
        self._collection_task = asyncio.create_task(self._add_collection(songs, description, voice_client))

    async def _add_collection(self, songs: AsyncIterator[Song], description: str,
                              voice_client: discord.VoiceClient) -> None:
        added = 0
        try:
            async with contextlib.aclosing(songs) as downloaded:
                async for song in downloaded:
                    if not voice_client.is_connected():
                        break
                    self.queue.append(song)
                    added += 1
                    await self.play_next(voice_client)
        except SockseekError as e:
            logger.error("Adding %s failed: %s", description, e)
            if added == 0:
                await self.notify("Error", f"sockseek failed: {e}")
        except Exception:
            logger.exception("Adding %s failed", description)
        finally:
            self._collection_task = None
        if added == 0 and voice_client.is_connected():
            await self.notify("Download", f"Nothing could be downloaded for {description}.")

    async def _play(self, song: Song, voice_client: discord.VoiceClient) -> None:
        try:
            source = await _audio_source(song)
        except Exception as e:
            logger.exception("Preparing the audio of %s failed", song.title)
            await self.notify("Error", f"Could not play **{song.title}**: {e}")
            return
        if source is None:
            await self.notify("Error", f"**{song.title}** is no longer in the cache and was skipped.")
            await self.play_next(voice_client)
            return
        try:
            self._start_playback(song, source, voice_client)
        except discord.ClientException as e:
            logger.error("Starting playback of %s failed: %s", song.title, e)
            await self.notify("Error", "Voice connection was lost. Please try again.")

    def _start_playback(self, song: Song, source: discord.AudioSource, voice_client: discord.VoiceClient) -> None:
        loop = asyncio.get_running_loop()

        def after(error: Exception | None) -> None:  # runs in discord.py's audio thread
            asyncio.run_coroutine_threadsafe(self._on_playback_finished(error, voice_client), loop)

        voice_client.play(source, after=after)
        logger.info("Started playing: %s by %s", song.title, song.artist)
        if is_local(song):
            self._swap_task = asyncio.create_task(self._continue_from_finished_file(song, source, voice_client))

    async def _on_playback_finished(self, error: Exception | None, voice_client: discord.VoiceClient) -> None:
        if error:
            logger.error("An error occurred while playing the audio: %s", error)
            return
        if voice_client.is_connected():
            await self.play_next(voice_client)

    async def _continue_from_finished_file(self, song: LocalSong, source: SwappableSource,
                                           voice_client: discord.VoiceClient) -> None:
        ''' A song that started before it was downloaded or measured continues from its file, with its measured
        loudness, once both are ready '''
        if song.ready is None or song.ready.done():
            return  # it is already playing from the finished file
        try:
            downloaded = await song.settled()
        except Exception as e:
            logger.error("Finishing %s failed: %s", song.title, e)
            return
        if not downloaded or voice_client.source is not source:
            return  # the download failed (the stream has ended), or the song is over
        start_frame = source.frames
        await asyncio.to_thread(source.swap, _file_source(song, start_frame), start_frame)
        logger.debug("%s continues from its finished file at %.1fs", song.title, start_frame * FRAME_S)

    async def _queue_autoplay_song(self, previous: Song | None) -> bool:
        ''' Adds a song chosen by autoplay to the queue; False when autoplay is off or found nothing '''
        if self.autoplay_mode is AutoplayMode.NONE:
            return False
        try:
            songs = await self._autoplay_candidates(previous)
        except APIError as e:
            logger.error("Fetching a song for autoplay failed: %s", e)
            songs = []
        if not songs:
            await self.notify("Error", "Failed to obtain a song for autoplay.")
            return False
        self.queue.append(songs[0])
        return True

    async def _autoplay_candidates(self, previous: Song | None) -> list[Song]:
        ''' Similar songs need a library song to start from; otherwise a random song is chosen '''
        if self.autoplay_mode is AutoplayMode.SIMILAR and previous is not None and not is_local(previous):
            return await get_similar_songs(previous.song_id, count=1)
        return await get_random_songs(count=1)
