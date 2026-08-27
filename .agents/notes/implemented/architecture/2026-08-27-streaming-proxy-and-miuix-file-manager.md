# Agent Note: browser streaming proxy and Miuix file manager

Status: implemented

English | [中文](2026-08-27-streaming-proxy-and-miuix-file-manager.zh.md)

## Problem

The tool needs to browse a Quark share as a tree and play media in Chrome without exposing Quark credentials or requiring a complete local download. Quark download URLs are temporary and the download-session Cookie used to sign them matters to the upstream request.

## Decision

The application keeps the existing local FastAPI service and exposes `/api/share/stream/{fid}` as a same-origin HTTP Range proxy. The server stores the current share metadata, obtains signed URLs with `QuarkClient`, refreshes `__puus` and the share token when necessary, and keeps the Cookie snapshot server-side. The proxy emits browser-compatible `HEAD`, `206`, `Content-Length`, `Content-Range`, and `Accept-Ranges` responses and fails closed when an upstream range cannot be mapped safely.

The browser UI uses a Miuix-inspired file-manager layout: a compact top bar, share input, expandable directory tree, file list, and a right-side player. The visual system uses MiSans-first typography, restrained surfaces, orange action color, rounded cards, light/dark themes, responsive stacking, keyboard focus states, and reduced-motion support. No runtime UI framework is required for the current single-page surface.

## Alternatives considered

**Direct Quark URL in the `<video>` element.** Rejected because the signed URL and its Cookie snapshot are short-lived credentials that would be exposed to the browser and would not provide a reliable refresh boundary.

**WebDAV or a virtual drive as the first implementation.** Rejected for the initial playback path because WebDAV and filesystem adapters add metadata and random-access behavior before the browser Range contract has been validated. They remain an extension after HTTP playback is stable.

**Immediate Rust rewrite.** Rejected for this increment because the existing Python client already owns login, share listing, and URL signing. Rust remains a suitable later proxy implementation if concurrent viewers or sustained throughput justify the migration.

## Consequences

Chrome can play or seek files supported by its codecs without first downloading the complete file. The proxy can fall back to a temporary personal-drive copy when Quark rejects direct share downloads for size reasons, which consumes temporary Quark storage and may add startup latency. The current share context and temporary-folder state are process-local and intended for one local user.

The file-manager UI currently loads directory metadata as the user expands the tree; it does not persist a full share index. MKV/H.265/FLAC playback remains subject to Chrome codec support and requires a separate `ffmpeg` transcoding layer when unsupported.

## Testing

The stream endpoint is verified with a logged-in share context, a `HEAD` request, and a `Range: bytes=...` request that returns an exact-length `206` body and `Content-Range`. Chrome also loads a representative MKV file through the proxy with `readyState=2`, a parsed duration, and no media error. JavaScript syntax is checked with `node --check`, and Python modules are parsed with `ast.parse`.

## Related

- [Architecture reference](../../../../docs/architecture.md)
- [Streaming subsystem reference](../../../../docs/subsystems/streaming.md)
- [Browser playback guide](../../../../docs/user/guide/streaming.md)
