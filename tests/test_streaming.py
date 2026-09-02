from __future__ import annotations

import time
import unittest
from threading import Lock
from types import SimpleNamespace
from unittest.mock import patch

import httpx

from app.streaming import PARALLEL_RANGE_CHUNK_SIZE, StreamManager, parse_range


class FakeClient:
    class Http:
        def build_request(self, method, url, headers=None):
            return httpx.Request(method, url, headers=headers)

        def send(self, request, stream=True):  # pragma: no cover - replaced by the test manager
            raise AssertionError("FakeClient.Http.send should not be called")

    http = Http()

    def delete_files(self, fids):
        raise AssertionError(f"unexpected cleanup: {fids}")


def response_for(url: str, start: int, end: int, total: int, status: int = 206) -> httpx.Response:
    if status == 206:
        body = bytes(value % 251 for value in range(start, end + 1))
        headers = {
            "Content-Length": str(len(body)),
            "Content-Range": f"bytes {start}-{end}/{total}",
        }
    else:
        body = bytes(value % 251 for value in range(total))
        headers = {"Content-Length": str(len(body))}
    return httpx.Response(
        status,
        headers=headers,
        content=body,
        request=httpx.Request("GET", url),
    )


class StreamManagerTest(unittest.TestCase):
    def setUp(self):
        self.manager = StreamManager(FakeClient())
        self.manager._source = lambda item, share: ("https://source.invalid/file", "cookie", None)
        self.calls: list[tuple[int, int]] = []
        self.calls_lock = Lock()

    def install_sender(self, status=206):
        def send(url, cookie, range_header):
            if range_header is None:
                return response_for(url, 0, 1048575, 1048576, status=status)
            start, end = (int(value) for value in range_header.removeprefix("bytes=").split("-"))
            with self.calls_lock:
                self.calls.append((start, end))
            time.sleep((start // PARALLEL_RANGE_CHUNK_SIZE % 3) * 0.002)
            return response_for(url, start, end, 1048576, status=status)

        self.manager._send = send

    def test_parallel_range_preserves_order(self):
        self.install_sender()
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=0-1048575")
        payload = b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(1048576)))
        self.assertEqual(lease.status_code, 206)
        self.assertNotIn("Content-Length", lease.headers)
        self.assertEqual(len(self.calls), 1048576 // PARALLEL_RANGE_CHUNK_SIZE)

    def test_parallel_range_supports_a_single_worker(self):
        self.install_sender()
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        with patch("app.streaming.PARALLEL_RANGE_WORKERS", 1):
            lease = self.manager.open(item, {}, "bytes=0-1048575")
            payload = b"".join(lease.iterator)
            lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(1048576)))

    def test_non_range_upstream_falls_back_to_single_request(self):
        self.install_sender(status=200)
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=0-1048575")
        payload = b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(1048576)))
        self.assertGreaterEqual(len(self.calls), 2)

    def test_small_range_remains_single_request(self):
        self.install_sender()
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=0-131071")
        payload = b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(131072)))
        self.assertEqual(self.calls, [(0, 131071)])

    def test_head_mode_keeps_content_length(self):
        self.install_sender(status=200)
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, None, include_content_length=True)
        lease.cleanup()

        self.assertEqual(lease.headers["Content-Length"], "1048576")

    def test_parallel_range_can_start_at_nonzero_offset(self):
        self.install_sender()
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=262144-786431")
        payload = b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(262144, 786432)))
        self.assertEqual(lease.headers["Content-Range"], "bytes 262144-786431/1048576")

    def test_resolve_source_caches_direct_url(self):
        calls: list[str] = []

        def source(item, share):
            calls.append(item["fid"])
            return (f"https://source.invalid/{len(calls)}", "cookie", None)

        self.manager._source = source
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        first = self.manager._resolve_source(item, {})
        second = self.manager._resolve_source(item, {})

        self.assertEqual(first, second)
        self.assertEqual(len(calls), 1)

    def test_resolve_source_never_caches_temp_copy(self):
        calls: list[str] = []

        def source(item, share):
            calls.append(item["fid"])
            return ("https://source.invalid/personal", "cookie", "temp-fid")

        self.manager._source = source
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        self.manager._resolve_source(item, {})
        self.manager._resolve_source(item, {})

        self.assertEqual(len(calls), 2)

    def test_parallel_lease_cleanup_deletes_temp_copy(self):
        self.install_sender()
        deleted: list[list[str]] = []
        self.manager._source = lambda item, share: ("https://source.invalid/file", "cookie", "temp-fid")
        self.manager._temp_files.add("temp-fid")
        self.manager.client = SimpleNamespace(delete_files=lambda fids: deleted.append(fids))
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=0-1048575")
        b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(deleted, [["temp-fid"]])
        self.assertNotIn("temp-fid", self.manager._temp_files)

    def test_parallel_range_retries_transient_read_failure(self):
        calls_by_range: dict[tuple[int, int], int] = {}

        def send(url, cookie, range_header):
            start, end = (int(value) for value in range_header.removeprefix("bytes=").split("-"))
            key = (start, end)
            calls_by_range[key] = calls_by_range.get(key, 0) + 1
            if start == 0 and calls_by_range[key] <= 2:
                raise httpx.ReadTimeout("simulated upstream timeout")
            return response_for(url, start, end, 1048576)

        self.manager._send = send
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=0-1048575")
        payload = b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(1048576)))
        self.assertEqual(calls_by_range[(0, PARALLEL_RANGE_CHUNK_SIZE - 1)], 3)

    def test_later_parallel_failure_ends_response_without_raising(self):
        def send(url, cookie, range_header):
            start, end = (int(value) for value in range_header.removeprefix("bytes=").split("-"))
            if start == PARALLEL_RANGE_CHUNK_SIZE:
                raise httpx.RemoteProtocolError("simulated truncated upstream body")
            return response_for(url, start, end, 1048576)

        self.manager._send = send
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=0-1048575")
        payload = b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(PARALLEL_RANGE_CHUNK_SIZE)))

    def test_new_range_cancels_previous_parallel_window(self):
        self.install_sender()
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        first = self.manager.open(item, {}, "bytes=0-1048575")
        second = self.manager.open(item, {}, "bytes=524288-1048575")
        first_payload = b"".join(first.iterator)
        second_payload = b"".join(second.iterator)
        first.cleanup()
        second.cleanup()

        self.assertEqual(len(first_payload), PARALLEL_RANGE_CHUNK_SIZE)
        self.assertEqual(len(second_payload), 524288)

    def test_first_parallel_auth_failure_refreshes_source(self):
        self.install_sender(status=403)
        refreshed = response_for("https://source.invalid/refreshed", 0, 1048575, 1048576)
        self.manager._refresh_after_403 = lambda item, share, range_header, previous_temp_fid: (
            refreshed,
            None,
        )
        item = {"fid": "file", "name": "episode.mkv", "size": 1048576}

        lease = self.manager.open(item, {}, "bytes=0-1048575")
        payload = b"".join(lease.iterator)
        lease.cleanup()

        self.assertEqual(payload, bytes(value % 251 for value in range(1048576)))
        self.assertEqual(lease.status_code, 206)


if __name__ == "__main__":
    unittest.main()
