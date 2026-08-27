"""后台下载任务管理。"""

from __future__ import annotations

import re
import threading
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, Callable

from .quark import QuarkClient, QuarkError


def safe_filename(name: str) -> str:
    cleaned = re.sub(r'[\\/:*?"<>|\x00-\x1f]', "_", name).strip()
    cleaned = re.sub(r"\s+", " ", cleaned)
    return cleaned or "unnamed"


class DownloadManager:
    def __init__(self, client: QuarkClient, max_workers: int = 3):
        self.client = client
        self._executor = ThreadPoolExecutor(max_workers=max_workers, thread_name_prefix="quark-dl")
        self._jobs: dict[str, dict[str, Any]] = {}
        self._lock = threading.Lock()

    def start(
        self,
        items: list[dict[str, Any]],
        save_dir: str,
        *,
        pwd_id: str = "",
        stoken: str = "",
    ) -> str:
        job_id = uuid.uuid4().hex[:10]
        files = []
        for item in items:
            files.append(
                {
                    "fid": item["fid"],
                    "name": item["name"],
                    "size": item.get("size", 0),
                    "share_fid_token": item.get("share_fid_token", ""),
                    "pdir_fid": item.get("pdir_fid", "0"),
                    "status": "pending",
                    "downloaded": 0,
                    "error": "",
                }
            )
        job = {
            "id": job_id,
            "status": "running",
            "save_dir": save_dir,
            "pwd_id": pwd_id,
            "stoken": stoken,
            "total": sum(f["size"] for f in files),
            "done": 0,
            "files": files,
            "started_at": str(__import__("datetime").datetime.now()),
            "finished_at": None,
            "cancel": False,
            "temp_folder_id": None,
            "fallback_used": False,
        }
        with self._lock:
            self._jobs[job_id] = job
        self._executor.submit(self._run, job_id)
        return job_id

    def _run(self, job_id: str) -> None:
        job = self._jobs[job_id]
        save_dir = Path(job["save_dir"]).expanduser()
        save_dir.mkdir(parents=True, exist_ok=True)
        cancel_flag = [False]
        job["cancel_flag"] = cancel_flag

        for file in job["files"]:
            if job["cancel"]:
                break
            file["status"] = "downloading"
            file["downloaded"] = 0
            job["current_name"] = file["name"]
            job["current_downloaded"] = 0
            job["current_total"] = file.get("size", 0)
            dest = save_dir / safe_filename(file["name"])
            try:
                try:
                    url, cookie_snapshot = self.client.get_download_url(
                        file["fid"],
                        pwd_id=job["pwd_id"],
                        stoken=job["stoken"],
                        share_fid_token=file.get("share_fid_token", ""),
                    )
                except QuarkError:
                    # 分享直链受限时：转存到临时目录 → 下载 → 清理
                    if not (job["pwd_id"] and job["stoken"]):
                        raise
                    if job["temp_folder_id"] is None:
                        job["temp_folder_id"] = self.client.create_folder(
                            f"quark-dl-{job_id}"
                        )
                    job["fallback_used"] = True
                    saved = self.client.save_share_item(
                        job["pwd_id"],
                        job["stoken"],
                        file,
                        job["temp_folder_id"],
                    )
                    file["fallback"] = True
                    try:
                        url, cookie_snapshot = self.client.get_download_url(saved["fid"])
                    finally:
                        try:
                            self.client.delete_files([saved["fid"]])
                        except QuarkError:
                            pass
                try:
                    self.client.download_file(
                        url,
                        dest,
                        cookie=cookie_snapshot,
                        progress_cb=lambda d, t, f=file: self._file_progress(job, f, d, t),
                        cancel_flag=cancel_flag,
                    )
                except Exception as exc:  # noqa: BLE001
                    # __puus 过期会让 OSS 回调返回 403：强制刷新后重试一次
                    if "403" in str(exc) or "auth" in str(exc).lower():
                        self.client.ensure_puus(force=True)
                        url, cookie_snapshot = self.client.get_download_url(
                            file["fid"],
                            pwd_id=job["pwd_id"],
                            stoken=job["stoken"],
                            share_fid_token=file.get("share_fid_token", ""),
                        )
                        self.client.download_file(
                            url,
                            dest,
                            cookie=cookie_snapshot,
                            progress_cb=lambda d, t, f=file: self._file_progress(job, f, d, t),
                            cancel_flag=cancel_flag,
                        )
                    else:
                        raise
                file["status"] = "done"
                with self._lock:
                    job["done"] += file.get("size", 0)
            except QuarkError as exc:
                file["status"] = "error"
                file["error"] = str(exc)
            except Exception as exc:  # noqa: BLE001
                file["status"] = "error"
                file["error"] = f"{type(exc).__name__}: {exc}"
            finally:
                job.pop("current_name", None)

        if job.get("temp_folder_id"):
            try:
                self.client.delete_files([job["temp_folder_id"]])
            except QuarkError:
                pass
            job["temp_folder_id"] = None

        with self._lock:
            job["status"] = "cancelled" if job["cancel"] else "finished"
            job["finished_at"] = str(__import__("datetime").datetime.now())

    @staticmethod
    def _file_progress(job: dict[str, Any], file: dict[str, Any], done: int, total: int) -> None:
        file["downloaded"] = done
        job["current_downloaded"] = done
        job["current_total"] = total

    def cancel(self, job_id: str) -> bool:
        with self._lock:
            job = self._jobs.get(job_id)
            if not job or job["status"] != "running":
                return False
            job["cancel"] = True
        return True

    def snapshot(self, job_id: str | None = None) -> Any:
        with self._lock:
            jobs = self._jobs
            if job_id:
                job = jobs.get(job_id)
                return {k: v for k, v in job.items() if k != "cancel_flag"} if job else None
            return [
                {k: v for k, v in job.items() if k != "cancel_flag"}
                for job in jobs.values()
            ]
