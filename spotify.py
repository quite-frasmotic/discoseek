''' Spotify links without Spotify API credentials: SpotAPI (https://github.com/Aran404/SpotAPI) reads the public
catalogue anonymously, and each track becomes an "Artist - Title" search string that is then fetched through
sockseek like any other search (Soulseek first, then YouTube). Nothing is downloaded from Spotify.

Settings (environment / data.env):
    SPOTAPI (1; 0 = give Spotify links to sockseek as they are, which needs Spotify credentials in the daemon)
    SPOTAPI_CONCURRENCY (default 3, tracks of a playlist/album that are searched at the same time)
'''

import asyncio
import contextlib
import logging
import os
import re

import aiohttp

from util import env  # noqa: F401  (loads data.env into the environment)

logger = logging.getLogger(__name__)

ENABLED = os.getenv("SPOTAPI", "1").strip().lower() not in ("0", "false", "no", "off")
CONCURRENCY = max(1, int(os.getenv("SPOTAPI_CONCURRENCY") or 3))
SHORT_HOSTS = {"spotify.link", "www.spotify.link", "spoti.fi"}
_OPEN_URL = re.compile(r"https?://open\.spotify\.com/(?:intl-[a-z-]+/)?(?:track|album|playlist)/[A-Za-z0-9]+")
_BROWSER_UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"


class SpotifyError(Exception):
    ''' The link could not be read through SpotAPI '''


def available() -> bool:
    if not ENABLED:
        return False
    try:
        import spotapi  # noqa: F401
    except ImportError:
        logger.warning("SPOTAPI is on, but the spotapi package is not installed")
        return False
    return True


def _names(group) -> list[str]:
    ''' Artist names of a SpotAPI "artists" object (an object with .items, each with .profile.name) '''
    names = []
    for item in getattr(group, "items", None) or []:
        name = getattr(getattr(item, "profile", None), "name", None)
        if name:
            names.append(name)
    return names


def _search_string(title: str | None, *groups) -> str | None:
    ''' "Artist - Title" with the first (main) artist only: extra artists make Soulseek searches miss '''
    if not title:
        return None
    for group in groups:
        names = _names(group)
        if names:
            return f"{names[0]} - {title}"
    return title


async def _expand(link: str) -> str:
    ''' Short links (spotify.link) are not understood by SpotAPI; follows them to the open.spotify.com URL '''
    try:
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=20), headers={"User-Agent": _BROWSER_UA}) as session:
            async with session.get(link, allow_redirects=True) as r:
                if r.url.host == "open.spotify.com":
                    return str(r.url)
                found = _OPEN_URL.search(await r.text(errors="replace"))
                if found:
                    return found.group(0)
    except (aiohttp.ClientError, asyncio.TimeoutError) as e:
        raise SpotifyError(f"could not open the short link: {e}") from e
    raise SpotifyError("the short link does not lead to a Spotify track, album or playlist")


async def resolve(link: str, limit: int) -> list[str]:
    ''' The search strings ("Artist - Title") of a Spotify track, album or playlist link, at most `limit`.
    Raises SpotifyError when the link cannot be read (private or unavailable item, Spotify changed, ...) '''
    try:
        from spotapi import Public
    except ImportError as e:
        raise SpotifyError("the spotapi package is not installed") from e

    link = link.strip()
    try:
        if (link.split("//")[-1].split("/")[0].lower()) in SHORT_HOSTS:
            link = await _expand(link)
        res = Public.parse_url(link)
        strings: list[str] = []
        if res.kind == "track":
            t = await Public.get_track(res.uri)
            s = _search_string(t.name, getattr(t, "first_artist", None), getattr(t, "other_artists", None))
            strings = [s] if s else []
        elif res.kind in ("playlist", "album"):
            pages = (Public.get_playlist_tracks(res.uri, limit=100) if res.kind == "playlist"
                     else Public.get_album_tracks(res.uri))
            async with contextlib.aclosing(pages) as stream:
                async for page in stream:
                    for t in page:
                        s = _search_string(t.name, getattr(t, "artists", None))
                        if s:
                            strings.append(s)
                    if len(strings) >= limit:
                        break
        else:
            raise SpotifyError(f"Spotify {res.kind} links are not supported; use a track, album or playlist link")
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
