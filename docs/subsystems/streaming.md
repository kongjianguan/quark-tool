# Streaming subsystem

English | [中文](streaming.zh.md)

`app/streaming.py` is the boundary between mpv media requests and Quark's temporary signed URLs.

## Public behavior

`GET /api/share/stream/{fid}` returns a local media response for a file in the current share context. The Tauri Rust layer gives this endpoint to mpv. `HEAD` is supported for metadata discovery. The handler accepts a single `Range: bytes=start-end` or suffix range. Multipart ranges are rejected with `416` because mpv's normal media path does not require them.

Successful range responses are `206` with `Content-Length`, `Content-Range`, `Accept-Ranges: bytes`, and an inferred `Content-Type`. Non-range responses preserve the upstream status while still adding the media headers needed by the player.

For a requested range of at least `256 KiB`, `StreamManager` splits the request into `128 KiB` upstream ranges, fetches up to `64` parts concurrently, and yields the parts back in byte order. Smaller ranges stay on the single-request path. The bounded part window keeps memory proportional to the active connection count; `QUARK_STREAM_CHUNK_BYTES` and `QUARK_STREAM_WORKERS` can lower the defaults when an upstream service or local network needs less concurrency.

## Authentication lifecycle

`StreamManager` obtains a signed URL through `QuarkClient.get_download_url`. The Cookie snapshot used to sign the URL is passed only to the upstream request. If Quark reports a download size limit, the manager copies the file into a temporary personal-drive folder, obtains a personal-drive URL, and removes the temporary file when the stream closes. If login refresh fails, the endpoint returns `401` with `X-Quark-Auth-Required: 1`.

The manager refreshes `__puus` before retrying an authorization failure and can refresh the share `stoken` when the share token is rejected. The current process owns one share context and one temporary fallback folder; this is suitable for the local single-user tool, not a multi-tenant service.

## Range correctness

The upstream may return `200` or a `206` range that starts before mpv's requested offset. The proxy skips the upstream prefix and limits the yielded body to the exact requested length. It fails closed when the upstream starts after the requested offset or ends before the requested length.

## Decoder boundary

The subsystem transports bytes and does not transcode them. mpv owns container, codec, and subtitle decoding for the desktop path. A future transcoding service, if needed for another playback target, is a separate subsystem and must not be hidden inside the Range handler.
