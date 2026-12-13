''' Reads the tags of downloaded files and finds their artwork: the picture embedded in the file first, then an
online lookup on Deezer (no key needed) '''

import asyncio
import json
import logging
import re
from pathlib import Path

import aiohttp

import config

logger = logging.getLogger(__name__)

CODEC_NAMES = {"mp3": "mp3", "flac": "flac", "aac": "aac", "opus": "opus", "vorbis": "ogg", "alac": "alac",
               "wmav2": "wma", "wmapro": "wma"}


async def _run(*command: str, timeout: float) -> bytes:
    ''' The output of a command; stderr is discarded '''
    process = await asyncio.create_subprocess_exec(
        *command, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL)
    output, _ = await asyncio.wait_for(process.communicate(), timeout)
    return output


def _codec_name(stream: dict) -> str:
    codec = stream.get("codec_name", "")
    return "wav" if codec.startswith("pcm") else CODEC_NAMES.get(codec, codec)


async def probe(path: Path) -> dict:
    ''' Tags and audio properties of a file (ffprobe); an empty dict when it cannot be read '''
    try:
        output = await _run("ffprobe", "-v", "error", "-print_format", "json", "-show_format", "-show_streams",
                            str(path), timeout=30)
        probed = json.loads(output)
    except Exception:
        return {}
    stream = next((s for s in probed.get("streams", []) if s.get("codec_type") == "audio"), {})
    container = probed.get("format", {})
    tags = {key.lower(): value for key, value in {**stream.get("tags", {}), **container.get("tags", {})}.items()}
    return {"duration": int(float(container.get("duration") or stream.get("duration") or 0)),
            "codec": _codec_name(stream),
            "bitRate": int(float(stream.get("bit_rate") or container.get("bit_rate") or 0) / 1000),
            "bitDepth": int(stream.get("bits_per_raw_sample") or 0) or int(stream.get("bits_per_sample") or 0),
            "samplingRate": int(stream.get("sample_rate") or 0),
            "channelCount": int(stream.get("channels") or 0),
            "artist": tags.get("artist") or tags.get("album_artist"),
            "title": tags.get("title"),
            "album": tags.get("album")}


def cover_of(path: Path) -> str | None:
    ''' The artwork stored next to a cached file, if any '''
    cover = path.with_suffix(".jpg")
    return str(cover) if cover.exists() else None


async def fetch_cover(query: str, path: Path, info: dict) -> None:
    ''' Stores the artwork of a cached file next to it, when one is found '''
    destination = path.with_suffix(".jpg")
    if await _extract_cover(path, destination):
        return
    try:
        await asyncio.wait_for(_online_cover(query, info, destination), config.ARTWORK_TIMEOUT_S)
    except asyncio.TimeoutError:
        logger.info("artwork lookup for %r took longer than %gs", query, config.ARTWORK_TIMEOUT_S)


async def _extract_cover(path: Path, destination: Path) -> bool:
    try:
        await _run("ffmpeg", "-y", "-loglevel", "error", "-nostdin", "-i", str(path), "-an", "-frames:v", "1",
                   "-vf", "scale='min(600,iw)':-2", str(destination), timeout=30)
    except Exception:
        pass
    found = destination.exists() and destination.stat().st_size > 0
    if not found:
        destination.unlink(missing_ok=True)
    return found


def _words(text: str | None) -> set[str]:
    text = re.sub(r"[\(\[][^\)\]]*[\)\]]", " ", text or "")  # "(Remastered 2011)" and the like
    return set(re.findall(r"\w+", text.casefold()))


def _matching_cover_url(results: list[dict], known_words: set[str]) -> str | None:
    ''' The cover of the first result whose title and artist words all occur in what we know about the song '''
    for item in results:
        title, artist = _words(item.get("title")), _words((item.get("artist") or {}).get("name"))
        if title and artist and title <= known_words and artist <= known_words:
            album = item.get("album") or {}
            url = album.get("cover_big") or album.get("cover_medium")
            if url:
                return url
    return None


async def _online_cover(query: str, info: dict, destination: Path) -> None:
    known_words = _words(" ".join([query, info.get("artist") or "", info.get("title") or ""]))
    if info.get("artist") and info.get("title"):
        query = f'artist:"{info["artist"]}" track:"{info["title"]}"'
    try:
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=15)) as session:
            async with session.get(f"{config.DEEZER_API}/search", params={"q": query, "limit": 10}) as response:
                results = (await response.json(content_type=None)).get("data", []) if response.status == 200 else []
            url = _matching_cover_url(results, known_words)
            if url is None:
                return
            async with session.get(url) as image:
                if image.status == 200 and image.content_type.startswith("image/"):
                    destination.write_bytes(await image.read())
    except Exception as e:
        logger.info("artwork lookup failed for %r: %s", query, e)
