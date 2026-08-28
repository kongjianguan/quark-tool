# Agent Note: mpv 原生桌面播放

Status: implemented

[English](2026-08-27-mpv-native-playback.md) | 中文

## Problem

浏览器路径可以传输 Quark 媒体字节，但产品不再把浏览器播放作为主要界面。应用需要使用标准实现处理容器、编码、内嵌字幕以及 ASS/SRT/VTT 渲染，不再自行实现复杂字幕渲染，也不引入不必要的转码链路。

## Decision

Quark Flow 使用 Tauri 2 桌面壳、Rust 命令和本地 FastAPI 服务。文件管理器继续复用 Tauri WebView 中现有的静态 HTML/CSS/JavaScript，不引入第二套 UI。点击媒体文件时调用 `mpv_play`；Rust 使用本地 `/api/share/stream/{fid}` URL 启动一个 mpv 进程，并替换之前的进程。当前目录中匹配的字幕文件会以 `--sub-file` URL 传入。容器解析、解码、播放控制和字幕渲染全部由 mpv 负责，当前路径不做转码。

共享入口 `app/static/index.html` 使用相对 URL 引用 CSS 和 JavaScript，因此同一套静态资源树可以同时通过 Tauri asset protocol 和 FastAPI 开发服务器加载。

Rust 为每个 mpv 会话提供私有的本地 IPC socket，并向 WebView 暴露进度命令。前端通过本地历史接口保存当前文件的位置和时长，恢复同一记录时使用 mpv 的 `--start` 选项继续播放。历史最多保留 100 条 `(pwd_id, fid)` 记录，不包含 Cookie、提取码或签名 URL。

Rust 壳在 `127.0.0.1:8321` 端口空闲时启动 FastAPI 服务，已有服务时直接复用。子进程退出时会立即返回错误，并包含所选 Python 路径和项目目录；开发期输出继承到 Tauri 进程。前端通过 `backend_url_command` 获得本地服务地址，在发送 API 请求前等待本地根端点，并在命令桥不可用时回退到固定本地地址，避免启动期间的点击请求落到 Tauri 文档自身；启动失败后可以重试。后端只允许 `tauri.localhost`、`localhost` 和 `127.0.0.1` 来源（包括本地开发端口）访问这个 WebView 到本地服务的接口。对于较大的 mpv 请求，流媒体代理使用有上限的并发 Range 获取、临时上游失败重试，并取消同一文件的过期窗口；`QUARK_STREAM_CHUNK_BYTES`、`QUARK_STREAM_WORKERS` 和 `QUARK_STREAM_RETRIES` 控制上游并发度。

Rust 命令接收文件标识，不接收任意 URL。它会在生成本地流地址前校验标识，按 `QUARK_MPV_PATH`、应用可执行文件目录或 macOS 常见的 Homebrew 路径查找 mpv，并且不经过 shell 拼接进程参数。

## Alternatives considered

**继续把 Chrome 作为产品播放器。** 不采用，因为产品现在要求使用 mpv 已有的媒体和字幕行为作为默认播放路径。HTTP 代理仍作为 mpv 的输入边界保留，也可供未来客户端使用。

**抓取 mpv 画面并重新编码给浏览器。** 不采用，因为这会增加每个会话的解码、字幕烧录、编码、延迟和 seek 复杂度，而 mpv 直接拥有播放窗口即可满足目标。

**把 libmpv 嵌入 Tauri WebView。** 暂缓，因为它需要按平台实现原生 surface 集成。独立 mpv 窗口可以复用相同的解码器和字幕能力，首版实现更小。

## Consequences

桌面应用的本地开发环境需要 Rust、带现有依赖的 Python 运行时和 mpv。当前 Tauri 配置是开发壳；可分发安装包仍需要按平台制作 Python 和 mpv sidecar，处理资源查找、签名和安装测试。FastAPI 仍使用 Python，并继续把 Quark 凭证留在服务端。

只有视频、音频和图片行会调用 mpv。文本和未知文件不会回退到浏览器打开。字幕自动附加范围限定为 `.ass`、`.ssa`、`.srt` 和 `.vtt` 文件，且这些文件必须在当前目录可见、主名与媒体主名相同或带主名前缀。

## Testing

本机 macOS 上 `cargo check --manifest-path src-tauri/Cargo.toml` 和 Rust 单元测试已通过。`mpv` 位于 `/opt/homebrew/bin/mpv`，版本为 `0.41.0`。`tests/test_streaming.py` 已验证并行 Range 的顺序重组、临时重试、旧窗口取消和串行回退；`tests/test_history.py` 已验证按分享去重、数值边界、损坏记录容错和清空操作。前端、Python、文档和 diff 检查仍是前端或后端改动后的必需验证。

## Related

- [架构参考](../../../../docs/architecture.zh.md)
- [流媒体子系统参考](../../../../docs/subsystems/streaming.zh.md)
- [mpv 播放指南](../../../../docs/user/guide/streaming.zh.md)
- [浏览器播放决策](2026-08-27-streaming-proxy-and-miuix-file-manager.zh.md)
