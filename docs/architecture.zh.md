# Quark Flow 架构

[English](architecture.md) | 中文

Quark Flow 是一个本地单用户桌面应用，用于浏览 Quark 分享内容，并将选中的媒体文件交给 mpv 播放。Tauri WebView 只访问本地 Rust HTTP 服务；Quark 凭证和临时签名 URL 留在服务端。

## 运行时组成

[`src-tauri/src/backend.rs`](../src-tauri/src/backend.rs) 负责 Axum HTTP 接口、Quark client、当前分享上下文、Range 流、后台下载、网盘清理、设置和本地观看历史存储。`app/static/` 包含文件管理器界面，`src-tauri/src/lib.rs` 包含 Tauri 桌面壳和 mpv 进程管理。`app/` 下的 Python 服务暂时保留作迁移期兼容代码，桌面应用不会启动它。

当前分享上下文保存 `pwd_id`、`passcode`、`stoken` 以及已经列出过的文件元数据。流媒体请求必须引用该上下文中已有的文件；这样可以避免通过本地接口任意尝试文件 ID。

## mpv 播放路径

1. Tauri WebView 打开分享并获得第一个目录列表。
2. 目录导航会把文件元数据加入内存上下文。
3. 点击媒体文件会调用 Rust `mpv_play` 命令；点击目录则在当前窗口导航文件管理器。
4. 文件管理器将目录排在文件前；点击列头（名称、大小、修改时间、上一次观看时间）可按该列排序并切换升降序，同值时按名称排列。搜索和选择沿用同一排序。每一行显示名称、大小、修改时间和当前分享文件的上一次观看时间；未观看的项目显示 `-`。
5. Rust 使用本地 `/api/share/stream/{fid}` URL 启动一个 mpv 进程。同目录中匹配的 `.ass`、`.ssa`、`.srt` 和 `.vtt` 文件会作为外部字幕 URL 传入。
6. mpv 向本地代理发送 `HEAD` 和单段字节范围 `GET` 请求，并自行渲染内嵌或外部字幕。
7. Rust backend 使用当前 Cookie 快照获取新的 Quark 签名 URL。较大的请求范围会拆成有上限的并发上游 Range，临时失败时重试，按顺序重新组装后转发给 mpv；较小范围使用一个上游请求。
8. 上游返回 `401`/`403` 时刷新 Cookie 并重新获取签名 URL。分享大小限制则使用现有的临时个人盘兜底。
9. 响应暴露 `Accept-Ranges`、`Content-Range`、`Content-Type` 和 inline disposition；流式 `206` 响应不包含 `Content-Length`，避免被 seek 取消的流与声明的长度矛盾。`HEAD` 用单字节 Range 探测并返回上游声明的总大小，探测不确定时回退到列表中的文件大小。Quark 凭证不会进入响应头。
10. Rust 为 mpv 提供私有的本地 IPC socket。WebView 轮询 `time-pos` 和 `duration`，把有限的元数据写入 `data/watch_history.json`；用户恢复同一分享中的文件时，将保存的位置作为 `--start` 传回 mpv。

## 扩展点

- 多个桌面播放会话或多个用户需要独立分享时，增加持久化分享会话。当前上下文有意限定为进程内状态。
- 重复 seek 或多个观看者让上游流量变高时，在 `src-tauri/src/backend.rs` 增加磁盘 LRU 缓存。当前实现是转发器，不是完整文件缓存。
- 只有未来播放目标无法解码某种容器或编码时，才围绕 `ffmpeg` 增加转码 worker。当前 mpv 路径不做转码。
- 只有在 HTTP 播放稳定后才增加 WebDAV 或 Dokan/WinFsp 适配器。盘符挂载对元数据和随机访问的要求更严格。

## 边界与失败规则

Quark `stoken` 和 `share_fid_token` 是分享范围的元数据，`__puus` 是短期下载会话 Cookie。签名 URL 与获取它时使用的 Cookie 快照绑定。因此代理在上游鉴权失败后会刷新会话并重新签名，而不是继续复用旧 URL。

部分 Quark/OSS 响应可能返回比 mpv 请求更大的上游范围。Rust backend 使用 `Content-Range` 和有界响应体只暴露请求的字节；上游偏移不明确时直接失败，不返回可能损坏媒体的数据。由于本地服务只维护一个当前分享上下文，活动中的 mpv 会话应在切换到另一个分享前播放完毕。

观看历史只保存文件元数据、分享 ID、目录路径、位置、时长和本地更新时间，不保存登录 Cookie、分享提取码或签名 URL。记录按 `(pwd_id, fid)` 去重，最多保留 100 条。
