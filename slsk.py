''' Fetches songs that are not in the Subsonic library through the sockseek daemon (HTTP API, see
sockseek_api.py): Soulseek first, then YouTube (the daemon's yt-dlp fallback). Results are copied into a
size-limited cache in this container.

A search string is sent to sockseek as one song search ("Artist - Song" is split into artist and title by
sockseek). YouTube links are given to sockseek as they are; a playlist link yields many songs.
Spotify links are read with SpotAPI (spotify.py, no Spotify credentials needed) and each track is then
searched as an "Artist - Title" string; with SPOTAPI=0 they are given to sockseek as they are.

Settings (all optional; see sockseek_api.py for the connection settings):
    SLSK_CACHE_DIR (default cache/songs), SLSK_CACHE_MAX_MB (default 500),
    SLSK_TIMEOUT_S (default 150, one song), PLAYLIST_MAX_SONGS (default 100),
    PLAYLIST_IDLE_TIMEOUT_S (default 300, a playlist is abandoned when no song finishes for this long),
    SPOTAPI (default 1) and SPOTAPI_CONCURRENCY (default 3), see spotify.py,
    DEEZER_API (artwork lookup, default https://api.deezer.com)
'''

import aiohttp
import asyncio
import hashlib
import json
import logging
import os
import re
import shutil
from typing import AsyncIterator
from urllib.parse import parse_qs, urlparse
from pathlib import Path

from util import env  # noqa: F401  (loads data.env into the environment)
import loudness
import sockseek_api
import spotify
from sockseek_api import SockseekError, enabled  # noqa: F401
from subsonic import Song

logger = logging.getLogger(__name__)

CACHE_DIR = Path(os.getenv("SLSK_CACHE_DIR", "cache/songs"))
CACHE_MAX_BYTES = int(float(os.getenv("SLSK_CACHE_MAX_MB", "500")) * 1_000_000)
SLSK_TIMEOUT = int(os.getenv("SLSK_TIMEOUT_S") or 150)
PLAYLIST_MAX_SONGS = int(os.getenv("PLAYLIST_MAX_SONGS") or 100)
PLAYLIST_IDLE_TIMEOUT = int(os.getenv("PLAYLIST_IDLE_TIMEOUT_S") or 300)
AUDIO_EXT = {".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav", ".aac", ".wma", ".webm"}
SOURCE_LABEL = {"soulseek": "Soulseek", "youtube": "YouTube"}
DEEZER_API = os.getenv("DEEZER_API", "https://api.deezer.com").rstrip("/")  # artwork lookup, no key needed


def clean_query(text: str) -> str:
    ''' The search string sent to sockseek: whitespace collapsed; no "=" (sockseek reads "key=value"
    pairs) and no leading "-" (it would look like an option) '''
    return " ".join((text or "").replace("=", " ").split()).lstrip("- ")


class LocalSong(Song):
    ''' A song that was fetched from Soulseek or YouTube and lives in the local cache '''
    def __init__(self, key: str, query: str, path: Path, source: str, info: dict,
                 measured: dict | None = None, cached: bool = False, cover_file: str | None = None) -> None:
        label = SOURCE_LABEL.get(source, "Cache")
        super().__init__({"id": f"local:{key}", "title": info.get("title") or query,
                          "artist": info.get("artist") or label, "album": info.get("album") or label,
                          "duration": info.get("duration", 0), "suffix": info.get("codec", ""),
                          "bitRate": info.get("bitRate", 0), "bitDepth": info.get("bitDepth", 0),
                          "samplingRate": info.get("samplingRate", 0), "channelCount": info.get("channelCount", 0)})
        self.path = path
        self.source = source
        self.query = query  # the search string, to fetch the file again when it was evicted from the cache
        self.cover_file = cover_file
        self.loudness = measured
        self._origin = label + (", cached" if cached else "")

    @property
    def quality(self) -> str:
        base = super().quality
        return f"{base} · {self._origin}" if base else self._origin


def is_local(song) -> bool:
    return isinstance(song, LocalSong)


# ---- cache ---------------------------------------------------------------------------------
def _key(query: str) -> str:
    return hashlib.sha1(query.casefold().encode()).hexdigest()[:16]


def _meta_path(key: str) -> Path:
    return CACHE_DIR / f"{key}.json"  # source and loudness measurement of the cached file


def _read_meta(key: str) -> dict:
    try:
        return json.loads(_meta_path(key).read_text())
    except Exception:
        return {}


def _lookup(key: str) -> Path | None:
    for p in CACHE_DIR.glob(f"{key}.*"):
        if p.suffix in AUDIO_EXT and p.is_file():
            return p
    return None


def _in_use() -> set[Path]:
    ''' Cached files that are the current song or in a queue (including queues loaded from disk) '''
    import data  # imported here: data imports player, which imports this module
    paths: set[Path] = set()
    for guild in data._guild_data_instances.values():
        for s in [guild.player.current_song, *guild.player.queue]:
            if is_local(s):
                paths.add(s.path)
    for props in data._guild_property_instances.values():
        for s in props.queue or []:
            if is_local(s):
                paths.add(s.path)
    return paths


def _evict(keep: Path | None = None) -> None:
    ''' Deletes the least recently used files until the cache is within the limit. Files that are
    queued or playing are kept, so the cache can exceed the limit while they alone are larger. '''
    files = [p for p in CACHE_DIR.iterdir() if p.is_file() and p.suffix in AUDIO_EXT]
    total = sum(p.stat().st_size for p in files)
    if total <= CACHE_MAX_BYTES:
        return
    protected = _in_use() | ({keep} if keep else set())
    for p in sorted(files, key=lambda p: p.stat().st_mtime):
        if total <= CACHE_MAX_BYTES:
            break
        if p in protected:
            continue
        total -= p.stat().st_size
        p.unlink(missing_ok=True)
        p.with_suffix(".json").unlink(missing_ok=True)
        p.with_suffix(".jpg").unlink(missing_ok=True)
        logger.debug("cache: evicted %s", p.name)


# ---- file info -----------------------------------------------------------------------------
_CODEC_NAMES = {"mp3": "mp3", "flac": "flac", "aac": "aac", "opus": "opus", "vorbis": "ogg", "alac": "alac",
                "wmav2": "wma", "wmapro": "wma"}


async def _probe(path: Path) -> dict:
    ''' Tags and audio properties of a file (ffprobe); an empty dict when it cannot be read '''
    try:
        proc = await asyncio.create_subprocess_exec(
            "ffprobe", "-v", "error", "-print_format", "json", "-show_format", "-show_streams", str(path),
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL)
        out, _ = await asyncio.wait_for(proc.communicate(), 30)
        j = json.loads(out)
        st = next((s for s in j.get("streams", []) if s.get("codec_type") == "audio"), {})
        fmt = j.get("format", {})
        tags = {k.lower(): v for k, v in {**st.get("tags", {}), **fmt.get("tags", {})}.items()}
        codec = st.get("codec_name", "")
        codec = "wav" if codec.startswith("pcm") else _CODEC_NAMES.get(codec, codec)
        return {"duration": int(float(fmt.get("duration") or st.get("duration") or 0)),
                "codec": codec,
                "bitRate": int(float(st.get("bit_rate") or fmt.get("bit_rate") or 0) / 1000),
                "bitDepth": int(st.get("bits_per_raw_sample") or 0) or int(st.get("bits_per_sample") or 0),
                "samplingRate": int(st.get("sample_rate") or 0),
                "channelCount": int(st.get("channels") or 0),
                "artist": tags.get("artist") or tags.get("album_artist"),
                "title": tags.get("title"), "album": tags.get("album")}
    except Exception:
        return {}


# ---- artwork -------------------------------------------------------------------------------
# Like Navidrome: the picture embedded in the file first, then an online lookup (Deezer, no key needed).
async def _extract_cover(path: Path, dest: Path) -> bool:
    try:
        proc = await asyncio.create_subprocess_exec(
            "ffmpeg", "-y", "-loglevel", "error", "-nostdin", "-i", str(path), "-an", "-frames:v", "1",
            "-vf", "scale='min(600,iw)':-2", str(dest),
            stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL)
        await asyncio.wait_for(proc.communicate(), 30)
    except Exception:
        pass
    ok = dest.exists() and dest.stat().st_size > 0
    if not ok:
        dest.unlink(missing_ok=True)
    return ok


def _tokens(text: str) -> set[str]:
    text = re.sub(r"[\(\[][^\)\]]*[\)\]]", " ", text or "")  # "(Remastered 2011)" and the like
    return set(re.findall(r"\w+", text.casefold()))


async def _online_cover(query: str, info: dict, dest: Path) -> bool:
    ''' Looks the song up on Deezer. A result is accepted only when its title and artist words all
    occur in what we know about the song (the search string and the file's tags). '''
    known = _tokens(" ".join([query, info.get("artist") or "", info.get("title") or ""]))
    q = (f'artist:"{info["artist"]}" track:"{info["title"]}"' if info.get("artist") and info.get("title") else query)
    try:
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=15)) as session:
            async with session.get(f"{DEEZER_API}/search", params={"q": q, "limit": 10}) as r:
                results = (await r.json(content_type=None)).get("data", []) if r.status == 200 else []
            for item in results:
                title, artist = _tokens(item.get("title")), _tokens((item.get("artist") or {}).get("name"))
                if not title or not artist or not (title <= known and artist <= known):
                    continue
                url = (item.get("album") or {}).get("cover_big") or (item.get("album") or {}).get("cover_medium")
                if not url:
                    continue
                async with session.get(url) as img:
                    data = await img.read() if img.status == 200 and img.content_type.startswith("image/") else b""
                if data:
                    dest.write_bytes(data)
                    return True
    except Exception as e:
        logger.info("artwork lookup failed for %r: %s", query, e)
    return False


async def _fetch_cover(query: str, path: Path, info: dict) -> None:
    dest = path.with_suffix(".jpg")
    if not await _extract_cover(path, dest):
        await _online_cover(query, info, dest)


# ---- links ---------------------------------------------------------------------------------
INPUT_TYPES = {"spotify": "Spotify", "youtube": "YouTube"}  # querytype -> sockseek input type


def check_link(text: str, kind: str) -> tuple[bool, bool]:
    ''' (is a valid link of that kind, points to a playlist/album). kind is "spotify" or "youtube" '''
    try:
        url = urlparse(text.strip())
    except ValueError:
        return False, False
    if url.scheme not in ("http", "https") or not url.hostname:
        return False, False
    host = url.hostname.lower()
    if kind == "spotify":
        if not (host == "spotify.com" or host.endswith(".spotify.com") or host == "spotify.link"):
            return False, False
        return True, "/playlist/" in url.path or "/album/" in url.path
    if kind == "youtube":
        if not (host == "youtu.be" or host == "youtube.com" or host.endswith(".youtube.com")):
            return False, False
        return True, "list" in parse_qs(url.query) or url.path.rstrip("/") == "/playlist"
    return False, False


# ---- fetching ------------------------------------------------------------------------------
_inflight: dict[str, asyncio.Task] = {}


async def _ingest(key: str, query: str, result: sockseek_api.Result) -> Path:
    ''' Copies a downloaded file into the cache, with its loudness measurement, artwork and source '''
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    dest = CACHE_DIR / f"{key}{result.path.suffix.lower()}"
    tmp = dest.with_name(dest.name + ".part")
    await asyncio.to_thread(shutil.copyfile, result.path, tmp)
    tmp.replace(dest)
    result.path.unlink(missing_ok=True)
    measured = await loudness.measure(dest) if loudness.ENABLED else None
    await _fetch_cover(query, dest, await _probe(dest))
    _meta_path(key).write_text(json.dumps({"source": result.source, "query": query, "loudness": measured}))
    return dest


async def _download(key: str, query: str, input_type: str) -> Path | None:
    async with sockseek_api.session(query, input_type, 1, timeout=SLSK_TIMEOUT, idle_timeout=SLSK_TIMEOUT) as songs:
        async for result in songs:
            return await _ingest(key, query, result)
    logger.info("nothing found for %r", query)
    return None


def _song(key: str, query: str, path: Path, meta: dict, info: dict, cached: bool) -> LocalSong:
    cover = path.with_suffix(".jpg")
    return LocalSong(key, query, path, meta.get("source", "cache"), info, meta.get("loudness"), cached,
                     str(cover) if cover.exists() else None)


async def fetch_song(query: str, input_type: str = "String") -> LocalSong | None:
    ''' Returns one song as a local file (cache, Soulseek, then YouTube), or None if nothing was found.
    input_type is "String" (a search string) or "Spotify"/"YouTube" (a link; a playlist link gives its first song).
    Raises SockseekError when the daemon cannot be used (or a Spotify link cannot be read). '''
    if input_type == "Spotify" and spotify.available():
        # SpotAPI turns the link into "Artist - Title"; a playlist/album link gives its first track
        try:
            query = (await spotify.resolve(query, 1))[0]
        except spotify.SpotifyError as e:
            raise SockseekError(f"Spotify: {e}") from e
        input_type = "String"
    query = clean_query(query) if input_type == "String" else query.strip()
    if not query:
        return None
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    key = _key(query)
    path = _lookup(key)
    cached = path is not None
    if path:
        os.utime(path)  # most recently used
    else:
        task = _inflight.get(key)
        if task is None:  # identical simultaneous requests share one download
            task = asyncio.create_task(_download(key, query, input_type))
            _inflight[key] = task
            task.add_done_callback(lambda _t, k=key: _inflight.pop(k, None))
        path = await asyncio.shield(task)
        if path is None:
            return None
        _evict(keep=path)
    return _song(key, query, path, _read_meta(key), await _probe(path), cached)


async def _fetch_spotify_playlist(link: str, limit: int) -> AsyncIterator[LocalSong]:
    ''' The tracks of a Spotify playlist/album, read with SpotAPI, are searched a few at a time; each song is
    yielded as soon as it is downloaded (in no particular order). Tracks that are not found are skipped. '''
    try:
        queries = await spotify.resolve(link, limit)
    except spotify.SpotifyError as e:
        raise SockseekError(f"Spotify: {e}") from e
    gate = asyncio.Semaphore(spotify.CONCURRENCY)
    errors: list[Exception] = []

    async def one(query: str) -> LocalSong | None:
        async with gate:
            try:
                return await fetch_song(query)
            except SockseekError as e:
                errors.append(e)
            except Exception as e:
                logger.error("fetching %r failed: %s", query, e)
            return None

    tasks = [asyncio.create_task(one(q)) for q in queries]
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
        for t in tasks:
            t.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)


async def fetch_playlist(link: str, input_type: str, limit: int | None = None) -> AsyncIterator[LocalSong]:
    ''' Yields the songs of a Spotify/YouTube playlist link as they finish downloading (in no particular
    order), at most `limit` (default PLAYLIST_MAX_SONGS). Raises SockseekError when nothing could be read. '''
    limit = limit or PLAYLIST_MAX_SONGS
    link = link.strip()
    if input_type == "Spotify" and spotify.available():
        async for song in _fetch_spotify_playlist(link, limit):
            yield song
        return
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    count = 0
    async with sockseek_api.session(link, input_type, limit, timeout=3600, idle_timeout=PLAYLIST_IDLE_TIMEOUT) as songs:
        async for result in songs:
            key = _key(f"{link}|{result.name}")
            info = await _probe(result.path)
            query = " - ".join(x for x in (info.get("artist"), info.get("title")) if x) or result.path.stem
            path = await _ingest(key, query, result)
            _evict(keep=path)
            yield _song(key, query, path, _read_meta(key), await _probe(path), False)
            count += 1
            if count >= limit:
                break
