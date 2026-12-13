''' Sends a track's audio file, for the "Download" button and the /download command.

Up to the upload limit (DOWNLOAD_MAX_MB, or the server's limit when that is lower) the file is posted in a new
message. Larger files are uploaded to a Zipline instance as a temporary file and the link is posted.
'''

import contextlib
import logging
import os
import re
import unicodedata
import uuid
from pathlib import Path
from typing import AsyncIterator

import aiohttp
import discord

import config
import subsonic
from sockseek import fetch
from sockseek.song import LocalSong, is_local

logger = logging.getLogger(__name__)

TEMP_DIR = Path("cache/dl")
UNSAFE_FILE_NAME_CHARS = re.compile(r'[\\/:*?"<>|\x00-\x1f]')
UPLOAD_TIMEOUT_S = 900
BUTTON_TIMEOUT_S = 12 * 3600

_preparing: set[str] = set()


def _file_name(song: subsonic.Song, suffix: str) -> str:
    name = UNSAFE_FILE_NAME_CHARS.sub("_", f"{song.artist} - {song.title}").strip(" .")[:120] or "track"
    return name + suffix


def _upload_name(name: str) -> str:
    ''' The name Zipline stores as the "original name": plain ASCII with spaces kept, since the multipart encoding
    would turn anything else into %XX text that Zipline stores literally '''
    stem, suffix = os.path.splitext(name)
    stem = unicodedata.normalize("NFKD", stem).encode("ascii", "ignore").decode()
    stem = " ".join(UNSAFE_FILE_NAME_CHARS.sub(" ", stem).split()) or "track"
    return stem + re.sub(r"[^A-Za-z0-9.]", "", suffix)


async def _upload_to_zipline(path: Path, name: str) -> str | None:
    ''' Uploads a file and returns its link. The link gets a random name (spaces in the song name cannot break
    it) and the browser still downloads the file under the song name. '''
    if not config.ZIPLINE_TOKEN:
        logger.error("File upload skipped: ZIPLINE_TOKEN is not set")
        return None
    headers = {"Authorization": config.ZIPLINE_TOKEN, "X-Zipline-Deletes-At": config.ZIPLINE_EXPIRY,
               "X-Zipline-Format": "random", "X-Zipline-Original-Name": "true"}
    try:
        form = aiohttp.FormData(quote_fields=False)
        with open(path, "rb") as file:
            form.add_field("file", file, filename=_upload_name(name))
            async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=UPLOAD_TIMEOUT_S)) as session:
                async with session.post(f"{config.ZIPLINE_URL}/api/upload", data=form, headers=headers) as response:
                    if response.status != 200:
                        body = " ".join((await response.text()).split())[:200]
                        logger.error("Zipline upload failed: HTTP %s %s", response.status, body)
                        return None
                    uploaded = (await response.json(content_type=None))["files"][0]
                    return uploaded["url"] if isinstance(uploaded, dict) else uploaded  # v4: objects, v3: URLs
    except (aiohttp.ClientError, OSError, ValueError, KeyError) as e:
        logger.error("Zipline upload failed: %s", e)
        return None


async def _cached_file(song: LocalSong) -> Path | None:
    ''' The file of a fetched song, fetched again when it was evicted from the cache '''
    await song.settled()
    if song.path is None or not song.path.exists():
        refetched = await fetch.fetch_song(song.query)
        if refetched is None:
            return None
        song.path = refetched.path
    return song.path


@contextlib.asynccontextmanager
async def _audio_file(song: subsonic.Song) -> AsyncIterator[Path | None]:
    ''' The song's file; a library song is downloaded to a temporary file that is deleted afterwards '''
    if is_local(song):
        yield await _cached_file(song)
        return
    temporary = TEMP_DIR / f"{uuid.uuid4().hex}.{song.suffix or 'audio'}"
    try:
        yield temporary if await subsonic.download_song(song.song_id, temporary) else None
    finally:
        temporary.unlink(missing_ok=True)


async def _send_file(interaction: discord.Interaction, song: subsonic.Song, path: Path) -> None:
    title = f"**{song.title}** - *{song.artist}*"
    name = _file_name(song, path.suffix)
    size = path.stat().st_size
    limit = min(config.DOWNLOAD_MAX_BYTES, interaction.guild.filesize_limit) if interaction.guild \
        else config.DOWNLOAD_MAX_BYTES
    if size <= limit:
        await interaction.followup.send(title, file=discord.File(path, filename=name))
        return
    link = await _upload_to_zipline(path, name)
    if link is None:
        await interaction.followup.send("The file is too large for Discord and the upload to the file host failed.",
                                        ephemeral=True)
        return
    await interaction.followup.send(f"{title}\n{size / 1_000_000:.1f} MB is too large for Discord. "
                                    f"Download link (expires in {config.ZIPLINE_EXPIRY}): {link}")


async def send_track_file(interaction: discord.Interaction, song: subsonic.Song) -> None:
    ''' Posts the song's audio file in a new message, or a download link when it is too large '''
    if not interaction.response.is_done():
        await interaction.response.defer(thinking=True)
    if song.song_id in _preparing:
        await interaction.followup.send("This track is already being prepared; try again in a moment.", ephemeral=True)
        return
    _preparing.add(song.song_id)
    try:
        async with _audio_file(song) as path:
            if path is None:
                await interaction.followup.send("Could not get the file for this track.", ephemeral=True)
            else:
                await _send_file(interaction, song, path)
    except Exception:
        logger.exception("Track download failed")
        await interaction.followup.send("Preparing the download failed and has been logged to console.", ephemeral=True)
    finally:
        _preparing.discard(song.song_id)


class DownloadView(discord.ui.View):
    ''' The "Download" button; it stops working after BUTTON_TIMEOUT_S or when the bot restarts '''

    def __init__(self, song: subsonic.Song) -> None:
        super().__init__(timeout=BUTTON_TIMEOUT_S)
        self.song = song

    @discord.ui.button(label="Download", emoji="⬇️", style=discord.ButtonStyle.secondary)
    async def download(self, interaction: discord.Interaction, _button: discord.ui.Button) -> None:
        await send_track_file(interaction, self.song)
