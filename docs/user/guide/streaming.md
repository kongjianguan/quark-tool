# Play a shared file with mpv

English | [中文](streaming.zh.md)

## Prepare

1. Install Rust, Node.js, pnpm, and mpv.
2. Run `pnpm install`, then `pnpm tauri dev` (or `./run.sh`) to start the desktop app. Tauri starts the local Rust backend inside the application.
4. If the top badge still says “未登录”, click “扫码登录夸克” and complete the login with the Quark app. A valid `data/cookies.json` session is reused directly by the service.

The login Cookie is stored only in `data/cookies.json` during repository development, or the platform app-data directory in a packaged build. Neither the Tauri WebView nor mpv receives the Quark Cookie or a raw Quark signed URL.

## Open and play a share

1. Paste a `pan.quark.cn/s/...` share link into the top input, and enter a passcode if needed.
2. Click “打开分享”. The full-width file manager shows the current directory and breadcrumb navigation. Each row includes the last watch time for that item; an item without a history record shows `-`.
3. Click a column header (`名称`, `大小`, `修改时间`, `上一次观看时间`) to sort by that column; click it again to flip the direction. The active column shows an arrow, directories remain before files, and equal keys fall back to name order.
4. Click a directory to navigate in the current window. Click a video or audio file to hand it to mpv.
5. mpv reads the local Range proxy and renders embedded subtitles. Matching `.ass`, `.ssa`, `.srt`, and `.vtt` files in the same directory are attached automatically.

## Account menu, watch history, and download progress

After login, click the avatar or nickname in the top-right corner to open the vertical account menu. “文件管理” returns to the main view, “观看历史” opens the standalone history view, and “下载进度” opens the standalone download view. Theme switching and logout are also in this menu.

The watch-history view keeps up to 100 recently played files. While mpv is running, Quark Flow polls its playback position and updates each entry's progress bar; an entry is only recorded after mpv reports progress, so a failed launch does not leave a fake "just watched" row. Click an entry or its play button to navigate to the saved folder and resume from the stored position; the corresponding share must already be open in the app. History is stored locally in `data/watch_history.json` and contains no login Cookie, passcode, or signed URL.

## Expired login

If the Quark download session expires during playback, the server refreshes `__puus` and obtains a new signature. If the main login expires, the desktop app asks for a new QR login; select the file again after logging in.

## Format limits

The streaming proxy transports bytes only. mpv handles the container, codec, and subtitle renderer. No `ffmpeg` transcoding layer is used in the current desktop path.

## Downloads

Select files in the list and click “下载选中”; the app opens the download-progress view. When the drive cannot fit the download plus a safety margin, a dialog lists every folder the cleanup would delete; confirming deletes those folders and starts the download, and declining aborts without deleting anything. It shows aggregate progress, the current file, and file-level progress for every task, and running tasks can be cancelled. File rows show full names on hover when the visible name is truncated. Download tasks continue to use the existing background download path. Playback and downloads share the login state, but playback does not save the file into Quark.
