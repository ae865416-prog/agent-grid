use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::config::AppConfig;

pub const VIDEO_EXTS: [&str; 5] = ["mp4", "mov", "mkv", "avi", "webm"];

/// 開發期除錯用：把訊息追加到 `%TEMP%\agent-grid-trace.log`
pub fn trace(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("agent-grid-trace.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// `%LOCALAPPDATA%\AgentGrid`
pub fn app_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("AgentGrid")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoPicked {
    pub path: String,
    pub meta: String,
}

pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn video_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "video".to_string())
}

/// 解析輸出資料夾：
/// - 有指定目錄 → `{dir}/{stem}_AI圖組`
/// - 否則 → `{影片所在資料夾}/{stem}_AI圖組`
pub fn resolve_output_dir(video: &Path, cfg: &AppConfig) -> PathBuf {
    let stem = video_stem(video);
    let folder = format!("{stem}_AI圖組");
    match cfg.output_dir.as_deref() {
        Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir).join(folder),
        _ => video
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
            .join(folder),
    }
}

pub fn human_size(bytes: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub fn pick_video_blocking(app: &AppHandle, start_dir: Option<&str>) -> Option<PathBuf> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut builder = app
        .dialog()
        .file()
        .set_title("選擇影片")
        .add_filter("影片檔", &VIDEO_EXTS);
    if let Some(dir) = start_dir {
        if std::path::Path::new(dir).is_dir() {
            builder = builder.set_directory(dir);
        }
    }
    builder.pick_file(move |p| {
        let _ = tx.send(p);
    });
    rx.recv().ok().flatten().and_then(|p| p.into_path().ok())
}

pub fn pick_dir_blocking(
    app: &AppHandle,
    start_dir: Option<&str>,
    title: &str,
) -> Option<PathBuf> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut builder = app.dialog().file().set_title(title);
    match start_dir {
        Some(dir) if std::path::Path::new(dir).is_dir() => {
            trace(&format!("[dialog] `{title}` 起始目錄 = {dir}"));
            builder = builder.set_directory(dir);
        }
        Some(dir) => trace(&format!("[dialog] `{title}` 起始目錄不存在，走預設：{dir}")),
        None => trace(&format!("[dialog] `{title}` 沒有起始目錄，走預設")),
    }
    builder.pick_folder(move |p| {
        let _ = tx.send(p);
    });
    rx.recv().ok().flatten().and_then(|p| p.into_path().ok())
}

/// 在檔案總管中開啟資料夾（不存在就先建立）。
pub fn open_folder(path: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("explorer.exe")
            .arg(path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
    Ok(())
}

#[allow(dead_code)]
pub fn shell_open(path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
    Ok(())
}
