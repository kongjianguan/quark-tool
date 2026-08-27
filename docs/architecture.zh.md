# Quark Flow 架构

[English](architecture.md) | 中文

Quark Flow 是一个本地单用户 Web 应用，用于浏览 Quark 分享内容，并在浏览器新标签页中打开选中的文件进行流媒体播放。浏览器只访问本地 FastAPI 服务；Quark 凭证和临时签名 URL 留在服务端。

## 运行时组成

`app/main.py` 负责 HTTP 接口和当前分享上下文。`app/quark.py` 负责 Quark 登录、分享列表、临时下载 URL、个人盘兜底和 Cookie 刷新。[`app/streaming.py`](subsystems/streaming.zh.md) 把分享文件转换为支持 seek 的 HTTP 响应。`app/downloads.py` 负责普通后台下载。`app/static/` 包含文件管理器界面。

当前分享上下文保存 `pwd_id`、`passcode`、`stoken` 以及已经列出过的文件元数据。流媒体请求必须引用该上下文中已有的文件；这样可以避免通过本地接口任意尝试文件 ID。

## 浏览器播放路径

1. 浏览器打开分享并获得第一个目录列表。
2. 目录导航会把文件元数据加入内存上下文。
3. 点击文件会在新的浏览器标签页打开 `/api/share/stream/{fid}`；点击目录则在当前标签页导航文件管理器。
4. 文件管理器按名称将目录排在文件前，并可切换名称升序或降序；搜索和选择沿用同一排序。
5. 新标签页中的 Chrome 发送 `HEAD` 和单段字节范围 `GET` 请求。
6. `StreamManager` 使用当前 Cookie 快照获取新的 Quark 签名 URL，并转发请求的字节。
7. 上游返回 `401`/`403` 时刷新 Cookie 并重新获取签名 URL。分享大小限制则使用现有的临时个人盘兜底。
8. 响应暴露 `Accept-Ranges`、`Content-Length`、`Content-Range`、`Content-Type` 和 inline disposition。Quark 凭证不会进入响应头。

## 扩展点

- 多个浏览器标签页或多个用户需要独立分享时，增加持久化分享会话。当前上下文有意限定为进程内状态。
- 重复 seek 或多个观看者让上游流量变高时，在 `app/streaming.py` 增加磁盘 LRU 缓存。当前实现是转发器，不是完整文件缓存。
- Chrome 无法解码某个容器或编码（例如 MKV/H.265）时，围绕 `ffmpeg` 增加转码 worker。Range 代理不会改变浏览器的编码支持。
- 只有在 HTTP 播放稳定后才增加 WebDAV 或 Dokan/WinFsp 适配器。盘符挂载对元数据和随机访问的要求更严格。

## 边界与失败规则

Quark `stoken` 和 `share_fid_token` 是分享范围的元数据，`__puus` 是短期下载会话 Cookie。签名 URL 与获取它时使用的 Cookie 快照绑定。因此代理在上游鉴权失败后会刷新会话并重新签名，而不是继续复用旧 URL。

部分 Quark/OSS 响应可能返回比浏览器请求更大的上游范围。代理使用 `Content-Range` 和有界迭代器只暴露请求的字节；上游偏移不明确时直接失败，不返回可能损坏媒体的数据。由于本地服务只维护一个当前分享上下文，打开的流媒体标签页应在切换到另一个分享前播放完毕。
