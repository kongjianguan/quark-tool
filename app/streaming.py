"""Quark share HTTP Range proxy used by desktop media players.

The media player never receives Quark's signed URL or Cookie.  Each request is
authenticated by the local Quark client, forwarded with the requested Range,
and exposed as a local response with the headers mpv expects.
"""

from __future__ import annotations

import logging
import math
import mimetypes
import os
import re
import threading
import time
import urllib.parse
from concurrent.futures import CancelledError, Future, ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterator

import httpx

from .quark import QuarkClient, QuarkError


logger = logging.getLogger(__name__)


RANGE_PATTERN = re.compile(r"^bytes=(\d*)-(\d*)$")
CONTENT_RANGE_PATTERN = re.compile(r"^bytes (\d+)-(\d+)/(\d+|\*)$")
MEDIA_TYPES = {
    ".mkv": "video/x-matroska",
    ".mp4": "video/mp4",
    ".m4v": "video/mp4",
    ".webm": "video/webm",
    ".mov": "video/quicktime",
    ".ts": "video/mp2t",
    ".mp3": "audio/mpeg",
    ".flac": "audio/flac",
    ".m4a": "audio/mp4",
    ".wav": "audio/wav",
    ".ogg": "audio/ogg",
    ".ass": "text/plain; charset=utf-8",
    ".ssa": "text/plain; charset=utf-8",
    ".srt": "text/plain; charset=utf-8",
    ".vtt": "text/vtt; charset=utf-8",
}

def _env_int(name: str, default: int, minimum: int, maximum: int) -> int:
    try:
        value = int(os.environ.get(name, default))
    except (TypeError, ValueError):
        return default
    return max(minimum, min(value, maximum))


def _env_float(name: str, default: float, minimum: float, maximum: float) -> float:
    try:
        value = float(os.environ.get(name, default))
    except (TypeError, ValueError):
        return default
    return max(minimum, min(value, maximum))


PARALLEL_RANGE_CHUNK_SIZE = _env_int(
    "QUARK_STREAM_CHUNK_BYTES",
    128 * 1024,
    64 * 1024,
    1024 * 1024,
)
PARALLEL_RANGE_WORKERS = _env_int("QUARK_STREAM_WORKERS", 64, 1, 64)
PARALLEL_RANGE_RETRIES = _env_int("QUARK_STREAM_RETRIES", 2, 0, 4)
PARALLEL_RANGE_THRESHOLD = PARALLEL_RANGE_CHUNK_SIZE * 2
SOURCE_CACHE_TTL = _env_float("QUARK_STREAM_SOURCE_TTL", 600.0, 0.0, 3600.0)
RETRY_BACKOFF_SECONDS = (0.25, 0.75, 1.5, 3.0)
STREAM_TIMEOUT = httpx.Timeout(connect=15.0, read=15.0, write=15.0, pool=15.0)

# One process-wide pool: per-request executors churned up to 64 threads per
# player seek. The per-request window still bounds in-flight parts.
_PARALLEL_POOL = ThreadPoolExecutor(max_workers=PARALLEL_RANGE_WORKERS, thread_name_prefix="quark-stream")


class StreamAuthRequired(QuarkError):
    """The persisted Quark login is no longer usable."""


class RangeNotSatisfiable(QuarkError):
    """The media client requested a byte range outside the file."""


@dataclass(frozen=True)
class ByteRange:
    start: int
    end: int
    total: int

    @property
    def length(self) -> int:
        return self.end - self.start + 1


@dataclass
class StreamLease:
    response: httpx.Response | None
    iterator: Iterator[bytes]
    status_code: int
    headers: dict[str, str]
    cleanup: Any


class ParallelRangeUnsupported(QuarkError):
    """The upstream response cannot be safely split into parallel ranges."""


class UpstreamAuthError(QuarkError):
    """The upstream rejected a parallel range request as unauthorized."""

    def __init__(self, message: str, code: int):
        super().__init__(message, code=code)
        self.status_code = code


class UpstreamRangeError(QuarkError):
    """A temporary upstream failure exhausted the retry budget."""


class StreamCancelled(Exception):
    """The player replaced or closed this stream request."""


def parse_range(value: str | None, total: int) -> ByteRange | None:
    """Parse mpv's single-range form and reject multipart requests."""
    if not value:
        return None
    if "," in value:
        raise RangeNotSatisfiable("暂不支持 multipart Range 请求")
    match = RANGE_PATTERN.match(value.strip())
    if not match:
        raise RangeNotSatisfiable("无法解析 Range 请求")
    raw_start, raw_end = match.groups()
    if not raw_start and not raw_end:
        raise RangeNotSatisfiable("空 Range 请求")
    if not total:
        raise RangeNotSatisfiable("文件大小未知，无法处理 Range 请求")
    if raw_start:
        start = int(raw_start)
        if start >= total:
            raise RangeNotSatisfiable("Range 起点超出文件大小")
        end = int(raw_end) if raw_end else total - 1
        end = min(end, total - 1)
        if end < start:
            raise RangeNotSatisfiable("Range 终点小于起点")
        return ByteRange(start, end, total)

    suffix_length = int(raw_end)
    if suffix_length <= 0:
        raise RangeNotSatisfiable("Range 后缀长度无效")
    length = min(suffix_length, total)
    return ByteRange(total - length, total - 1, total)


def _iter_skip_limit(chunks: Iterator[bytes], skip: int, limit: int) -> Iterator[bytes]:
    """Discard an upstream prefix and never expose bytes beyond the client range."""
    remaining_skip = max(0, skip)
    remaining = max(0, limit)
    for chunk in chunks:
        if not chunk or remaining <= 0:
            break
        if remaining_skip:
            skipped = min(remaining_skip, len(chunk))
            remaining_skip -= skipped
            chunk = chunk[skipped:]
        if not chunk:
            continue
        output = chunk[:remaining]
        if output:
            yield output
            remaining -= len(output)
        if remaining <= 0:
            break
    if remaining_skip > 0:
        raise QuarkError("上游 Range 响应缺少请求起点")
    if remaining > 0:
        raise QuarkError("上游 Range 响应提前结束")


def _content_range_start(value: str | None) -> int:
    match = CONTENT_RANGE_PATTERN.match(value or "")
    return int(match.group(1)) if match else 0


class StreamManager:
    """Open mpv-compatible streams while keeping Quark credentials server-side."""

    def __init__(self, client: QuarkClient):
        self.client = client
        self._auth_lock = threading.RLock()
        self._temp_lock = threading.Lock()
        self._parallel_lock = threading.Lock()
        self._active_parallel: dict[str, Any] = {}
        self._source_lock = threading.Lock()
        # fid -> (expires_at_monotonic, url, cookie); direct signed URLs only.
        self._source_cache: dict[str, tuple[float, str, str]] = {}
        self._temp_folder_id: str | None = None
        self._temp_files: set[str] = set()

    @staticmethod
    def _is_auth_error(exc: Exception) -> bool:
        message = str(exc).lower()
        return any(term in message for term in ("auth", "login", "登录", "鉴权", "认证", "授权", "未登录", "cookie", "401", "403"))

    def _remember_temp_folder(self) -> str:
        with self._temp_lock:
            if self._temp_folder_id is None:
                self._temp_folder_id = self.client.create_folder("quark-stream-cache")
            return self._temp_folder_id

    def _source(self, item: dict[str, Any], share: dict[str, Any]) -> tuple[str, str, str | None]:
        """Get a signed URL, falling back to a short-lived personal-drive copy."""
        with self._auth_lock:
            last_error: QuarkError | None = None
            for attempt in range(3):
                try:
                    self.client.ensure_puus(force=attempt > 0)
                    url, cookie = self.client.get_download_url(
                        item["fid"],
                        pwd_id=share["pwd_id"],
                        stoken=share["stoken"],
                        share_fid_token=item.get("share_fid_token", ""),
                    )
                    return url, cookie, None
                except QuarkError as exc:
                    last_error = exc
                    message = str(exc).lower()
                    if exc.code == 23018 or "size limit" in message:
                        break
                    if "stoken" in message or "share token" in message:
                        try:
                            share["stoken"] = self.client.get_stoken(share["pwd_id"], share.get("passcode", ""))
                        except QuarkError as token_exc:
                            last_error = token_exc
                            break
                        continue
                    if self._is_auth_error(exc):
                        if attempt == 0:
                            continue
                        try:
                            self.client.account_info()
                        except QuarkError as auth_exc:
                            raise StreamAuthRequired(str(auth_exc), code=auth_exc.code) from auth_exc
                        continue
                    break

            if last_error is None:
                raise StreamAuthRequired("无法获取夸克流媒体直链")
            if self._is_auth_error(last_error) and last_error.code != 23018 and "size limit" not in str(last_error).lower():
                raise StreamAuthRequired(str(last_error), code=last_error.code) from last_error
            if not share.get("pwd_id") or not share.get("stoken"):
                raise last_error
            try:
                folder = self._remember_temp_folder()
                saved = self.client.save_share_item(
                    share["pwd_id"],
                    share["stoken"],
                    item,
                    folder,
                )
                url, cookie = self.client.get_personal_url(saved["fid"])
                with self._temp_lock:
                    self._temp_files.add(saved["fid"])
                return url, cookie, saved["fid"]
            except QuarkError as fallback_exc:
                if self._is_auth_error(fallback_exc):
                    raise StreamAuthRequired(str(fallback_exc), code=fallback_exc.code) from fallback_exc
                raise

    def _send(self, url: str, cookie: str, range_header: str | None) -> httpx.Response:
        headers = {
            "Accept": "*/*",
            "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/139 Safari/537.36",
            "Referer": "https://pan.quark.cn/",
            "Origin": "https://pan.quark.cn",
            "Accept-Encoding": "identity",
            "Cookie": cookie,
        }
        if range_header:
            headers["Range"] = range_header
        request = self.client.http.build_request("GET", url, headers=headers, timeout=STREAM_TIMEOUT)
        return self.client.http.send(request, stream=True)

    @staticmethod
    def _range_part(requested: ByteRange, index: int) -> tuple[int, int]:
        start = requested.start + index * PARALLEL_RANGE_CHUNK_SIZE
        return start, min(start + PARALLEL_RANGE_CHUNK_SIZE - 1, requested.end)

    @staticmethod
    def _range_part_count(requested: ByteRange) -> int:
        return math.ceil(requested.length / PARALLEL_RANGE_CHUNK_SIZE)

    def _cancel_active_parallel(self, fid: str) -> None:
        with self._parallel_lock:
            cancel = self._active_parallel.pop(fid, None)
        if cancel:
            cancel()

    def _register_parallel(self, fid: str, cancel: Any) -> None:
        with self._parallel_lock:
            previous = self._active_parallel.get(fid)
            self._active_parallel[fid] = cancel
        if previous:
            previous()

    def _unregister_parallel(self, fid: str, cancel: Any) -> None:
        with self._parallel_lock:
            if self._active_parallel.get(fid) is cancel:
                self._active_parallel.pop(fid, None)

    def _fetch_range_part(
        self,
        url: str,
        cookie: str,
        start: int,
        end: int,
        cancel_event: threading.Event,
    ) -> bytes:
        length = end - start + 1
        last_error: Exception | None = None
        for attempt in range(PARALLEL_RANGE_RETRIES + 1):
            if cancel_event.is_set():
                raise StreamCancelled()
            response: httpx.Response | None = None
            try:
                response = self._send(url, cookie, f"bytes={start}-{end}")
                if response.status_code in (401, 403):
                    raise UpstreamAuthError(
                        f"上游鉴权失败: HTTP {response.status_code}",
                        response.status_code,
                    )
                if response.status_code >= 500:
                    raise UpstreamRangeError(f"上游流媒体请求失败: HTTP {response.status_code}")
                if response.status_code >= 400:
                    body = response.read().decode("utf-8", errors="replace")[:240]
                    raise QuarkError(
                        f"上游流媒体请求失败: HTTP {response.status_code} {body}",
                        code=response.status_code,
                    )
                if response.status_code != 206:
                    raise ParallelRangeUnsupported(
                        f"上游未返回 206 Range 响应（HTTP {response.status_code}）"
                    )
                upstream_start = _content_range_start(response.headers.get("content-range"))
                skip = start - upstream_start
                if skip < 0:
                    raise ParallelRangeUnsupported("上游 Range 起点超前，无法并行转发")
                chunks: list[bytes] = []
                try:
                    for chunk in _iter_skip_limit(response.iter_bytes(), skip, length):
                        if cancel_event.is_set():
                            raise StreamCancelled()
                        chunks.append(chunk)
                except StreamCancelled:
                    raise
                except (httpx.HTTPError, OSError, QuarkError) as exc:
                    raise UpstreamRangeError(f"上游分片正文不完整: {exc}") from exc
                payload = b"".join(chunks)
                if len(payload) != length:
                    raise UpstreamRangeError(
                        f"上游分片长度不完整（需要 {length}，收到 {len(payload)}）"
                    )
                return payload
            except (UpstreamAuthError, ParallelRangeUnsupported, QuarkError) as exc:
                if isinstance(exc, UpstreamRangeError):
                    last_error = exc
                else:
                    raise
            except (httpx.HTTPError, OSError) as exc:
                last_error = exc
            finally:
                if response is not None:
                    response.close()

            if attempt >= PARALLEL_RANGE_RETRIES:
                break
            delay = RETRY_BACKOFF_SECONDS[min(attempt, len(RETRY_BACKOFF_SECONDS) - 1)]
            if cancel_event.wait(delay):
                raise StreamCancelled()

        raise UpstreamRangeError(
            f"上游分片 {start}-{end} 重试 {PARALLEL_RANGE_RETRIES + 1} 次仍失败: {last_error}"
        ) from last_error

    def _lease_from_response(
        self,
        response: httpx.Response,
        item: dict[str, Any],
        requested: ByteRange | None,
        temp_fid: str | None,
        *,
        include_content_length: bool = False,
    ) -> StreamLease:
        upstream_start = _content_range_start(response.headers.get("content-range"))
        if requested:
            skip = requested.start - upstream_start if response.status_code == 206 else requested.start
            if skip < 0:
                response.close()
                self._cleanup_file(temp_fid)
                raise QuarkError("上游 Range 起点超前，无法安全转发")
            iterator = _iter_skip_limit(response.iter_bytes(), skip, requested.length)
            headers = {
                "Content-Range": f"bytes {requested.start}-{requested.end}/{requested.total}",
                "Accept-Ranges": "bytes",
            }
            if include_content_length:
                headers["Content-Length"] = str(requested.length)
            status_code = 206
        else:
            iterator = response.iter_bytes()
            headers = {
                "Accept-Ranges": "bytes",
            }
            if include_content_length:
                headers["Content-Length"] = response.headers.get("content-length", str(item.get("size") or 0))
            status_code = response.status_code

        name = str(item.get("name") or "media.bin")
        suffix = Path(name).suffix.lower()
        content_type = MEDIA_TYPES.get(suffix) or mimetypes.guess_type(name)[0] or "application/octet-stream"
        headers["Content-Type"] = content_type
        headers["Content-Disposition"] = f"inline; filename*=UTF-8''{urllib.parse.quote(name)}"
        headers["Cache-Control"] = "private, no-store"

        finished = False
        cleanup_lock = threading.Lock()

        def cleanup() -> None:
            nonlocal finished
            with cleanup_lock:
                if finished:
                    return
                finished = True
            response.close()
            self._cleanup_file(temp_fid)

        def body() -> Iterator[bytes]:
            try:
                yield from iterator
            except (httpx.HTTPError, OSError, QuarkError) as exc:
                logger.warning(
                    "upstream stream ended before completion for fid=%s: %s",
                    item.get("fid", ""),
                    exc,
                )
            finally:
                cleanup()

        return StreamLease(response, body(), status_code, headers, cleanup)

    def _open_single(
        self,
        item: dict[str, Any],
        share: dict[str, Any],
        requested: ByteRange | None,
        range_header: str | None,
        url: str,
        cookie: str,
        temp_fid: str | None,
        *,
        include_content_length: bool = False,
    ) -> StreamLease:
        try:
            response = self._send(url, cookie, range_header)
        except (httpx.HTTPError, OSError) as exc:
            raise UpstreamRangeError(f"连接上游流媒体失败: {exc}") from exc
        if response.status_code in (401, 403):
            response.close()
            try:
                response, refreshed_temp_fid = self._refresh_after_403(item, share, range_header, temp_fid)
            except (httpx.HTTPError, OSError) as exc:
                raise UpstreamRangeError(f"刷新上游流媒体连接失败: {exc}") from exc
            temp_fid = refreshed_temp_fid
        if response.status_code >= 400:
            status = response.status_code
            body = response.read().decode("utf-8", errors="replace")[:240]
            response.close()
            if status in (401, 403):
                raise StreamAuthRequired(f"上游鉴权失败: HTTP {status}", code=status)
            raise QuarkError(f"上游流媒体请求失败: HTTP {status} {body}", code=status)
        return self._lease_from_response(
            response,
            item,
            requested,
            temp_fid,
            include_content_length=include_content_length,
        )

    def _open_parallel(
        self,
        item: dict[str, Any],
        share: dict[str, Any],
        requested: ByteRange,
        url: str,
        cookie: str,
        temp_fid: str | None,
    ) -> StreamLease:
        part_count = self._range_part_count(requested)
        worker_count = min(PARALLEL_RANGE_WORKERS, part_count)
        cancel_event = threading.Event()
        pending: dict[int, Future[bytes]] = {}
        next_part = 0
        abort_lock = threading.Lock()
        aborted = False

        def submit_until_full() -> None:
            nonlocal next_part
            while not cancel_event.is_set() and next_part < part_count and len(pending) < worker_count:
                start, end = self._range_part(requested, next_part)
                pending[next_part] = _PARALLEL_POOL.submit(
                    self._fetch_range_part,
                    url,
                    cookie,
                    start,
                    end,
                    cancel_event,
                )
                next_part += 1

        def abort_executor() -> None:
            nonlocal aborted
            with abort_lock:
                if aborted:
                    return
                aborted = True
                cancel_event.set()
                futures = list(pending.values())
            # Queued parts are cancelled outright; running parts observe
            # cancel_event before sending and between body chunks.
            for future in futures:
                future.cancel()

        fid = str(item.get("fid") or "")

        def unregister() -> None:
            self._unregister_parallel(fid, abort_executor)

        self._register_parallel(fid, abort_executor)
        submit_until_full()
        try:
            first = pending.pop(0).result()
        except (CancelledError, StreamCancelled):
            abort_executor()
            unregister()
            raise UpstreamRangeError("流请求已被新的 seek 或关闭操作取消")
        except UpstreamAuthError:
            abort_executor()
            unregister()
            try:
                response, refreshed_temp_fid = self._refresh_after_403(
                    item,
                    share,
                    f"bytes={requested.start}-{requested.end}",
                    temp_fid,
                )
            except (httpx.HTTPError, OSError) as exc:
                raise UpstreamRangeError(f"刷新上游流媒体连接失败: {exc}") from exc
            if response.status_code >= 400:
                status = response.status_code
                response.close()
                if status in (401, 403):
                    raise StreamAuthRequired(f"上游鉴权失败: HTTP {status}", code=status)
                raise QuarkError(f"上游流媒体请求失败: HTTP {status}", code=status)
            return self._lease_from_response(response, item, requested, refreshed_temp_fid)
        except (QuarkError, httpx.HTTPError, OSError):
            abort_executor()
            unregister()
            return self._open_single(
                item,
                share,
                requested,
                f"bytes={requested.start}-{requested.end}",
                url,
                cookie,
                temp_fid,
            )
        except Exception:
            abort_executor()
            unregister()
            raise

        submit_until_full()
        headers = {
            "Content-Range": f"bytes {requested.start}-{requested.end}/{requested.total}",
            "Accept-Ranges": "bytes",
        }
        name = str(item.get("name") or "media.bin")
        suffix = Path(name).suffix.lower()
        headers["Content-Type"] = MEDIA_TYPES.get(suffix) or mimetypes.guess_type(name)[0] or "application/octet-stream"
        headers["Content-Disposition"] = f"inline; filename*=UTF-8''{urllib.parse.quote(name)}"
        headers["Cache-Control"] = "private, no-store"

        finished = False
        cleanup_lock = threading.Lock()

        def cleanup() -> None:
            nonlocal finished
            with cleanup_lock:
                if finished:
                    return
                finished = True
            abort_executor()
            unregister()
            self._cleanup_file(temp_fid)

        def body() -> Iterator[bytes]:
            try:
                yield first
                for index in range(1, part_count):
                    if cancel_event.is_set():
                        return
                    try:
                        future = pending.pop(index)
                    except KeyError:
                        if cancel_event.is_set():
                            return
                        raise UpstreamRangeError(f"上游分片 {index} 未提交")
                    try:
                        chunk = future.result()
                    except (CancelledError, StreamCancelled):
                        return
                    except (QuarkError, httpx.HTTPError, OSError) as exc:
                        logger.warning(
                            "upstream stream part failed for fid=%s part=%d: %s",
                            fid,
                            index,
                            exc,
                        )
                        return
                    submit_until_full()
                    yield chunk
            finally:
                cleanup()

        return StreamLease(None, body(), 206, headers, cleanup)

    def _refresh_after_403(
        self,
        item: dict[str, Any],
        share: dict[str, Any],
        range_header: str | None,
        previous_temp_fid: str | None,
    ) -> tuple[httpx.Response, str | None]:
        with self._auth_lock:
            try:
                self.client.ensure_puus(force=True)
                self._forget_source(item.get("fid"))
                url, cookie, temp_fid = self._source(item, share)
            except StreamAuthRequired:
                raise
            except QuarkError as exc:
                if self._is_auth_error(exc):
                    raise StreamAuthRequired(str(exc), code=exc.code) from exc
                raise
        if previous_temp_fid and previous_temp_fid != temp_fid:
            self._cleanup_file(previous_temp_fid)
        return self._send(url, cookie, range_header), temp_fid

    def _resolve_source(self, item: dict[str, Any], share: dict[str, Any]) -> tuple[str, str, str | None]:
        """Resolve a signed URL with a short-lived cache for direct sources.

        Personal-drive fallback copies are never cached: their lease owns the
        temp file lifecycle, so caching would either pin or orphan the copy.
        """
        fid = str(item.get("fid") or "")
        if SOURCE_CACHE_TTL > 0:
            now = time.monotonic()
            with self._source_lock:
                entry = self._source_cache.get(fid)
                if entry and entry[0] > now:
                    return entry[1], entry[2], None
                if entry:
                    self._source_cache.pop(fid, None)
        url, cookie, temp_fid = self._source(item, share)
        if SOURCE_CACHE_TTL > 0 and temp_fid is None:
            with self._source_lock:
                self._source_cache[fid] = (time.monotonic() + SOURCE_CACHE_TTL, url, cookie)
        return url, cookie, temp_fid

    def _forget_source(self, fid: str | None) -> None:
        with self._source_lock:
            self._source_cache.pop(str(fid or ""), None)

    def open(
        self,
        item: dict[str, Any],
        share: dict[str, Any],
        range_header: str | None,
        *,
        include_content_length: bool = False,
    ) -> StreamLease:
        total = int(item.get("size") or 0)
        requested = parse_range(range_header, total)
        self._cancel_active_parallel(str(item.get("fid") or ""))
        try:
            url, cookie, temp_fid = self._resolve_source(item, share)
        except (httpx.HTTPError, OSError) as exc:
            raise UpstreamRangeError(f"获取上游流媒体来源失败: {exc}") from exc
        if requested and requested.length >= PARALLEL_RANGE_THRESHOLD:
            return self._open_parallel(item, share, requested, url, cookie, temp_fid)
        return self._open_single(
            item,
            share,
            requested,
            range_header,
            url,
            cookie,
            temp_fid,
            include_content_length=include_content_length,
        )

    def _cleanup_file(self, fid: str | None) -> None:
        if not fid:
            return
        with self._temp_lock:
            if fid not in self._temp_files:
                return
            self._temp_files.discard(fid)
        try:
            self.client.delete_files([fid])
        except QuarkError:
            pass

    def close(self) -> None:
        with self._parallel_lock:
            cancels = list(self._active_parallel.values())
            self._active_parallel.clear()
        for cancel in cancels:
            cancel()
        with self._temp_lock:
            files = list(self._temp_files)
            folder = self._temp_folder_id
            self._temp_files.clear()
            self._temp_folder_id = None
        for fid in files:
            try:
                self.client.delete_files([fid])
            except QuarkError:
                pass
        if folder:
            try:
                self.client.delete_files([folder])
            except QuarkError:
                pass
