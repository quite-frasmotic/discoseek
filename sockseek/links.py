''' Recognises the Spotify and YouTube links that sockseek can read '''

from dataclasses import dataclass
from urllib.parse import parse_qs, urlparse


@dataclass(frozen=True)
class Link:
    input_type: str  # the sockseek input type: "Spotify" or "YouTube"
    is_collection: bool  # a playlist or an album


def _is_spotify_host(host: str) -> bool:
    return host in ("spotify.com", "spotify.link", "spoti.fi") or host.endswith(".spotify.com")


def _is_youtube_host(host: str) -> bool:
    return host in ("youtu.be", "youtube.com") or host.endswith(".youtube.com")


def parse(text: str) -> Link | None:
    ''' The link in the text, or None when the text is not a Spotify or YouTube link '''
    try:
        url = urlparse(text.strip())
    except ValueError:
        return None
    if url.scheme not in ("http", "https") or not url.hostname:
        return None
    host = url.hostname.lower()
    if _is_spotify_host(host):
        return Link("Spotify", "/playlist/" in url.path or "/album/" in url.path)
    if _is_youtube_host(host):
        return Link("YouTube", "list" in parse_qs(url.query) or url.path.rstrip("/") == "/playlist")
    return None
