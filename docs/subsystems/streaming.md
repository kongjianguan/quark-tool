# Streaming subsystem

English | [中文](streaming.zh.md)

`src-tauri/src/backend.rs` is the boundary between mpv media requests and Quark's temporary signed URLs. The Python implementation remains only for migration-era comparison.

## Public behavior

`GET /api/share/stream/{fid}` returns a local media response for a file in the current share context. The Tauri Rust layer gives this endpoint to mpv. `HEAD` is supported for metadata discovery. The handler accepts a single `Range: bytes=start-end` or suffix range. Multipart ranges are rejected with `416` because mpv's normal media path does not require them.

Successful range responses are `206` with `Content-Range`, `Accept-Ranges: bytes`, and an inferred `Content-Type`; they omit `Content-Length` because the body is produced incrementally and a seek can cancel the stream before the declared length is reached. An upstream disconnect terminates the local stream and lets mpv retry. Non-range responses preserve the upstream status and include the known source length when available. `HEAD` probes the upstream with a one-byte range and reports the total declared in `Content-Range`, falling back to the upstream or listed size when the probe is inconclusive.

For a requested range of at least `256 KiB`, the Rust backend fetches the first `128 KiB` part before committing the response, then splits the rest into `128 KiB` upstream ranges, fetches up to `64` parts concurrently, retries transient part failures up to three attempts with backoff, and yields the parts back in byte order. An authorization failure on that first part refreshes the signed URL once and retries before the response commits; later parts surface the failure to mpv, which re-requests. Smaller ranges stay on the single-request path. Dropping a response closes its channel, so outstanding workers stop when mpv seeks or closes the request. The bounded part window keeps memory proportional to the active connection count; `QUARK_STREAM_CHUNK_BYTES`, `QUARK_STREAM_WORKERS`, and `QUARK_STREAM_RETRIES` can lower the defaults when an upstream service or local network needs less concurrency.

## Authentication lifecycle

The Rust backend obtains a signed URL through `QuarkClient.get_download_url` and caches direct-share sources per file for ten minutes (`QUARK_STREAM_SOURCE_TTL`, 0 disables it) so a burst of player range requests does not re-sign each one. The cache only covers direct sources; personal-drive fallback copies stay owned by the stream lease that created them. A forced refresh after an authorization failure bypasses the cache. The Cookie snapshot used to sign the URL is passed only to the upstream request. If Quark reports a download size limit, the backend copies the file into a temporary personal-drive folder, obtains a personal-drive URL, and removes the temporary file when the stream closes. If login refresh fails, the endpoint returns `401` with `X-Quark-Auth-Required: 1`.

The backend refreshes `__puus` before retrying an authorization failure and can refresh the share `stoken` when the share token is rejected. The current process owns one share context and one temporary fallback folder; this is suitable for the local single-user tool, not a multi-tenant service.

## Range correctness

The proxy forwards the same exact range upstream and limits the body to the requested length. An upstream `206` must declare its `Content-Range` start: the proxy discards the prefix before the requested start, and refuses offsets ahead of it instead of returning corrupted media data. An upstream `200` to a range request is tolerated by skipping the requested prefix. It fails closed when the upstream reports fewer bytes than requested.

## Decoder boundary

The subsystem transports bytes and does not transcode them. mpv owns container, codec, and subtitle decoding for the desktop path. A future transcoding service, if needed for another playback target, is a separate subsystem and must not be hidden inside the Range handler.
