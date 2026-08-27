# Agent Note: 浏览器流媒体代理与 Miuix 文件管理器

Status: implemented

[English](2026-08-27-streaming-proxy-and-miuix-file-manager.md) | 中文

## Problem

工具需要以树形结构浏览 Quark 分享，并在不暴露 Quark 凭证、也不要求完整下载到本地的情况下让 Chrome 播放媒体。Quark 下载 URL 是临时的，用于签名的下载会话 Cookie 也会影响上游请求。

## Decision

应用继续使用现有的本地 FastAPI 服务，并通过 `/api/share/stream/{fid}` 暴露同源 HTTP Range 代理。服务端保存当前分享元数据，使用 `QuarkClient` 获取签名 URL，在需要时刷新 `__puus` 和分享 token，并将 Cookie 快照留在服务端。代理返回浏览器兼容的 `HEAD`、`206`、`Content-Length`、`Content-Range` 和 `Accept-Ranges` 响应；上游范围无法安全映射时直接失败。

浏览器界面采用 Miuix-inspired 文件管理器布局：紧凑顶栏、分享输入框、可展开目录树、文件列表和右侧播放器。视觉系统以 MiSans 优先字体、克制的表面层、橙色操作色、圆角卡片、明暗主题、响应式堆叠、键盘焦点状态和 reduced-motion 支持为基础。当前单页界面不需要运行时 UI 框架。

## Alternatives considered

**直接把 Quark URL 放进 `<video>`。** 由于签名 URL 和对应 Cookie 快照是短期凭证，会暴露给浏览器，且没有可靠的刷新边界，因此不采用。

**第一版就使用 WebDAV 或虚拟盘。** 不采用，因为在浏览器 Range 契约验证前，WebDAV 和文件系统适配器会先引入额外的元数据与随机访问行为。HTTP 播放稳定后仍可以增加这些适配器。

**立即重写为 Rust。** 不采用，因为现有 Python client 已经拥有登录、分享列表和 URL 签名逻辑。若并发观看者或持续吞吐量证明迁移有价值，Rust 仍适合作为后续代理实现。

## Consequences

Chrome 可以在不完整下载文件的情况下播放或 seek 浏览器支持的编码。Quark 拒绝分享直链的大小限制时，代理会复制到临时个人盘，这会占用临时 Quark 空间并增加启动延迟。当前分享上下文和临时目录状态属于进程内状态，目标是本地单用户。

文件管理器界面会在用户展开目录时加载元数据，不会持久化完整分享索引。MKV/H.265/FLAC 播放仍受 Chrome 编码支持限制；不支持时需要独立的 `ffmpeg` 转码层。

## Testing

流媒体接口已在登录分享上下文中用 `HEAD` 请求和 `Range: bytes=...` 请求验证，返回精确长度的 `206` 正文与 `Content-Range`。Chrome 也已通过代理加载一个代表性的 MKV 文件，得到 `readyState=2`、解析出时长且没有媒体错误。JavaScript 用 `node --check` 检查，Python 模块用 `ast.parse` 解析。

## Related

- [Architecture reference](../../../../docs/architecture.zh.md)
- [Streaming subsystem reference](../../../../docs/subsystems/streaming.zh.md)
- [Browser playback guide](../../../../docs/user/guide/streaming.zh.md)
