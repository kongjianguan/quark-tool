"""夸克网盘分享浏览/下载工具 - 本地 Web 服务。"""

from __future__ import annotations

import os
import json
import math
import re
import threading
import time
from pathlib import Path
from typing import Any

from fastapi import FastAPI, Header, HTTPException
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import FileResponse, Response, StreamingResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel, Field
from starlette.background import BackgroundTask

from .cleanup import (
    DEFAULT_KEEP_FREE,
    DEFAULT_SAFE_DIRS,
    build_cleanup_plan,
    execute_cleanup,
    scan_root,
)
from .downloads import DownloadManager
from .quark import QuarkClient, QuarkError
from .streaming import RangeNotSatisfiable, StreamAuthRequired, StreamManager

BASE_DIR = Path(__file__).resolve().parent.parent
STATIC_DIR = BASE_DIR / "app" / "static"
DATA_DIR = BASE_DIR / "data"
HISTORY_FILE = DATA_DIR / "watch_history.json"
HISTORY_LIMIT = 100
HISTORY_FID_PATTERN = re.compile(r"^[A-Za-z0-9_-]+$")

app = FastAPI(title="Quark Share Tool")
app.add_middleware(
    CORSMiddleware,
    allow_origins=[
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
        "http://localhost",
        "https://localhost",
    ],
    allow_origin_regex=r"^(?:tauri://localhost|https?://(?:tauri\.localhost|localhost|127\.0\.0\.1)(?::\d+)?)$",
    allow_methods=["*"],
    allow_headers=["*"],
)
app.mount("/static", StaticFiles(directory=STATIC_DIR), name="static")
client = QuarkClient(DATA_DIR)
downloads = DownloadManager(client)
streams = StreamManager(client)

# 当前打开的分享上下文（单用户本地工具，放在内存即可）
current_share: dict[str, Any] = {}
history_lock = threading.RLock()


def remember_share_items(items: list[dict[str, Any]]) -> None:
    """Keep metadata for files rendered in the current share tree."""
    files = current_share.setdefault("files", {})
    for item in items:
        files[item["fid"]] = item


class Settings(BaseModel):
    safe_dirs: list[str] = DEFAULT_SAFE_DIRS
    keep_free_gb: float = 1.0
    auto_clean: bool = False


def load_settings() -> Settings:
    path = DATA_DIR / "config.json"
    if path.exists():
        try:
            return Settings(**json.loads(path.read_text(encoding="utf-8")))
        except Exception:
            pass
    return Settings()


def save_settings(settings: Settings) -> None:
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    (DATA_DIR / "config.json").write_text(
        json.dumps(settings.model_dump(), ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


class ShareOpenRequest(BaseModel):
    url: str
    passcode: str = ""


class DownloadItem(BaseModel):
    fid: str
    name: str
    size: int = 0
    share_fid_token: str = ""
    pdir_fid: str = "0"


class DownloadStartRequest(BaseModel):
    files: list[DownloadItem]
    save_dir: str = str(DATA_DIR / "downloads")


class CancelRequest(BaseModel):
    job_id: str


class CleanupRequest(BaseModel):
    confirm: bool = False


class SettingsRequest(BaseModel):
    safe_dirs: list[str] | None = None
    keep_free_gb: float | None = None
    auto_clean: bool | None = None


class HistoryPathItem(BaseModel):
    fid: str
    name: str


class WatchHistoryRequest(BaseModel):
    fid: str
    name: str
    size: int = 0
    kind: str = "video"
    pwd_id: str = ""
    folder_path: list[HistoryPathItem] = Field(default_factory=list)
    position: float = 0.0
    duration: float = 0.0


def _valid_history_fid(value: str) -> bool:
    return bool(HISTORY_FID_PATTERN.fullmatch(value))


def _finite_nonnegative(value: Any) -> float:
    try:
        number = float(value)
    except (TypeError, ValueError):
        return 0.0
    return number if math.isfinite(number) and number > 0 else 0.0


def _nonnegative_int(value: Any) -> int:
    try:
        number = int(value)
    except (TypeError, ValueError, OverflowError):
        return 0
    return max(0, number)


def _normalize_history_item(raw: dict[str, Any], *, updated_at: float | None = None) -> dict[str, Any] | None:
    fid = str(raw.get("fid") or "").strip()
    if not _valid_history_fid(fid):
        return None
    name = str(raw.get("name") or fid).strip()[:1024] or fid
    size = _nonnegative_int(raw.get("size"))
    kind = str(raw.get("kind") or "video").strip().lower()
    if kind not in {"video", "audio", "image"}:
        kind = "video"
    pwd_id = str(raw.get("pwd_id") or "").strip()[:128]
    duration = _finite_nonnegative(raw.get("duration"))
    position = min(_finite_nonnegative(raw.get("position")), duration) if duration else _finite_nonnegative(raw.get("position"))
    path: list[dict[str, str]] = []
    for folder in raw.get("folder_path") or []:
        if not isinstance(folder, dict):
            continue
        folder_fid = str(folder.get("fid") or "").strip()
        if not _valid_history_fid(folder_fid):
            continue
        path.append({"fid": folder_fid, "name": str(folder.get("name") or folder_fid).strip()[:512]})
        if len(path) >= 64:
            break
    timestamp = _finite_nonnegative(raw.get("updated_at"))
    if updated_at is not None:
        timestamp = updated_at
    return {
        "fid": fid,
        "name": name,
        "size": size,
        "kind": kind,
        "pwd_id": pwd_id,
        "folder_path": path,
        "position": position,
        "duration": duration,
        "updated_at": timestamp,
    }


def _read_history_unlocked() -> list[dict[str, Any]]:
    if not HISTORY_FILE.is_file():
        return []
    try:
        payload = json.loads(HISTORY_FILE.read_text(encoding="utf-8"))
    except (OSError, TypeError, ValueError):
        return []
    raw_items = payload.get("items", []) if isinstance(payload, dict) else payload
    if not isinstance(raw_items, list):
        return []
    items = [normalized for raw in raw_items if isinstance(raw, dict) for normalized in [_normalize_history_item(raw)] if normalized]
    return sorted(items, key=lambda item: item["updated_at"], reverse=True)[:HISTORY_LIMIT]


def _write_history_unlocked(items: list[dict[str, Any]]) -> None:
    HISTORY_FILE.parent.mkdir(parents=True, exist_ok=True)
    temporary = HISTORY_FILE.with_name(f".{HISTORY_FILE.name}.tmp")
    temporary.write_text(json.dumps({"items": items}, ensure_ascii=False, indent=2), encoding="utf-8")
    temporary.replace(HISTORY_FILE)


def load_history_items() -> list[dict[str, Any]]:
    with history_lock:
        return _read_history_unlocked()


def upsert_history_item(request: WatchHistoryRequest) -> dict[str, Any]:
    now = time.time()
    incoming = _normalize_history_item(request.model_dump(), updated_at=now)
    if incoming is None:
        raise HTTPException(status_code=400, detail="文件标识不合法")
    key = (incoming["pwd_id"], incoming["fid"])
    with history_lock:
        existing_items = _read_history_unlocked()
        existing = next((item for item in existing_items if (item["pwd_id"], item["fid"]) == key), None)
        if existing:
            if not incoming["name"]:
                incoming["name"] = existing["name"]
            incoming["duration"] = max(incoming["duration"], existing["duration"])
            if incoming["duration"]:
                incoming["position"] = min(incoming["position"], incoming["duration"])
            if not incoming["size"]:
                incoming["size"] = existing["size"]
            if not incoming["folder_path"]:
                incoming["folder_path"] = existing["folder_path"]
        items = [incoming] + [item for item in existing_items if (item["pwd_id"], item["fid"]) != key]
        items = sorted(items, key=lambda item: item["updated_at"], reverse=True)[:HISTORY_LIMIT]
        _write_history_unlocked(items)
    return incoming


def delete_history_item(fid: str, pwd_id: str = "") -> bool:
    fid = fid.strip()
    if not _valid_history_fid(fid):
        raise HTTPException(status_code=400, detail="文件标识不合法")
    pwd_id = pwd_id.strip()
    with history_lock:
        items = _read_history_unlocked()
        remaining = [item for item in items if item["fid"] != fid or (pwd_id and item["pwd_id"] != pwd_id)]
        changed = len(remaining) != len(items)
        if changed:
            _write_history_unlocked(remaining)
    return changed


def clear_history_items() -> None:
    with history_lock:
        try:
            HISTORY_FILE.unlink()
        except FileNotFoundError:
            pass


@app.get("/")
def index() -> FileResponse:
    return FileResponse(STATIC_DIR / "index.html")


@app.get("/style.css")
def style() -> FileResponse:
    return FileResponse(STATIC_DIR / "style.css", media_type="text/css")


@app.get("/app.js")
def app_script() -> FileResponse:
    return FileResponse(STATIC_DIR / "app.js", media_type="text/javascript")


@app.get("/api/login/start")
def login_start() -> dict[str, str]:
    token, qr_url, request_id = client.start_qr_login()
    return {
        "qr_token": token,
        "request_id": request_id,
        "qr_image": client.qr_data_url(qr_url),
    }


@app.get("/api/login/status")
def login_status(qr_token: str, request_id: str) -> dict[str, Any]:
    status = client.qr_login_status(qr_token, request_id)
    result: dict[str, Any] = {"status": status}
    if status == "ok":
        result["user"] = client.account_info()
    return result


@app.get("/api/account")
def account() -> dict[str, Any]:
    if not client.is_logged_in():
        raise HTTPException(status_code=401, detail="未登录")
    return client.account_info()


@app.post("/api/logout")
def logout() -> dict[str, bool]:
    client.logout()
    return {"ok": True}


@app.post("/api/share/open")
def share_open(req: ShareOpenRequest) -> dict[str, Any]:
    try:
        pwd_id, passcode = client.parse_share_url(req.url)
        if req.passcode:
            passcode = req.passcode.strip()
        stoken = client.get_stoken(pwd_id, passcode)
        items, metadata = client.list_share(pwd_id, stoken, pdir_fid="0")
    except QuarkError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    current_share.clear()
    current_share.update({"pwd_id": pwd_id, "passcode": passcode, "stoken": stoken, "files": {}})
    remember_share_items(items)
    return {
        "pwd_id": pwd_id,
        "stoken": stoken,
        "items": items,
        "metadata": metadata,
    }


@app.get("/api/share/files")
def share_files(pdir_fid: str = "0", page: int = 1) -> dict[str, Any]:
    if not current_share:
        raise HTTPException(status_code=400, detail="请先打开分享链接")
    try:
        items, metadata = client.list_share(
            current_share["pwd_id"],
            current_share["stoken"],
            pdir_fid=pdir_fid,
            page=page,
        )
    except QuarkError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    remember_share_items(items)
    return {"items": items, "metadata": metadata}


def stream_item_or_404(fid: str) -> dict[str, Any]:
    if not current_share:
        raise HTTPException(status_code=400, detail="请先打开分享链接")
    item = current_share.get("files", {}).get(fid)
    if not item or item.get("is_dir"):
        raise HTTPException(status_code=404, detail="文件不在当前分享上下文中，请重新打开目录")
    return item


def open_stream_response(item: dict[str, Any], range_header: str | None) -> StreamingResponse:
    try:
        lease = streams.open(item, current_share, range_header)
    except RangeNotSatisfiable as exc:
        total = int(item.get("size") or 0)
        raise HTTPException(
            status_code=416,
            detail=str(exc),
            headers={"Content-Range": f"bytes */{total}"},
        ) from exc
    except StreamAuthRequired as exc:
        raise HTTPException(
            status_code=401,
            detail="夸克登录已过期，请重新扫码登录",
            headers={"X-Quark-Auth-Required": "1"},
        ) from exc
    except QuarkError as exc:
        raise HTTPException(status_code=502, detail=f"流媒体源请求失败: {exc}") from exc
    return StreamingResponse(
        lease.iterator,
        status_code=lease.status_code,
        headers=lease.headers,
        background=BackgroundTask(lease.cleanup),
    )


@app.get("/api/share/stream/{fid}")
def share_stream(fid: str, range_header: str | None = Header(default=None, alias="Range")) -> StreamingResponse:
    """Proxy a share file as a same-origin, seekable media response."""
    return open_stream_response(stream_item_or_404(fid), range_header)


@app.head("/api/share/stream/{fid}")
def share_stream_head(fid: str) -> Response:
    item = stream_item_or_404(fid)
    try:
        lease = streams.open(item, current_share, None, include_content_length=True)
    except StreamAuthRequired as exc:
        raise HTTPException(
            status_code=401,
            detail="夸克登录已过期，请重新扫码登录",
            headers={"X-Quark-Auth-Required": "1"},
        ) from exc
    except QuarkError as exc:
        raise HTTPException(status_code=502, detail=f"流媒体源请求失败: {exc}") from exc
    try:
        return Response(status_code=lease.status_code, headers=lease.headers)
    finally:
        lease.cleanup()


@app.post("/api/download/start")
def download_start(req: DownloadStartRequest) -> dict[str, Any]:
    if not current_share:
        raise HTTPException(status_code=400, detail="请先打开分享链接")
    items = [item.model_dump() for item in req.files]
    if not items:
        raise HTTPException(status_code=400, detail="没有可下载的文件（文件夹请先展开）")
    auto_cleaned = []
    settings = load_settings()
    if settings.auto_clean:
        try:
            cap = client.capacity()
            summary = cap.get("capacity_summary") or {}
            total_capacity = summary.get("sum_capacity") or 0
            required = sum(item.get("size") or 0 for item in items)
            keep_free = int(settings.keep_free_gb * 1024 * 1024 * 1024) + required
            scanned = scan_root(client, settings.safe_dirs)
            plan = build_cleanup_plan(
                scanned["items"],
                safe_names=settings.safe_dirs,
                total_capacity=total_capacity,
                total_used=scanned["total_used"],
                keep_free=keep_free,
            )
            if plan["needed"] > 0 and plan["deletions"]:
                result = execute_cleanup(client, plan["deletions"])
                auto_cleaned = result["deleted"]
        except QuarkError as exc:
            raise HTTPException(status_code=400, detail=f"自动清理失败: {exc}") from exc
    save_dir = os.path.expanduser(req.save_dir)
    job_id = downloads.start(
        items,
        save_dir,
        pwd_id=current_share["pwd_id"],
        stoken=current_share["stoken"],
    )
    return {"job_id": job_id, "count": len(items), "auto_cleaned": auto_cleaned}


@app.get("/api/downloads")
def downloads_list() -> Any:
    return downloads.snapshot()


@app.get("/api/downloads/{job_id}")
def download_job(job_id: str) -> Any:
    job = downloads.snapshot(job_id)
    if job is None:
        raise HTTPException(status_code=404, detail="任务不存在")
    return job


@app.post("/api/downloads/cancel")
def download_cancel(req: CancelRequest) -> dict[str, bool]:
    return {"ok": downloads.cancel(req.job_id)}


@app.get("/api/config")
def config() -> dict[str, str]:
    return {"default_save_dir": str(DATA_DIR / "downloads")}


@app.get("/api/history")
def history_list() -> list[dict[str, Any]]:
    return load_history_items()


@app.post("/api/history")
def history_upsert(req: WatchHistoryRequest) -> dict[str, Any]:
    return upsert_history_item(req)


@app.delete("/api/history")
def history_clear() -> dict[str, bool]:
    clear_history_items()
    return {"ok": True}


@app.delete("/api/history/{fid}")
def history_remove(fid: str, pwd_id: str = "") -> dict[str, bool]:
    return {"ok": delete_history_item(fid, pwd_id)}


# ---------- 网盘空间 ----------


@app.get("/api/drive/capacity")
def drive_capacity() -> dict[str, Any]:
    if not client.is_logged_in():
        raise HTTPException(status_code=401, detail="未登录")
    try:
        cap = client.capacity()
    except QuarkError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    return cap


@app.get("/api/drive/scan")
def drive_scan() -> dict[str, Any]:
    if not client.is_logged_in():
        raise HTTPException(status_code=401, detail="未登录")
    settings = load_settings()
    try:
        cap = client.capacity()
        summary = cap.get("capacity_summary") or {}
        total_capacity = summary.get("sum_capacity") or 0
        scanned = scan_root(client, settings.safe_dirs)
        plan = build_cleanup_plan(
            scanned["items"],
            safe_names=settings.safe_dirs,
            total_capacity=total_capacity,
            total_used=scanned["total_used"],
            keep_free=int(settings.keep_free_gb * 1024 * 1024 * 1024),
        )
    except QuarkError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    return {
        "capacity": cap,
        "items": scanned["items"],
        "total_used": scanned["total_used"],
        "plan": plan,
        "settings": settings.model_dump(),
    }


@app.post("/api/drive/cleanup")
def drive_cleanup(req: CleanupRequest) -> dict[str, Any]:
    if not client.is_logged_in():
        raise HTTPException(status_code=401, detail="未登录")
    settings = load_settings()
    try:
        cap = client.capacity()
        summary = cap.get("capacity_summary") or {}
        total_capacity = summary.get("sum_capacity") or 0
        scanned = scan_root(client, settings.safe_dirs)
        plan = build_cleanup_plan(
            scanned["items"],
            safe_names=settings.safe_dirs,
            total_capacity=total_capacity,
            total_used=scanned["total_used"],
            keep_free=int(settings.keep_free_gb * 1024 * 1024 * 1024),
        )
    except QuarkError as exc:
        raise HTTPException(status_code=400, detail=str(exc)) from exc
    if plan["needed"] <= 0:
        return {"ok": True, "skipped": "空间充足，无需清理", "plan": plan, "result": None}
    if not req.confirm:
        raise HTTPException(status_code=400, detail="请先确认清理计划（confirm=true）")
    try:
        result = execute_cleanup(client, plan["deletions"])
    except QuarkError as exc:
        raise HTTPException(status_code=400, detail=f"清理失败: {exc}") from exc
    return {"ok": True, "plan": plan, "result": result}


@app.get("/api/settings")
def get_settings() -> dict[str, Any]:
    return load_settings().model_dump()


@app.post("/api/settings")
def post_settings(req: SettingsRequest) -> dict[str, Any]:
    settings = load_settings()
    if req.safe_dirs is not None:
        settings.safe_dirs = [s.strip() for s in req.safe_dirs if s.strip()]
    if req.keep_free_gb is not None:
        settings.keep_free_gb = max(0.0, req.keep_free_gb)
    if req.auto_clean is not None:
        settings.auto_clean = req.auto_clean
    save_settings(settings)
    return settings.model_dump()


@app.on_event("shutdown")
def shutdown() -> None:
    streams.close()
    client.http.close()
