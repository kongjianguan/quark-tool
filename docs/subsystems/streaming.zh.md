# 流媒体子系统

[English](streaming.md) | 中文

`app/streaming.py` 是 mpv 媒体请求与 Quark 临时签名 URL 之间的边界。

## 对外行为

`GET /api/share/stream/{fid}` 为当前分享上下文中的文件返回本地媒体响应。Tauri Rust 层会把这个接口交给 mpv。支持 `HEAD` 以发现元数据。处理单段 `Range: bytes=start-end` 或后缀范围。由于 mpv 的常规媒体路径不需要 multipart range，因此多段范围会返回 `416`。

成功的范围响应是 `206`，包含 `Content-Range`、`Accept-Ranges: bytes` 和推断出的 `Content-Type`。GET 流使用 chunked 传输，不声明固定的 `Content-Length`，这样上游断开时可以干净结束并让 mpv 重试；`HEAD` 接口仍返回精确长度。无范围响应保留上游状态，同时添加播放器所需的媒体头。

当请求范围至少为 `512 KiB` 时，`StreamManager` 会将请求拆成 `256 KiB` 的上游 Range，最多并发获取 `16` 个分片（上限为 `32`）；临时分片失败最多重试三次，并使用退避，再按字节顺序回传。更小的范围继续使用单请求路径。同一文件的新请求会取消上一个并行窗口。分片窗口有上限，内存占用与活动连接数成比例；如果上游服务或本地网络需要降低并发，可以通过 `QUARK_STREAM_CHUNK_BYTES`、`QUARK_STREAM_WORKERS` 和 `QUARK_STREAM_RETRIES` 调低默认值。

## 鉴权生命周期

`StreamManager` 通过 `QuarkClient.get_download_url` 获取签名 URL。用于签名的 Cookie 快照只传给上游请求。Quark 报告下载大小限制时，manager 将文件复制到临时个人盘目录，获取个人盘 URL，并在流关闭时删除临时文件。登录刷新失败时，接口返回带有 `X-Quark-Auth-Required: 1` 的 `401`。

manager 会在重试鉴权失败前刷新 `__puus`，并在分享 token 被拒绝时刷新分享 `stoken`。当前进程拥有一个分享上下文和一个临时兜底目录；这适合本地单用户工具，不适合多租户服务。

## Range 正确性

上游可能返回 `200`，也可能返回一个起点早于 mpv 请求偏移的 `206` 范围。代理会跳过上游前缀，并把正文限制为请求的精确长度。若上游起点晚于请求起点，或在请求长度前结束，代理会失败关闭。

## 解码边界

子系统只传输字节，不做转码。桌面路径的容器、编码和字幕解码由 mpv 负责。如果未来其他播放目标需要转码，转码服务属于独立子系统，不能隐藏在 Range handler 中。
