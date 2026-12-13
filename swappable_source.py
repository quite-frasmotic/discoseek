''' An audio source whose input can be replaced while it plays, without a gap '''

import discord

FRAME_S = 0.02  # discord.py plays one 20 ms Opus frame per read


class SwappableSource(discord.AudioSource):
    ''' Plays an Opus source and counts its frames. swap() continues the song from another source, e.g. the
    finished file instead of a stream, or the same file with a better loudness normalisation. '''

    def __init__(self, source: discord.AudioSource) -> None:
        self._source = source
        self._next: tuple[discord.AudioSource, int] | None = None
        self._closed = False
        self.frames = 0

    @property
    def position(self) -> float:
        ''' Seconds played '''
        return self.frames * FRAME_S

    def is_opus(self) -> bool:
        return True

    def read(self) -> bytes:
        if self._next is not None:
            self._switch()
        data = self._source.read()
        if not data and self._next is not None:  # the old input ended while a swap was waiting
            self._switch()
            data = self._source.read()
        if data:
            self.frames += 1
        return data

    def swap(self, source: discord.AudioSource, start_frame: int) -> None:
        ''' Continues with `source`, which starts at frame `start_frame` of the song. Blocks while it catches up
        with the playback, so call it in a worker thread; the switch itself happens in the next read. '''
        while start_frame < self.frames and source.read():
            start_frame += 1
        self._next = (source, start_frame)
        if self._closed:
            self._discard_next()

    def cleanup(self) -> None:
        self._closed = True
        self._source.cleanup()
        self._discard_next()

    def _switch(self) -> None:
        source, at = self._next
        self._next = None
        while at < self.frames and source.read():  # skip what was played while it caught up
            at += 1
        old, self._source = self._source, source
        old.cleanup()

    def _discard_next(self) -> None:
        pending, self._next = self._next, None
        if pending is not None:
            pending[0].cleanup()
