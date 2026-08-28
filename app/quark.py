"""夸克网盘 API 客户端：扫码登录、分享列表、直链获取。"""

from __future__ import annotations

import base64
import io
import json
import re
import time
import uuid
from pathlib import Path
from typing import Any

import httpx
import qrcode


UA_WEB = (
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36"
)
UA_QUARK = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) quark-cloud-drive/2.5.20 Chrome/100.0.4896.160 "
    "Electron/18.3.5.4-b478491100 Safari/537.36 Channel/pckk_other_ch"
)

UOP_QR_TOKEN = "https://uop.quark.cn/cas/ajax/getTokenForQrcodeLogin"
UOP_QR_POLL = "https://uop.quark.cn/cas/ajax/getServiceTicketByQrcodeToken"
ACCOUNT_INFO = "https://pan.quark.cn/account/info"
DRIVE_API = "https://drive.quark.cn/1/clouddrive"
FILE_DOWNLOAD_API = f"{DRIVE_API}/file/download?pr=ucpro&fr=pc"


class QuarkError(Exception):
    """夸克 API 错误。"""

    def __init__(self, message: str, code: int | None = None):
        super().__init__(message)
        self.code = code


class QuarkClient:
    def __init__(self, data_dir: Path):
        self.data_dir = Path(data_dir)
        self.data_dir.mkdir(parents=True, exist_ok=True)
        self.cookie_file = self.data_dir / "cookies.json"
        self.cookie_str = ""
        self.http = httpx.Client(
            timeout=30,
            follow_redirects=True,
            limits=httpx.Limits(max_connections=128, max_keepalive_connections=96),
            headers={
                "User-Agent": UA_WEB,
                "Accept": "application/json, text/plain, */*",
                "Accept-Language": "zh-CN,zh;q=0.9",
                "Sec-Ch-Ua": '"Not;A=Brand";v="99", "Google Chrome";v="139", "Chromium";v="139"',
                "Sec-Ch-Ua-Mobile": "?0",
                "Sec-Ch-Ua-Platform": '"macOS"',
            },
        )
        self.load_cookies()

    # ---------- 会话与 Cookie ----------

    def load_cookies(self) -> None:
        if self.cookie_file.exists():
            try:
                data = json.loads(self.cookie_file.read_text(encoding="utf-8"))
                self.cookie_str = data.get("cookie", "")
            except (json.JSONDecodeError, OSError):
                self.cookie_str = ""

    def save_cookies(self) -> None:
        self.cookie_file.write_text(
            json.dumps({"cookie": self.cookie_str, "updated_at": time.time()}),
            encoding="utf-8",
        )

    def _extract_cookie_str(self) -> str:
        parts = []
        try:
            jar = self.http.cookies.jar
            for cookie in jar:
                domain = getattr(cookie, "domain", "") or ""
                if "quark.cn" in domain or "uc.cn" in domain:
                    parts.append(f"{cookie.name}={cookie.value}")
        except Exception:
            pass
        return "; ".join(parts)

    def _headers(
        self,
        quark_ua: bool = False,
        referer: str | None = None,
        cookie: str | None = None,
    ) -> dict[str, str]:
        headers = {
            "Accept": "application/json, text/plain, */*",
            "Accept-Language": "zh-CN,zh;q=0.9",
            "User-Agent": UA_QUARK if quark_ua else UA_WEB,
        }
        cookie_value = self.cookie_str if cookie is None else cookie
        if cookie_value:
            headers["Cookie"] = cookie_value
        if referer:
            headers["Origin"] = referer.rstrip("/")
            headers["Referer"] = referer
        return headers

    @staticmethod
    def _set_cookie(cookie_str: str, name: str, value: str) -> str:
        parts = [kv for kv in cookie_str.split("; ") if kv and not kv.startswith(f"{name}=")]
        parts.append(f"{name}={value}")
        return "; ".join(parts)

    def _merge_response_cookies(self, resp: httpx.Response) -> None:
        changed = False
        try:
            for cookie in resp.cookies.jar:
                if cookie.name in ("__puus", "__pus"):
                    self.cookie_str = self._set_cookie(self.cookie_str, cookie.name, cookie.value)
                    changed = True
        except Exception:
            pass
        if changed:
            self.save_cookies()

    def ensure_puus(self, force: bool = False) -> None:
        """获取/刷新会话 Cookie __puus（服务端只在请求缺失它时才下发）。"""
        if not force and "__puus=" in self.cookie_str:
            return
        stripped = "; ".join(
            kv for kv in self.cookie_str.split("; ") if kv and not kv.startswith("__puus=")
        )
        resp = self.http.get(
            f"{DRIVE_API}/config",
            params={"pr": "ucpro", "fr": "pc"},
            headers=self._headers(referer="https://pan.quark.cn/", cookie=stripped),
        )
        if resp.status_code != 200:
            raise QuarkError(f"获取会话 Cookie 失败: HTTP {resp.status_code}")
        self._merge_response_cookies(resp)
        if "__puus=" not in self.cookie_str:
            raise QuarkError("服务端未下发 __puus 会话 Cookie")

    def is_logged_in(self) -> bool:
        if not self.cookie_str:
            return False
        try:
            info = self.account_info()
            return bool(info and (info.get("success") or info.get("code") == "OK"))
        except QuarkError:
            return False

    def account_info(self) -> dict[str, Any]:
        resp = self.http.get(ACCOUNT_INFO, headers=self._headers(referer="https://pan.quark.cn/"))
        if resp.status_code != 200:
            raise QuarkError(f"获取账号信息失败: HTTP {resp.status_code}")
        data = resp.json()
        if not data.get("success") and data.get("code") != "OK":
            raise QuarkError(data.get("message") or "未登录或 Cookie 已失效")
        return data

    def logout(self) -> None:
        self.cookie_str = ""
        self.http.cookies.clear()
        if self.cookie_file.exists():
            self.cookie_file.unlink()

    # ---------- 扫码登录 ----------

    def start_qr_login(self) -> tuple[str, str, str]:
        request_id = str(uuid.uuid4())
        params = {"client_id": "532", "v": "1.2", "request_id": request_id}
        resp = self.http.get(UOP_QR_TOKEN, params=params)
        if resp.status_code != 200:
            raise QuarkError(f"获取登录二维码失败: HTTP {resp.status_code}")
        data = resp.json()
        if data.get("status") != 2000000:
            raise QuarkError(data.get("message") or "获取登录二维码失败")
        token = data.get("data", {}).get("members", {}).get("token")
        if not token:
            raise QuarkError("二维码响应中缺少 token")
        qr_url = (
            "https://su.quark.cn/4_eMHBJ?"
            f"token={token}&client_id=532&ssb=weblogin&uc_param_str="
            "&uc_biz_str=S:custom|OPT:SAREA@0|OPT:IMMERSIVE@1|OPT:BACK_BTN_STYLE@0"
        )
        return token, qr_url, request_id

    def qr_login_status(self, qr_token: str, request_id: str) -> str:
        """返回 waiting / ok / failed。"""
        params = {
            "client_id": "532",
            "v": "1.2",
            "token": qr_token,
            "request_id": request_id,
        }
        resp = self.http.get(UOP_QR_POLL, params=params)
        if resp.status_code != 200:
            return "waiting"
        data = resp.json()
        status = data.get("status")
        if status == 2000000 and data.get("data", {}).get("members", {}).get("service_ticket"):
            ticket = data["data"]["members"]["service_ticket"]
            self._finish_login(ticket)
            return "ok"
        if status in (50004002, 50004003, 50004004):
            return "failed"
        message = (data.get("message") or "").lower()
        if "expired" in message or "invalid" in message:
            return "failed"
        return "waiting"

    def _finish_login(self, ticket: str) -> None:
        params = {"st": ticket, "lw": "scan"}
        resp = self.http.get(ACCOUNT_INFO, params=params, headers=self._headers(referer="https://pan.quark.cn/"))
        if resp.status_code != 200:
            raise QuarkError(f"登录票据换取会话失败: HTTP {resp.status_code}")
        self.cookie_str = self._extract_cookie_str()
        if not self.cookie_str:
            raise QuarkError("登录后未取到 Cookie")
        self.save_cookies()

    # ---------- 分享链接 ----------

    @staticmethod
    def parse_share_url(text: str) -> tuple[str, str]:
        match = re.search(r"pan\.quark\.cn/s/([A-Za-z0-9]+)", text)
        if not match:
            raise QuarkError("无法识别夸克分享链接（需要 pan.quark.cn/s/xxx 格式）")
        pwd_id = match.group(1)
        passcode = ""
        for pattern in (r"密码[：:]?\s*([A-Za-z0-9]+)", r"提取码[：:]?\s*([A-Za-z0-9]+)"):
            pm = re.search(pattern, text)
            if pm:
                passcode = pm.group(1)
                break
        return pwd_id, passcode

    def get_stoken(self, pwd_id: str, passcode: str = "") -> str:
        url = f"{DRIVE_API}/share/sharepage/token?pr=ucpro&fr=pc"
        body = {
            "pwd_id": pwd_id,
            "passcode": passcode,
            "support_visit_limit_private_share": True,
        }
        resp = self.http.post(
            url,
            json=body,
            headers=self._headers(referer="https://pan.quark.cn/"),
        )
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(f"获取分享令牌失败: {data.get('message') or data.get('code')}")
        stoken = data.get("data", {}).get("stoken", "")
        if not stoken:
            raise QuarkError("分享令牌响应中缺少 stoken")
        return stoken

    def list_share(
        self,
        pwd_id: str,
        stoken: str,
        pdir_fid: str = "0",
        page: int = 1,
        size: int = 100,
    ) -> tuple[list[dict[str, Any]], dict[str, Any]]:
        params = {
            "pwd_id": pwd_id,
            "stoken": stoken,
            "pdir_fid": pdir_fid,
            "_page": page,
            "_size": size,
            "pr": "ucpro",
            "fr": "pc",
            "_fetch_total": "1",
            "_fetch_banner": "1",
            "_fetch_share": "1",
        }
        resp = self.http.get(
            f"{DRIVE_API}/share/sharepage/detail",
            params=params,
            headers=self._headers(referer="https://pan.quark.cn/"),
        )
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(f"获取分享内容失败: {data.get('message') or data.get('code')}")
        payload = data.get("data") or {}
        items = []
        for raw in payload.get("list") or []:
            items.append(self._normalize_item(raw))
        metadata = payload.get("metadata") or {}
        return items, metadata

    @staticmethod
    def _normalize_item(raw: dict[str, Any]) -> dict[str, Any]:
        is_dir = bool(raw.get("dir")) or raw.get("file_type") == 0
        return {
            "fid": raw.get("fid", ""),
            "name": raw.get("file_name") or raw.get("name") or "未命名",
            "is_dir": is_dir,
            "size": raw.get("size") or 0,
            "file_type": raw.get("file_type"),
            "share_fid_token": raw.get("share_fid_token") or raw.get("fid_token") or "",
            "include_items": raw.get("include_items", 0),
            "pdir_fid": str(raw.get("pdir_fid") or "0"),
            "updated_at": raw.get("updated_at"),
        }

    # ---------- 个人盘 ----------

    def list_files(self, folder_id: str = "0", page: int = 1, size: int = 100) -> list[dict[str, Any]]:
        params = {
            "pdir_fid": folder_id,
            "_page": page,
            "_size": size,
            "_sort": "file_name:asc",
            "pr": "ucpro",
            "fr": "pc",
            "uc_param_str": "",
        }
        resp = self.http.get(
            f"{DRIVE_API}/file/sort",
            params=params,
            headers=self._headers(referer="https://pan.quark.cn/"),
        )
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(f"获取网盘文件列表失败: {data.get('message') or data.get('code')}")
        return [self._normalize_item(raw) for raw in (data.get("data") or {}).get("list") or []]

    def capacity(self) -> dict[str, Any]:
        resp = self.http.get(
            f"{DRIVE_API}/capacity/detail",
            params={"pr": "ucpro", "fr": "pc"},
            headers=self._headers(referer="https://pan.quark.cn/"),
        )
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(f"获取容量信息失败: {data.get('message') or data.get('code')}")
        return (data.get("data") or {})

    def folder_size(
        self,
        fid: str,
        _seen: set[str] | None = None,
        _depth: int = 0,
        max_depth: int = 20,
        max_items: int = 50000,
    ) -> int:
        """递归统计目录内文件总大小（含子目录）。"""
        if _seen is None:
            _seen = set()
        if fid in _seen or _depth > max_depth:
            return 0
        _seen.add(fid)
        total = 0
        count = 0
        page = 1
        while True:
            items = self.list_files(fid, page=page, size=100)
            if not items:
                break
            for item in items:
                count += 1
                if count > max_items:
                    return total
                if item["is_dir"]:
                    total += self.folder_size(item["fid"], _seen, _depth + 1, max_depth, max_items)
                else:
                    total += item.get("size") or 0
            if len(items) < 100:
                break
            page += 1
        return total

    def create_folder(self, folder_name: str, parent_id: str = "0") -> str:
        body = {
            "pdir_fid": parent_id,
            "file_name": folder_name,
            "dir_init_lock": False,
            "dir_path": "",
        }
        resp = self.http.post(
            f"{DRIVE_API}/file?pr=ucpro&fr=pc&uc_param_str=",
            json=body,
            headers=self._headers(referer="https://pan.quark.cn/"),
        )
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(f"创建文件夹失败: {data.get('message') or data.get('code')}")
        fid = (data.get("data") or {}).get("fid")
        if not fid:
            raise QuarkError("创建文件夹响应缺少 fid")
        return fid

    def delete_files(self, fids: list[str]) -> None:
        body = {"action_type": 2, "filelist": fids, "exclude_fids": []}
        resp = self.http.post(
            f"{DRIVE_API}/file/delete?pr=ucpro&fr=pc&uc_param_str=",
            json=body,
            headers=self._headers(referer="https://pan.quark.cn/"),
        )
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(f"删除文件失败: {data.get('message') or data.get('code')}")

    def save_share_item(
        self,
        pwd_id: str,
        stoken: str,
        item: dict[str, Any],
        target_folder: str,
    ) -> dict[str, Any]:
        """把分享里的单个文件转存到自己的网盘，返回转存后的文件信息。"""
        body = {
            "fid_list": [item["fid"]],
            "fid_token_list": [item.get("share_fid_token", "")],
            "to_pdir_fid": target_folder,
            "pwd_id": pwd_id,
            "stoken": stoken,
            "pdir_fid": item.get("pdir_fid", "0"),
            "pdir_save_all": False,
            "exclude_fids": [],
            "scene": "link",
        }
        resp = self.http.post(
            f"{DRIVE_API}/share/sharepage/save?pr=ucpro&fr=pc",
            json=body,
            headers=self._headers(referer="https://pan.quark.cn/"),
        )
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(f"转存失败: {data.get('message') or data.get('code')}")
        task_id = (data.get("data") or {}).get("task_id")
        if task_id:
            self._wait_task(task_id)
        # 转存完成后在目标目录里找同名同大小的文件
        candidates = [
            f
            for f in self.list_files(target_folder, size=500)
            if f["name"] == item["name"] and not f["is_dir"]
        ]
        if not candidates:
            raise QuarkError(f"转存后未找到文件: {item['name']}")
        same_size = [f for f in candidates if f["size"] == item.get("size")]
        best = same_size or candidates
        best.sort(key=lambda f: f.get("updated_at") or 0, reverse=True)
        return best[0]

    def _wait_task(self, task_id: str, timeout: int = 120) -> None:
        start = time.time()
        retry_index = 0
        while time.time() - start < timeout:
            resp = self.http.get(
                f"{DRIVE_API}/task",
                params={"task_id": task_id, "retry_index": retry_index, "pr": "ucpro", "fr": "pc"},
                headers=self._headers(referer="https://pan.quark.cn/"),
            )
            data = self._parse_json(resp)
            status = (data.get("data") or {}).get("status")
            if status == 2:
                return
            if status == 3:
                raise QuarkError((data.get("data") or {}).get("message") or "转存任务失败")
            retry_index += 1
            time.sleep(1)
        raise QuarkError("转存任务超时")

    # ---------- 下载 ----------

    def get_download_url(
        self,
        fid: str,
        *,
        pwd_id: str = "",
        stoken: str = "",
        share_fid_token: str = "",
    ) -> tuple[str, str]:
        """返回 (download_url, 请求时 Cookie 快照)；下载时必须携带该快照。"""
        self.ensure_puus()
        snapshot = self.cookie_str
        body: dict[str, Any] = {"fids": [fid]}
        if share_fid_token and pwd_id and stoken:
            body.update(
                {
                    "pwd_id": pwd_id,
                    "stoken": stoken,
                    "fids_token": [share_fid_token],
                }
            )
        resp = self.http.post(
            FILE_DOWNLOAD_API,
            json=body,
            headers=self._headers(quark_ua=True, referer="https://pan.quark.cn/", cookie=snapshot),
        )
        self._merge_response_cookies(resp)
        data = self._parse_json(resp)
        if data.get("code") != 0:
            raise QuarkError(
                f"获取下载链接失败: {data.get('message') or data.get('code')}",
                code=data.get("code"),
            )
        entries = data.get("data") or []
        if not entries:
            raise QuarkError("下载链接响应为空")
        url = entries[0].get("download_url", "")
        if not url:
            raise QuarkError("下载链接响应缺少 download_url")
        return url, snapshot

    def get_personal_url(self, fid: str) -> tuple[str, str]:
        """Return a signed URL for a file already in the personal drive."""
        return self.get_download_url(fid)

    def download_file(
        self,
        url: str,
        save_path: Path,
        cookie: str | None = None,
        progress_cb=None,
        cancel_flag: list[bool] | None = None,
        chunk_size: int = 1024 * 256,
    ) -> None:
        headers = {
            "User-Agent": UA_QUARK,
            "Referer": "https://pan.quark.cn/",
            "Origin": "https://pan.quark.cn",
            "Accept": "*/*",
        }
        cookie_value = self.cookie_str if cookie is None else cookie
        if cookie_value:
            headers["Cookie"] = cookie_value
        with self.http.stream("GET", url, headers=headers, timeout=60) as resp:
            resp.raise_for_status()
            total = int(resp.headers.get("content-length") or 0)
            done = 0
            save_path.parent.mkdir(parents=True, exist_ok=True)
            with open(save_path, "wb") as fh:
                for chunk in resp.iter_bytes(chunk_size=chunk_size):
                    if cancel_flag and cancel_flag[0]:
                        raise QuarkError("已取消")
                    if chunk:
                        fh.write(chunk)
                        done += len(chunk)
                        if progress_cb:
                            progress_cb(done, total)

    @staticmethod
    def _parse_json(resp: httpx.Response) -> dict[str, Any]:
        try:
            payload = resp.json()
        except json.JSONDecodeError:
            payload = None
        if resp.status_code != 200:
            if payload is None:
                raise QuarkError(f"请求失败: HTTP {resp.status_code} ({resp.url})")
            raise QuarkError(
                payload.get("message") or payload.get("error") or f"HTTP {resp.status_code}",
                code=payload.get("code"),
            )
        if payload is None:
            raise QuarkError(f"响应不是 JSON: {resp.text[:200]}")
        return payload

    @staticmethod
    def qr_data_url(qr_url: str) -> str:
        img = qrcode.make(qr_url)
        buf = io.BytesIO()
        img.save(buf, format="PNG")
        return "data:image/png;base64," + base64.b64encode(buf.getvalue()).decode()
