#!/usr/bin/env python3
"""Direct Quark share downloader for Windows remote execution.

The job file contains the share context and file metadata. The script stores
the authorized Quark cookie on the remote machine, obtains each signed URL
there, and writes bytes directly to the target disk. It emits one JSON event
per line so the local SSH caller can monitor progress.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import re
import sys
import shutil
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.cookies import SimpleCookie
from pathlib import Path
from typing import Any


UA_WEB = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36"
)
UA_QUARK = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 "
    "Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch"
)
# aria2 1.37.0 accepts at most 16 connections to one server.  Keep the
# install/use path at that maximum and use the Range fallback for a true
# 64-worker mode when the user asks for it.
ARIA2_CONNECTIONS = 16
RANGE_CONNECTIONS = 64
DRIVE_API = "https://drive.quark.cn/1/clouddrive"
FILE_DOWNLOAD = f"{DRIVE_API}/file/download?pr=ucpro&fr=pc"
SHARE_TOKEN = f"{DRIVE_API}/share/sharepage/token?pr=ucpro&fr=pc"
SHARE_SAVE = f"{DRIVE_API}/share/sharepage/save?pr=ucpro&fr=pc"
TASK_API = f"{DRIVE_API}/task"
FILE_SORT = f"{DRIVE_API}/file/sort"
FILE_CREATE = f"{DRIVE_API}/file?pr=ucpro&fr=pc&uc_param_str="
FILE_DELETE = f"{DRIVE_API}/file/delete?pr=ucpro&fr=pc&uc_param_str="
CONFIG_API = f"{DRIVE_API}/config?pr=ucpro&fr=pc"
ACCOUNT_INFO = "https://pan.quark.cn/account/info"

INVALID = re.compile(r'[<>:"/\\|?*\x00-\x1f]')
RESERVED = {"CON", "PRN", "AUX", "NUL", *(f"COM{i}" for i in range(1, 10)), *(f"LPT{i}" for i in range(1, 10))}


class RemoteError(Exception):
    def __init__(self, message: str, code: int | None = None):
        super().__init__(message)
        self.code = code


class SizeLimitError(RemoteError):
    pass


def emit(payload: dict[str, Any]) -> None:
    # Windows console encodings vary; ASCII JSON keeps the protocol reliable.
    sys.stdout.write(json.dumps(payload, ensure_ascii=True) + "\n")
    sys.stdout.flush()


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
        raise RemoteError("empty relative path")
    return Path(*parts)


def parse_set_cookie(headers, cookie_str: str) -> str:
    wanted = {}
    for line in headers.get_all("Set-Cookie") or []:
        jar = SimpleCookie()
        try:
            jar.load(line)
        except Exception:
            continue
        for name in ("__puus", "__pus"):
            if name in jar:
                wanted[name] = jar[name].value
    parts = [kv for kv in cookie_str.split("; ") if kv]
    for name, value in wanted.items():
        parts = [kv for kv in parts if not kv.startswith(name + "=")]
        parts.append(f"{name}={value}")
    return "; ".join(parts)


class QuarkRemote:
    def __init__(self, cookie_file: Path, status_file: Path):
        self.cookie_file = cookie_file
        self.status_file = status_file
        self.cookie_str = ""
        if cookie_file.exists():
            try:
                data = json.loads(cookie_file.read_text(encoding="utf-8"))
                self.cookie_str = data.get("cookie", "")
            except Exception:
                pass

    def save_cookie(self) -> None:
        self.cookie_file.write_text(
            json.dumps({"cookie": self.cookie_str, "updated_at": time.time()}),
            encoding="utf-8",
        )

    def _headers(self, *, quark: bool = False, cookie: str | None = None, referer: str = "https://pan.quark.cn/") -> dict[str, str]:
        h = {
            "Accept": "application/json, text/plain, */*",
            "Accept-Language": "zh-CN,zh;q=0.9",
            "User-Agent": UA_QUARK if quark else UA_WEB,
            "Origin": referer.rstrip("/"),
            "Referer": referer,
        }
        value = self.cookie_str if cookie is None else cookie
        if value:
            h["Cookie"] = value
        return h

    def request(self, method: str, url: str, body: dict | None = None, *, quark: bool = False, cookie: str | None = None) -> tuple[int, dict[str, Any] | None]:
        data = json.dumps(body, ensure_ascii=False).encode("utf-8") if body is not None else None
        headers = self._headers(quark=quark, cookie=cookie)
        if body is not None:
            headers["Content-Type"] = "application/json;charset=UTF-8"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                raw = resp.read()
                self.cookie_str = parse_set_cookie(resp.headers, self.cookie_str)
                if self.cookie_str:
                    self.save_cookie()
                try:
                    return resp.status, json.loads(raw.decode("utf-8"))
                except Exception:
                    return resp.status, None
        except urllib.error.HTTPError as exc:
            raw = exc.read()
            self.cookie_str = parse_set_cookie(exc.headers, self.cookie_str)
            if self.cookie_str:
                self.save_cookie()
            try:
                payload = json.loads(raw.decode("utf-8"))
            except Exception:
                payload = None
            return exc.code, payload
        except urllib.error.URLError as exc:
            raise RemoteError(f"网络请求失败: {exc}") from exc

    def ensure_puus(self, force: bool = False) -> None:
        if not force and "__puus=" in self.cookie_str:
            return
        stripped = "; ".join(
            kv for kv in self.cookie_str.split("; ") if kv and not kv.startswith("__puus=")
        )
        status, payload = self.request("GET", CONFIG_API, cookie=stripped)
        if status != 200 or not payload or payload.get("code") != 0:
            raise RemoteError(f"刷新 __puus 失败: HTTP {status} {payload}")
        if "__puus=" not in self.cookie_str:
            raise RemoteError("服务端未下发 __puus")

    def get_stoken(self, pwd_id: str, passcode: str = "") -> str:
        status, data = self.request(
            "POST",
            SHARE_TOKEN,
            {"pwd_id": pwd_id, "passcode": passcode, "support_visit_limit_private_share": True},
        )
        if status != 200 or not data or data.get("code") != 0:
            raise RemoteError(f"获取分享 token 失败: HTTP {status} {data}")
        token = (data.get("data") or {}).get("stoken", "")
        if not token:
            raise RemoteError("分享 token 为空")
        return token

    def get_share_download_url(self, file: dict, pwd_id: str, stoken: str) -> tuple[str, str]:
        last = ""
        for attempt in range(3):
            self.ensure_puus(force=attempt > 0)
            snapshot = self.cookie_str
            status, data = self.request(
                "POST",
                FILE_DOWNLOAD,
                {
                    "fids": [file["fid"]],
                    "pwd_id": pwd_id,
                    "stoken": stoken,
                    "fids_token": [file.get("share_fid_token", "")],
                },
                quark=True,
                cookie=snapshot,
            )
            code = data.get("code") if data else status
            message = (data or {}).get("message", "")
            if status == 200 and data and code == 0:
                entries = data.get("data") or []
                if entries and entries[0].get("download_url"):
                    return entries[0]["download_url"], snapshot
                last = "下载链接为空"
                continue
            if code == 23018 or "size limit" in message.lower():
                raise SizeLimitError(message or "download file size limit", code=code)
            last = f"HTTP {status} code={code} {message}"
            if status in (401, 403) or "auth" in message.lower() or "login" in message.lower():
                continue
            break
        raise RemoteError(f"获取分享直链失败: {last}")

    def list_files(self, folder_id: str, size: int = 500) -> list[dict[str, Any]]:
        params = urllib.parse.urlencode(
            {
                "pdir_fid": folder_id,
                "_page": 1,
                "_size": size,
                "_sort": "file_name:asc",
                "pr": "ucpro",
                "fr": "pc",
                "uc_param_str": "",
            }
        )
        status, data = self.request("GET", f"{FILE_SORT}?{params}")
        if status != 200 or not data or data.get("code") != 0:
            raise RemoteError(f"列出个人目录失败: HTTP {status} {data}")
        return data.get("data", {}).get("list", []) or []

    def create_folder(self, name: str, parent: str = "0") -> str:
        status, data = self.request(
            "POST",
            FILE_CREATE,
            {"pdir_fid": parent, "file_name": name, "dir_init_lock": False, "dir_path": ""},
        )
        if status != 200 or not data or data.get("code") != 0:
            raise RemoteError(f"创建临时目录失败: HTTP {status} {data}")
        fid = (data.get("data") or {}).get("fid")
        if not fid:
            raise RemoteError("创建临时目录缺少 fid")
        return fid

    def delete_files(self, fids: list[str]) -> None:
        status, data = self.request(
            "POST", FILE_DELETE, {"action_type": 2, "filelist": fids, "exclude_fids": []}
        )
        if status != 200 or not data or data.get("code") != 0:
            raise RemoteError(f"删除临时文件失败: HTTP {status} {data}")

    def wait_task(self, task_id: str, timeout: int = 180) -> None:
        start = time.time()
        retry_index = 0
        while time.time() - start < timeout:
            params = urllib.parse.urlencode(
                {"task_id": task_id, "retry_index": retry_index, "pr": "ucpro", "fr": "pc"}
            )
            status, data = self.request("GET", f"{TASK_API}?{params}")
            task_status = (data or {}).get("data", {}).get("status")
            if task_status == 2:
                return
            if task_status == 3:
                raise RemoteError(f"转存任务失败: {(data or {}).get('data', {}).get('message')}")
            retry_index += 1
            time.sleep(1)
        raise RemoteError("转存任务超时")

    def save_share_file(self, pwd_id: str, stoken: str, file: dict, target_folder: str) -> dict:
        body = {
            "fid_list": [file["fid"]],
            "fid_token_list": [file.get("share_fid_token", "")],
            "to_pdir_fid": target_folder,
            "pwd_id": pwd_id,
            "stoken": stoken,
            "pdir_fid": file.get("pdir_fid", "0"),
            "pdir_save_all": False,
            "exclude_fids": [],
            "scene": "link",
        }
        status, data = self.request("POST", SHARE_SAVE, body)
        if status != 200 or not data or data.get("code") != 0:
            raise RemoteError(f"转存失败: HTTP {status} {data}")
        task_id = (data.get("data") or {}).get("task_id")
        if task_id:
            self.wait_task(task_id)
        candidates = [
            item
            for item in self.list_files(target_folder)
            if item.get("file_name") == file.get("name") and not item.get("dir")
        ]
        if not candidates:
            raise RemoteError(f"转存后找不到文件: {file.get('name')}")
        same = [item for item in candidates if int(item.get("size") or 0) == int(file.get("size") or 0)]
        return sorted(same or candidates, key=lambda x: x.get("updated_at") or 0, reverse=True)[0]

    def get_personal_url(self, fid: str) -> tuple[str, str]:
        self.ensure_puus()
        snapshot = self.cookie_str
        status, data = self.request("POST", FILE_DOWNLOAD, {"fids": [fid]}, quark=True, cookie=snapshot)
        if status != 200 or not data or data.get("code") != 0:
            raise RemoteError(f"获取个人文件直链失败: HTTP {status} {data}")
        entries = data.get("data") or []
        if not entries or not entries[0].get("download_url"):
            raise RemoteError("个人文件直链为空")
        return entries[0]["download_url"], snapshot

    def _download_aria2(self, url: str, cookie: str, dest: Path, expected: int, fid: str) -> str:
        """Use aria2c's split/range downloader when installed on the remote."""
        dest.parent.mkdir(parents=True, exist_ok=True)
        if expected and dest.exists() and dest.stat().st_size == expected:
            return "skip"
        args = [
            "aria2c",
            "--allow-overwrite=true",
            "--auto-file-renaming=false",
            "--continue=true",
            "--file-allocation=none",
            "--check-integrity=false",
            f"--max-connection-per-server={ARIA2_CONNECTIONS}",
            f"--split={ARIA2_CONNECTIONS}",
            "--min-split-size=1M",
            "--max-tries=5",
            "--retry-wait=3",
            "--timeout=120",
            "--connect-timeout=30",
            "--download-result=hide",
            "--summary-interval=0",
            "--console-log-level=warn",
            f"--header=Cookie: {cookie}",
            f"--header=User-Agent: {UA_QUARK}",
            "--header=Referer: https://pan.quark.cn/",
            "--header=Origin: https://pan.quark.cn",
            "--dir",
            str(dest.parent),
            "--out",
            dest.name,
            url,
        ]
        started = time.time()
        proc = subprocess.Popen(
            args,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        last_size = dest.stat().st_size if dest.exists() else 0
        while proc.poll() is None:
            current = dest.stat().st_size if dest.exists() else 0
            if current != last_size:
                emit({"status": "progress", "fid": fid, "done": current, "expected": expected, "mode": "aria2c"})
                last_size = current
            time.sleep(5)
        stderr = proc.stderr.read().strip() if proc.stderr else ""
        if proc.returncode != 0:
            raise RemoteError(f"aria2c exit={proc.returncode}: {stderr[-500:]}")
        actual = dest.stat().st_size if dest.exists() else 0
        if expected and actual != expected:
            raise RemoteError(f"aria2c size mismatch expected={expected} actual={actual}")
        emit({"status": "file_progress", "fid": fid, "done": actual, "expected": expected, "seconds": round(time.time() - started, 1), "mode": "aria2c"})
        return "done"

    def download(self, url: str, cookie: str, dest: Path, expected: int, fid: str) -> str:
        """Use 64 parallel byte ranges, with aria2 as a resilient fallback.

        The installed aria2 build caps one server at 16 connections.  The
        Range path is therefore primary so the requested 64-worker mode is
        actually used; aria2 remains useful when an endpoint rejects ranges.
        """
        try:
            return self._download_parallel(url, cookie, dest, expected, fid)
        except RemoteError as exc:
            emit({"status": "warning", "fid": fid, "message": f"64 路 Range 失败，改用 aria2c(-x16): {exc}"})
            if shutil.which("aria2c"):
                return self._download_aria2(url, cookie, dest, expected, fid)
            raise

    def _download_parallel(self, url: str, cookie: str, dest: Path, expected: int, fid: str) -> str:
        """Download one file with resumable parallel HTTP Range requests."""
        if expected <= 0:
            return self._download_single(url, cookie, dest, expected, fid)
        # Keep an interrupted file from an earlier implementation instead of
        # deleting an unknown user file with the same name.
        if dest.exists() and dest.stat().st_size not in (0, expected):
            old = Path(str(dest) + ".partial-old")
            try:
                if old.exists():
                    old.unlink()
                os.replace(dest, old)
                emit({"status": "warning", "fid": fid, "message": f"保留旧半成品: {old}"})
            except OSError:
                pass
        # Small ranges keep at least 64 requests available even for the
        # shorter video files, while the chunk files make retries resumable.
        chunk_size = 2 * 1024 * 1024
        chunk_count = (expected + chunk_size - 1) // chunk_size
        chunk_dir = Path(str(dest) + ".chunks")
        chunk_dir.mkdir(parents=True, exist_ok=True)
        started = time.time()

        def chunk_path(index: int) -> Path:
            return chunk_dir / f"{index:05d}.part"

        def chunk_ok(index: int) -> bool:
            start = index * chunk_size
            end = min(expected, start + chunk_size)
            p = chunk_path(index)
            return p.exists() and p.stat().st_size == end - start

        def fetch_chunk(index: int) -> tuple[int, int]:
            start = index * chunk_size
            end = min(expected, start + chunk_size) - 1
            final = chunk_path(index)
            if chunk_ok(index):
                return index, final.stat().st_size
            tmp = Path(str(final) + ".tmp")
            try:
                if tmp.exists():
                    tmp.unlink()
            except OSError:
                pass
            headers = self._headers(quark=True, cookie=cookie)
            headers["Accept"] = "*/*"
            headers["Range"] = f"bytes={start}-{end}"
            req = urllib.request.Request(url, headers=headers, method="GET")
            try:
                with urllib.request.urlopen(req, timeout=180) as resp:
                    status = getattr(resp, "status", resp.getcode())
                    if status != 206:
                        raise RemoteError(f"Range 请求返回 HTTP {status}（期望 206）")
                    with open(tmp, "wb") as fh:
                        while True:
                            data = resp.read(4 * 1024 * 1024)
                            if not data:
                                break
                            fh.write(data)
                actual = tmp.stat().st_size
                wanted = end - start + 1
                if actual != wanted:
                    raise RemoteError(f"分块大小不符: {actual} != {wanted}")
                os.replace(tmp, final)
                return index, actual
            except urllib.error.HTTPError as exc:
                body = exc.read().decode("utf-8", errors="replace")[:300]
                raise RemoteError(f"Range 下载 HTTP {exc.code}: {body}") from exc
            except urllib.error.URLError as exc:
                raise RemoteError(f"Range 下载网络错误: {exc}") from exc

        pending = [i for i in range(chunk_count) if not chunk_ok(i)]
        # Each range carries the same signed URL and Cookie snapshot.  Quark's
        # OSS endpoint accepts byte ranges, so this is the 64-worker path used
        # when aria2 is unavailable or rejects a request.
        with concurrent.futures.ThreadPoolExecutor(max_workers=RANGE_CONNECTIONS, thread_name_prefix="quark-range") as pool:
            futures = {pool.submit(fetch_chunk, i): i for i in pending}
            completed_bytes = sum(
                min(expected, (i + 1) * chunk_size) - i * chunk_size
                for i in range(chunk_count)
                if chunk_ok(i)
            )
            for future in concurrent.futures.as_completed(futures):
                index, size = future.result()
                completed_bytes += size
                emit({
                    "status": "progress",
                    "fid": fid,
                    "done": completed_bytes,
                    "expected": expected,
                    "chunk": index + 1,
                    "chunks": chunk_count,
                })

        part = Path(str(dest) + ".part")
        with open(part, "wb") as out:
            for index in range(chunk_count):
                p = chunk_path(index)
                if not chunk_ok(index):
                    raise RemoteError(f"分块缺失: {index}")
                with open(p, "rb") as fh:
                    shutil.copyfileobj(fh, out, length=4 * 1024 * 1024)
        actual = part.stat().st_size
        if actual != expected:
            raise RemoteError(f"合并后大小不符: {actual} != {expected}")
        os.replace(part, dest)
        try:
            shutil.rmtree(chunk_dir)
        except OSError:
            pass
        emit({"status": "file_progress", "fid": fid, "done": actual, "expected": expected, "seconds": round(time.time() - started, 1)})
        return "done"

    def _download_single(self, url: str, cookie: str, dest: Path, expected: int, fid: str) -> str:
        dest.parent.mkdir(parents=True, exist_ok=True)
        if expected and dest.exists() and dest.stat().st_size == expected:
            return "skip"
        existing = dest.stat().st_size if dest.exists() else 0
        headers = self._headers(quark=True, cookie=cookie)
        headers["Accept"] = "*/*"
        if existing:
            headers["Range"] = f"bytes={existing}-"
        req = urllib.request.Request(url, headers=headers, method="GET")
        try:
            with urllib.request.urlopen(req, timeout=180) as resp:
                status = getattr(resp, "status", resp.getcode())
                append = existing > 0 and status == 206
                if existing and not append:
                    existing = 0
                mode = "ab" if append else "wb"
                done = existing
                last_report = done
                started = time.time()
                with open(dest, mode) as fh:
                    while True:
                        chunk = resp.read(4 * 1024 * 1024)
                        if not chunk:
                            break
                        fh.write(chunk)
                        done += len(chunk)
                        if done - last_report >= 128 * 1024 * 1024:
                            emit({"status": "progress", "fid": fid, "done": done, "expected": expected})
                            last_report = done
                actual = dest.stat().st_size
                if expected and actual != expected:
                    raise RemoteError(f"size mismatch expected={expected} actual={actual}")
                emit({"status": "file_progress", "fid": fid, "done": actual, "expected": expected, "seconds": round(time.time() - started, 1)})
                return "done"
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")[:300]
            raise RemoteError(f"下载 HTTP {exc.code}: {body}") from exc
        except urllib.error.URLError as exc:
            raise RemoteError(f"下载网络错误: {exc}") from exc


def load_status(path: Path) -> dict[str, Any]:
    if path.exists():
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except Exception:
            pass
    return {}


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("job_file")
    parser.add_argument("target_root")
    parser.add_argument("--cookie-file", default="C:/Users/he/quark_fc249_cookie.json")
    parser.add_argument("--status-file", default="C:/Users/he/quark_fc249_status.json")
    parser.add_argument("--limit", type=int, default=0)
    args = parser.parse_args()

    job_path = Path(args.job_file)
    target_root = Path(args.target_root)
    cookie_file = Path(args.cookie_file)
    status_file = Path(args.status_file)
    job = json.loads(job_path.read_text(encoding="utf-8"))
    # The job file contains a live Cookie; keep it only long enough to load.
    try:
        job_path.unlink()
    except OSError:
        pass
    target_root.mkdir(parents=True, exist_ok=True)
    cookie_file.write_text(json.dumps({"cookie": job["cookie"], "updated_at": time.time()}), encoding="utf-8")
    client = QuarkRemote(cookie_file, status_file)
    statuses = load_status(status_file)
    files = job["files"]
    if args.limit > 0:
        files = files[: args.limit]
    pwd_id = job["pwd_id"]
    passcode = job.get("passcode", "")
    stoken = job["stoken"]
    temp_folder = None
    completed = 0
    failed = []
    emit({"status": "job_start", "count": len(files), "bytes": sum(int(f.get("size") or 0) for f in files)})
    try:
        for index, file in enumerate(files, start=1):
            fid = file["fid"]
            rel = safe_relative_path(file["relative_path"])
            dest = target_root / rel
            emit({"status": "file_start", "index": index, "count": len(files), "fid": fid, "path": str(rel), "size": file.get("size", 0)})
            result = statuses.get(fid, {}).get("status")
            if result == "done" and dest.exists() and int(dest.stat().st_size) == int(file.get("size") or 0):
                emit({"status": "skip", "fid": fid, "path": str(rel), "size": dest.stat().st_size})
                completed += 1
                continue

            ok = False
            last_error = ""
            for attempt in range(1, 4):
                try:
                    url, snapshot = client.get_share_download_url(file, pwd_id, stoken)
                    mode = client.download(url, snapshot, dest, int(file.get("size") or 0), fid)
                    statuses[fid] = {"status": "done", "path": str(rel), "size": int(file.get("size") or 0), "mode": "direct"}
                    status_file.write_text(json.dumps(statuses, ensure_ascii=True, indent=2), encoding="utf-8")
                    emit({"status": mode, "fid": fid, "path": str(rel), "mode": "direct"})
                    ok = True
                    break
                except SizeLimitError as exc:
                    last_error = str(exc)
                    break
                except RemoteError as exc:
                    last_error = str(exc)
                    if "stoken" in last_error.lower() or "share" in last_error.lower():
                        try:
                            stoken = client.get_stoken(pwd_id, passcode)
                        except Exception:
                            pass
                    if attempt < 3:
                        time.sleep(attempt)

            if not ok:
                try:
                    if temp_folder is None:
                        temp_folder = client.create_folder(f"quark-dl-fc249-{int(time.time())}")
                    saved = client.save_share_file(pwd_id, stoken, file, temp_folder)
                    url, snapshot = client.get_personal_url(saved["fid"])
                    mode = client.download(url, snapshot, dest, int(file.get("size") or 0), fid)
                    try:
                        client.delete_files([saved["fid"]])
                    except Exception as exc:
                        emit({"status": "warning", "fid": fid, "message": f"临时文件清理失败: {exc}"})
                    statuses[fid] = {"status": "done", "path": str(rel), "size": int(file.get("size") or 0), "mode": "fallback"}
                    status_file.write_text(json.dumps(statuses, ensure_ascii=True, indent=2), encoding="utf-8")
                    emit({"status": mode, "fid": fid, "path": str(rel), "mode": "fallback"})
                    ok = True
                except Exception as exc:  # noqa: BLE001
                    last_error = f"direct={last_error}; fallback={type(exc).__name__}: {exc}"

            if ok:
                completed += 1
            else:
                failed.append({"fid": fid, "path": str(rel), "error": last_error})
                statuses[fid] = {"status": "error", "path": str(rel), "size": int(file.get("size") or 0), "error": last_error}
                status_file.write_text(json.dumps(statuses, ensure_ascii=True, indent=2), encoding="utf-8")
                emit({"status": "error", "fid": fid, "path": str(rel), "error": last_error})
    finally:
        if temp_folder:
            try:
                client.delete_files([temp_folder])
            except Exception as exc:
                emit({"status": "warning", "message": f"临时目录清理失败 {temp_folder}: {exc}"})
    emit({"status": "job_done", "completed": completed, "failed": len(failed), "failures": failed})
    if failed:
        raise SystemExit(2)


if __name__ == "__main__":
    main()
