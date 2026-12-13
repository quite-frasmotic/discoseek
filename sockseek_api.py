''' Client for the sockseek daemon's HTTP API (https://github.com/fiso64/sockseek, docs/api.md).

The daemon (`sockseek daemon --server-ip 0.0.0.0`) does the searching and downloading. The bot submits an
"extract" job (a search string, or a Spotify/YouTube link), polls the workflow, and reads each finished
file from a directory that is shared between the two containers (the API does not serve file content).

Settings (environment / data.env):
    SOCKSEEK_URL           daemon URL, e.g. http://sockseek:5030 (setting it turns the Soulseek features on)
    SOCKSEEK_OUTPUT_DIR    a directory as the DAEMON sees it, where the bot's downloads go (default /data/discodrome)
    SOCKSEEK_OUTPUT_MOUNT  the same directory as the BOT sees it (default /sockseek-out)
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
POLL_S = float(os.getenv("SOCKSEEK_POLL_S") or 1.0)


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


async def submit(text: str, input_type: str, max_tracks: int) -> tuple[str, str]:
    ''' Submits an extract job; returns (workflow id, job directory as the daemon sees it) '''
    job_dir = f"{OUT_DIR}/{uuid.uuid4().hex[:12]}"
    ops = {"Output.WriteIndex": False, "Skip.SkipExisting": False, "Extraction.MaxTracks": max_tracks,
           "YtDlp.UseYtdlp": True}
    if input_type == "String":
        ops["Extraction.RequestedMode"] = "Song"  # a search string is one song, not an album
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


async def results(workflow_id: str, job_dir: str, *, timeout: float, idle_timeout: float) -> AsyncIterator[Result]:
    ''' Yields each song of the workflow as it finishes downloading. Stops when the workflow is done,
    after `timeout` seconds in total, or after `idle_timeout` seconds without a finished song.
    Raises SockseekError when nothing came out and the daemon reported why (or could not be reached). '''
    seen: set[str] = set()
    yielded = 0
    extract_error = None
    start = last_progress = time.monotonic()
    try:
        while True:
            workflow = await _request("GET", f"/api/workflows/{workflow_id}")
            finished = _enum(((workflow or {}).get("summary") or {}).get("state")) != "active"
            jobs = await _request("GET", f"/api/jobs?workflowId={workflow_id}&includeAll=true") or []
            for job in jobs:
                kind, state, outcome = _enum(job.get("kind")), _enum(job.get("lifecyclestate")), _enum(job.get("terminaloutcome"))
                if state != "terminal":
                    continue
                if kind == "extract" and outcome in ("failed", "cancelled"):
                    extract_error = job.get("failuremessage") or job.get("failuredetail") or "the input could not be read"
                elif kind == "song" and job["jobid"] not in seen:
                    seen.add(job["jobid"])
                    last_progress = time.monotonic()
                    if outcome not in ("succeeded", "partialsuccess"):
                        continue
                    detail = await _request("GET", f"/api/jobs/{job['jobid']}")
                    payload = (detail or {}).get("payload") or {}
                    if not payload.get("downloadpath"):
                        continue
                    local = to_local(payload["downloadpath"])
                    if not local.is_file():
                        raise SockseekError(f"{local} is not visible to the bot; check that the daemon's "
                                            f"SOCKSEEK_OUTPUT_DIR is mounted at SOCKSEEK_OUTPUT_MOUNT")
                    yielded += 1
                    yield Result(local, "youtube" if _enum(payload.get("downloadsource")) == "fallback" else "soulseek", local.name)
            now = time.monotonic()
            if finished:
                break
            if now - start > timeout or now - last_progress > idle_timeout:
                logger.info("workflow %s timed out", workflow_id)
                break
            await asyncio.sleep(POLL_S)
        if yielded == 0 and extract_error:
            raise SockseekError(str(extract_error))
    finally:
        await asyncio.shield(cancel(workflow_id))  # no-op when it already finished
        shutil.rmtree(to_local(job_dir), ignore_errors=True)


@contextlib.asynccontextmanager
async def session(text: str, input_type: str, max_tracks: int, *, timeout: float, idle_timeout: float):
    ''' `async with session(...) as songs: async for result in songs: ...` '''
    workflow, job_dir = await submit(text, input_type, max_tracks)
    gen = results(workflow, job_dir, timeout=timeout, idle_timeout=idle_timeout)
    try:
        yield gen
    finally:
        await gen.aclose()
