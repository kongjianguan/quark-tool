#!/usr/bin/env python3
"""Read one JSON download job per line and stream it to a Windows path.

The local orchestrator obtains a fresh Quark signed URL immediately before
sending each job. The receiver only handles remote filesystem writes and HTTP
streaming; it never stores the Quark cookie on disk.
"""

from __future__ import annotations

import json
import os
import re
import sys
import time
import urllib.request
from pathlib import Path


UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 "
    "Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch"
)
INVALID = re.compile(r'[<>:"/\\|?*\x00-\x1f]')
RESERVED = {"CON", "PRN", "AUX", "NUL", *(f"COM{i}" for i in range(1, 10)), *(f"LPT{i}" for i in range(1, 10))}


def safe_component(value: str) -> str:
    value = INVALID.sub("_", str(value)).rstrip(" .")
    if not value:
        value = "_"
    if value.upper() in RESERVED:
        value = "_" + value
    return value


def safe_relative_path(value: str) -> Path:
    parts = []
    for raw in str(value).replace("\\", "/").split("/"):
        if raw in ("", ".", ".."):
            continue
        parts.append(safe_component(raw))
    if not parts:
        raise ValueError("empty relative path")
    return Path(*parts)


def emit(payload: dict) -> None:
    # Escape non-ASCII in protocol output; Windows console code pages vary.
    sys.stdout.write(json.dumps(payload, ensure_ascii=True) + "\n")
    sys.stdout.flush()


def receive(root: Path, job: dict) -> None:
    relative = safe_relative_path(job["relative_path"])
    dest = root / relative
    dest.parent.mkdir(parents=True, exist_ok=True)
    expected = int(job.get("size") or 0)
    url = str(job["url"])
    cookie = str(job.get("cookie") or "")
    fid = str(job.get("fid") or "")

    if dest.exists() and expected and dest.stat().st_size == expected:
        emit({"status": "skip", "fid": fid, "path": str(dest), "size": expected})
        return

    existing = dest.stat().st_size if dest.exists() else 0
    headers = {
        "User-Agent": UA,
        "Referer": "https://pan.quark.cn/",
        "Origin": "https://pan.quark.cn",
        "Accept": "*/*",
    }
    if cookie:
        headers["Cookie"] = cookie
    if existing:
        headers["Range"] = f"bytes={existing}-"

    request = urllib.request.Request(url, headers=headers, method="GET")
    started = time.time()
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            status = getattr(response, "status", response.getcode())
            append = existing > 0 and status == 206
            if existing and not append:
                existing = 0
            mode = "ab" if append else "wb"
            done = existing
            last_report = done
            with open(dest, mode) as fh:
                while True:
                    chunk = response.read(1024 * 1024)
                    if not chunk:
                        break
                    fh.write(chunk)
                    done += len(chunk)
                    if done - last_report >= 64 * 1024 * 1024:
                        emit({"status": "progress", "fid": fid, "path": str(dest), "done": done, "expected": expected})
                        last_report = done
        actual = dest.stat().st_size
        if expected and actual != expected:
            raise IOError(f"size mismatch: expected {expected}, got {actual}")
        emit({"status": "done", "fid": fid, "path": str(dest), "size": actual, "seconds": round(time.time() - started, 1)})
    except Exception as exc:  # noqa: BLE001
        emit({"status": "error", "fid": fid, "path": str(dest), "error": f"{type(exc).__name__}: {exc}"})


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: remote_receiver.py ROOT")
    root = Path(sys.argv[1])
    root.mkdir(parents=True, exist_ok=True)
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            receive(root, json.loads(line))
        except Exception as exc:  # noqa: BLE001
            emit({"status": "error", "error": f"{type(exc).__name__}: {exc}"})


if __name__ == "__main__":
    main()
