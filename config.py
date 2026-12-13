''' All settings, read from the environment or data.env (see data.env.example and the README) '''

import os

from dotenv import load_dotenv

load_dotenv("data.env")


def _text(name: str, default: str = "") -> str:
    return os.getenv(name) or default


def _number(name: str, default: float) -> float:
    return float(os.getenv(name) or default)


def _flag(name: str, default: bool) -> bool:
    value = os.getenv(name)
    if not value:
        return default
    return value.strip().lower() not in ("0", "false", "no", "off")


def _optional_int(name: str) -> int | None:
    value = os.getenv(name)
    return int(value) if value else None


DISCORD_BOT_TOKEN = _text("DISCORD_BOT_TOKEN")
DISCORD_TEST_GUILD = _optional_int("DISCORD_TEST_GUILD")
DISCORD_OWNER_ID = _optional_int("DISCORD_OWNER_ID")
BOT_STATUS = _text("BOT_STATUS")
BOT_SEARCH_SUGGESTION_COUNT = int(_number("BOT_SEARCH_SUGGESTION_COUNT", 5))

SUBSONIC_SERVER = _text("SUBSONIC_SERVER").rstrip("/")
SUBSONIC_USER = _text("SUBSONIC_USER")
SUBSONIC_PASSWORD = _text("SUBSONIC_PASSWORD")
SUBSONIC_AUTH_MODE = _text("SUBSONIC_AUTH_MODE", "token")

SOCKSEEK_URL = _text("SOCKSEEK_URL").rstrip("/")
SOCKSEEK_OUTPUT_DIR = _text("SOCKSEEK_OUTPUT_DIR", "/data/discodrome").rstrip("/")
SOCKSEEK_OUTPUT_MOUNT = _text("SOCKSEEK_OUTPUT_MOUNT", "/sockseek").rstrip("/")
SOCKSEEK_POLL_S = _number("SOCKSEEK_POLL_S", 0.5)
SOCKSEEK_FAST_SEARCH = _flag("SOCKSEEK_FAST_SEARCH", True)
SOCKSEEK_STREAM = _flag("SOCKSEEK_STREAM", False)

SLSK_CACHE_DIR = _text("SLSK_CACHE_DIR", "cache/songs")
SLSK_CACHE_MAX_BYTES = int(_number("SLSK_CACHE_MAX_MB", 500) * 1_000_000)
SLSK_TIMEOUT_S = _number("SLSK_TIMEOUT_S", 150)
PLAYLIST_MAX_SONGS = int(_number("PLAYLIST_MAX_SONGS", 100))
PLAYLIST_IDLE_TIMEOUT_S = _number("PLAYLIST_IDLE_TIMEOUT_S", 300)
ARTWORK_TIMEOUT_S = _number("ARTWORK_TIMEOUT_S", 3)
DEEZER_API = _text("DEEZER_API", "https://api.deezer.com").rstrip("/")

SPOTAPI = _flag("SPOTAPI", True)
SPOTAPI_CONCURRENCY = max(1, int(_number("SPOTAPI_CONCURRENCY", 3)))

NORMALIZE_AUDIO = _flag("NORMALIZE_AUDIO", True)
LOUDNORM_I = _number("LOUDNORM_I", -16)
LOUDNORM_TP = _number("LOUDNORM_TP", -1.5)
LOUDNORM_LRA = _number("LOUDNORM_LRA", 11)

DOWNLOAD_MAX_BYTES = int(_number("DOWNLOAD_MAX_MB", 20) * 1_000_000)
ZIPLINE_URL = _text("ZIPLINE_URL", "https://ephemeral.frasmotic.io").rstrip("/")
ZIPLINE_TOKEN = _text("ZIPLINE_TOKEN")
ZIPLINE_EXPIRY = _text("ZIPLINE_EXPIRY", "1d")
