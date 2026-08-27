# 夸克网盘分享下载工具

架构、子系统和使用文档见 [`docs/architecture.md`](docs/architecture.md)；中文对应页使用同目录的 `.zh.md` 文件。

本地桌面应用：**工具内扫码登录 → 粘贴分享链接 → 全宽文件管理器浏览 → mpv 播放或下载**。

## 启动

```bash
cd /Users/he/workspace/git_repo/quark-tool
pnpm install
pnpm tauri dev
```

Tauri 会自动启动本地 FastAPI 服务；首次使用前先运行一次 `./run.sh`，让仓库创建 `.venv` 并安装 Python 依赖。

只想调试 Web/API 服务时：

```bash
./run.sh
```

访问 http://127.0.0.1:8321。这个调试页面只提供文件浏览和 API 验证，媒体播放需要桌面壳中的 mpv。

首次运行会自动创建 `.venv` 并安装依赖（fastapi / uvicorn / httpx / qrcode / pillow）。

## 使用流程

1. 启动时服务会直接读取本机 `data/cookies.json`；如果会话仍有效会跳过扫码，否则点击“扫码登录”并用夸克 App 扫描页面上的二维码。
2. 粘贴分享链接，例如 `https://pan.quark.cn/s/xxxxx 密码: 1234`，或单独填提取码，点“打开分享”。
3. 在全宽文件管理器中点击“名称排序”可切换名称升序/降序；目录点击后在当前窗口进入，视频或音频文件点击后交给 mpv 播放。同目录匹配的 `.ass`、`.ssa`、`.srt`、`.vtt` 字幕会自动附加。
4. 勾选文件后点击“下载选中”。分享直链受限时自动走“转存到临时目录 → 下载 → 清理”的兜底路径。

## 实现说明

- 登录：夸克官方扫码 API（`uop.quark.cn/cas/ajax/getTokenForQrcodeLogin` + `getServiceTicketByQrcodeToken`）。
- 分享列表：`drive.quark.cn/1/clouddrive/share/sharepage/token` + `share/sharepage/detail`（分页）。
- 直链：`drive.quark.cn/1/clouddrive/file/download`，携带 `pwd_id / stoken / fids_token`；受限时转存到 `quark-dl-<任务ID>` 临时目录后下载并自动清理。
- 会话 Cookie：登录后会请求 `/config` 获取 `__puus`（服务端只在请求缺失它时才下发）；直链签名绑定取链时的完整 Cookie 快照，下载时必须原样携带该快照，否则 OSS 回调会返回 403 `require login [auth miss]`。
- 下载：`httpx` 流式下载，默认 3 并发，带进度和取消。
- 流媒体：`app/streaming.py` 保持 Quark 签名和 Cookie 在服务端，向 mpv 提供 `HEAD`/`Range`/`206` 响应；签名或登录态失效时自动刷新并重试。
- 桌面壳：Tauri 2 + Rust，负责启动本地 FastAPI 和 mpv 子进程；Rust 命令只接受本地分享文件标识。
- 界面：原生 HTML/CSS/JavaScript，使用 Miuix-inspired 文件管理器布局，不引入运行时 UI 框架。

## 已知限制

- **分享页直链有大小限制**（实测未登录时大文件返回 `23018 download file size limit`），登录后仍可能受限，此时会走转存兜底。
- 当前桌面路径不做转码，容器、编码和字幕由 mpv 处理。
- 转存兜底需要已登录，且会在你的网盘根目录短暂创建 `quark-dl-xxx` 临时文件夹，任务结束后自动删除。
- 当前只支持勾选“文件”下载，文件夹需要进入后逐层勾选（不做整目录递归）。
- 接口为逆向自网页/油猴脚本，夸克改版后可能失效，需按错误信息调整。

## API 一览

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/login/start` | 获取扫码二维码 |
| GET | `/api/login/status` | 轮询扫码结果 |
| GET | `/api/account` | 当前账号信息 |
| POST | `/api/share/open` | 打开分享链接，返回根目录 |
| GET | `/api/share/files` | 获取指定目录内容 |
| GET/HEAD | `/api/share/stream/{fid}` | 以可 seek 的本地流媒体响应代理分享文件，供 mpv 使用 |
| POST | `/api/download/start` | 启动下载任务 |
| GET | `/api/downloads` | 任务列表/进度 |
| POST | `/api/downloads/cancel` | 取消任务 |
