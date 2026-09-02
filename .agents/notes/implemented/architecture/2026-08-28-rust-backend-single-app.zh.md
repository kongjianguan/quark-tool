# Agent Note: 内置 Rust backend 与单应用打包

Status: implemented

[English](2026-08-28-rust-backend-single-app.md) | 中文

## Problem

桌面产品需要作为单个应用启动，而不是再启动 Python FastAPI sidecar。backend 仍然要保护 Quark 凭证，为外部 mpv 提供支持 seek 的本地 HTTP 流，并保留登录、分享浏览、历史、下载和需确认的网盘清理行为。

## Decision

Tauri 2 进程在 `src-tauri/src/backend.rs` 内嵌 Axum HTTP server。JSON 路由保持现有前端契约，`reqwest` 负责 Quark API 调用、Cookie 持久化、签名 URL 获取、登录刷新、分享列表、下载回退和 Range 流。`src-tauri/src/lib.rs` 管理 server 生命周期，并在 `127.0.0.1:8321` 启动它；如果端口已被占用且 `/api/runtime` 不是 Rust backend，则拒绝启动。开发环境使用 `QUARK_TOOL_ROOT`，把 `data/cookies.json` 和其他状态保留在仓库；打包应用使用平台 app data 目录。

应用 bundle 已通过 Tauri 启用，但 mpv 仍是外部 executable。Rust command 只把本地 `/api/share/stream/{fid}` URL 和字幕 URL 传给 mpv；Cookie header 与 Quark 签名 URL 留在 backend 内部。`./run.sh` 委托给 `pnpm tauri dev`。Rust 路径达到行为对齐后，迁移期的 Python service 及其测试已删除，仓库不再包含 Python 运行时。

Rust stream 保留 128 KiB 分片和 64 worker 默认值，校验上游 `206` 响应，重试临时失败，在鉴权失败后刷新 `__puus`，并在 Quark 因大小拒绝分享下载时使用临时个人盘存储。临时回退文件在本地流被释放或完成时删除。

## Alternatives considered

**保留 FastAPI 并由 Tauri 启动 sidecar。** 否决，因为每次安装都需要 Python runtime 和依赖环境，产品仍然要管理两个独立进程。

**把所有 backend 操作都改成 Tauri command，不再提供本地 HTTP server。** 否决，因为 mpv 需要标准的可 seek HTTP source；本地 Range endpoint 让 decoder 边界保持简单，也为其他兼容客户端留下空间。

**把 mpv 打进应用。** 当前版本否决，因为目标机器已经安装 mpv，而其 licensing、平台二进制、更新和签名会扩大安装包边界。应用会报告清晰的 executable 缺失错误，并支持 `QUARK_MPV_PATH`。

## Consequences

交付的桌面路径只有一个应用进程，不再要求 Python runtime。Rust 依赖会增加 native binary 大小，并要求按平台构建 release。本地 HTTP 端口仍是进程契约的一部分，因此 8321 被其他服务占用时会阻止启动，不会静默复用。迁移期的 Python service 已连同其测试和 `requirements.txt` 一并删除。

## Testing

`cargo check` 和 `cargo test` 覆盖 Rust 编译与 server 启动烟测。release binary 使用 `cargo build --release` 构建；运行中的 backend 通过 `/api/runtime` 返回 `{"backend":"rust"}`。JavaScript、文档和 diff 检查仍然是必要验证。

## Related

- [架构参考](../../../../docs/architecture.zh.md)
- [流媒体子系统参考](../../../../docs/subsystems/streaming.zh.md)
- [mpv 桌面播放决策](2026-08-27-mpv-native-playback.zh.md)
- [浏览器流媒体决策](2026-08-27-streaming-proxy-and-miuix-file-manager.zh.md)
