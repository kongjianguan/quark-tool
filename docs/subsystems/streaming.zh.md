# 流媒体子系统

[English](streaming.md) | 中文

`app/streaming.py` 是 Chrome 媒体请求与 Quark 临时签名 URL 之间的边界。

## 对外行为

`GET /api/share/stream/{fid}` 为当前分享上下文中的文件返回同源媒体响应。文件管理器会在新的浏览器标签页中打开这个接口。支持 `HEAD` 以发现元数据。处理单段 `Range: bytes=start-end` 或后缀范围。由于 Chrome 的常规媒体路径不需要 multipart range，因此多段范围会返回 `416`。

成功的范围响应是 `206`，包含 `Content-Length`、`Content-Range`、`Accept-Ranges: bytes` 和推断出的 `Content-Type`。无范围响应保留上游状态，同时添加播放器所需的媒体头。

## 鉴权生命周期

`StreamManager` 通过 `QuarkClient.get_download_url` 获取签名 URL。用于签名的 Cookie 快照只传给上游请求。Quark 报告下载大小限制时，manager 将文件复制到临时个人盘目录，获取个人盘 URL，并在流关闭时删除临时文件。登录刷新失败时，接口返回带有 `X-Quark-Auth-Required: 1` 的 `401`。

manager 会在重试鉴权失败前刷新 `__puus`，并在分享 token 被拒绝时刷新分享 `stoken`。当前进程拥有一个分享上下文和一个临时兜底目录；这适合本地单用户工具，不适合多租户服务。

## Range 正确性

上游可能返回 `200`，也可能返回一个起点早于浏览器请求偏移的 `206` 范围。代理会跳过上游前缀，并把正文限制为请求的精确长度。若上游起点晚于请求起点，或在请求长度前结束，代理会失败关闭。

## 浏览器编码边界

子系统传输字节，不做转码。即使 HTTP 响应正确，Chrome 仍可能拒绝 MKV、H.265、FLAC 或其他编码。转码为 fragmented MP4 或 HLS 属于独立子系统，不能隐藏在 Range handler 中。
