''' Client for the Subsonic API of the music library '''

import hashlib
import logging
import secrets
from dataclasses import dataclass, field
from pathlib import Path

import aiohttp

import config

logger = logging.getLogger(__name__)

API_VERSION = "1.15.0"
COVER_NOT_FOUND = "resources/cover_not_found.jpg"
COVER_CACHE_DIR = Path("cache")
ERROR_CONTENT_TYPES = ("text/xml", "application/xml", "application/json", "text/json")


class APIError(Exception):
    ''' The Subsonic server answered with an error '''

    def __init__(self, code: int, message: str) -> None:
        super().__init__(f"Subsonic error {code}: {message}")
        self.code = code
        self.message = message


def printable_duration(seconds: int) -> str:
    return f"{seconds // 60:02d}:{seconds % 60:02d}"


@dataclass
class Song:
    song_id: str
    title: str = "Unknown Track"
    artist: str = "Unknown Artist"
    album: str = "Unknown Album"
    cover_id: str = ""
    duration: int = 0
    suffix: str = ""
    bitrate: int = 0
    bit_depth: int = 0
    sampling_rate: int = 0
    channels: int = 0

    @classmethod
    def from_json(cls, item: dict) -> "Song":
        return cls(
            song_id=item.get("id", ""),
            title=item.get("title") or cls.title,
            artist=item.get("artist") or cls.artist,
            album=item.get("album") or cls.album,
            cover_id=item.get("coverArt", ""),
            duration=item.get("duration", 0),
            suffix=item.get("suffix", ""),
            bitrate=item.get("bitRate", 0),
            bit_depth=item.get("bitDepth", 0),
            sampling_rate=item.get("samplingRate", 0),
            channels=item.get("channelCount", 0),
        )

    @property
    def summary(self) -> str:
        ''' "**Title** - *Artist*" and the album with the duration on a second line '''
        return f"**{self.title}** - *{self.artist}*\n{self.album} ({printable_duration(self.duration)})"

    @property
    def quality(self) -> str:
        ''' The audio format, e.g. "FLAC · 16-bit/44.1 kHz · 912 kbps" (empty when the server does not tell) '''
        parts = []
        if self.suffix:
            parts.append(self.suffix.upper())
        if self.sampling_rate:
            rate = f"{self.sampling_rate / 1000:g} kHz"
            parts.append(f"{self.bit_depth}-bit/{rate}" if self.bit_depth else rate)
        if self.bitrate:
            parts.append(f"{self.bitrate} kbps")
        if self.channels == 1:
            parts.append("mono")
        return " · ".join(parts)

    async def cover_file(self) -> str:
        return await get_cover_file(self.cover_id)


@dataclass
class Album:
    album_id: str
    name: str
    artist: str
    cover_id: str
    song_count: int
    duration: int
    songs: list[Song] = field(default_factory=list)

    @classmethod
    def from_json(cls, item: dict) -> "Album":
        return cls(
            album_id=item.get("id", ""),
            name=item.get("name", "Unknown Album"),
            artist=item.get("artist", "Unknown Artist"),
            cover_id=item.get("coverArt", ""),
            song_count=item.get("songCount", 0),
            duration=item.get("duration", 0),
            songs=[Song.from_json(song) for song in item.get("song", [])],
        )


@dataclass
class Playlist:
    playlist_id: str
    name: str
    cover_id: str
    song_count: int
    duration: int
    songs: list[Song] = field(default_factory=list)

    @classmethod
    def from_json(cls, item: dict) -> "Playlist":
        songs = [Song.from_json(song) for song in item.get("entry", [])]
        cover_id = item.get("coverArt") or (songs[0].cover_id if songs else "")
        return cls(
            playlist_id=item.get("id", ""),
            name=item.get("name", "Unknown Playlist"),
            cover_id=cover_id,
            song_count=item.get("songCount", 0),
            duration=item.get("duration", 0),
            songs=songs,
        )


@dataclass
class SearchResults:
    songs: list[Song]
    albums: list[Album]
    artist_names: list[str]


_session: aiohttp.ClientSession | None = None


def _http() -> aiohttp.ClientSession:
    global _session
    if _session is None:
        _session = aiohttp.ClientSession()
    return _session


async def close_session() -> None:
    global _session
    if _session is not None:
        await _session.close()
        _session = None


def _auth_params() -> dict:
    ''' Token mode sends MD5(password + salt), as the Subsonic API requires; plaintext mode sends the password '''
    params = {"u": config.SUBSONIC_USER, "c": "discodrome", "f": "json", "v": API_VERSION}
    if config.SUBSONIC_AUTH_MODE == "token":
        salt = secrets.token_hex(16)
        params["t"] = hashlib.md5((config.SUBSONIC_PASSWORD + salt).encode()).hexdigest()
        params["s"] = salt
    elif config.SUBSONIC_AUTH_MODE == "plaintext":
        params["p"] = config.SUBSONIC_PASSWORD
    else:
        raise ValueError(f"SUBSONIC_AUTH_MODE must be 'plaintext' or 'token', got {config.SUBSONIC_AUTH_MODE!r}")
    return params


def _url(endpoint: str) -> str:
    return f"{config.SUBSONIC_SERVER}/rest/{endpoint}"


async def _get(endpoint: str, **params) -> dict:
    ''' The "subsonic-response" object of a request; raises APIError when the server reports an error '''
    async with _http().get(_url(endpoint), params=_auth_params() | params) as response:
        response.raise_for_status()
        body = (await response.json())["subsonic-response"]
    if body["status"] != "ok":
        error = body.get("error", {})
        raise APIError(error.get("code", 0), error.get("message", "Unknown error"))
    return body


async def ping() -> None:
    await _get("ping.view")


async def search(query: str, *, artist_count: int = 0, album_count: int = 0, song_count: int = 0) -> SearchResults:
    body = await _get("search3.view", query=query,
                      artistCount=artist_count, albumCount=album_count, songCount=song_count)
    found = body.get("searchResult3", {})
    return SearchResults(
        songs=[Song.from_json(song) for song in found.get("song", [])],
        albums=[Album.from_json(album) for album in found.get("album", [])],
        artist_names=[artist.get("name", "Unknown Artist") for artist in found.get("artist", [])],
    )


async def get_playlists() -> list[Playlist]:
    ''' The playlists of the Subsonic user, without their songs '''
    body = await _get("getPlaylists.view")
    return [Playlist.from_json(item) for item in body.get("playlists", {}).get("playlist", [])]


async def get_playlist(playlist_id: str) -> Playlist:
    body = await _get("getPlaylist.view", id=playlist_id)
    return Playlist.from_json(body["playlist"])


async def get_album(album_id: str) -> Album:
    body = await _get("getAlbum.view", id=album_id)
    return Album.from_json(body["album"])


async def get_discography(artist_name: str) -> list[Album]:
    ''' All albums, with their songs, of the artist best matching the name; empty when there is none '''
    body = await _get("search3.view", query=artist_name, artistCount=1, albumCount=0, songCount=0)
    artists = body.get("searchResult3", {}).get("artist", [])
    if not artists:
        return []
    artist = (await _get("getArtist.view", id=artists[0]["id"]))["artist"]
    return [await get_album(album["id"]) for album in artist.get("album", [])]


async def get_random_songs(count: int) -> list[Song]:
    body = await _get("getRandomSongs.view", size=count)
    return [Song.from_json(song) for song in body.get("randomSongs", {}).get("song", [])]


async def get_similar_songs(song_id: str, count: int) -> list[Song]:
    body = await _get("getSimilarSongs.view", id=song_id, count=count)
    return [Song.from_json(song) for song in body.get("similarSongs", {}).get("song", [])]


async def get_cover_file(cover_id: str, size: int = 300) -> str:
    ''' The path of the cached cover art, or of a placeholder when there is none '''
    if not cover_id:
        return COVER_NOT_FOUND
    target = COVER_CACHE_DIR / f"{cover_id}.jpg"
    if target.exists():
        return str(target)
    params = _auth_params() | {"id": cover_id, "size": size}
    async with _http().get(_url("getCoverArt"), params=params) as response:
        if response.status != 200 or not response.content_type.startswith("image/"):
            return COVER_NOT_FOUND
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(await response.read())
    return str(target)


async def stream_url(song_id: str) -> str:
    ''' The URL ffmpeg streams the song from; raises APIError when the server refuses it '''
    params = _auth_params() | {"id": song_id}
    async with _http().get(_url("stream.view"), params=params, timeout=aiohttp.ClientTimeout(total=20)) as response:
        response.raise_for_status()
        if response.content_type in ERROR_CONTENT_TYPES:
            raise APIError(0, f"cannot stream song {song_id}: {await response.text()}")
        return str(response.url)


async def download_song(song_id: str, destination: Path) -> bool:
    ''' Downloads the original file of a song; False when the server refused '''
    params = _auth_params() | {"id": song_id}
    async with _http().get(_url("download"), params=params, timeout=aiohttp.ClientTimeout(total=300)) as response:
        if response.status != 200 or response.content_type in ERROR_CONTENT_TYPES:
            logger.error("Failed to download song %s: HTTP %s", song_id, response.status)
            return False
        destination.parent.mkdir(parents=True, exist_ok=True)
        with open(destination, "wb") as file:
            async for chunk in response.content.iter_chunked(1 << 16):
                file.write(chunk)
    return True
