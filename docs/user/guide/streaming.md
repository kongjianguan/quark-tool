# Play a shared file in Chrome

English | [中文](streaming.zh.md)

## Prepare

1. Run `./run.sh` from the repository root.
2. Open `http://127.0.0.1:8321`.
3. Click “扫码登录夸克” and complete the login with the Quark app.

The login Cookie is stored only in `data/cookies.json`. The browser never receives the Quark Cookie or a raw Quark signed URL during playback.

## Open and play a share

1. Paste a `pan.quark.cn/s/...` share link into the top input, and enter a passcode if needed.
2. Click “打开分享”. The full-width file manager shows the current directory and breadcrumb navigation.
3. Use “名称排序” to toggle ascending or descending name order. Directories remain before files.
4. Click a directory to navigate in the current tab. Click a file to open the same-origin streaming endpoint in a new tab.
5. In the new tab, Chrome requests only the needed `Range` bytes, so the complete file does not need to be downloaded first.

## Expired login

If the Quark download session expires during playback, the server refreshes `__puus` and obtains a new signature. If the main login expires, the page asks for a new QR login; select the file again after logging in.

## Format limits

The streaming proxy transports bytes only. Chrome support still depends on the container and codec. MKV/H.265/FLAC files may need an `ffmpeg` transcoding layer; that is separate from login and Range handling.

## Downloads

Select files in the list and click “下载选中”. File rows show full names on hover when the visible name is truncated. Download tasks continue to use the existing background download path. Playback and downloads share the login state, but playback does not save the file into Quark.
