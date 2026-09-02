# 流媒体子系统

[English](streaming.md) | 中文

`src-tauri/src/backend.rs` 是 mpv 媒体请求与 Quark 临时签名 URL 之间的边界。Python 实现暂时保留作迁移期对照。

## 对外行为

`GET /api/share/stream/{fid}` 为当前分享上下文中的文件返回本地媒体响应。Tauri Rust 层会把这个接口交给 mpv。支持 `HEAD` 以发现元数据。处理单段 `Range: bytes=start-end` 或后缀范围。由于 mpv 的常规媒体路径不需要 multipart range，因此多段范围会返回 `416`。

成功的范围响应是 `206`，包含 `Content-Range`、`Accept-Ranges: bytes` 和推断出的 `Content-Type`，但不包含 `Content-Length`：正文按流逐步产生，seek 可能取消流，声明的长度会与实际不符。上游断开时本地流会结束并让 mpv 重试。无范围响应保留上游状态，并在可用时包含源长度。`HEAD` 使用单字节 Range 探测上游，返回 `Content-Range` 中声明的总大小，探测不确定时回退到上游或列表中的文件大小。

当请求范围至少为 `256 KiB` 时，Rust backend 会先取回第一个 `128 KiB` 分片再提交本地响应，然后把其余部分拆成 `128 KiB` 的上游 Range，最多并发获取 `64` 个分片；临时分片失败最多重试三次并使用退避，再按字节顺序回传。第一个分片遇到鉴权失败时，backend 会在响应提交前刷新签名 URL 并重试一次；后续分片的失败会上报给 mpv，由其重新发起请求。更小的范围继续使用单请求路径。响应被 mpv seek 或关闭时，通道关闭，未完成的 worker 会停止。分片窗口有上限，内存占用与活动连接数成比例；如果上游服务或本地网络需要降低并发，可以通过 `QUARK_STREAM_CHUNK_BYTES`、`QUARK_STREAM_WORKERS` 和 `QUARK_STREAM_RETRIES` 调低默认值。

## 鉴权生命周期

Rust backend 通过 `QuarkClient.get_download_url` 获取签名 URL，并把直链来源按文件缓存十分钟（`QUARK_STREAM_SOURCE_TTL`，设为 0 禁用），避免播放器连续 Range 请求每次都重新签名。缓存只覆盖直链来源；个人盘回退副本仍由创建它的流租约管理生命周期。鉴权失败后的强制刷新会绕过缓存。用于签名的 Cookie 快照只传给上游请求。Quark 报告下载大小限制时，backend 将文件复制到临时个人盘目录，获取个人盘 URL，并在流关闭时删除临时文件。登录刷新失败时，接口返回带有 `X-Quark-Auth-Required: 1` 的 `401`。

backend 会在重试鉴权失败前刷新 `__puus`，并在分享 token 被拒绝时刷新分享 `stoken`。当前进程拥有一个分享上下文和一个临时兜底目录；这适合本地单用户工具，不适合多租户服务。

## Range 正确性

代理把相同的精确范围发给上游，并把正文限制为请求长度。上游 `206` 必须声明 `Content-Range` 起点：代理会丢弃请求起点之前的字节，并在起点超前时拒绝转发，而不是返回错位数据。上游对 Range 请求返回 `200` 时，代理会跳过请求前缀继续转发。上游正文长度不足时代理失败关闭。

## 解码边界

子系统只传输字节，不做转码。桌面路径的容器、编码和字幕解码由 mpv 负责。如果未来其他播放目标需要转码，转码服务属于独立子系统，不能隐藏在 Range handler 中。
