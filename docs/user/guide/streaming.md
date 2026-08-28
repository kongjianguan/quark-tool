# Play a shared file with mpv

English | [中文](streaming.zh.md)

## Prepare

1. Install Rust, Node.js, pnpm, Python dependencies, and mpv.
2. Run `./run.sh` once from the repository root to create `.venv` and install the Python dependencies.
3. Run `pnpm install`, then `pnpm tauri dev` to start the desktop app. Tauri starts the local FastAPI service automatically.
4. If the top badge still says “未登录”, click “扫码登录夸克” and complete the login with the Quark app. A valid `data/cookies.json` session is reused directly by the service.

The login Cookie is stored only in `data/cookies.json`. Neither the Tauri WebView nor mpv receives the Quark Cookie or a raw Quark signed URL.

## Open and play a share

1. Paste a `pan.quark.cn/s/...` share link into the top input, and enter a passcode if needed.
2. Click “打开分享”. The full-width file manager shows the current directory and breadcrumb navigation.
3. Use “名称排序” to toggle ascending or descending name order. Directories remain before files.
4. Click a directory to navigate in the current window. Click a video or audio file to hand it to mpv.
5. mpv reads the local Range proxy and renders embedded subtitles. Matching `.ass`, `.ssa`, `.srt`, and `.vtt` files in the same directory are attached automatically.

## Watch history

The “观看历史” strip keeps up to 100 recently played files. While mpv is running, Quark Flow polls its playback position and updates each entry's progress bar. Click an entry or its play button to navigate to the saved folder and resume from the stored position; the corresponding share must already be open in the app. History is stored locally in `data/watch_history.json` and contains no login Cookie, passcode, or signed URL.

## Expired login

If the Quark download session expires during playback, the server refreshes `__puus` and obtains a new signature. If the main login expires, the desktop app asks for a new QR login; select the file again after logging in.

## Format limits

The streaming proxy transports bytes only. mpv handles the container, codec, and subtitle renderer. No `ffmpeg` transcoding layer is used in the current desktop path.

## Downloads

Select files in the list and click “下载选中”. File rows show full names on hover when the visible name is truncated. Download tasks continue to use the existing background download path. Playback and downloads share the login state, but playback does not save the file into Quark.
