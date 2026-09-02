# Agent Note: 浏览器流媒体代理与 Miuix 文件管理器

Status: implemented

[English](2026-08-27-streaming-proxy-and-miuix-file-manager.md) | 中文

## Problem

工具需要以层级结构浏览 Quark 分享，并在不暴露 Quark 凭证、也不要求完整下载到本地的情况下让 Chrome 播放媒体。Quark 下载 URL 是临时的，用于签名的下载会话 Cookie 也会影响上游请求。

## Decision

应用通过内置 Rust/Axum backend，以 `/api/share/stream/{fid}` 暴露本地 HTTP Range 代理。backend 保存当前分享元数据，使用 `QuarkClient` 获取签名 URL，在需要时刷新 `__puus` 和分享 token，并将 Cookie 快照留在 backend 端。代理为 mpv 和其他兼容客户端返回 `HEAD`、`206`、`Content-Range` 和 `Accept-Ranges` 响应。较大的客户端范围会使用有上限的并发上游 Range、按顺序重新组装和临时分片重试。默认播放窗口使用 `128 KiB` 分片和最多 `64` 个 worker；分片大小、并发数和重试次数可通过 `QUARK_STREAM_CHUNK_BYTES`、`QUARK_STREAM_WORKERS` 与 `QUARK_STREAM_RETRIES` 配置。

文件管理器界面仍是 Miuix-inspired 全宽静态 HTML/CSS/JavaScript 页面。为给文件名列保留宽度，目录树和嵌入式播放器卡片会省略。目录排在文件前面，列头即排序按钮：点击可按名称、大小、修改时间或上一次观看时间排序，再次点击活动列切换升降序，用于当前视图、搜索结果和选择操作。每一行显示名称、大小、修改时间和当前分享文件的上一次观看时间；没有有效观看历史时间的项目显示 `-`。在 Tauri 桌面壳中，点击目录在当前窗口导航，点击媒体文件调用 Rust mpv 会话；仅用于浏览器调试的页面不会打开媒体标签页。每个可见文件字段都有独立的 hover 反馈，长文件名保留原生完整名称提示。视觉系统以 MiSans 优先字体、克制的表面层、橙色操作色、圆角卡片、明暗主题、键盘焦点状态和 reduced-motion 支持为基础。当前单页界面不需要运行时 UI 框架。

右上角头像和昵称会打开纵向账户菜单。菜单可在文件管理、独立的观看历史界面和独立的下载进度界面之间切换，并集中提供明暗主题切换和退出登录。观看历史界面由本地 `/api/history` 接口支持，记录按单列纵向排列，让每条进度条和文件名拥有完整内容宽度。每条记录按分享 ID 和文件 ID 去重，显示位置/时长进度条，并可在对应分享已打开时通过 mpv 恢复播放；历史最多保留 100 条，且不包含凭证。下载进度界面显示全部后台任务及其任务级、文件级进度，并通过 `/api/downloads/cancel` 取消运行中的任务。

## Alternatives considered

**直接把 Quark URL 放进 `<video>`。** 由于签名 URL 和对应 Cookie 快照是短期凭证，会暴露给浏览器，且没有可靠的刷新边界，因此不采用。

**第一版就使用 WebDAV 或虚拟盘。** 不采用，因为在浏览器 Range 契约验证前，WebDAV 和文件系统适配器会先引入额外的元数据与随机访问行为。HTTP 播放稳定后仍可以增加这些适配器。

## Consequences

mpv 可以在不完整下载文件的情况下播放或 seek 文件。Quark 拒绝分享直链的大小限制时，代理会复制到临时个人盘，这会占用临时 Quark 空间并增加启动延迟。当前分享上下文和临时目录状态属于进程内状态，目标是本地单用户。

文件管理器界面会在用户通过文件行和面包屑导航时加载元数据，不会持久化完整分享索引。观看历史只在 `data/watch_history.json` 持久化有限的播放元数据，分享树和当前分享 token 仍是进程内状态。桌面播放把容器、编码和字幕处理交给 mpv，不使用转码层。

## Testing

流媒体接口已在登录分享上下文中用 `HEAD` 请求和 `Range: bytes=...` 请求验证，返回 `206` 正文与 `Content-Range`；`HEAD` 返回精确长度。`tests/test_streaming.py` 覆盖并行分片顺序重组、非 Range 回退、小范围、非零偏移、临时重试、旧同文件窗口取消和首次请求鉴权刷新。文件管理器已检查目录树和播放器卡片不存在、桌面 mpv 操作、列头排序与目录优先顺序，以及观看历史持久化测试。JavaScript 用 `node --check` 检查，Python 模块用 `ast.parse` 解析。

## Related

- [Architecture reference](../../../../docs/architecture.zh.md)
- [Streaming subsystem reference](../../../../docs/subsystems/streaming.zh.md)
- [Browser playback guide](../../../../docs/user/guide/streaming.zh.md)
- [mpv 桌面播放决策](2026-08-27-mpv-native-playback.zh.md)
- [内置 Rust backend 与单应用决策](2026-08-28-rust-backend-single-app.zh.md)
