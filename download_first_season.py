#!/usr/bin/env python3
"""Download the first season of the selected Quark share to Laptop-Misaka."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

from app.quark import QuarkClient, QuarkError


SHARE_URL = "https://pan.quark.cn/s/fc249fb537cf#/list/share"
SEASON_PATH = "2026年七月新番/W 4k 无职转生/第一季"
REMOTE_ROOT = "D:/User/he/Downloads"
REMOTE_RECEIVER = "C:/Users/he/quark_remote_receiver.py"
REMOTE_HOST = "Laptop-Misaka"


def load_files() -> list[dict]:
    manifest_path = Path("/tmp/fc249_share_manifest.json")
    if manifest_path.exists():
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
        files = [
            n
            for n in data["nodes"]
            if n["path"].startswith(SEASON_PATH + "/") and not n["is_dir"]
        ]
        if files:
            return files
    raise SystemExit("缺少 /tmp/fc249_share_manifest.json，请先扫描分享内容")


class RemoteReceiver:
    def __init__(self):
        self.proc = subprocess.Popen(
            [
                "ssh",
                "-o",
                "BatchMode=yes",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=5",
                REMOTE_HOST,
                "python",
                "-u",
                REMOTE_RECEIVER,
                REMOTE_ROOT,
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
        )

    def send(self, payload: dict) -> dict:
        assert self.proc.stdin is not None
        assert self.proc.stdout is not None
        self.proc.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                raise RuntimeError("远端接收器意外退出")
            line = line.strip()
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                print("[ssh]", line, flush=True)
                continue
            if event.get("status") == "progress":
                done = event.get("done", 0)
                expected = event.get("expected", 0)
                pct = (done / expected * 100) if expected else 0
                print(f"    progress {pct:6.2f}% ({done}/{expected})", flush=True)
                continue
            return event

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        try:
            self.proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.proc.terminate()


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--limit", type=int, default=0, help="只下载前 N 个文件，用于验证")
    parser.add_argument("--from-index", type=int, default=0, help="从 0-based 文件序号开始")
    args = parser.parse_args()

    files = load_files()
    files.sort(key=lambda x: x["path"])
    if args.from_index:
        files = files[args.from_index :]
    if args.limit > 0:
        files = files[: args.limit]

    client = QuarkClient(Path("data"))
    if not client.is_logged_in():
        raise SystemExit("夸克登录态已失效，请先在 http://127.0.0.1:8321 重新扫码")
    pwd_id, passcode = client.parse_share_url(SHARE_URL)
    stoken = client.get_stoken(pwd_id, passcode)
    print(f"share={pwd_id} files={len(files)} bytes={sum(f['size'] for f in files)}", flush=True)

    receiver = RemoteReceiver()
    temp_folder_id: str | None = None
    completed = 0
    failed = []
    status_path = Path("data") / "fc249_first_season_status.json"
    statuses = {}

    try:
        for pos, source in enumerate(files, start=args.from_index + 1):
            rel = source["path"][len(SEASON_PATH) + 1 :]
            remote_rel = f"W 4k 无职转生/第一季/{rel}"
            payload_base = {
                "fid": source["fid"],
                "relative_path": remote_rel,
                "size": source["size"],
            }
            print(
                f"[{pos}/{args.from_index + len(files)}] {source['path']} "
                f"({source['size']} bytes)",
                flush=True,
            )

            result = None
            last_error = ""
            # First attempt: direct share download. Refresh __puus before each URL.
            for attempt in range(1, 4):
                try:
                    client.ensure_puus(force=True)
                    url, cookie = client.get_download_url(
                        source["fid"],
                        pwd_id=pwd_id,
                        stoken=stoken,
                        share_fid_token=source.get("share_fid_token", ""),
                    )
                    result = receiver.send({**payload_base, "url": url, "cookie": cookie})
                    if result.get("status") in ("done", "skip"):
                        break
                    last_error = result.get("error", "远端下载失败")
                    if "403" in last_error or "auth" in last_error.lower():
                        continue
                    break
                except QuarkError as exc:
                    last_error = str(exc)
                    if "stoken" in last_error.lower() or "share" in last_error.lower():
                        stoken = client.get_stoken(pwd_id, passcode)
                    if attempt < 3:
                        time.sleep(attempt)
                except Exception as exc:  # noqa: BLE001
                    last_error = f"{type(exc).__name__}: {exc}"
                    if attempt < 3:
                        time.sleep(attempt)

            # Fallback: transfer to a temporary personal-drive folder, then download.
            if not result or result.get("status") not in ("done", "skip"):
                try:
                    if temp_folder_id is None:
                        temp_folder_id = client.create_folder(f"quark-dl-fc249-{int(time.time())}")
                    saved = client.save_share_item(pwd_id, stoken, source, temp_folder_id)
                    url, cookie = client.get_download_url(saved["fid"])
                    result = receiver.send({**payload_base, "url": url, "cookie": cookie})
                    try:
                        client.delete_files([saved["fid"]])
                    except QuarkError as exc:
                        print(f"    warning: 临时文件清理失败: {exc}", flush=True)
                except Exception as exc:  # noqa: BLE001
                    last_error = f"direct={last_error}; fallback={type(exc).__name__}: {exc}"

            ok = bool(result and result.get("status") in ("done", "skip"))
            statuses[source["fid"]] = {
                "path": source["path"],
                "relative_path": remote_rel,
                "size": source["size"],
                "status": "done" if ok else "error",
                "result": result,
                "error": "" if ok else last_error,
            }
            status_path.write_text(json.dumps(statuses, ensure_ascii=False, indent=2), encoding="utf-8")
            if ok:
                completed += 1
            else:
                failed.append(source["path"])
                print(f"    FAILED: {last_error}", flush=True)
    finally:
        if temp_folder_id:
            try:
                client.delete_files([temp_folder_id])
            except QuarkError as exc:
                print(f"warning: 临时目录清理失败，请手动删除 {temp_folder_id}: {exc}", flush=True)
        receiver.close()

    print(f"finished={completed}/{len(files)} failed={len(failed)}", flush=True)
    if failed:
        print("失败文件：", file=sys.stderr)
        for item in failed:
            print(item, file=sys.stderr)
        raise SystemExit(2)


if __name__ == "__main__":
    main()
