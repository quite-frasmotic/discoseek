''' Spotify links without Spotify API credentials: SpotAPI (https://github.com/Aran404/SpotAPI) reads the public
catalogue anonymously, and each track becomes an "Artist - Title" search string that is then fetched through
sockseek like any other search. Nothing is downloaded from Spotify.
'''

import asyncio
import contextlib
import logging
import re
from urllib.parse import urlparse

import aiohttp
from spotapi import Public

logger = logging.getLogger(__name__)

SHORT_HOSTS = {"spotify.link", "www.spotify.link", "spoti.fi"}
OPEN_URL = re.compile(r"https?://open\.spotify\.com/(?:intl-[a-z-]+/)?(?:track|album|playlist)/[A-Za-z0-9]+")
BROWSER_USER_AGENT = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"


class SpotifyError(Exception):
    ''' The link could not be read through SpotAPI '''


def _artist_names(artists) -> list[str]:
    ''' Names of a SpotAPI "artists" object (an object with .items, each with .profile.name) '''
    items = getattr(artists, "items", None) or []
    return [name for item in items if (name := getattr(getattr(item, "profile", None), "name", None))]


def _search_string(title: str | None, *artist_groups) -> str | None:
    ''' "Artist - Title" with the first (main) artist only: extra artists make Soulseek searches miss '''
    if not title:
        return None
    for group in artist_groups:
        names = _artist_names(group)
        if names:
            return f"{names[0]} - {title}"
    return title


async def _expand_short_link(link: str) -> str:
    ''' SpotAPI does not understand short links (spotify.link); follows them to the open.spotify.com URL '''
    try:
        timeout = aiohttp.ClientTimeout(total=20)
        async with aiohttp.ClientSession(timeout=timeout, headers={"User-Agent": BROWSER_USER_AGENT}) as session:
            async with session.get(link, allow_redirects=True) as response:
                if response.url.host == "open.spotify.com":
                    return str(response.url)
                found = OPEN_URL.search(await response.text(errors="replace"))
                if found:
                    return found.group(0)
    except (aiohttp.ClientError, asyncio.TimeoutError) as e:
        raise SpotifyError(f"could not open the short link: {e}") from e
    raise SpotifyError("the short link does not lead to a Spotify track, album or playlist")


async def _track_strings(uri: str) -> list[str]:
    track = await Public.get_track(uri)
    found = _search_string(track.name, getattr(track, "first_artist", None), getattr(track, "other_artists", None))
    return [found] if found else []


async def _collection_strings(kind: str, uri: str, limit: int) -> list[str]:
    pages = Public.get_playlist_tracks(uri, limit=100) if kind == "playlist" else Public.get_album_tracks(uri)
    strings: list[str] = []
    async with contextlib.aclosing(pages) as stream:
        async for page in stream:
            for track in page:
                found = _search_string(track.name, getattr(track, "artists", None))
                if found:
                    strings.append(found)
            if len(strings) >= limit:
                break
    return strings


async def _search_strings(link: str, limit: int) -> list[str]:
    if (urlparse(link).hostname or "").lower() in SHORT_HOSTS:
        link = await _expand_short_link(link)
    parsed = Public.parse_url(link)
    if parsed.kind == "track":
        return await _track_strings(parsed.uri)
    if parsed.kind in ("playlist", "album"):
        return await _collection_strings(parsed.kind, parsed.uri, limit)
    raise SpotifyError(f"Spotify {parsed.kind} links are not supported; use a track, album or playlist link")


async def resolve(link: str, limit: int) -> list[str]:
    ''' The search strings ("Artist - Title") of a Spotify track, album or playlist link, at most `limit`.
    Raises SpotifyError when the link cannot be read (private or unavailable item, Spotify changed, ...) '''
    link = link.strip()
    try:
        strings = await _search_strings(link, limit)
    except SpotifyError:
        raise
    except ValueError as e:
        raise SpotifyError(str(e)) from e
    except Exception as e:  # SpotAPIError, HTTP/transport and parsing errors
        logger.error("SpotAPI failed for %s: %s: %s", link, type(e).__name__, e)
        raise SpotifyError(f"Spotify did not return this item ({type(e).__name__}: {e})") from e
    if not strings:
        raise SpotifyError("no playable tracks were found in this link")
    return strings[:limit]
