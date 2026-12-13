''' The messages the bot sends, formatted as embeds '''

import logging

import discord

from subsonic import Album, Playlist, Song, get_cover_file, printable_duration

logger = logging.getLogger(__name__)

EMBED_COLOR = discord.Color(0x50C470)
EMBED_DESCRIPTION_LIMIT = 4096
LIST_LIMIT = EMBED_DESCRIPTION_LIMIT - len("**And 999 more...**")


def _embed(title: str, description: str | None, thumbnail: str | None) -> tuple[discord.Embed, discord.File]:
    ''' The embed, and the thumbnail file it shows (MISSING when there is none) '''
    if description is not None and len(description) > EMBED_DESCRIPTION_LIMIT:
        description = description[:EMBED_DESCRIPTION_LIMIT - 3] + "..."
    embed = discord.Embed(color=EMBED_COLOR, title=title, description=description)
    if thumbnail is None:
        return embed, discord.utils.MISSING
    embed.set_thumbnail(url="attachment://image.png")
    return embed, discord.File(thumbnail, filename="image.png")


async def reply(interaction: discord.Interaction, title: str, description: str | None = None,
                thumbnail: str | None = None, *, ephemeral: bool = False,
                view: discord.ui.View = discord.utils.MISSING) -> None:
    ''' Answers a command, or follows up when it was already answered (or deferred) '''
    embed, file = _embed(title, description, thumbnail)
    try:
        if interaction.response.is_done():
            await interaction.followup.send(embed=embed, file=file, ephemeral=ephemeral, view=view)
        else:
            await interaction.response.send_message(embed=embed, file=file, ephemeral=ephemeral, view=view)
    except discord.HTTPException as e:
        logger.error("Failed to send message %r: %s", title, e)


async def error(interaction: discord.Interaction, message: str) -> None:
    await reply(interaction, "Error", message, ephemeral=True)


async def post(channel: discord.abc.Messageable, title: str, description: str | None = None) -> None:
    ''' Sends a message to a channel, outside of any command '''
    embed, _ = _embed(title, description, None)
    await channel.send(embed=embed)


def numbered_list(entries: list[str], heading: str = "") -> str:
    ''' The entries numbered, as many as fit in an embed, then how many more there are '''
    output = heading
    for index, entry in enumerate(entries):
        line = f"{index + 1}. {entry}\n\n"
        if len(output + line) > LIST_LIMIT:
            return output + f"**And {len(entries) - index} more...**"
        output += line
    return output


async def song_added(interaction: discord.Interaction, song: Song, view: discord.ui.View) -> None:
    description = song.summary + (f"\n{song.quality}" if song.quality else "")
    await reply(interaction, f"{interaction.user.display_name} added track to queue", description,
                await song.cover_file(), view=view)


async def album_added(interaction: discord.Interaction, album: Album) -> None:
    description = (f"**{album.name}** - *{album.artist}*\n"
                   f"{album.song_count} songs ({printable_duration(album.duration)})")
    await reply(interaction, f"{interaction.user.display_name} added album to queue", description,
                await get_cover_file(album.cover_id))


async def playlist_added(interaction: discord.Interaction, playlist: Playlist) -> None:
    description = f"**{playlist.name}**\n{playlist.song_count} songs ({printable_duration(playlist.duration)})"
    await reply(interaction, f"{interaction.user.display_name} added playlist to queue", description,
                await get_cover_file(playlist.cover_id))


async def discography_added(interaction: discord.Interaction, artist: str, albums: list[Album]) -> None:
    entries = [f"**{album.name}**\n{album.song_count} songs ({printable_duration(album.duration)})"
               for album in albums]
    await reply(interaction, f"{interaction.user.display_name} added discography to queue",
                numbered_list(entries, f"**{artist}**\n{len(albums)} albums\n\n"),
                await get_cover_file(albums[0].cover_id))
