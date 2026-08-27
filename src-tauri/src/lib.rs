use serde::Deserialize;
use std::env;
use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::Manager;

const BACKEND_HOST: &str = "127.0.0.1";
const BACKEND_PORT: u16 = 8321;

struct BackendManager {
    child: Mutex<Option<Child>>,
}

impl BackendManager {
    fn new() -> Self {
        Self {
            child: Mutex::new(None),
        }
    }

    fn start(&self) -> Result<(), String> {
        if server_is_reachable() {
            return Ok(());
        }

        let root = project_root();
        let python = python_candidates(&root)
            .into_iter()
            .find(|candidate| python_available(candidate))
            .ok_or_else(|| "找不到 Python 运行时，无法启动 Quark 服务".to_string())?;
        let port = BACKEND_PORT.to_string();
        let python_display = python.display().to_string();
        eprintln!(
            "[quark-flow] starting FastAPI with Python {} in {}",
            python_display,
            root.display()
        );
        let mut command = Command::new(&python);
        command
            .args([
                "-m",
                "uvicorn",
                "app.main:app",
                "--host",
                BACKEND_HOST,
                "--port",
                &port,
            ])
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let child = command.spawn().map_err(|error| {
            eprintln!("[quark-flow] failed to spawn FastAPI: {error}");
            format!("启动 Quark 服务失败: {error}")
        })?;
        eprintln!("[quark-flow] FastAPI child started");
        *self
            .child
            .lock()
            .map_err(|_| "Quark 服务状态锁已损坏".to_string())? = Some(child);

        for _ in 0..100 {
            if server_is_reachable() {
                return Ok(());
            }
            let child_status = {
                let mut child = self
                    .child
                    .lock()
                    .map_err(|_| "Quark 服务状态锁已损坏".to_string())?;
                child
                    .as_mut()
                    .and_then(|process| process.try_wait().ok())
                    .flatten()
            };
            if let Some(status) = child_status {
                eprintln!("[quark-flow] FastAPI child exited: {status}");
                self.stop();
                return Err(format!(
                    "Quark 服务进程已退出（状态: {status}，Python: {python_display}，目录: {}）",
                    root.display()
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        self.stop();
        eprintln!("[quark-flow] FastAPI startup timed out");
        Err(format!(
            "Quark 服务启动超时（Python: {python_display}，目录: {}），请检查 Python 依赖和登录数据",
            root.display()
        ))
    }

    fn stop(&self) {
        if let Ok(mut child) = self.child.lock() {
            if let Some(mut process) = child.take() {
                let _ = process.kill();
                let _ = process.wait();
            }
        }
    }
}

impl Drop for BackendManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct MpvManager {
    child: Mutex<Option<Child>>,
}

#[derive(Debug, Deserialize)]
struct MpvPlayRequest {
    fid: String,
    #[serde(default)]
    subtitle_fids: Vec<String>,
    #[serde(default)]
    title: String,
}

impl MpvManager {
    fn play(&self, request: MpvPlayRequest) -> Result<(), String> {
        let base_url = backend_url();
        let video_url = stream_url(&base_url, &request.fid)?;
        let mpv = resolve_mpv();
        let mut command = Command::new(&mpv);
        command
            .arg("--no-config")
            .arg("--no-terminal")
            .arg("--force-window=yes")
            .arg("--keep-open=no")
            .arg("--title=Quark Flow")
            .arg("--cache=yes")
            .arg("--cache-secs=30");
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

        self.stop();
        let child = command
            .spawn()
            .map_err(|error| format!("启动 mpv 失败（路径: {}）: {error}", mpv.display()))?;
        *self
            .child
            .lock()
            .map_err(|_| "mpv 状态锁已损坏".to_string())? = Some(child);
        Ok(())
    }

    fn stop(&self) {
        if let Ok(mut child) = self.child.lock() {
            if let Some(mut process) = child.take() {
                let _ = process.kill();
                let _ = process.wait();
            }
        }
    }
}

impl Drop for MpvManager {
    fn drop(&mut self) {
        self.stop();
    }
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

fn project_root() -> PathBuf {
    if let Ok(root) = env::var("QUARK_TOOL_ROOT") {
        return PathBuf::from(root);
    }
    let mut candidates = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(executable) = env::current_exe() {
        candidates.extend(executable.ancestors().map(Path::to_path_buf));
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    );
    candidates
        .into_iter()
        .find(|candidate| candidate.join("app/main.py").is_file())
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
}

fn python_candidates(root: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        root.join(".venv/bin/python"),
        root.join(".venv/Scripts/python.exe"),
        PathBuf::from("python3"),
        PathBuf::from("python"),
    ];
    if cfg!(windows) {
        candidates.reverse();
    }
    candidates
}

fn python_available(candidate: &Path) -> bool {
    if candidate.components().count() == 1 {
        return Command::new(candidate)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok();
    }
    candidate.is_file()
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
fn backend_url_command(manager: tauri::State<'_, BackendManager>) -> Result<String, String> {
    manager.start()?;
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
            mpv_stop
        ])
        .setup(|app| {
            app.state::<BackendManager>()
                .start()
                .map_err(io::Error::other)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Quark Flow");
}
