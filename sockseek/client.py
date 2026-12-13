''' Client for the sockseek daemon's HTTP API (https://github.com/fiso64/sockseek, docs/api.md).

The daemon does the searching and downloading. The bot submits an "extract" job (a search string, or a
Spotify/YouTube link), polls the workflow, and reads each finished file from a directory shared between the
two containers (the API does not serve file content).
'''

import asyncio
import contextlib
import json
import logging
import shutil
import time
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import AsyncIterator

import aiohttp

import config

logger = logging.getLogger(__name__)

AUDIO_EXT = {".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav", ".aac", ".wma", ".webm"}
STREAMABLE_EXT = {".mp3", ".flac", ".ogg", ".opus", ".wav"}  # can be decoded from the start while they grow
INCOMPLETE_SUFFIX = ".incomplete"  # sockseek writes "x.flac.incomplete" and renames it to "x.flac" when done


class SockseekError(Exception):
    ''' The daemon could not be reached or could not process the input '''


@dataclass
class Result:
    path: Path  # the downloaded file, as the bot sees it
    source: str  # "soulseek" or "youtube" (yt-dlp fallback)


def enabled() -> bool:
    return bool(config.SOCKSEEK_URL)


def _lower_keys(obj):
    ''' Lower-cases all JSON keys so the code does not depend on the daemon's casing '''
    if isinstance(obj, dict):
        return {key.lower(): _lower_keys(value) for key, value in obj.items()}
    if isinstance(obj, list):
        return [_lower_keys(value) for value in obj]
    return obj


def _enum(value) -> str:
    return str(value or "").replace("-", "").replace("_", "").lower()


async def _request(method: str, path: str, **kwargs):
    try:
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=30)) as session:
            async with session.request(method, config.SOCKSEEK_URL + path, **kwargs) as response:
                text = await response.text()
                if response.status >= 400:
                    raise SockseekError(f"sockseek daemon returned HTTP {response.status}: {_error_text(text)}")
                return _lower_keys(await response.json(content_type=None)) if text.strip() else None
    except aiohttp.ClientError as e:
        raise SockseekError(f"cannot reach the sockseek daemon at {config.SOCKSEEK_URL}: {e}") from e
    except asyncio.TimeoutError as e:
        raise SockseekError("the sockseek daemon did not answer in time") from e


def _error_text(body: str) -> str:
    try:
        return str(_lower_keys(json.loads(body)).get("error") or body)[:300]
    except (ValueError, AttributeError):
        return body[:300]


def _to_local(daemon_path: str) -> Path:
    ''' Maps a path reported by the daemon to the shared directory as mounted in this container '''
    path = daemon_path.replace("\\", "/")
    out_dir = config.SOCKSEEK_OUTPUT_DIR
    if path == out_dir or path.startswith(out_dir + "/"):
        return Path(config.SOCKSEEK_OUTPUT_MOUNT + path[len(out_dir):])
    raise SockseekError(f"the daemon wrote {daemon_path}, outside SOCKSEEK_OUTPUT_DIR ({out_dir})")


async def _submit(text: str, input_type: str, max_tracks: int, mode: str) -> tuple[str, str]:
    ''' Submits an extract job; returns (workflow id, job directory as the daemon sees it).
    mode ("Song" or "Album") is what a search string looks for. '''
    job_dir = f"{config.SOCKSEEK_OUTPUT_DIR}/{uuid.uuid4().hex[:12]}"
    settings = {"Output.WriteIndex": False, "Skip.SkipExisting": False, "Extraction.MaxTracks": max_tracks,
                "YtDlp.UseYtdlp": True}
    if input_type == "String":
        settings["Extraction.RequestedMode"] = mode
        if mode == "Song":
            settings["Search.FastSearch"] = config.SOCKSEEK_FAST_SEARCH
    operations = [{"path": path, "value": value, "operation": "Set"} for path, value in settings.items()]
    body = {"input": text, "inputType": input_type, "autoStartExtractedResult": True,
            "options": {"outputParentDir": job_dir, "downloadSettings": {"operations": operations}}}
    response = await _request("POST", "/api/jobs/extract", json=body)
    workflow_id = (response or {}).get("workflowid")
    if not workflow_id:
        raise SockseekError("the sockseek daemon did not return a workflow id")
    return workflow_id, job_dir


async def _cancel(workflow_id: str) -> None:
    try:
        await _request("POST", f"/api/workflows/{workflow_id}/cancel")
    except SockseekError as e:
        logger.debug("cancelling workflow %s failed: %s", workflow_id, e)


class _Deadline:
    ''' Ends a workflow after `total` seconds, or `idle` seconds without a finished song '''

    def __init__(self, total: float, idle: float) -> None:
        self._total = total
        self._idle = idle
        self._start = self._last_progress = time.monotonic()

    def progress(self) -> None:
        self._last_progress = time.monotonic()

    def expired(self) -> bool:
        now = time.monotonic()
        return now - self._start > self._total or now - self._last_progress > self._idle


async def _polls(workflow_id: str, job_dir: str, deadline: _Deadline) -> AsyncIterator[list[dict]]:
    ''' The workflow's jobs, once per poll, until it is done or the deadline passes. Then the workflow is
    cancelled (a no-op when it finished) and its directory deleted. '''
    try:
        while True:
            workflow = await _request("GET", f"/api/workflows/{workflow_id}")
            finished = _enum(((workflow or {}).get("summary") or {}).get("state")) != "active"
            yield await _request("GET", f"/api/jobs?workflowId={workflow_id}&includeAll=true") or []
            if finished:
                return
            if deadline.expired():
                logger.info("workflow %s timed out", workflow_id)
                return
            await asyncio.sleep(config.SOCKSEEK_POLL_S)
    finally:
        await asyncio.shield(_cancel(workflow_id))
        shutil.rmtree(_to_local(job_dir), ignore_errors=True)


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
    local = _to_local(payload["downloadpath"])
    if not local.is_file():
        raise SockseekError(f"{local} is not visible to the bot; check that the daemon's "
                            f"SOCKSEEK_OUTPUT_DIR is mounted at SOCKSEEK_OUTPUT_MOUNT")
    source = "youtube" if _enum(payload.get("downloadsource")) == "fallback" else "soulseek"
    return Result(local, source)


def _partial_download(directory: Path) -> Path | None:
    ''' A Soulseek download still being written under a job directory, in a format that plays while it grows '''
    if not directory.is_dir():
        return None
    for path in directory.rglob(f"*{INCOMPLETE_SUFFIX}"):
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
    partial = _partial_download(_to_local(job_dir))
    if partial is not None:
        stream_to.set_result(partial)


async def _song_results(workflow_id: str, job_dir: str, deadline: _Deadline,
                        stream_to: asyncio.Future | None) -> AsyncIterator[Result]:
    ''' Yields each song of the workflow as it finishes downloading. stream_to, if given, is resolved with the
    path of the file being written as soon as a song starts downloading from Soulseek.
    Raises SockseekError when nothing came out and the daemon reported why. '''
    seen: set[str] = set()
    yielded = 0
    extract_error = None
    async with contextlib.aclosing(_polls(workflow_id, job_dir, deadline)) as polls:
        async for jobs in polls:
            _offer_stream(stream_to, job_dir)
            for job in jobs:
                if _enum(job.get("lifecyclestate")) != "terminal":
                    continue
                extract_error = extract_error or _extract_error(job)
                if _enum(job.get("kind")) != "song" or job["jobid"] in seen:
                    continue
                seen.add(job["jobid"])
                deadline.progress()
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
    files = (path for path in directory.rglob("*") if path.suffix.lower() in AUDIO_EXT and path.is_file())
    return sorted(files, key=lambda path: path.name)


async def _folder_results(workflow_id: str, job_dir: str, deadline: _Deadline) -> AsyncIterator[Result]:
    ''' Yields each file of a downloaded folder (an album) as it finishes '''
    seen: set[Path] = set()
    async with contextlib.aclosing(_polls(workflow_id, job_dir, deadline)) as polls:
        async for _jobs in polls:
            for path in _finished_files(_to_local(job_dir)):
                if path not in seen:
                    seen.add(path)
                    deadline.progress()
                    yield Result(path, "soulseek")


@contextlib.asynccontextmanager
async def session(text: str, input_type: str, max_tracks: int, *, mode: str = "Song", timeout: float,
                  idle_timeout: float, stream_to: asyncio.Future | None = None):
    ''' `async with session(...) as results: async for result in results: ...`
    With mode="Album" (a search string), the files of the album folder are yielded. '''
    workflow_id, job_dir = await _submit(text, input_type, max_tracks, mode)
    deadline = _Deadline(timeout, idle_timeout)
    if input_type == "String" and mode == "Album":
        results = _folder_results(workflow_id, job_dir, deadline)
    else:
        results = _song_results(workflow_id, job_dir, deadline, stream_to)
    try:
        yield results
    finally:
        await results.aclose()
