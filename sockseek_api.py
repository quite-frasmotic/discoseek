''' Client for the sockseek daemon's HTTP API (https://github.com/fiso64/sockseek, docs/api.md).

The daemon (`sockseek daemon --server-ip 0.0.0.0`) does the searching and downloading. The bot submits an
"extract" job (a search string, or a Spotify/YouTube link), polls the workflow, and reads each finished
file from a directory that is shared between the two containers (the API does not serve file content).

Settings (environment / data.env):
    SOCKSEEK_URL           daemon URL, e.g. http://sockseek:5030 (setting it turns the Soulseek features on)
    SOCKSEEK_OUTPUT_DIR    a directory as the DAEMON sees it, where the bot's downloads go (default /data/discodrome)
    SOCKSEEK_OUTPUT_MOUNT  the same directory as the BOT sees it (default /sockseek-out)
    SOCKSEEK_POLL_S        how often the job is checked, in seconds (default 0.5)
    SOCKSEEK_FAST_SEARCH   1 (default): a song search downloads the first good result; 0 waits for all results
The Soulseek login, yt-dlp fallback options etc. are part of the daemon's own configuration.
'''

import asyncio
import contextlib
import logging
import os
import shutil
import time
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import AsyncIterator

import aiohttp

from util import env  # noqa: F401  (loads data.env into the environment)

logger = logging.getLogger(__name__)

BASE_URL = (os.getenv("SOCKSEEK_URL") or "http://sockseek:5030").rstrip("/")
OUT_DIR = (os.getenv("SOCKSEEK_OUTPUT_DIR") or "/data/discodrome").rstrip("/")
OUT_MOUNT = (os.getenv("SOCKSEEK_OUTPUT_MOUNT") or "/sockseek-out").rstrip("/")
POLL_S = float(os.getenv("SOCKSEEK_POLL_S") or 0.5)
AUDIO_EXT = {".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav", ".aac", ".wma", ".webm"}
STREAMABLE_EXT = {".mp3", ".flac", ".ogg", ".opus", ".wav"}  # can be decoded from the start while they grow
INCOMPLETE_SUFFIX = ".incomplete"  # sockseek writes "x.flac.incomplete" and renames it to "x.flac" when done
FAST_SEARCH = os.getenv("SOCKSEEK_FAST_SEARCH", "1").strip().lower() not in ("0", "false", "no", "off")


class SockseekError(Exception):
    ''' The daemon could not be reached or could not process the input '''


@dataclass
class Result:
    path: Path     # the downloaded file, as the bot sees it
    source: str    # "soulseek" or "youtube" (yt-dlp fallback)
    name: str      # file name


def enabled() -> bool:
    return bool(os.getenv("SOCKSEEK_URL"))


def _lower(obj):
    ''' Lower-cases all JSON keys so the code does not depend on the daemon's casing '''
    if isinstance(obj, dict):
        return {k.lower(): _lower(v) for k, v in obj.items()}
    if isinstance(obj, list):
        return [_lower(v) for v in obj]
    return obj


def _enum(value) -> str:
    return str(value or "").replace("-", "").replace("_", "").lower()


async def _request(method: str, path: str, **kwargs):
    try:
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=30)) as session:
            async with session.request(method, BASE_URL + path, **kwargs) as r:
                text = await r.text()
                if r.status >= 400:
                    try:
                        text = _lower(await r.json(content_type=None)).get("error") or text
                    except Exception:
                        pass
                    raise SockseekError(f"sockseek daemon returned HTTP {r.status}: {text[:300]}")
                return _lower(await r.json(content_type=None)) if text.strip() else None
    except aiohttp.ClientError as e:
        raise SockseekError(f"cannot reach the sockseek daemon at {BASE_URL}: {e}") from e
    except asyncio.TimeoutError as e:
        raise SockseekError("the sockseek daemon did not answer in time") from e


def to_local(daemon_path: str) -> Path:
    ''' Maps a path reported by the daemon to the shared directory as mounted in this container '''
    p = daemon_path.replace("\\", "/")
    if p == OUT_DIR or p.startswith(OUT_DIR + "/"):
        return Path(OUT_MOUNT + p[len(OUT_DIR):])
    raise SockseekError(f"the daemon wrote {daemon_path}, outside SOCKSEEK_OUTPUT_DIR ({OUT_DIR})")


async def submit(text: str, input_type: str, max_tracks: int, mode: str = "Song") -> tuple[str, str]:
    ''' Submits an extract job; returns (workflow id, job directory as the daemon sees it).
    mode ("Song" or "Album") is what a search string looks for. '''
    job_dir = f"{OUT_DIR}/{uuid.uuid4().hex[:12]}"
    ops = {"Output.WriteIndex": False, "Skip.SkipExisting": False, "Extraction.MaxTracks": max_tracks,
           "YtDlp.UseYtdlp": True}
    if input_type == "String":
        ops["Extraction.RequestedMode"] = mode
    if input_type == "String" and mode == "Song":
        ops["Search.FastSearch"] = FAST_SEARCH  # download the first good result instead of waiting for all
    body = {"input": text, "inputType": input_type, "autoStartExtractedResult": True,
            "options": {"outputParentDir": job_dir,
                        "downloadSettings": {"operations": [
                            {"path": p, "value": v, "operation": "Set"} for p, v in ops.items()]}}}
    resp = await _request("POST", "/api/jobs/extract", json=body)
    workflow = (resp or {}).get("workflowid")
    if not workflow:
        raise SockseekError("the sockseek daemon did not return a workflow id")
    return workflow, job_dir


async def cancel(workflow_id: str) -> None:
    try:
        await _request("POST", f"/api/workflows/{workflow_id}/cancel")
    except SockseekError as e:
        logger.debug("cancelling workflow %s failed: %s", workflow_id, e)


class _Clock:
    ''' Ends a workflow after `timeout` seconds in total, or `idle_timeout` seconds without a finished song '''

    def __init__(self, timeout: float, idle_timeout: float) -> None:
        self._timeout = timeout
        self._idle_timeout = idle_timeout
        self._start = self._last_progress = time.monotonic()

    def progress(self) -> None:
        self._last_progress = time.monotonic()

    def expired(self) -> bool:
        now = time.monotonic()
        return now - self._start > self._timeout or now - self._last_progress > self._idle_timeout


async def _polls(workflow_id: str, job_dir: str, clock: _Clock) -> AsyncIterator[list[dict]]:
    ''' The workflow's jobs, once per poll, until it is done or the clock runs out. Then the workflow is
    cancelled (a no-op when it finished) and its directory deleted. '''
    try:
        while True:
            workflow = await _request("GET", f"/api/workflows/{workflow_id}")
            finished = _enum(((workflow or {}).get("summary") or {}).get("state")) != "active"
            yield await _request("GET", f"/api/jobs?workflowId={workflow_id}&includeAll=true") or []
            if finished:
                return
            if clock.expired():
                logger.info("workflow %s timed out", workflow_id)
                return
            await asyncio.sleep(POLL_S)
    finally:
        await asyncio.shield(cancel(workflow_id))
        shutil.rmtree(to_local(job_dir), ignore_errors=True)


def _extract_error(job: dict) -> str | None:
    ''' Why the daemon could not read the input, when this is the failed extract job '''
    outcome = _enum(job.get("terminaloutcome"))
    if _enum(job.get("kind")) != "extract" or outcome not in ("failed", "cancelled"):
        return None
    return job.get("failuremessage") or job.get("failuredetail") or "the input could not be read"


async def _song_result(job: dict) -> Result | None:
    ''' The downloaded file of a finished song job, or None when it found nothing '''
    if _enum(job.get("terminaloutcome")) not in ("succeeded", "partialsuccess"):
        return None
    detail = await _request("GET", f"/api/jobs/{job['jobid']}")
    payload = (detail or {}).get("payload") or {}
    if not payload.get("downloadpath"):
        return None
    local = to_local(payload["downloadpath"])
    if not local.is_file():
        raise SockseekError(f"{local} is not visible to the bot; check that the daemon's "
                            f"SOCKSEEK_OUTPUT_DIR is mounted at SOCKSEEK_OUTPUT_MOUNT")
    source = "youtube" if _enum(payload.get("downloadsource")) == "fallback" else "soulseek"
    return Result(local, source, local.name)


def _partial_download(directory: Path) -> Path | None:
    ''' A Soulseek download still being written under a job directory, in a format that plays while it grows '''
    for path in directory.rglob(f"*{INCOMPLETE_SUFFIX}") if directory.is_dir() else []:
        try:
            if path.with_suffix("").suffix.lower() in STREAMABLE_EXT and path.stat().st_size > 0:
                return path
        except OSError:
            continue  # renamed or removed meanwhile
    return None


def _offer_stream(stream_to: asyncio.Future | None, job_dir: str) -> None:
    ''' Resolves stream_to with the first download in progress that can be played while it grows '''
    if stream_to is None or stream_to.done():
        return
    partial = _partial_download(to_local(job_dir))
    if partial is not None:
        stream_to.set_result(partial)


async def song_results(workflow_id: str, job_dir: str, clock: _Clock,
                       stream_to: asyncio.Future | None = None) -> AsyncIterator[Result]:
    ''' Yields each song of the workflow as it finishes downloading. stream_to, if given, is resolved with the
    path of the file being written as soon as a song starts downloading from Soulseek (experimental streaming).
    Raises SockseekError when nothing came out and the daemon reported why (or could not be reached). '''
    seen: set[str] = set()
    yielded = 0
    extract_error = None
    async with contextlib.aclosing(_polls(workflow_id, job_dir, clock)) as polls:
        async for jobs in polls:
            _offer_stream(stream_to, job_dir)
            for job in jobs:
                if _enum(job.get("lifecyclestate")) != "terminal":
                    continue
                extract_error = extract_error or _extract_error(job)
                if _enum(job.get("kind")) != "song" or job["jobid"] in seen:
                    continue
                seen.add(job["jobid"])
                clock.progress()
                result = await _song_result(job)
                if result is not None:
                    yielded += 1
                    yield result
    if yielded == 0 and extract_error:
        raise SockseekError(str(extract_error))


def _finished_files(directory: Path) -> list[Path]:
    ''' Complete audio files under a job directory, by name (unfinished ones are named *.incomplete) '''
    if not directory.is_dir():
        return []
    return sorted((p for p in directory.rglob("*") if p.suffix.lower() in AUDIO_EXT and p.is_file()),
                  key=lambda p: p.name)


async def folder_results(workflow_id: str, job_dir: str, clock: _Clock) -> AsyncIterator[Result]:
    ''' Yields each file of a downloaded folder (an album) as it finishes, in file name order among those
    that finish at the same time '''
    seen: set[Path] = set()
    async with contextlib.aclosing(_polls(workflow_id, job_dir, clock)) as polls:
        async for _jobs in polls:
            for path in _finished_files(to_local(job_dir)):
                if path not in seen:
                    seen.add(path)
                    clock.progress()
                    yield Result(path, "soulseek", path.name)


@contextlib.asynccontextmanager
async def session(text: str, input_type: str, max_tracks: int, *, mode: str = "Song", timeout: float,
                  idle_timeout: float, stream_to: asyncio.Future | None = None):
    ''' `async with session(...) as songs: async for result in songs: ...`
    With mode="Album" (a search string), the files of the album folder are yielded. '''
    workflow, job_dir = await submit(text, input_type, max_tracks, mode)
    clock = _Clock(timeout, idle_timeout)
    if input_type == "String" and mode == "Album":
        gen = folder_results(workflow, job_dir, clock)
    else:
        gen = song_results(workflow, job_dir, clock, stream_to)
    try:
        yield gen
    finally:
        await gen.aclose()
