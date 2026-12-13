''' The player of each guild. Queues and autoplay modes are saved to disk on shutdown and loaded on start. '''

import logging
import pickle
from pathlib import Path
from typing import Iterator

from audio.player import Player
from subsonic import Song

logger = logging.getLogger(__name__)

STATE_FILE = Path("guild_properties.pickle")

_players: dict[int, Player] = {}


def player(guild_id: int) -> Player:
    if guild_id not in _players:
        _players[guild_id] = Player()
    return _players[guild_id]


def songs_in_use() -> Iterator[Song]:
    ''' The current and queued songs of all guilds '''
    for guild_player in _players.values():
        if guild_player.current_song is not None:
            yield guild_player.current_song
        yield from guild_player.queue


def save() -> None:
    state = {guild_id: {"queue": guild_player.queue, "autoplay_mode": guild_player.autoplay_mode}
             for guild_id, guild_player in _players.items()}
    try:
        STATE_FILE.write_bytes(pickle.dumps(state, protocol=pickle.HIGHEST_PROTOCOL))
        logger.info("Guild state saved.")
    except (OSError, pickle.PicklingError):
        logger.exception("Failed to save the guild state.")


def load() -> None:
    if not STATE_FILE.exists():
        logger.info("No saved guild state found.")
        return
    try:
        state = pickle.loads(STATE_FILE.read_bytes())
        for guild_id, saved in state.items():
            guild_player = player(guild_id)
            guild_player.queue = saved["queue"]
            guild_player.autoplay_mode = saved["autoplay_mode"]
        logger.info("Guild state loaded.")
    except Exception:
        logger.exception("Failed to load the guild state; starting with empty queues.")
