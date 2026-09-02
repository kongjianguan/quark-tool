use serde::{Deserialize, Serialize};
use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::Manager;

mod backend;
use backend::{spawn_server, BACKEND_HOST, BACKEND_PORT};

struct BackendManager {
    server: Mutex<Option<backend::ServerHandle>>,
}

impl BackendManager {
    fn new() -> Self {
        Self {
            server: Mutex::new(None),
        }
    }

    fn start(&self, app: &tauri::AppHandle) -> Result<(), String> {
        if self
            .server
            .lock()
            .map_err(|_| "Rust backend 状态锁已损坏".to_string())?
            .is_some()
        {
            return Ok(());
        }
        if server_is_reachable() {
            if server_is_rust() {
                return Ok(());
            }
            return Err(format!(
                "端口 {BACKEND_PORT} 已被非 Rust backend 服务占用，请先停止旧的 FastAPI 进程"
            ));
        }
        let data_dir = backend_data_dir(app)?;
        eprintln!(
            "[quark-flow] starting Rust backend at http://{BACKEND_HOST}:{BACKEND_PORT} with data {}",
            data_dir.display()
        );
        let server = spawn_server(data_dir)?;
        *self
            .server
            .lock()
            .map_err(|_| "Rust backend 状态锁已损坏".to_string())? = Some(server);
        Ok(())
    }

    fn stop(&self) {
        if let Ok(mut server) = self.server.lock() {
            if let Some(mut active) = server.take() {
                active.stop();
            }
        }
    }
}

impl Drop for BackendManager {
    fn drop(&mut self) {
        self.stop();
    }
}

struct MpvManager {
    session: Mutex<Option<MpvSession>>,
}

struct MpvSession {
    child: Child,
    fid: String,
    ipc_path: PathBuf,
}

#[derive(Debug, Deserialize)]
struct MpvPlayRequest {
    fid: String,
    #[serde(default)]
    subtitle_fids: Vec<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    start_seconds: Option<f64>,
}

#[derive(Debug, Serialize)]
struct MpvProgress {
    fid: String,
    position: f64,
    duration: f64,
}

impl Default for MpvManager {
    fn default() -> Self {
        Self {
            session: Mutex::new(None),
        }
    }
}

impl MpvManager {
    fn play(&self, request: MpvPlayRequest) -> Result<(), String> {
        let base_url = backend_url();
        let video_url = stream_url(&base_url, &request.fid)?;
        let mpv = resolve_mpv();
        self.stop();
        let ipc_path = mpv_ipc_path();
        let _ = std::fs::remove_file(&ipc_path);
        let mut command = Command::new(&mpv);
        command
            .arg("--no-config")
            .arg("--no-terminal")
            .arg("--force-window=yes")
            .arg("--keep-open=no")
            .arg("--title=Quark Flow")
            .arg("--cache=yes")
            .arg("--cache-secs=15")
            .arg(format!("--input-ipc-server={}", ipc_path.display()));
        if let Some(start_seconds) = request
            .start_seconds
            .filter(|value| value.is_finite() && *value > 0.0)
        {
            command.arg(format!("--start={start_seconds:.3}"));
        }
        if !request.title.trim().is_empty() {
            command.arg(format!(
                "--force-media-title={}",
                safe_title(&request.title)
            ));
        }
        for fid in request.subtitle_fids {
            command.arg(format!("--sub-file={}", stream_url(&base_url, &fid)?));
        }
        command
            .arg(video_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let child = command.spawn().map_err(|error| {
            let _ = std::fs::remove_file(&ipc_path);
            format!("启动 mpv 失败（路径: {}）: {error}", mpv.display())
        })?;
        *self
            .session
            .lock()
            .map_err(|_| "mpv 状态锁已损坏".to_string())? = Some(MpvSession {
            child,
            fid: request.fid,
            ipc_path,
        });
        Ok(())
    }

    fn stop(&self) {
        if let Ok(mut session) = self.session.lock() {
            if let Some(mut active) = session.take() {
                let _ = active.child.kill();
                let _ = active.child.wait();
                let _ = std::fs::remove_file(active.ipc_path);
            }
        }
    }

    fn progress(&self) -> Option<MpvProgress> {
        let mut session = self.session.lock().ok()?;
        let active = session.as_mut()?;
        if active.child.try_wait().ok().flatten().is_some() {
            let finished = session.take()?;
            let _ = std::fs::remove_file(finished.ipc_path);
            return None;
        }
        let fid = active.fid.clone();
        let ipc_path = active.ipc_path.clone();
        #[cfg(unix)]
        {
            use std::os::unix::net::UnixStream;

            let mut stream = UnixStream::connect(&ipc_path).ok()?;
            stream
                .set_read_timeout(Some(Duration::from_millis(500)))
                .ok()?;
            return mpv_progress_from_stream(&mut stream).map(|(position, duration)| MpvProgress {
                fid,
                position,
                duration,
            });
        }
        #[cfg(windows)]
        {
            // A named pipe opened as a file has no read timeout, so the
            // protocol runs on a worker thread bounded by a channel timeout to
            // keep the session lock free.
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let result = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&ipc_path)
                    .ok()
                    .and_then(|mut stream| mpv_progress_from_stream(&mut stream));
                let _ = sender.send(result);
            });
            let values = match receiver.recv_timeout(Duration::from_millis(800)) {
                Ok(Some(values)) => values,
                _ => return None,
            };
            return Some(MpvProgress {
                fid,
                position: values.0,
                duration: values.1,
            });
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = fid;
            None
        }
    }
}

/// Speak mpv's JSON IPC protocol: request `time-pos` and `duration` and read
/// the replies regardless of unrelated event lines in between.
fn mpv_progress_from_stream<S: std::io::Read + std::io::Write>(
    stream: &mut S,
) -> Option<(f64, f64)> {
    for (request_id, property) in [(1u64, "time-pos"), (2, "duration")] {
        let command = serde_json::json!({
            "command": ["get_property", property],
            "request_id": request_id,
        });
        writeln!(stream, "{command}").ok()?;
    }
    let mut reader = BufReader::new(&mut *stream);
    let mut values: [Option<f64>; 2] = [None, None];
    for _ in 0..2 {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        if line.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&line).ok()?;
        let slot = match value.get("request_id").and_then(serde_json::Value::as_u64) {
            Some(1) => &mut values[0],
            Some(2) => &mut values[1],
            _ => continue,
        };
        *slot = value.get("data").and_then(serde_json::Value::as_f64);
    }
    Some((
        values[0].unwrap_or(0.0).max(0.0),
        values[1].unwrap_or(0.0).max(0.0),
    ))
}

impl Drop for MpvManager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn mpv_ipc_path() -> PathBuf {
    if cfg!(windows) {
        return PathBuf::from(format!(r"\\.\pipe\quark-flow-mpv-{}", std::process::id()));
    }
    env::temp_dir().join(format!("quark-flow-mpv-{}.sock", std::process::id()))
}

fn server_is_reachable() -> bool {
    let address = (BACKEND_HOST, BACKEND_PORT)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addresses| addresses.next());
    address.is_some_and(|address| {
        TcpStream::connect_timeout(&address, Duration::from_millis(120)).is_ok()
    })
}

fn server_is_rust() -> bool {
    let address = (BACKEND_HOST, BACKEND_PORT)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addresses| addresses.next());
    let Some(address) = address else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    if stream
        .write_all(b"GET /api/runtime HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    let Ok(response) = std::str::from_utf8(&response) else {
        return false;
    };
    response.contains("\"backend\":\"rust\"") || response.contains("\"backend\": \"rust\"")
}

fn backend_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Ok(root) = env::var("QUARK_TOOL_ROOT") {
        let data_dir = PathBuf::from(root).join("data");
        std::fs::create_dir_all(&data_dir)
            .map_err(|error| format!("创建 Rust backend 数据目录失败: {error}"))?;
        return Ok(data_dir);
    }
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("解析应用数据目录失败: {error}"))?;
    std::fs::create_dir_all(&data_dir)
        .map_err(|error| format!("创建 Rust backend 数据目录失败: {error}"))?;
    Ok(data_dir)
}

fn backend_url() -> String {
    format!("http://{BACKEND_HOST}:{BACKEND_PORT}")
}

fn stream_url(base: &str, fid: &str) -> Result<String, String> {
    if fid.is_empty()
        || !fid
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err("文件标识不合法".to_string());
    }
    Ok(format!("{base}/api/share/stream/{fid}"))
}

fn safe_title(title: &str) -> String {
    title
        .replace(['\r', '\n', '\0'], " ")
        .chars()
        .take(240)
        .collect()
}

fn resolve_mpv() -> PathBuf {
    if let Ok(path) = env::var("QUARK_MPV_PATH") {
        return PathBuf::from(path);
    }
    let executable_dir = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let bundled_name = if cfg!(windows) { "mpv.exe" } else { "mpv" };
    if let Some(directory) = executable_dir {
        for candidate in [
            directory.join(bundled_name),
            directory.join("resources").join(bundled_name),
        ] {
            if candidate.exists() {
                return candidate;
            }
        }
    }
    if cfg!(target_os = "macos") {
        for candidate in [
            PathBuf::from("/opt/homebrew/bin/mpv"),
            PathBuf::from("/usr/local/bin/mpv"),
        ] {
            if candidate.exists() {
                return candidate;
            }
        }
    }
    PathBuf::from(bundled_name)
}

#[tauri::command]
fn backend_url_command(
    app: tauri::AppHandle,
    manager: tauri::State<'_, BackendManager>,
) -> Result<String, String> {
    manager.start(&app)?;
    Ok(backend_url())
}

#[tauri::command]
fn mpv_play(manager: tauri::State<'_, MpvManager>, request: MpvPlayRequest) -> Result<(), String> {
    manager.play(request)
}

#[tauri::command]
fn mpv_stop(manager: tauri::State<'_, MpvManager>) {
    manager.stop();
}

#[tauri::command]
fn mpv_progress(manager: tauri::State<'_, MpvManager>) -> Option<MpvProgress> {
    manager.progress()
}

#[cfg(test)]
mod tests {
    use super::{safe_title, stream_url};

    #[test]
    fn stream_urls_accept_only_file_identifiers() {
        assert_eq!(
            stream_url("http://127.0.0.1:8321", "abc_123-xyz").unwrap(),
            "http://127.0.0.1:8321/api/share/stream/abc_123-xyz"
        );
        assert!(stream_url("http://127.0.0.1:8321", "../secret").is_err());
    }

    #[test]
    fn titles_are_single_line_and_bounded() {
        let title = format!("first\n{}", "x".repeat(300));
        let safe = safe_title(&title);
        assert!(!safe.contains(['\r', '\n', '\0']));
        assert!(safe.chars().count() <= 240);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(BackendManager::new())
        .manage(MpvManager::default())
        .invoke_handler(tauri::generate_handler![
            backend_url_command,
            mpv_play,
            mpv_stop,
            mpv_progress
        ])
        .setup(|app| {
            app.state::<BackendManager>()
                .start(&app.handle())
                .map_err(io::Error::other)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Quark Flow");
}
