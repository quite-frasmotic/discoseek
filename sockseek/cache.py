''' A size-limited cache of fetched songs. Each audio file "<key>.<ext>" has its artwork "<key>.jpg" and its
metadata "<key>.json" (source, search string and loudness measurement) next to it. '''

import hashlib
import json
import logging
import os
from pathlib import Path

import config
import guilds
from sockseek.client import AUDIO_EXT
from sockseek.song import is_local

logger = logging.getLogger(__name__)

CACHE_DIR = Path(config.SLSK_CACHE_DIR)


def key_of(query: str) -> str:
    return hashlib.sha1(query.casefold().encode()).hexdigest()[:16]


def path_for(key: str, suffix: str) -> Path:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    return CACHE_DIR / f"{key}{suffix.lower()}"


def read_meta(key: str) -> dict:
    try:
        return json.loads((CACHE_DIR / f"{key}.json").read_text())
    except (OSError, ValueError):
        return {}


def write_meta(key: str, meta: dict) -> None:
    (CACHE_DIR / f"{key}.json").write_text(json.dumps(meta))


def lookup(key: str) -> Path | None:
    if not CACHE_DIR.is_dir():
        return None
    return next((path for path in CACHE_DIR.glob(f"{key}.*") if path.suffix in AUDIO_EXT and path.is_file()), None)


def mark_used(path: Path) -> None:
    ''' Eviction deletes the least recently used files first '''
    os.utime(path)


def _paths_in_use() -> set[Path]:
    return {song.path for song in guilds.songs_in_use() if is_local(song)}


def evict(keep: Path) -> None:
    ''' Deletes the least recently used files until the cache is within its limit. Files that are queued or
    playing are kept, so the cache can exceed the limit while they alone are larger. '''
    files = [path for path in CACHE_DIR.iterdir() if path.is_file() and path.suffix in AUDIO_EXT]
    total = sum(path.stat().st_size for path in files)
    if total <= config.SLSK_CACHE_MAX_BYTES:
        return
    protected = _paths_in_use() | {keep}
    for path in sorted(files, key=lambda path: path.stat().st_mtime):
        if total <= config.SLSK_CACHE_MAX_BYTES:
            break
        if path in protected:
            continue
        total -= path.stat().st_size
        for companion in (path, path.with_suffix(".json"), path.with_suffix(".jpg")):
            companion.unlink(missing_ok=True)
        logger.debug("cache: evicted %s", path.name)
