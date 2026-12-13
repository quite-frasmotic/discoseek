''' Loudness normalisation (EBU R128 loudnorm).

Songs from the Subsonic server are streamed, so they are normalised in a single pass. Fetched songs are
measured in the background after they are downloaded; until then they are normalised in a single pass, then
playback continues from the same position with the measurement (two-pass loudnorm, linear gain).
'''

import asyncio
import json
import logging
import math
import re
from pathlib import Path

import config

logger = logging.getLogger(__name__)

MEASURE_TIMEOUT_S = 180
REPLAYGAIN_FILTER = "volume=replaygain=track"
TARGET = f"I={config.LOUDNORM_I:g}:TP={config.LOUDNORM_TP:g}:LRA={config.LOUDNORM_LRA:g}"


def stream_filter() -> str:
    ''' The ffmpeg audio filter for a stream that cannot be measured beforehand (single pass) '''
    return f"loudnorm={TARGET}" if config.NORMALIZE_AUDIO else REPLAYGAIN_FILTER


def file_filter(measured: dict | None) -> str:
    ''' The ffmpeg audio filter for a local file; two-pass when its measurement is known '''
    if not config.NORMALIZE_AUDIO or not measured:
        return stream_filter()
    return (f"loudnorm={TARGET}:measured_I={measured['i']}:measured_TP={measured['tp']}"
            f":measured_LRA={measured['lra']}:measured_thresh={measured['thresh']}"
            f":offset={measured['offset']}:linear=true")


async def _loudnorm_report(path: Path) -> dict:
    process = await asyncio.create_subprocess_exec(
        "ffmpeg", "-hide_banner", "-nostats", "-nostdin", "-i", str(path), "-vn",
        "-af", f"loudnorm={TARGET}:print_format=json", "-f", "null", "-",
        stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.PIPE)
    _, stderr = await asyncio.wait_for(process.communicate(), MEASURE_TIMEOUT_S)
    json_blocks = re.findall(r"\{[^{}]*\}", stderr.decode(errors="replace"))
    return json.loads(json_blocks[-1])


async def measure(path: Path) -> dict | None:
    ''' The first loudnorm pass over a file; None when it failed or the file is silent '''
    try:
        report = await _loudnorm_report(path)
        measured = {"i": float(report["input_i"]), "tp": float(report["input_tp"]),
                    "lra": float(report["input_lra"]), "thresh": float(report["input_thresh"]),
                    "offset": float(report["target_offset"])}
    except Exception as e:
        logger.warning("loudness measurement of %s failed: %s", path, e)
        return None
    return measured if all(math.isfinite(value) for value in measured.values()) else None
