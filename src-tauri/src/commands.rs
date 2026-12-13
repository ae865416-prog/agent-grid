use std::path::PathBuf;
use std::sync::atomic::Ordering;

use anyhow::Context;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::config::{self, AppConfig};
use crate::engine::{compose, decode, ffmpeg};
use crate::ffmpeg_rec;
use crate::recorder;
use crate::util;
use crate::{AppState, VideoPicked};

#[tauri::command]
pub fn get_config(state: State<'_, AppState>) -> AppConfig {
    state.config.lock().clone()
}

#[tauri::command]
pub fn save_config(state: State<'_, AppState>, config: AppConfig) -> Result<(), String> {
    let mut next = config;
    next.sanitize();
    let mut guard = state.config.lock();
    // 這兩個由後端自己維護，前端儲存設定時不要蓋掉
    next.window_pos = guard.window_pos;
    next.last_dir = guard.last_dir.clone();
    *guard = next.clone();
    drop(guard);
    config::save(&next).map_err(|e| format!("設定存檔失敗：{e}"))
}

#[tauri::command]
pub async fn pick_video(app: AppHandle, state: State<'_, AppState>) -> Result<Option<VideoPicked>, String> {
    let start = state.config.lock().last_dir.clone();
    // 阻塞式對話框一律丟到 blocking pool，絕不佔住 async worker 或 IPC 執行緒
    let bg_app = app.clone();
    let path = tauri::async_runtime::spawn_blocking(move || {
        util::pick_video_blocking(&bg_app, start.as_deref())
    })
    .await
    .map_err(|e| format!("開啟選檔對話框失敗：{e}"))?;

    if let Some(p) = &path {
        // 記住這次選檔的資料夾，下次對話框直接開這裡
        if let Some(dir) = p.parent() {
            let st = app.state::<AppState>();
            let mut cfg = st.config.lock();
            cfg.last_dir = Some(dir.to_string_lossy().to_string());
            let snapshot = cfg.clone();
            drop(cfg);
            let _ = config::save(&snapshot);
        }
    }

    Ok(path.map(|p| {
        let meta = std::fs::metadata(&p)
            .map(|m| util::human_size(m.len()))
            .unwrap_or_default();
        let meta = if meta.is_empty() {
            "影片".to_string()
        } else {
            format!("{meta} · 影片")
        };
        VideoPicked {
            path: p.to_string_lossy().to_string(),
            meta,
        }
    }))
}

/// 對話框起始資料夾：優先沿用該欄位已設定的目錄，否則退回上次選檔的資料夾。
///
/// 抽成純函式是刻意的——`config` 是 `parking_lot::Mutex`，不可重入。
/// 以前寫成 `state.config.lock().output_dir.clone().or_else(|| state.config.lock()...)`，
/// 第一個 guard 是暫存值、活到整行結束，`or_else` 就對同一把鎖再 lock 一次，
/// 同執行緒自己把自己鎖死（P0：兩顆目錄按鈕一點就整窗凍住）。
pub(crate) fn dialog_start_dir(
    preferred: &Option<String>,
    last_dir: &Option<String>,
) -> Option<String> {
    preferred.clone().or_else(|| last_dir.clone())
}

#[tauri::command]
pub async fn pick_output_dir(app: AppHandle, state: State<'_, AppState>) -> Result<Option<String>, String> {
    // 一把 guard 只 lock 一次，取值全部交給 dialog_start_dir
    let start = {
        let cfg = state.config.lock();
        dialog_start_dir(&cfg.output_dir, &cfg.last_dir)
    };
    let bg_app = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        util::pick_dir_blocking(&bg_app, start.as_deref(), "選擇網格圖組輸出目錄")
    })
    .await
    .map_err(|e| format!("開啟資料夾對話框失敗：{e}"))?;
    Ok(picked.map(|p| p.to_string_lossy().to_string()))
}

/// 獨立於網格圖組的「錄影存檔目錄」。
#[tauri::command]
pub async fn pick_record_dir(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let start = {
        let cfg = state.config.lock();
        dialog_start_dir(&cfg.record_dir, &cfg.last_dir)
    };
    let bg_app = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        util::pick_dir_blocking(&bg_app, start.as_deref(), "選擇錄影存檔目錄")
    })
    .await
    .map_err(|e| format!("開啟資料夾對話框失敗：{e}"))?;
    Ok(picked.map(|p| p.to_string_lossy().to_string()))
}

/// 熱鍵註冊後**實際生效**的三顆鍵（撞鍵或註冊失敗時後端會自動換候選鍵）。
#[derive(serde::Serialize)]
pub struct HotkeyApplied {
    pub stop: crate::config::HotkeyDef,
    pub start: crate::config::HotkeyDef,
    pub pause: crate::config::HotkeyDef,
}

impl HotkeyApplied {
    fn from_triple(
        stop: crate::config::HotkeyDef,
        start: crate::config::HotkeyDef,
        pause: crate::config::HotkeyDef,
    ) -> Self {
        Self { stop, start, pause }
    }
}

/// 重註冊三顆熱鍵並寫回設定；呼叫端只提供「想改的那一顆」，其餘沿用目前設定。
fn apply_and_store(
    app: &AppHandle,
    state: &State<'_, AppState>,
    stop: Option<crate::config::HotkeyDef>,
    start: Option<crate::config::HotkeyDef>,
    pause: Option<crate::config::HotkeyDef>,
) -> Result<HotkeyApplied, String> {
    let (want_stop, want_start, want_pause) = {
        let cfg = state.config.lock();
        (
            stop.unwrap_or_else(|| cfg.hotkey.clone()),
            start.unwrap_or_else(|| cfg.start_hotkey.clone()),
            pause.unwrap_or_else(|| cfg.pause_hotkey.clone()),
        )
    };
    let (applied_stop, applied_start, applied_pause) =
        crate::apply_hotkeys(app, &want_stop, &want_start, &want_pause)?;

    let snapshot = {
        let mut cfg = state.config.lock();
        cfg.hotkey = applied_stop.clone();
        cfg.start_hotkey = applied_start.clone();
        // 暫停鍵一顆都沒註冊成功時不要寫空值蓋掉使用者設定
        if !applied_pause.code.is_empty() {
            cfg.pause_hotkey = applied_pause.clone();
        }
        cfg.clone()
    };
    config::save(&snapshot).map_err(|e| format!("設定存檔失敗：{e}"))?;
    Ok(HotkeyApplied::from_triple(
        applied_stop,
        applied_start,
        applied_pause,
    ))
}

/// 熱鍵到底註冊成了沒（前端啟動時顯示，避免「按了沒反應」只能靠猜）。
#[tauri::command]
pub fn get_hotkey_state(state: State<'_, AppState>) -> crate::HotkeyState {
    state.hotkey_state.lock().clone()
}

#[tauri::command]
pub fn set_hotkey(
    app: AppHandle,
    hotkey: crate::config::HotkeyDef,
    state: State<'_, AppState>,
) -> Result<HotkeyApplied, String> {
    apply_and_store(&app, &state, Some(hotkey), None, None)
}

/// 設定「開始錄影」熱鍵（跟停止熱鍵各自獨立）。
#[tauri::command]
pub fn set_start_hotkey(
    app: AppHandle,
    hotkey: crate::config::HotkeyDef,
    state: State<'_, AppState>,
) -> Result<HotkeyApplied, String> {
    apply_and_store(&app, &state, None, Some(hotkey), None)
}

/// 設定「暫停／繼續」熱鍵（預設 F8）。
#[tauri::command]
pub fn set_pause_hotkey(
    app: AppHandle,
    hotkey: crate::config::HotkeyDef,
    state: State<'_, AppState>,
) -> Result<HotkeyApplied, String> {
    apply_and_store(&app, &state, None, None, Some(hotkey))
}

#[tauri::command]
pub fn reset_config(app: AppHandle, state: State<'_, AppState>) -> Result<AppConfig, String> {
    let next = {
        let mut cfg = state.config.lock();
        cfg.reset_keep_position();
        cfg.clone()
    };
    config::save(&next).map_err(|e| format!("設定存檔失敗：{e}"))?;
    if let Err(e) = crate::apply_hotkeys(&app, &next.hotkey, &next.start_hotkey, &next.pause_hotkey) {
        log::warn!("還原預設後重設熱鍵失敗：{e}");
    }
    Ok(next)
}

#[tauri::command]
pub fn open_output_dir(
    video_path: Option<String>,
    config: AppConfig,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if let Some(last) = state.last_output_dir.lock().clone() {
        if std::path::Path::new(&last).exists() {
            return util::open_folder(std::path::Path::new(&last)).map_err(|e| e.to_string());
        }
    }
    let Some(vp) = video_path else {
        return Err("還沒有選影片".into());
    };
    let dir = util::resolve_output_dir(std::path::Path::new(&vp), &config);
    util::open_folder(&dir).map_err(|e| e.to_string())
}

// ── ROI 框選視窗 ──────────────────────────────────────────

/// 開 ROI 框選視窗。
///
/// **只做參數檢查就立刻回 `Ok`**，抽幀與建視窗全部丟背景執行緒——
/// 在 IPC 執行緒直接跑 ffmpeg 或 `WebviewWindowBuilder::build()` 會死鎖，
/// 轉檔剛結束時最容易撞上（症狀就是「切完圖再點框選 → 全白視窗卡死」）。
#[tauri::command]
pub fn pick_roi(app: AppHandle, video_path: String) -> Result<(), String> {
    let video = PathBuf::from(&video_path);
    if !video.exists() {
        return Err("找不到影片檔".into());
    }
    if !util::is_video(&video) {
        return Err("不支援的檔案格式".into());
    }

    // 連點兩下不要排兩份工作
    {
        let state = app.state::<AppState>();
        if state.roi_opening.swap(true, Ordering::SeqCst) {
            util::trace("[roi] 已在開啟中，忽略重複請求");
            return Ok(());
        }
    }

    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let result = open_roi_window(&app, &state, &video);
        state.roi_opening.store(false, Ordering::SeqCst);

        match result {
            Ok(()) => {
                util::trace("[roi] 視窗就緒");
                let _ = app.emit("roi-ready", ());
            }
            Err(msg) => {
                util::trace(&format!("[roi] 開啟失敗：{msg}"));
                // 失敗一定要回報，否則使用者只會看到「按了沒反應」
                let _ = app.emit("roi-error", serde_json::json!({ "message": msg }));
            }
        }
    });

    Ok(())
}

/// 抽第一幀 + 把 ROI 視窗叫起來。**只能從一般執行緒呼叫**（不可在 IPC 執行緒）。
fn open_roi_window(
    app: &AppHandle,
    state: &AppState,
    video: &std::path::Path,
) -> Result<(), String> {
    let exe = ffmpeg::ensure().map_err(|e| e.to_string())?;
    let dir = std::env::temp_dir().join("AgentGrid");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // 每次用不同檔名：換一支影片時 asset protocol 的 URL 才會跟著變，
    // 不然瀏覽器會直接拿快取裡上一支影片的圖。
    let frame = dir.join(format!(
        "roi_frame_{}.png",
        chrono::Local::now().format("%Y%m%d_%H%M%S_%3f")
    ));

    // 順手清掉前幾次的暫存首幀
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("roi_frame") && path != frame {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    // 4K 首幀存成 PNG 可能 5~10MB，asset protocol 傳這麼大一張會拖慢首繪；
    // 縮到寬 1280 足夠框選用（比 1280 窄的影片維持原尺寸，不放大）。
    let mut cmd = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let status = cmd
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(video)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale='min(1280,iw)':-2",
            "-update",
            "1",
        ])
        .arg(&frame)
        .status()
        .map_err(|e| format!("抽第一幀失敗：{e}"))?;

    if !status.success() || !frame.exists() {
        return Err("抽不到影片第一幀，可能檔案損毀".into());
    }

    let roi = state.config.lock().roi;
    *state.roi_context.lock() = Some(crate::RoiContext {
        frame_path: frame.to_string_lossy().to_string(),
        roi,
        video: video.to_string_lossy().to_string(),
    });

    // 視窗已經開著 → 不要 close 再 build：close 是非同步的，
    // 同一個 label 立刻重建會失敗（就又是一個白窗）。改成叫前端重抓上下文換圖。
    if let Some(w) = app.get_webview_window("roi") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        let _ = w.eval("window.__reloadRoi && window.__reloadRoi()");
        return Ok(());
    }

    tauri::WebviewWindowBuilder::new(app, "roi", tauri::WebviewUrl::App("roi.html".into()))
        .title("框選範圍")
        .inner_size(1080.0, 780.0)
        .min_inner_size(640.0, 480.0)
        .always_on_top(true)
        .focused(true)
        .build()
        .map(|_| ())
        .map_err(|e| format!("開不了框選視窗：{e}"))
}

#[tauri::command]
pub fn get_roi_context(state: State<'_, AppState>) -> Option<crate::RoiContext> {
    state.roi_context.lock().clone()
}

#[tauri::command]
pub fn apply_roi(
    app: AppHandle,
    roi: [f64; 4],
    state: State<'_, AppState>,
) -> Result<(), String> {
    util::trace(&format!("[roi] apply_roi {roi:?}"));
    let mut r = roi;
    for v in r.iter_mut() {
        *v = v.clamp(0.0, 1.0);
    }
    let (x0, x1) = (r[0].min(r[2]), r[0].max(r[2]));
    let (y0, y1) = (r[1].min(r[3]), r[1].max(r[3]));
    if x1 - x0 < 0.02 || y1 - y0 < 0.02 {
        return Err("框太小了，再拉一次".into());
    }
    let rect = [x0, y0, x1, y1];

    let snapshot = {
        let mut cfg = state.config.lock();
        cfg.roi = rect;
        cfg.roi_enabled = true;
        cfg.clone()
    };
    config::save(&snapshot).map_err(|e| format!("存 ROI 失敗：{e}"))?;

    if let Some(w) = app.get_webview_window("roi") {
        let _ = w.close();
    }
    *state.roi_context.lock() = None;
    let _ = app.emit("roi-done", serde_json::json!({ "roi": rect }));
    Ok(())
}

#[tauri::command]
pub fn cancel_roi(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if let Some(w) = app.get_webview_window("roi") {
        let _ = w.close();
    }
    *state.roi_context.lock() = None;
    Ok(())
}

#[tauri::command]
pub fn cancel_convert(state: State<'_, AppState>) -> Result<(), String> {
    state.cancel.store(true, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub fn start_convert(
    app: AppHandle,
    video_path: String,
    config: AppConfig,
) -> Result<(), String> {
    let path = PathBuf::from(&video_path);
    if !path.exists() {
        return Err("找不到影片檔".into());
    }
    if !util::is_video(&path) {
        return Err("不支援的檔案格式".into());
    }

    let state = app.state::<AppState>();
    state.cancel.store(false, Ordering::SeqCst);
    *state.current_video.lock() = Some(video_path.clone());

    let cfg = config.clone();
    let out_dir = util::resolve_output_dir(&path, &cfg);
    *state.last_output_dir.lock() = Some(out_dir.to_string_lossy().to_string());

    let cancel = state.cancel.clone();
    std::thread::spawn(move || {
        let result = run_convert(&app, &path, &cfg, &cancel, &out_dir);
        let payload = match result {
            Ok(pages) => {
                if cfg.open_folder {
                    let _ = util::open_folder(&out_dir);
                }
                serde_json::json!({
                    "ok": true,
                    "message": format!("完成 · 輸出 {} 張網格大圖", pages.len()),
                    "count": pages.len(),
                    "outputDir": out_dir.to_string_lossy().to_string(),
                    "pages": pages
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect::<Vec<_>>(),
                })
            }
            Err(e) => {
                util::trace(&format!("[convert] 失敗：{e:#}"));
                serde_json::json!({
                    "ok": false,
                    "message": e.to_string(),
                })
            }
        };
        let _ = app.emit("convert-done", payload);
    });

    Ok(())
}

fn run_convert(
    app: &AppHandle,
    video: &std::path::Path,
    cfg: &AppConfig,
    cancel: &std::sync::atomic::AtomicBool,
    out_dir: &std::path::Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let progress = |percent: f64, message: &str| {
        let _ = app.emit(
            "convert-progress",
            serde_json::json!({ "percent": percent, "message": message }),
        );
    };

    progress(2.0, "準備解碼引擎...");
    let exe = ffmpeg::ensure()?;

    progress(5.0, "讀取影片資訊...");
    let meta = decode::probe(&exe, video)?;

    progress(
        8.0,
        &format!(
            "解碼抽幀中 · {}x{} · {:.1}s",
            meta.width, meta.height, meta.duration
        ),
    );

    let raw_dir = prepare_raw_frames(cfg, out_dir)?;

    let frames = decode::extract(&exe, video, &meta, cfg, raw_dir.as_deref(), cancel, |p, kept| {
        let percent = 8.0 + p * 72.0;
        // 帶上已保留幀數，長片抽幾百幀時才不會看起來像卡死
        let msg = if cfg.export_raw_frames {
            format!("輸出單幀 {kept} 張...")
        } else {
            format!("解碼抽幀中... 已保留 {kept} 幀")
        };
        progress(percent, &msg);
    })?;

    if frames.is_empty() {
        anyhow::bail!("沒有抽到任何畫格，換個抽幀頻率或關掉靜止畫面過濾試試");
    }

    progress(82.0, "拼貼網格大圖...");
    std::fs::create_dir_all(out_dir)?;

    let (cols, rows) = cfg.grid_spec();
    let per_page = (cols * rows) as usize;
    let stem = util::video_stem(video);
    let total_pages = frames.len().div_ceil(per_page);
    let png = cfg.wants_png();
    let fmt_label = if png { "PNG" } else { "JPEG" };

    let mut written = Vec::new();
    for (i, chunk) in frames.chunks(per_page).enumerate() {
        if cancel.load(Ordering::SeqCst) {
            anyhow::bail!("已取消");
        }
        let page = compose::compose_page(chunk, cols, rows, cfg.native_paste);
        let path = out_dir.join(compose::page_filename(&stem, i + 1, png));
        compose::save_page(&page, &path, png)?;
        written.push(path);

        let percent = 82.0 + ((i + 1) as f64 / total_pages as f64) * 16.0;
        progress(percent, &format!("輸出 {fmt_label} {}/{}...", i + 1, total_pages));
    }

    let done = if cfg.export_raw_frames {
        format!("完成 · 原生單幀 {} 張", frames.len())
    } else if cfg.native_paste {
        "完成 · 100% 原生拼貼".to_string()
    } else {
        "完成".to_string()
    };
    progress(100.0, &done);
    Ok(written)
}

/// 勾了「匯出原生單幀」才建 `raw_frames/`。
///
/// 每次轉換前先清掉舊的 png：上次 50 張、這次只剩 12 張的話，
/// 013~050.png 會留在原地，Agent 看到 `#13` 就會讀到上一支影片的畫面。
fn prepare_raw_frames(
    cfg: &AppConfig,
    out_dir: &std::path::Path,
) -> anyhow::Result<Option<PathBuf>> {
    if !cfg.export_raw_frames {
        return Ok(None);
    }
    let dir = out_dir.join("raw_frames");
    std::fs::create_dir_all(&dir)?;
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        let is_png = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"));
        if is_png {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(Some(dir))
}

// ── 螢幕錄影 ──────────────────────────────────────────────

/// 錄影存檔資料夾：有指定 `recordDir` 就用它，否則系統「影片」資料夾。
/// （跟網格圖組的 `outputDir` 是兩套，互不影響）
fn recording_dir(cfg: &AppConfig) -> PathBuf {
    match cfg.record_dir.as_deref() {
        Some(d) if !d.trim().is_empty() => PathBuf::from(d),
        _ => dirs::video_dir().unwrap_or_else(|| PathBuf::from(".")),
    }
}

fn close_recbar(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("recbar") {
        let _ = w.close();
    }
    // 錄影結束，主視窗回到「可以被擷取」的正常狀態
    if let Some(main) = app.get_webview_window("main") {
        crate::hide::show_in_capture(&main);
    }
}

/// 錄影期間把「不該入鏡」的視窗（主視窗、膠囊控制列）從擷取畫面裡拿掉。
fn hide_chrome(app: &AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        crate::hide::hide_from_capture(&main);
    }
    if let Some(bar) = app.get_webview_window("recbar") {
        crate::hide::hide_from_capture(&bar);
    }
}

pub(crate) fn show_recbar(app: &AppHandle) -> Result<(), String> {
    util::trace("[recbar] step1 close");
    close_recbar(app);

    util::trace("[recbar] step2 build");
    let built = tauri::WebviewWindowBuilder::new(
        app,
        "recbar",
        tauri::WebviewUrl::App("recbar.html".into()),
    )
    .title("錄影中")
    .inner_size(crate::hud::EXPANDED_W, crate::hud::EXPANDED_H)
    .position(0.0, 0.0)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .shadow(false)
    .transparent(true)
    .focused(false)
    .visible(false)
    .build();

    match built {
        Ok(win) => {
            // 等 WebView 把內容畫好再露臉，避免先看到一塊底色
            std::thread::sleep(std::time::Duration::from_millis(350));
            let _ = win.show();
            // 顯示之後才設，確保視窗已經真的成形
            hide_chrome(app);
            // 每次錄影都從展開狀態起步，順便啟動滑鼠巡檢
            crate::hud::reset(app);
            crate::hud::place(app);
            crate::hud::start(app.clone());
            crate::tray::refresh(app);
            util::trace("[recbar] built + shown");
            Ok(())
        }
        Err(e) => {
            util::trace(&format!("[recbar] build err {e}"));
            Err(format!("開不了錄影控制條：{e}"))
        }
    }
}

#[tauri::command]
pub fn start_recording(app: AppHandle, area: bool, config: AppConfig) -> Result<(), String> {
    util::trace(&format!(
        "[rec] start_recording area={area} fmt={}",
        config.rec_format
    ));
    let state = app.state::<AppState>();
    if state.recorder.lock().is_some() {
        return Err("已經在錄影了".into());
    }
    if state.starting.swap(true, Ordering::SeqCst) {
        return Err("正在啟動錄影...".into());
    }

    if config.rec_format == "webm" {
        log::info!("webm 會在停止後重編碼，較耗時");
    }

    // 視窗建立與 WinRT 擷取都不能在 IPC 執行緒做（會 deadlock），一律丟到一般執行緒
    let handle = app.clone();
    std::thread::spawn(move || {
        let flow = if area {
            start_area_flow(&handle, &config)
        } else {
            start_full_flow(&handle, &config)
        };

        if let Err(e) = flow {
            util::trace(&format!("[rec] start failed: {e}"));
            close_recbar(&handle);
            if let Some(w) = handle.get_webview_window("region") {
                let _ = w.close();
            }
            if let Some(w) = handle.get_webview_window("main") {
                let _ = w.unminimize();
            }
            let _ = handle.emit(
                "recording-state",
                serde_json::json!({ "recording": false, "message": e }),
            );
        }

        handle
            .state::<AppState>()
            .starting
            .store(false, Ordering::SeqCst);
    });

    Ok(())
}

/// 全螢幕：WGC 擷取 + MF 硬體編碼
fn start_full_flow(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    let size = recorder::target_size(&config.rec_resolution).map_err(|e| e.to_string())?;
    // WGC 送來的幀一定是原生解析度，MF 編碼器又不會縮放，所以 1080/720 只能
    // 先錄原生、停止後再用 ffmpeg 縮（見 finish_recording）。
    let native = recorder::display_size();
    let downscale = (size.1 < native.1).then_some(size.1);
    let dir = recording_dir(config);
    std::fs::create_dir_all(&dir).map_err(|e| format!("建立錄影資料夾失敗：{e}"))?;

    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S").to_string();
    let raw = dir.join(recorder::recording_filename(&stamp, "mp4"));

    show_recbar(app)?;
    util::trace("[full] recbar ok, starting wgc");

    // mp4hevc → 要求 MF 用 HEVC 編碼；系統缺「HEVC 視訊擴充」時會自動降級成 H.264
    let hevc = config.rec_format == "mp4hevc";
    let started = recorder::start(raw.clone(), config.rec_fps, size, hevc)
        .map_err(|e| e.to_string())?;
    let fps_used = started.fps;
    util::trace(&format!(
        "[full] wgc started (要求 HEVC = {hevc}, fps = {fps_used})"
    ));

    if let Some(w) = app.get_webview_window("main") {
        let _ = w.minimize();
    }

    let audio = start_audio(config, &raw);
    let audio_note = audio
        .as_ref()
        .map(|a| a.notes.join("；"))
        .filter(|s| !s.is_empty());

    *app.state::<AppState>().recorder.lock() = Some(crate::RecordingSession {
        rec: crate::ActiveRec::Full(started),
        raw_path: raw,
        format: config.rec_format.clone(),
        started_at: std::time::Instant::now(),
        is_area: false,
        downscale,
        audio,
    });

    let mut message = format!(
        "錄影中 · {}x{} · {}fps · 熱鍵停止",
        size.0, size.1, fps_used
    );
    if fps_used != config.rec_fps {
        message.push_str(&format!(
            "（4K 用 H.264 只能 {}fps，要 60fps 請選 H.265）",
            fps_used
        ));
    }
    if let Some(n) = &audio_note {
        message.push_str(&format!("（{n}）"));
    }

    let _ = app.emit(
        "recording-state",
        serde_json::json!({
            "recording": true,
            "size": [size.0, size.1],
            "fps": fps_used,
            "message": message,
        }),
    );
    Ok(())
}

/// 依設定啟動音訊擷取（系統聲 / 麥克風）。兩者都沒勾就回 None。
///
/// 音訊一律先錄成跟影片同名的 `.wav`，停止後再 `-c:v copy -c:a aac` 合併；
/// 這樣全螢幕（MF）與區域（ffmpeg）兩條管線可以共用同一套邏輯。
fn start_audio(config: &AppConfig, raw_video: &std::path::Path) -> Option<crate::audio::AudioMixer> {
    // 擷取要用裝置，先把待機監聽關掉（不然同一支裝置會有兩個 client 搶緩衝）
    crate::audio::stop_monitor();
    if !config.audio_system && !config.audio_mic {
        return None;
    }
    let wav = raw_video.with_extension("wav");
    let mixer = crate::audio::AudioMixer::start(config.audio_system, config.audio_mic, &wav);
    util::trace(&format!(
        "[audio] system={} mic={} active={} notes={:?}",
        config.audio_system, config.audio_mic, mixer.active, mixer.notes
    ));
    // 即使一路都沒開起來也放進 session：stop 會是 no-op，finish 會發現沒有 WAV
    Some(mixer)
}

/// 區域：先開遮罩等使用者拉框（遮罩是原生 Win32 視窗，見 `region_overlay`）
fn start_area_flow(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    let _ = config;
    crate::region_overlay::show(app.clone())?;
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.minimize();
    }
    let _ = app.emit(
        "recording-state",
        serde_json::json!({ "recording": false, "message": "拖曳框選要錄製的區域（Esc / 右鍵取消）" }),
    );
    Ok(())
}

pub(crate) fn start_area_recording(
    app: AppHandle,
    rect: (i32, i32, i32, i32),
) -> Result<(), String> {
    let region = ffmpeg_rec::Region::normalize(rect.0, rect.1, rect.2, rect.3)
        .ok_or_else(|| "選取範圍太小（至少 32x32）".to_string())?;
    util::trace(&format!(
        "[area] start region={}x{} at {},{}",
        region.w, region.h, region.x, region.y
    ));
    let state = app.state::<AppState>();
    if state.recorder.lock().is_some() {
        return Err("已經在錄影了".into());
    }
    let config = state.config.lock().clone();

    let dir = recording_dir(&config);
    std::fs::create_dir_all(&dir).map_err(|e| format!("建立錄影資料夾失敗：{e}"))?;
    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S").to_string();
    let raw = dir.join(recorder::recording_filename(&stamp, "mp4"));

    // 先讓控制條出現，失敗就不啟動 ffmpeg（避免留孤兒行程與 0KB 檔案）
    if let Err(e) = show_recbar(&app) {
        util::trace(&format!("[area] recbar failed: {e}"));
        return Err(e);
    }
    util::trace("[area] recbar ok, launching ffmpeg");

    let ffmpeg = ffmpeg::ensure().map_err(|e| e.to_string())?;
    let scale_to = match config.rec_resolution.as_str() {
        "1080" => Some(1080),
        "720" => Some(720),
        _ => None,
    };

    let rec = match ffmpeg_rec::FfmpegRecorder::start(
        &ffmpeg,
        region,
        config.rec_fps,
        scale_to,
        config.rec_format == "mp4hevc",
        &raw,
    ) {
        Ok(r) => r,
        Err(e) => {
            util::trace(&format!("[area] ffmpeg failed: {e}"));
            close_recbar(&app);
            return Err(e.to_string());
        }
    };
    util::trace(&format!(
        "[area] ffmpeg started codec={} hw={}",
        rec.codec, rec.hw
    ));

    let audio = start_audio(&config, &raw);
    let audio_note = audio
        .as_ref()
        .map(|a| a.notes.join("；"))
        .filter(|s| !s.is_empty());

    *state.recorder.lock() = Some(crate::RecordingSession {
        rec: crate::ActiveRec::Area(rec),
        raw_path: raw,
        format: config.rec_format.clone(),
        started_at: std::time::Instant::now(),
        is_area: true,
        // 區域錄影是在 ffmpeg 端就縮好，收尾不必再縮一次
        downscale: None,
        audio,
    });

    let mut message = format!("錄影中（區域 {}x{}）· 熱鍵停止", region.w, region.h);
    if let Some(n) = &audio_note {
        message.push_str(&format!("（{n}）"));
    }

    let _ = app.emit(
        "recording-state",
        serde_json::json!({
            "recording": true,
            "area": [region.x, region.y, region.w, region.h],
            "fps": config.rec_fps,
            "message": message,
        }),
    );
    Ok(())
}

/// 可錄影的視窗清單（標題 + 程序名）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureWindowInfo {
    pub hwnd: i64,
    pub title: String,
    pub process: String,
}

#[tauri::command]
pub fn list_capture_windows() -> Vec<CaptureWindowInfo> {
    use windows_capture::window::Window;

    /// 這些程序底下的視窗是 UWP 框架殼，WGC 擷取會直接失敗
    /// （`Failed to convert item to GraphicsCaptureItem`），一律不要列出來。
    const BLOCKED_PROC: &[&str] = &[
        "ApplicationFrameHost.exe",
        "TextInputHost.exe",
        "ShellExperienceHost.exe",
        "SearchHost.exe",
        "StartMenuExperienceHost.exe",
        "LockApp.exe",
        "SystemSettings.exe",
        "Widgets.exe",
        "WidgetService.exe",
    ];

    let mut out = Vec::new();
    if let Ok(list) = Window::enumerate() {
        for w in list {
            if !w.is_valid() {
                continue;
            }
            let title = w.title().unwrap_or_default().trim().to_string();
            if title.is_empty() {
                continue;
            }
            let process = w.process_name().unwrap_or_default();
            // 自己（AgentGrid）不要列進去，不然會錄到自己
            if process.eq_ignore_ascii_case("agent-grid.exe") {
                continue;
            }
            if BLOCKED_PROC
                .iter()
                .any(|p| process.eq_ignore_ascii_case(p))
            {
                continue;
            }
            // 太小的視窗（小工具、提示條）錄出來沒意義，也不給選
            let (ww, hh) = (w.width().unwrap_or(0), w.height().unwrap_or(0));
            if ww < 64 || hh < 64 {
                continue;
            }
            out.push(CaptureWindowInfo {
                hwnd: w.as_raw_hwnd() as isize as i64,
                title,
                process,
            });
        }
    }
    out
}

#[tauri::command]
pub fn start_window_recording(app: AppHandle, hwnd: i64) -> Result<(), String> {
    let config = app.state::<AppState>().config.lock().clone();
    let handle = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = start_window_inner(&handle, hwnd as isize, &config) {
            util::trace(&format!("[window] failed: {e}"));
            close_recbar(&handle);
            // 選窗階段主視窗是縮小的，失敗一定要還原，不然使用者會以為程式消失了
            restore_main_window(&handle);
            let _ = handle.emit(
                "recording-state",
                serde_json::json!({ "recording": false, "message": e }),
            );
        }
    });
    Ok(())
}

/// 視窗錄影：縮小主視窗、開原生的懸停選窗遮罩（見 `region_overlay::show_window_picker`）。
/// 遮罩會自己偵測游標底下的視窗、亮紅框，點一下就開始錄。
#[tauri::command]
pub fn pick_window_to_record(app: AppHandle) -> Result<(), String> {
    if app.state::<AppState>().recorder.lock().is_some() {
        return Err("已經在錄影了".into());
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.minimize();
    }
    if let Err(e) = crate::region_overlay::show_window_picker(app.clone()) {
        restore_main_window(&app);
        return Err(e);
    }
    let _ = app.emit(
        "recording-state",
        serde_json::json!({
            "recording": false,
            "message": "點選要錄影的視窗（Esc / 右鍵取消）",
        }),
    );
    Ok(())
}

fn restore_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 鎖定單一視窗錄影：WGC 直接抓那個視窗，尺寸自動貼合。
fn start_window_inner(
    app: &AppHandle,
    hwnd: isize,
    config: &AppConfig,
) -> Result<(), String> {
    if app.state::<AppState>().recorder.lock().is_some() {
        return Err("已經在錄影了".into());
    }

    let dir = recording_dir(config);
    std::fs::create_dir_all(&dir).map_err(|e| format!("建立錄影資料夾失敗：{e}"))?;
    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S").to_string();
    let raw = dir.join(recorder::recording_filename(&stamp, "mp4"));

    show_recbar(app)?;

    let hevc = config.rec_format == "mp4hevc";
    let started = recorder::start_window(hwnd, raw.clone(), config.rec_fps, hevc)
        .map_err(|e| e.to_string())?;
    let (sw, sh) = *started.size.lock();
    util::trace(&format!(
        "[window] wgc started {sw}x{sh} (要求 HEVC = {hevc})"
    ));
    // 視窗模式同樣先錄原生尺寸，停止後才縮；比目標小的視窗不放大
    let target = recorder::target_size(&config.rec_resolution).map_err(|e| e.to_string())?;
    let downscale = (target.1 < sh).then_some(target.1);

    if let Some(w) = app.get_webview_window("main") {
        let _ = w.minimize();
    }

    let audio = start_audio(config, &raw);
    let audio_note = audio
        .as_ref()
        .map(|a| a.notes.join("；"))
        .filter(|s| !s.is_empty());

    *app.state::<AppState>().recorder.lock() = Some(crate::RecordingSession {
        rec: crate::ActiveRec::Window(started),
        raw_path: raw,
        format: config.rec_format.clone(),
        started_at: std::time::Instant::now(),
        is_area: false,
        downscale,
        audio,
    });

    let mut message = "錄影中（單一視窗）· 熱鍵停止".to_string();
    if let Some(n) = &audio_note {
        message.push_str(&format!("（{n}）"));
    }
    let _ = app.emit(
        "recording-state",
        serde_json::json!({ "recording": true, "fps": config.rec_fps, "message": message }),
    );
    Ok(())
}

#[tauri::command]
pub fn cancel_region(app: AppHandle) -> Result<(), String> {    crate::region_overlay::close();
    let handle = app.clone();
    std::thread::spawn(move || {
        if let Some(w) = handle.get_webview_window("main") {
            let _ = w.unminimize();
        }
        let _ = handle.emit(
            "recording-state",
            serde_json::json!({ "recording": false, "message": "已取消" }),
        );
    });
    Ok(())
}

/// 暫停／繼續切換。回傳切換後是不是暫停中。
///
/// 全螢幕與視窗錄影走 WGC：暫停期間直接丟幀（不複製貼圖、不寫 sample），
/// 恢復後把「累計暫停時長」餵給編碼器，時間軸在寫進 MF 之前就扣掉了。
/// 所以成品時間軸完全連續，收尾不必再跑 select + setpts。
/// 區域錄影是 ffmpeg 子行程在擷取，沒有暫停指令，直接擋掉。
#[tauri::command]
pub fn toggle_pause(app: AppHandle) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let (clock, audio_ctl) = {
        let guard = state.recorder.lock();
        let Some(session) = guard.as_ref() else {
            return Err("現在沒有在錄影".into());
        };
        match &session.rec {
            crate::ActiveRec::Full(s) | crate::ActiveRec::Window(s) => (
                s.pause.clone(),
                session.audio.as_ref().map(|a| a.control.clone()),
            ),
            crate::ActiveRec::Area(_) => {
                return Err("區域錄影不支援暫停".into());
            }
        }
    };

    let pausing = !clock.is_paused();
    if pausing {
        // 影像與音訊同步停：音訊執行緒連 GetBuffer 都不再做
        if let Some(a) = &audio_ctl {
            a.set_paused(true);
        }
        clock.pause();
        util::trace("[pause] 暫停（停止送幀、停止寫 WAV）");
    } else {
        // 恢復：先把兩路 WASAPI 緩衝清空（暫停期間累積的舊封包全部丟掉），
        // 再解掉 paused，避免恢復瞬間爆音或延遲。
        if let Some(a) = &audio_ctl {
            a.flush_blocking();
            a.set_paused(false);
        }
        let delta = clock.resume();
        util::trace(&format!(
            "[pause] 繼續（這次 {:.2}s，累計 {:.2}s）",
            delta.as_secs_f64(),
            clock.total().as_secs_f64()
        ));
    }
    let _ = app.emit(
        "recording-paused",
        serde_json::json!({
            "paused": pausing,
            "pausedMs": clock.total().as_millis() as u64,
            "message": if pausing { "已暫停" } else { "繼續錄影" },
        }),
    );
    // 熱鍵切換時把膠囊叫出來露個臉（滑鼠沒停上去就兩秒後自己收回去）
    crate::hud::nudge(&app);
    crate::tray::refresh(&app);
    Ok(pausing)
}

/// 膠囊展開（滑鼠移上去時前端會呼叫；收合交給後端巡檢）。
#[tauri::command]
pub fn set_recbar_mode(app: AppHandle, expanded: bool) -> Result<(), String> {
    if expanded {
        crate::hud::nudge(&app);
    }
    Ok(())
}

/// 目前選定的錄影模式（全螢幕 / 區域 / 視窗）。
#[tauri::command]
pub fn get_record_mode(state: State<'_, AppState>) -> String {
    state.config.lock().record_mode.clone()
}

/// 切換錄影模式。只是「選定」，不會開始錄影；要開始請按開始鈕或熱鍵。
#[tauri::command]
pub fn set_record_mode(
    app: AppHandle,
    mode: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    if !matches!(mode.as_str(), "fullscreen" | "area" | "window") {
        return Err(format!("未知的錄影模式：{mode}"));
    }
    let snapshot = {
        let mut cfg = state.config.lock();
        cfg.record_mode = mode.clone();
        cfg.clone()
    };
    config::save(&snapshot).map_err(|e| format!("設定存檔失敗：{e}"))?;
    util::trace(&format!("[mode] 選定 {mode}"));
    let _ = app.emit("record-mode", mode.clone());
    Ok(mode)
}

#[tauri::command]
pub fn stop_recording(app: AppHandle) -> Result<(), String> {
    util::trace("[rec] stop_recording called");
    let state = app.state::<AppState>();
    let session = {
        let mut guard = state.recorder.lock();
        guard.take()
    };
    close_recbar(&app);
    crate::tray::refresh(&app);

    // 沒在錄影就什麼都別做：真的回到主視窗會把全螢幕遊戲踢出去
    let Some(session) = session else {
        return Ok(());
    };

    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.set_focus();
    }

    let _ = app.emit(
        "recording-state",
        serde_json::json!({ "recording": false, "message": "錄影收尾中..." }),
    );

    let handle = app.clone();
    std::thread::spawn(move || {
        let payload = match finish_recording(session) {
            Ok((path, note)) => {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                let mut message = format!("錄影完成：{name}");
                if let Some(n) = &note {
                    message.push_str(&format!("（{n}）"));
                }
                serde_json::json!({
                    "ok": true,
                    "videoPath": path.to_string_lossy(),
                    "message": message,
                    "note": note,
                })
            }
            Err(e) => serde_json::json!({ "ok": false, "message": e.to_string() }),
        };
        let _ = handle.emit("recording-done", payload);

        // 錄影結束：把待機音量監聽還回來（依目前的勾選設定）
        let st = handle.state::<AppState>();
        let cfg = st.config.lock().clone();
        crate::audio::set_monitor(cfg.audio_system, cfg.audio_mic);
    });

    Ok(())
}

/// 開關待機音量監聽（前端勾選變更時呼叫）。錄影中一律忽略：
/// 裝置正在給擷取用，不要搶回來重開。
#[tauri::command]
pub fn set_audio_monitor(app: AppHandle, system: bool, mic: bool) {
    let st = app.state::<AppState>();
    let recording = st.recorder.lock().is_some();
    drop(st);
    if recording {
        return;
    }
    crate::audio::set_monitor(system, mic);
}

/// 收尾：停掉擷取 → 依設定 remux / 轉檔 → 回傳 (最終檔路徑, 給使用者看的提示)
fn finish_recording(
    session: crate::RecordingSession,
) -> anyhow::Result<(PathBuf, Option<String>)> {
    let crate::RecordingSession {
        rec,
        raw_path,
        format,
        audio,
        downscale,
        ..
    } = session;

    // 音訊比影像晚開 0.1~0.5 秒（WASAPI 初始化比 WGC 慢），
    // 不補償的話成品會「聲音比畫面早」。這裡算出兩邊起點的差值，
    // 收尾用 -itsoffset 把音軌往後推到跟第一幀對齊。
    let video_t0 = match &rec {
        crate::ActiveRec::Full(s) | crate::ActiveRec::Window(s) => *s.t0.lock(),
        crate::ActiveRec::Area(_) => None,
    };
    let audio_first = audio.as_ref().and_then(|a| a.first_write_at());
    let audio_offset = video_t0.zip(audio_first).and_then(|(v, a)| {
        let d = if a >= v {
            (a - v).as_secs_f64()
        } else {
            -((v - a).as_secs_f64())
        };
        (d.abs() >= 0.03).then_some(d)
    });
    util::trace(&format!(
        "[finish] t0={video_t0:?} audio_first={audio_first:?} offset={audio_offset:?}"
    ));

    // 先把音軌收乾淨（會補完 WAV header）。音訊出任何事都不影響影片。
    let mut notes: Vec<String> = Vec::new();
    let wav_path = audio.as_ref().map(|a| a.path.clone());
    if let Some(mut a) = audio {
        notes.extend(a.notes.iter().cloned());
        a.stop();
    }

    // 先記下實際用的編碼與錄下來的尺寸，才知道有沒有發生「要求 HEVC 卻降級」、
    // 以及要不要在收尾時縮到 1080/720（stop 會把 StartedRecording 吃掉）
    let (downgrade_note, actual_height) = match rec {
        crate::ActiveRec::Full(r) => {
            let used = r.codec_used.lock().clone();
            let requested = r.hevc_requested;
            let h = r.size.lock().1;
            recorder::stop(r)?;
            (
                (requested && used != "hevc")
                    .then(|| "系統缺少 HEVC 編碼器，已改用 H.264".to_string()),
                h,
            )
        }
        crate::ActiveRec::Area(r) => {
            let note = r
                .hevc_downgraded()
                .then(|| "找不到可用的 HEVC 編碼器，已改用 H.264".to_string());
            let h = r.region.h as u32;
            r.stop()?;
            (note, h)
        }
        crate::ActiveRec::Window(r) => {
            let used = r.codec_used.lock().clone();
            let requested = r.hevc_requested;
            let h = r.size.lock().1;
            recorder::stop(r)?;
            (
                (requested && used != "hevc")
                    .then(|| "系統缺少 HEVC 編碼器，已改用 H.264".to_string()),
                h,
            )
        }
    };
    if let Some(n) = downgrade_note {
        notes.push(n);
    }

    // 只有「真的比目標高」才縮，小視窗不放大
    let scale_h = downscale.filter(|h| actual_height > *h);
    if let Some(h) = scale_h {
        notes.push(format!("已縮放為 {h}p"));
    }
    util::trace(&format!(
        "[finish] raw={} recorded_h={actual_height} scale_to={scale_h:?} audio={}",
        raw_path.display(),
        wav_path.is_some()
    ));

    let has_audio = wav_path
        .as_ref()
        .map(|p| std::fs::metadata(p).map(|m| m.len() > 44).unwrap_or(false))
        .unwrap_or(false);

    let target_ext = match format.as_str() {
        "mov" => "mov",
        "mkv" => "mkv",
        "webm" => "webm",
        _ => "mp4",
    };

    // 沒有音訊、不需要縮放、格式又是 mp4 家族 → 原始檔就是成品
    if !has_audio && scale_h.is_none() && target_ext == "mp4" {
        return Ok((raw_path, join_notes(notes)));
    }

    let final_path = raw_path.with_extension(target_ext);
    let stem = raw_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "recording".into());
    // 先輸出到 .part 暫名，成功才換掉原始檔，失敗時至少影片還留著
    let tmp_out = raw_path.with_file_name(format!("{stem}.part.{target_ext}"));

    let is_webm = target_ext == "webm";
    let wants_faststart = target_ext == "mp4" || target_ext == "mov";
    let scale_expr = scale_h.map(|h| format!("scale=-2:{h}"));

    let mut args: Vec<&str> = vec!["-map", "0:v:0"];
    if has_audio {
        args.extend(["-map", "1:a:0"]);
    }
    if is_webm {
        // webm 只能走 VP9（/Opus），影像一定要重編碼
        if let Some(vf) = &scale_expr {
            args.extend(["-vf", vf.as_str()]);
        }
        args.extend([
            "-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "32", "-row-mt", "1", "-cpu-used", "4",
        ]);
        if has_audio {
            args.extend(["-c:a", "libopus", "-b:a", "128k"]);
        }
    } else if let Some(vf) = &scale_expr {
        // 要縮放就只能重編碼（MF 錄的是原生尺寸，這裡才是真正變小的地方）
        // veryfast + crf 20：1080p 輸出畫質夠、4K 降頻也不用等太久。
        // fps_mode vfr：時間軸是「每幀一個時間戳」，不要讓 ffmpeg 補成固定幀率。
        args.extend(["-vf", vf.as_str(), "-fps_mode", "vfr"]);
        args.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20"]);
        if has_audio {
            args.extend(["-c:a", "aac", "-b:a", "192k"]);
        }
        if wants_faststart {
            args.extend(["-movflags", "+faststart"]);
        }
    } else {
        // mp4/mp4hevc/mov/mkv：影像零重編碼，只換容器或加音軌
        args.extend(["-c:v", "copy", "-fps_mode", "vfr"]);
        if has_audio {
            args.extend(["-c:a", "aac", "-b:a", "192k"]);
        }
        if wants_faststart {
            args.extend(["-movflags", "+faststart"]);
        }
    }

    run_ffmpeg(&raw_path, wav_path.as_deref(), audio_offset, &tmp_out, &args)?;
    util::trace(&format!("[finish] ffmpeg -> {}", tmp_out.display()));

    let _ = std::fs::remove_file(&raw_path);
    if final_path != tmp_out {
        let _ = std::fs::remove_file(&final_path);
        std::fs::rename(&tmp_out, &final_path)
            .with_context(|| format!("把暫存檔改名成 {} 失敗", final_path.display()))?;
    }
    if let Some(w) = &wav_path {
        let _ = std::fs::remove_file(w);
    }

    Ok((final_path, join_notes(notes)))
}

fn join_notes(notes: Vec<String>) -> Option<String> {
    let s = notes
        .into_iter()
        .filter(|n| !n.trim().is_empty())
        .collect::<Vec<_>>()
        .join("；");
    (!s.is_empty()).then_some(s)
}

fn run_ffmpeg(
    input: &std::path::Path,
    audio: Option<&std::path::Path>,
    audio_offset: Option<f64>,
    output: &std::path::Path,
    args: &[&str],
) -> anyhow::Result<()> {
    let exe = ffmpeg::ensure()?;
    let mut cmd = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(input);
    if let Some(a) = audio {
        // 音軌起點對齊：正值 = 音訊往後推（音訊比影像晚開始）
        if let Some(off) = audio_offset {
            cmd.arg("-itsoffset").arg(format!("{off:.3}"));
        }
        cmd.arg("-i").arg(a);
    }
    let status = cmd
        .args(args)
        .arg(output)
        .status()
        .with_context(|| "呼叫 ffmpeg 失敗")?;
    if !status.success() {
        anyhow::bail!("ffmpeg 轉檔失敗（{status}）");
    }
    Ok(())
}
// ── 影片預覽（左側媒體卡：第一幀縮圖 + 中繼資料）─────────────────

/// 選檔後左側媒體卡要用的資訊。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoPreviewInfo {
    /// 抽好的縮圖（暫存 JPG 絕對路徑），前端用 convertFileSrc 轉 asset:// URL
    pub thumb_path: String,
    /// 例如 01:24 / 1:02:33
    pub duration_text: String,
    /// 例如 1920×1080
    pub resolution_text: String,
    /// 例如 14.2 MB
    pub file_size_text: String,
}

/// 縮圖快取檔名：同一支影片（路徑＋大小＋修改時間沒變）就重用，不重抽。
fn thumb_cache_path(video: &std::path::Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    video.to_string_lossy().hash(&mut hasher);
    if let Ok(meta) = std::fs::metadata(video) {
        meta.len().hash(&mut hasher);
        if let Ok(modified) = meta.modified() {
            if let Ok(d) = modified.duration_since(std::time::UNIX_EPOCH) {
                d.as_secs().hash(&mut hasher);
            }
        }
    }
    std::env::temp_dir().join(format!("agentgrid-thumb-{:016x}.jpg", hasher.finish()))
}

/// 用 ffmpeg 抽一張縮到 640 寬的 JPG；成功且檔案有內容才回 true。
fn extract_thumb(
    exe: &std::path::Path,
    video: &std::path::Path,
    out: &std::path::Path,
    ss: &str,
) -> bool {
    let mut cmd = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let status = cmd
        .args(["-hide_banner", "-loglevel", "error", "-ss", ss, "-i"])
        .arg(video)
        .args(["-frames:v", "1", "-vf", "scale=640:-2", "-q:v", "3", "-y"])
        .arg(out)
        .status();
    matches!(status, Ok(s) if s.success())
        && out
            .metadata()
            .map(|m| m.len() > 256)
            .unwrap_or(false)
}

fn fmt_duration_text(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn fmt_size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut idx = 0;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    let digits = if value >= 100.0 || idx == 0 { 0 } else { 1 };
    format!("{:.*} {}", digits, value, UNITS[idx])
}

fn preview_info_blocking(video_path: &str) -> Result<VideoPreviewInfo, String> {
    let video = PathBuf::from(video_path);
    if !video.is_file() {
        return Err("找不到影片檔".into());
    }
    let exe = ffmpeg::ensure().map_err(|e| e.to_string())?;
    let meta = decode::probe(&exe, &video).map_err(|e| format!("讀不到影片資訊：{e}"))?;

    let thumb = thumb_cache_path(&video);
    let cached = thumb
        .metadata()
        .map(|m| m.len() > 256)
        .unwrap_or(false);
    if !cached {
        // 0.1 秒處抓一幀；極短片抓不到就回頭從 0 秒再試
        if !extract_thumb(&exe, &video, &thumb, "0.100") {
            let _ = std::fs::remove_file(&thumb);
            if !extract_thumb(&exe, &video, &thumb, "0") {
                return Err("抓不到影片畫面（可能沒有影像軌）".into());
            }
        }
    }

    let size = std::fs::metadata(&video).map(|m| m.len()).unwrap_or(0);
    Ok(VideoPreviewInfo {
        thumb_path: thumb.to_string_lossy().to_string(),
        duration_text: fmt_duration_text(meta.duration),
        resolution_text: format!("{}×{}", meta.width, meta.height),
        file_size_text: fmt_size_text(size),
    })
}

/// 產生左側媒體卡的預覽資訊（抽幀與 probe 都是阻塞工作，丟到背景執行緒）。
#[tauri::command]
pub async fn get_video_preview_info(video_path: String) -> Result<VideoPreviewInfo, String> {
    tauri::async_runtime::spawn_blocking(move || preview_info_blocking(&video_path))
        .await
        .map_err(|e| format!("預覽產生失敗：{e}"))?
}