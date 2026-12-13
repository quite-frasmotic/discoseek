''' Fetches songs that are not in the Subsonic library through the sockseek daemon: Soulseek first, then
YouTube (the daemon's yt-dlp fallback). Results are copied into the cache (see cache.py).

A search string is sent as one song search ("Artist - Song" is split into artist and title by sockseek).
YouTube links are given to sockseek as they are; a playlist link yields many songs. Spotify links are read
with SpotAPI (spotify.py) and each track is searched as an "Artist - Title" string; with SPOTAPI=0 they are
given to sockseek as they are.
'''

import asyncio
import logging
import shutil
from pathlib import Path
from typing import AsyncIterator

import config
from audio import loudness
from sockseek import cache, client, media, spotify
from sockseek.client import SockseekError
from sockseek.song import LocalSong

logger = logging.getLogger(__name__)

ONE_HOUR_S = 3600

_downloads: dict[str, asyncio.Task] = {}
_measurements: dict[str, asyncio.Task] = {}


def _clean_query(text: str) -> str:
    ''' Whitespace collapsed; no "=" (sockseek reads "key=value" pairs) and no leading "-" (it would look like an
    option) '''
    return " ".join((text or "").replace("=", " ").split()).lstrip("- ")


def _uses_spotapi(input_type: str) -> bool:
    return input_type == "Spotify" and config.SPOTAPI


async def _spotify_search_strings(link: str, limit: int) -> list[str]:
    try:
        return await spotify.resolve(link, limit)
    except spotify.SpotifyError as e:
        raise SockseekError(f"Spotify: {e}") from e


async def _ingest(key: str, query: str, result: client.Result) -> Path:
    ''' Moves a downloaded file into the cache, with its artwork and metadata '''
    destination = cache.path_for(key, result.path.suffix)
    partial = destination.with_name(destination.name + ".part")
    await asyncio.to_thread(shutil.copyfile, result.path, partial)
    partial.replace(destination)
    result.path.unlink(missing_ok=True)
    await media.fetch_cover(query, destination, await media.probe(destination))
    cache.write_meta(key, {"source": result.source, "query": query, "loudness": None})
    return destination


async def _measure(key: str, path: Path) -> dict | None:
    ''' The loudness of a cached file; simultaneous requests for one file share one measurement '''
    task = _measurements.get(key)
    if task is None:
        task = asyncio.create_task(_measure_and_store(key, path))
        _measurements[key] = task
        task.add_done_callback(lambda _: _measurements.pop(key, None))
    return await asyncio.shield(task)


async def _measure_and_store(key: str, path: Path) -> dict | None:
    measured = await loudness.measure(path)
    if measured is not None:
        cache.write_meta(key, cache.read_meta(key) | {"loudness": measured})
    return measured


async def _finish_download(song: LocalSong, download: asyncio.Task) -> bool:
    ''' Waits for a streamed song's download; False when it failed '''
    try:
        path = await asyncio.shield(download)
    except Exception as e:
        logger.error("downloading %r failed: %s", song.query, e)
        return False
    if path is None:
        return False
    cache.evict(keep=path)
    song.complete(path, await media.probe(path), media.cover_of(path))
    return True


async def _finalize(song: LocalSong, download: asyncio.Task | None) -> bool:
    ''' Waits for a streamed song's download, then measures the loudness of a new file.
    False when the download failed. '''
    if download is not None and not await _finish_download(song, download):
        return False
    if config.NORMALIZE_AUDIO and song.loudness is None:
        song.loudness = await _measure(song.key, song.path)
    return True


async def _cached_song(key: str, query: str, path: Path, cached: bool) -> LocalSong:
    ''' A song for a file in the cache; a file that is not measured yet is measured in the background '''
    meta = cache.read_meta(key)
    song = LocalSong.create(key, query, meta.get("source", "cache"), await media.probe(path), path=path,
                            loudness=meta.get("loudness"), cached=cached, cover_path=media.cover_of(path))
    if config.NORMALIZE_AUDIO and song.loudness is None:
        song.ready = asyncio.create_task(_finalize(song, None))
    return song


async def _download(key: str, query: str, input_type: str, stream_to: asyncio.Future | None) -> Path | None:
    async with client.session(query, input_type, 1, timeout=config.SLSK_TIMEOUT_S,
                              idle_timeout=config.SLSK_TIMEOUT_S, stream_to=stream_to) as results:
        async for result in results:
            return await _ingest(key, query, result)
    logger.info("nothing found for %r", query)
    return None


def _start_download(key: str, query: str, input_type: str) -> tuple[asyncio.Task, asyncio.Future | None]:
    ''' The download of a song, shared by identical simultaneous requests, and the future of its stream
    (None unless streaming is on and this request started the download) '''
    task = _downloads.get(key)
    if task is not None:
        return task, None
    stream_to = asyncio.get_running_loop().create_future() if config.SOCKSEEK_STREAM else None
    task = asyncio.create_task(_download(key, query, input_type, stream_to))
    _downloads[key] = task
    task.add_done_callback(lambda _: _downloads.pop(key, None))
    return task, stream_to


async def _downloaded_song(key: str, query: str, input_type: str) -> LocalSong | None:
    ''' Downloads a song; with streaming on, returns it as soon as it can be played while it downloads '''
    task, stream_to = _start_download(key, query, input_type)
    if stream_to is not None:
        await asyncio.wait({task, stream_to}, return_when=asyncio.FIRST_COMPLETED)
        if not task.done():
            song = LocalSong.create(key, query, "soulseek", {}, stream=stream_to.result())
            song.ready = asyncio.create_task(_finalize(song, task))
            return song
    path = await asyncio.shield(task)
    if path is None:
        return None
    cache.evict(keep=path)
    return await _cached_song(key, query, path, cached=False)


async def _searchable(query: str, input_type: str) -> tuple[str, str]:
    ''' A Spotify link becomes an "Artist - Title" search string (a playlist/album link gives its first track);
    a search string is cleaned '''
    if _uses_spotapi(input_type):
        query = (await _spotify_search_strings(query, 1))[0]
        input_type = "String"
    return (_clean_query(query) if input_type == "String" else query.strip()), input_type


async def fetch_song(query: str, input_type: str = "String") -> LocalSong | None:
    ''' One song (cache, Soulseek, then YouTube), or None when nothing was found.
    input_type is "String" (a search string) or "Spotify"/"YouTube" (a link; a playlist link gives its first song).
    Raises SockseekError when the daemon cannot be used (or a Spotify link cannot be read). '''
    query, input_type = await _searchable(query, input_type)
    if not query:
        return None
    key = cache.key_of(query)
    path = cache.lookup(key)
    if path is None:
        return await _downloaded_song(key, query, input_type)
    cache.mark_used(path)
    return await _cached_song(key, query, path, cached=True)


async def _ingested_song(origin: str, result: client.Result) -> LocalSong:
    ''' A song of a playlist or album (origin: its link or search string), named after its tags '''
    key = cache.key_of(f"{origin}|{result.path.name}")
    info = await media.probe(result.path)
    query = " - ".join(tag for tag in (info.get("artist"), info.get("title")) if tag) or result.path.stem
    path = await _ingest(key, query, result)
    cache.evict(keep=path)
    return await _cached_song(key, query, path, cached=False)


async def _fetch_settled(query: str, errors: list[Exception]) -> LocalSong | None:
    ''' A song that is completely downloaded, so it holds its place in the concurrency limit until then '''
    try:
        song = await fetch_song(query)
        return song if song is not None and await song.settled() else None
    except SockseekError as e:
        errors.append(e)
    except Exception as e:
        logger.error("fetching %r failed: %s", query, e)
    return None


async def _fetch_spotify_collection(link: str, limit: int) -> AsyncIterator[LocalSong]:
    ''' The tracks of a Spotify playlist/album are searched a few at a time; each song is yielded as soon as it
    is downloaded (in no particular order). Tracks that are not found are skipped. '''
    queries = await _spotify_search_strings(link, limit)
    gate = asyncio.Semaphore(config.SPOTAPI_CONCURRENCY)
    errors: list[Exception] = []

    async def fetch_one(query: str) -> LocalSong | None:
        async with gate:
            return await _fetch_settled(query, errors)

    tasks = [asyncio.create_task(fetch_one(query)) for query in queries]
    yielded = 0
    try:
        for finished in asyncio.as_completed(tasks):
            song = await finished
            if song is not None:
                yielded += 1
                yield song
        if yielded == 0 and errors:
            raise errors[0]
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)


async def fetch_collection(link: str, input_type: str) -> AsyncIterator[LocalSong]:
    ''' Yields the songs of a Spotify/YouTube playlist or album link as they finish downloading (in no particular
    order), at most PLAYLIST_MAX_SONGS. Raises SockseekError when nothing could be read. '''
    link = link.strip()
    limit = config.PLAYLIST_MAX_SONGS
    if _uses_spotapi(input_type):
        async for song in _fetch_spotify_collection(link, limit):
            yield song
        return
    count = 0
    async with client.session(link, input_type, limit, timeout=ONE_HOUR_S,
                              idle_timeout=config.PLAYLIST_IDLE_TIMEOUT_S) as results:
        async for result in results:
            yield await _ingested_song(link, result)
            count += 1
            if count >= limit:
                break


async def fetch_album(terms: str) -> AsyncIterator[LocalSong]:
    ''' Yields the songs of the Soulseek album best matching the search terms as they finish downloading
    (sockseek picks one folder). Raises SockseekError when the daemon cannot be used. '''
    query = _clean_query(terms)
    async with client.session(query, "String", 1, mode="Album", timeout=ONE_HOUR_S,
                              idle_timeout=config.PLAYLIST_IDLE_TIMEOUT_S) as results:
        async for result in results:
            yield await _ingested_song(f"album|{query}", result)
