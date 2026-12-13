''' The "Download" button of the "added to queue" message and the /download command: sends the track's
audio file.

Up to the upload limit (20 MB, or the server's limit when that is lower) the file is posted in a new Discord
message. Larger files are uploaded to a Zipline instance (a temporary file) and the link is posted.

Settings (environment / data.env): ZIPLINE_URL (default https://ephemeral.frasmotic.io), ZIPLINE_TOKEN (your
Zipline API token; without it large files cannot be sent), ZIPLINE_EXPIRY (how long the upload is kept, e.g.
1h, 1d, 7d; default 1d), DOWNLOAD_MAX_MB (default 20)
'''

import asyncio
import logging
import os
import re
import unicodedata
import uuid
from pathlib import Path

import aiohttp
import discord

import slsk
import subsonic
from util import env  # noqa: F401  (loads data.env into the environment)

logger = logging.getLogger(__name__)

ZIPLINE_URL = (os.getenv("ZIPLINE_URL") or "https://ephemeral.frasmotic.io").rstrip("/")
ZIPLINE_TOKEN = os.getenv("ZIPLINE_TOKEN") or ""
ZIPLINE_EXPIRY = os.getenv("ZIPLINE_EXPIRY") or "1d"
MAX_BYTES = int(float(os.getenv("DOWNLOAD_MAX_MB") or 20) * 1_000_000)
TMP_DIR = Path("cache/dl")


def _file_name(song, ext: str) -> str:
    name = re.sub(r'[\\/:*?"<>|\x00-\x1f]', "_", f"{song.artist} - {song.title}").strip(" .")[:120] or "track"
    return name + ext


def _upload_name(name: str) -> str:
    ''' The file name sent with an upload, which Zipline stores as the "original name". It is plain ASCII with
    spaces kept: the multipart encoding would turn anything else into %XX text that Zipline stores literally. '''
    stem, ext = os.path.splitext(name)
    stem = unicodedata.normalize("NFKD", stem).encode("ascii", "ignore").decode()
    stem = " ".join(re.sub(r'[\\/:*?"<>|\x00-\x1f]', " ", stem).split()) or "track"
    return stem + re.sub(r"[^A-Za-z0-9.]", "", ext)


async def upload_temp(path: Path, name: str) -> str | None:
    ''' Uploads a file to the Zipline instance (POST /api/upload) and returns its link.
    Name format "random" (the link has a random name, so spaces in the song name cannot break it) and
    "add original name" (the browser still downloads it under the song name) are set per upload. '''
    if not ZIPLINE_TOKEN:
        logger.error("File upload skipped: ZIPLINE_TOKEN is not set")
        return None
    headers = {"Authorization": ZIPLINE_TOKEN, "X-Zipline-Deletes-At": ZIPLINE_EXPIRY,
               "X-Zipline-Format": "random", "X-Zipline-Original-Name": "true"}
    try:
        form = aiohttp.FormData(quote_fields=False)  # keep the file name as it is (no %XX encoding)
        with open(path, "rb") as f:
            form.add_field("file", f, filename=_upload_name(name))
            async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=900)) as session:
                async with session.post(f"{ZIPLINE_URL}/api/upload", data=form, headers=headers) as r:
                    text = await r.text()
                    if r.status != 200:
                        logger.error("Zipline upload failed: HTTP %s %s", r.status, re.sub(r"\s+", " ", text)[:200])
                        return None
                    first = (await r.json(content_type=None))["files"][0]
                    return first["url"] if isinstance(first, dict) else first  # v4: objects, v3: plain URLs
    except Exception as e:
        logger.error("Zipline upload failed: %s", e)
        return None


async def _local_file(song) -> tuple[Path | None, bool]:
    ''' (file, is_temporary). Fetched songs come from the cache (fetched again if evicted),
    library songs are downloaded from the Subsonic server '''
    if slsk.is_local(song):
        await slsk.settled(song)  # a streamed song is still downloading
        if song.path is None or not song.path.exists():
            again = await slsk.fetch_song(song.query)
            if again is None:
                return None, False
            song.path = again.path
        return song.path, False
    tmp = TMP_DIR / f"{uuid.uuid4().hex}.{getattr(song, '_suffix', '') or 'audio'}"
    server_name = await subsonic.download_song(song.song_id, tmp)
    if server_name is None:
        tmp.unlink(missing_ok=True)
        return None, True
    return tmp, True


_busy: set[str] = set()


async def send_track_file(interaction: discord.Interaction, song) -> None:
    ''' Posts the song's audio file in a new message, or a download link when it is too large '''
    if not interaction.response.is_done():
        await interaction.response.defer(thinking=True)
    if song.song_id in _busy:
        await interaction.followup.send("This track is already being prepared; try again in a moment.", ephemeral=True)
        return
    _busy.add(song.song_id)
    path, temporary = None, False
    try:
        path, temporary = await _local_file(song)
        if path is None:
            await interaction.followup.send("Could not get the file for this track.", ephemeral=True)
            return
        name = _file_name(song, path.suffix)
        size = path.stat().st_size
        limit = min(MAX_BYTES, interaction.guild.filesize_limit) if interaction.guild else MAX_BYTES
        title = f"**{song.title}** - *{song.artist}*"
        if size <= limit:
            await interaction.followup.send(title, file=discord.File(path, filename=name))
        else:
            link = await upload_temp(path, name)
            if link is None:
                await interaction.followup.send("The file is too large for Discord and the upload to the file host failed.", ephemeral=True)
            else:
                await interaction.followup.send(f"{title}\n{size / 1_000_000:.1f} MB is too large for Discord. "
                                                f"Download link (expires in {ZIPLINE_EXPIRY}): {link}")
    except Exception as e:
        logger.error("Track download failed: %s", e)
        await interaction.followup.send("Preparing the download failed and has been logged to console.", ephemeral=True)
    finally:
        _busy.discard(song.song_id)
        if temporary and path is not None:
            path.unlink(missing_ok=True)


class DownloadView(discord.ui.View):
    def __init__(self, song) -> None:
        super().__init__(timeout=12 * 3600)  # the button stops working after that (or when the bot restarts)
        self.song = song

    @discord.ui.button(label="Download", emoji="⬇️", style=discord.ButtonStyle.secondary)
    async def download(self, interaction: discord.Interaction, button: discord.ui.Button) -> None:
        await send_track_file(interaction, self.song)
