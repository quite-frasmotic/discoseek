''' A song fetched from Soulseek or YouTube, which lives in the local cache '''

import asyncio
from dataclasses import dataclass
from pathlib import Path

from subsonic import COVER_NOT_FOUND, Song

SOURCE_LABELS = {"soulseek": "Soulseek", "youtube": "YouTube"}


@dataclass(kw_only=True)
class LocalSong(Song):
    ''' While the song is streamed, path is None and stream is the file being downloaded. ready is a task that
    finishes (True, or False when the download failed) once the file is in the cache and its loudness is measured. '''
    key: str
    query: str  # the search string, to fetch the file again when it was evicted from the cache
    source: str = "cache"
    path: Path | None = None
    cover_path: str | None = None
    loudness: dict | None = None
    cached: bool = False
    stream: Path | None = None
    ready: asyncio.Task | None = None

    @classmethod
    def create(cls, key: str, query: str, source: str, info: dict, **fields) -> "LocalSong":
        song = cls(song_id=f"local:{key}", key=key, query=query, source=source, **fields)
        song.describe(info)
        return song

    def describe(self, info: dict) -> None:
        ''' Takes the tags and audio properties of the file (see media.probe) '''
        self.title = info.get("title") or self.query
        self.artist = info.get("artist") or self._source_label
        self.album = info.get("album") or self._source_label
        self.duration = info.get("duration", 0)
        self.suffix = info.get("codec", "")
        self.bitrate = info.get("bitRate", 0)
        self.bit_depth = info.get("bitDepth", 0)
        self.sampling_rate = info.get("samplingRate", 0)
        self.channels = info.get("channelCount", 0)

    def complete(self, path: Path, info: dict, cover_path: str | None) -> None:
        ''' The download of a streamed song finished '''
        self.path = path
        self.cover_path = cover_path
        self.describe(info)

    async def settled(self) -> bool:
        ''' Waits until the song is in the cache and measured; False when its download failed '''
        return True if self.ready is None else await asyncio.shield(self.ready)

    def is_streaming(self) -> bool:
        return self.path is None and self.stream is not None and self.stream.exists()

    @property
    def _source_label(self) -> str:
        return SOURCE_LABELS.get(self.source, "Cache")

    @property
    def quality(self) -> str:
        origin = self._source_label + (", cached" if self.cached else "")
        audio = super().quality
        return f"{audio} · {origin}" if audio else origin

    async def cover_file(self) -> str:
        if self.cover_path and Path(self.cover_path).exists():
            return self.cover_path
        return COVER_NOT_FOUND

    def __getstate__(self) -> dict:
        ''' Queues are saved to disk; the download in progress is not '''
        return {**self.__dict__, "stream": None, "ready": None}


def is_local(song: Song | None) -> bool:
    return isinstance(song, LocalSong)
