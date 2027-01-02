//! Optional in-app FlatShift Configurator addon: installs the official FlatShift web configurator
//! and offline firmware pack into `%LOCALAPPDATA%\OpenFFBridge\addons\flatshift\`, serves it on a
//! loopback-only `127.0.0.1` HTTP server (so Web Serial & offline ESP32 flashing work natively),
//! and opens it in a clean standalone app window.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::installer::download;

pub const ONLINE_URL: &str = "https://gameriot6408.github.io/FlatShift/";

const BASE_URL: &str = "https://gameriot6408.github.io/FlatShift";

/// Every static asset needed to run the FlatShift Configurator 100% offline.
const APP_FILES: [&str; 15] = [
    "index.html",
    "style.css",
    "flatshift-name.reg",
    "icons/icon.svg",
    "fonts/saira.woff2",
    "fonts/saira-italic.woff2",
    "js/main.js",
    "js/board.js",
    "js/controls.js",
    "js/controls-view.js",
    "js/installer.js",
    "js/link.js",
    "js/util.js",
    "vendor/esptool.js",
    "firmware/manifest.json",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonInfo {
    pub stable_version: String,
    pub beta_version: String,
    pub files: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AddonState {
    #[default]
    NotInstalled,
    Installed(AddonInfo),
}

/// Directory where the FlatShift Configurator addon lives (`<settings_dir>\addons\flatshift`).
pub fn addon_dir(settings_folder: &Path) -> PathBuf {
    settings_folder.join("addons").join("flatshift")
}

pub fn state(settings_folder: &Path) -> AddonState {
    let dir = addon_dir(settings_folder);
    if !dir.join("index.html").is_file() {
        return AddonState::NotInstalled;
    }
    let meta = fs::read_to_string(dir.join("addon.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<AddonInfo>(&s).ok())
        .unwrap_or_default();
    AddonState::Installed(meta)
}

/// Downloads the latest FlatShift configurator + offline firmware pack atomically.
pub fn install_or_update(settings_folder: &Path, progress: &dyn Fn(&str, f32)) -> Result<AddonInfo, String> {
    let target = addon_dir(settings_folder);
    let parent = target.parent().ok_or("Invalid addon folder.")?;
    fs::create_dir_all(parent).map_err(|e| format!("Could not create addons folder: {e}"))?;

    let staging = parent.join("flatshift.installing");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| format!("Could not create staging folder: {e}"))?;

    let result = (|| -> Result<AddonInfo, String> {
        progress("Fetching FlatShift manifest…", 0.02);
        let manifest_bytes = download(&format!("{BASE_URL}/firmware/manifest.json"), &|_| {})?;
        let manifest: Value =
            serde_json::from_slice(&manifest_bytes).map_err(|e| format!("Bad FlatShift manifest: {e}"))?;

        let stable_version = manifest["channels"]["stable"]["version"].as_str().unwrap_or("").to_string();
        let beta_version = manifest["channels"]["beta"]["version"].as_str().unwrap_or("").to_string();

        // Collect every unique firmware binary from stable & beta channels so offline flashing works cleanly.
        let mut firmware_paths = BTreeSet::new();
        for ch in ["stable", "beta"] {
            let folder = manifest["channels"][ch]["path"].as_str().unwrap_or("");
            if let Some(files) = manifest["channels"][ch]["files"].as_array() {
                for f in files.iter().filter_map(Value::as_str) {
                    if !folder.is_empty() && !f.contains("..") && !f.contains('\\') {
                        firmware_paths.insert(format!("{folder}/{f}"));
                    }
                }
            }
        }

        let mut all_files: Vec<String> = APP_FILES.iter().map(|s| (*s).to_string()).collect();
        all_files.extend(firmware_paths);
        let total = all_files.len().max(1);

        // Save already-fetched manifest first, then download the rest.
        write_rel(&staging, "firmware/manifest.json", &manifest_bytes)?;
        for (idx, rel) in all_files.iter().enumerate() {
            let base_p = idx as f32 / total as f32;
            let step_p = 1.0 / total as f32;
            if rel == "firmware/manifest.json" {
                continue;
            }
            let label = format!("Downloading FlatShift ({}/{total})…", idx + 1);
            progress(&label, base_p);
            let url = format!("{BASE_URL}/{rel}");
            let data = download(&url, &|part| progress(&label, (base_p + part * step_p).min(0.99)))?;
            write_rel(&staging, rel, &data)?;
        }

        let info = AddonInfo { stable_version, beta_version, files: all_files.len() };
        let meta = serde_json::to_string_pretty(&info).map_err(|e| format!("Could not save addon info: {e}"))?;
        write_rel(&staging, "addon.json", meta.as_bytes())?;

        progress("Finishing installation…", 1.0);
        let backup = parent.join("flatshift.old");
        let _ = fs::remove_dir_all(&backup);
        if target.exists() {
            fs::rename(&target, &backup).map_err(|e| format!("Could not replace existing addon: {e}"))?;
        }
        if let Err(e) = fs::rename(&staging, &target) {
            let _ = fs::rename(&backup, &target);
            return Err(format!("Could not finalize addon installation: {e}"));
        }
        let _ = fs::remove_dir_all(&backup);
        Ok(info)
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

pub fn uninstall(settings_folder: &Path) -> Result<(), String> {
    let dir = addon_dir(settings_folder);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("Could not remove FlatShift addon: {e}"))?;
    }
    Ok(())
}

fn write_rel(root: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    let dest = safe_join(root, rel).ok_or_else(|| format!("Invalid addon path: {rel}"))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create folder for {rel}: {e}"))?;
    }
    fs::write(&dest, bytes).map_err(|e| format!("Could not write {rel}: {e}"))
}

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let clean = rel.trim_start_matches('/');
    if clean.contains('\0') || clean.contains('\\') {
        return None;
    }
    let mut out = root.to_path_buf();
    for comp in Path::new(clean).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

// ------------------------------------------------------------------ Localhost server & standalone window

struct RunningServer {
    port: u16,
    root: Arc<Mutex<PathBuf>>,
}

static SERVER: OnceLock<Mutex<Option<RunningServer>>> = OnceLock::new();

/// Ensures the loopback-only `127.0.0.1` HTTP server is serving `dir` and returns its port.
pub fn ensure_server(dir: PathBuf) -> Result<u16, String> {
    let cell = SERVER.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(running) = guard.as_ref() {
        *running.root.lock().unwrap_or_else(|p| p.into_inner()) = dir;
        return Ok(running.port);
    }

    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Could not start local configurator server: {e}"))?;
    let port = listener.local_addr().map_err(|e| format!("Could not read local port: {e}"))?.port();
    let root = Arc::new(Mutex::new(dir));
    let served = root.clone();

    thread::Builder::new()
        .name("flatshift-http".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let base = served.lock().unwrap_or_else(|p| p.into_inner()).clone();
                let _ = handle_http(stream, &base);
            }
        })
        .map_err(|e| format!("Could not spawn configurator server: {e}"))?;

    *guard = Some(RunningServer { port, root });
    Ok(port)
}

/// Launches the locally installed FlatShift Configurator in a clean standalone app window
/// (`msedge.exe --app=...` / `chrome.exe --app=...`) so Web Serial & offline flashing work natively.
pub fn launch_installed(settings_folder: &Path) -> Result<String, String> {
    let dir = addon_dir(settings_folder);
    if !dir.join("index.html").is_file() {
        return Err("FlatShift Configurator is not installed yet.".into());
    }
    let port = ensure_server(dir)?;
    let url = format!("http://127.0.0.1:{port}/");

    if let Some(browser) = find_chromium_browser()
        && Command::new(browser).arg(format!("--app={url}")).spawn().is_ok()
    {
        return Ok(url);
    }
    // Fallback through Explorer so it opens in the user's normal browser token.
    Command::new("explorer.exe")
        .arg(&url)
        .spawn()
        .map_err(|e| format!("Could not open FlatShift Configurator: {e}"))?;
    Ok(url)
}

fn find_chromium_browser() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];
    candidates.into_iter().map(PathBuf::from).find(|p| p.is_file())
}

fn handle_http(mut stream: TcpStream, root: &Path) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf)?;
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut parts = req.lines().next().unwrap_or("").split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        return write_response(&mut stream, "405 Method Not Allowed", "text/plain", b"Method Not Allowed", false);
    }
    let path_only = raw_target.split('?').next().unwrap_or("/");
    let rel = if path_only == "/" || path_only.is_empty() { "index.html" } else { path_only };
    let Some(file_path) = safe_join(root, rel) else {
        return write_response(&mut stream, "400 Bad Request", "text/plain", b"Bad Request", false);
    };
    match fs::read(&file_path) {
        Ok(body) => write_response(&mut stream, "200 OK", mime_type(&file_path), &body, method == "HEAD"),
        Err(_) => write_response(&mut stream, "404 Not Found", "text/plain", b"Not Found", method == "HEAD"),
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    mime: &str,
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        stream.write_all(body)?;
    }
    Ok(())
}

fn mime_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "png" => "image/png",
        "reg" | "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_blocks_traversal() {
        let base = Path::new(r"C:\addons\flatshift");
        assert_eq!(safe_join(base, "/js/main.js"), Some(base.join("js").join("main.js")));
        assert_eq!(safe_join(base, "../secret.txt"), None);
        assert_eq!(safe_join(base, r"js\..\evil.js"), None);
    }

    #[test]
    fn local_server_serves_installed_index() {
        let dir = std::env::temp_dir().join("openffbridge-addon-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("index.html"), b"<h1>FlatShift Local</h1>").unwrap();

        let port = ensure_server(dir.clone()).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut reply = String::new();
        client.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 OK"));
        assert!(reply.contains("FlatShift Local"));
        let _ = fs::remove_dir_all(&dir);
    }
}
