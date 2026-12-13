mod audio;
mod commands;
mod config;
mod engine;
mod ffmpeg_rec;
mod hide;
mod hotkey_hook;
mod hud;
mod recorder;
mod region_overlay;
mod tray;
mod util;

pub use util::VideoPicked;

use std::sync::{atomic::AtomicBool, Arc};
use std::time::Instant;

/// 音量條事件的全域出口：audio 模組沒有 AppHandle，統一從這裡發。
static AUDIO_APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

/// 把目前兩路音訊峰值（0~100）推給前端；每 40ms 最多一次。
pub fn emit_audio_levels(system: u8, mic: u8) {
    if let Some(app) = AUDIO_APP.get() {
        let _ = app.emit(
            "audio-levels",
            serde_json::json!({ "system": system, "mic": mic }),
        );
    }
}

use parking_lot::Mutex;
use tauri::{Emitter, Manager};
use util::trace;

/// 正在錄影的來源：全螢幕走 WGC，區域走 ffmpeg/gdigrab。
pub enum ActiveRec {
    Full(recorder::StartedRecording),
    Area(ffmpeg_rec::FfmpegRecorder),
    /// 鎖定單一應用程式視窗（WGC）
    Window(recorder::StartedRecording),
}

pub struct RecordingSession {
    pub rec: ActiveRec,
    pub raw_path: std::path::PathBuf,
    pub format: String,
    pub started_at: Instant,
    pub is_area: bool,
    /// 全螢幕／視窗是「原生尺寸編碼」，收尾時才縮到這個高度（None = 不縮）
    pub downscale: Option<u32>,
    /// 有勾選音訊才會有值；停止時要先收它，再跟影片合併
    pub audio: Option<audio::AudioMixer>,
}
/// ROI 框選視窗要用的上下文
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoiContext {
    pub frame_path: String,
    pub roi: [f64; 4],
    pub video: String,
}

pub struct AppState {
    pub app: tauri::AppHandle,
    pub config: Mutex<config::AppConfig>,
    pub current_video: Mutex<Option<String>>,
    pub last_output_dir: Mutex<Option<String>>,
    pub cancel: Arc<AtomicBool>,
    pub recorder: Mutex<Option<RecordingSession>>,
    pub roi_context: Mutex<Option<RoiContext>>,
    /// 錄影啟動流程中的防重入鎖（啟動要丟到背景執行緒，避免 IPC 執行緒碰 WinRT 死鎖）
    pub starting: AtomicBool,
    /// ROI 視窗開啟中的防重入鎖（同樣的理由：抽幀＋建視窗都在背景執行緒）
    pub roi_opening: AtomicBool,
    /// 熱鍵註冊結果（前端啟動時顯示「熱鍵沒生效」用）
    pub hotkey_state: Mutex<HotkeyState>,
}

/// 熱鍵註冊結果，給前端顯示「到底註冊成了沒」。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyState {
    pub ok: bool,
    /// 實際生效的停止熱鍵
    pub stop: String,
    /// 實際生效的開始熱鍵（撞鍵時可能是備援鍵，跟設定值不同）
    pub start: String,
    /// 實際生效的暫停熱鍵（空字串 = 沒註冊成功）
    pub pause: String,
    /// 給使用者看的一句話
    pub message: String,
}

impl Default for HotkeyState {
    fn default() -> Self {
        Self {
            ok: false,
            stop: String::new(),
            start: String::new(),
            pause: String::new(),
            message: "熱鍵尚未註冊".into(),
        }
    }
}

/// 決定視窗左上角：記住的位置若還在工作區內就沿用，否則置中。
/// `work` = [left, top, right, bottom]
fn decide_position(work: [i32; 4], w: i32, h: i32, saved: Option<[i32; 2]>) -> (i32, i32) {
    let [left, top, right, bottom] = work;
    let aw = right - left;
    let ah = bottom - top;
    let centered = (left + (aw - w) / 2, top + (ah - h) / 2);

    match saved {
        Some([sx, sy]) => {
            // 水平要有半個視窗在螢幕內、垂直至少露出 40px 才採用
            let visible = sx + w / 2 > left
                && sx + w / 2 < right
                && sy >= top - 8
                && sy + 40 < bottom;
            if visible {
                (sx, sy)
            } else {
                centered
            }
        }
        None => centered,
    }
}

fn fit_window(win: &tauri::WebviewWindow, saved: Option<[i32; 2]>) {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
        };

        let raw = match win.hwnd() {
            Ok(h) => h,
            Err(e) => {
                trace(&format!("[fit] hwnd err {e}"));
                return;
            }
        };
        let hwnd = HWND(raw.0);

        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            trace("[fit] GetWindowRect err");
            return;
        }
        let w = wr.right - wr.left;
        let mut h = wr.bottom - wr.top;

        // 用 Win32 的工作區（DPI aware 後即為真實物理像素，且已扣掉工作列）
        let mon = windows::Win32::Graphics::Gdi::MonitorFromWindow(
            hwnd,
            windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST,
        );
        let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO {
            cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
            ..Default::default()
        };
        if !windows::Win32::Graphics::Gdi::GetMonitorInfoW(mon, &mut mi).as_bool() {
            trace("[fit] GetMonitorInfoW err");
            return;
        }

        let wa = mi.rcWork;
        let aw = wa.right - wa.left;
        let ah = wa.bottom - wa.top;
        trace(&format!("[fit] work={aw}x{ah} at ({},{}) win={w}x{h}", wa.left, wa.top));

        if h > ah {
            h = ah;
        }

        // 有記住位置就沿用（只要還落在工作區內），否則置中
        let (x, y) = decide_position(
            [wa.left, wa.top, wa.right, wa.bottom],
            w,
            h,
            saved,
        );
        trace(&format!("[fit] saved={saved:?} -> ({x},{y})"));

        match SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) {
            Ok(()) => trace(&format!("[fit] set -> ({x},{y}) {w}x{h}")),
            Err(e) => trace(&format!("[fit] SetWindowPos err {e}")),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (win, saved);
    }
}

/// 記住視窗被拖到哪（拖曳中會連續觸發，用 900ms 節流寫檔）。
fn watch_window_position(win: &tauri::WebviewWindow, handle: tauri::AppHandle) {
    let last_write = Arc::new(Mutex::new(
        Instant::now() - std::time::Duration::from_secs(30),
    ));
    win.on_window_event(move |event| {
        if let tauri::WindowEvent::Moved(pos) = event {
            let state = handle.state::<AppState>();
            let mut cfg = state.config.lock();
            cfg.window_pos = Some([pos.x, pos.y]);

            let mut last = last_write.lock();
            if last.elapsed() > std::time::Duration::from_millis(900) {
                *last = Instant::now();
                let snapshot = cfg.clone();
                drop(last);
                drop(cfg);
                let _ = config::save(&snapshot);
            }
        }
    });
}

/// 把熱鍵定義轉成 global-shortcut 的 `Shortcut`。
fn build_shortcut(
    def: &config::HotkeyDef,
) -> Result<tauri_plugin_global_shortcut::Shortcut, String> {
    use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

    let code: Code = def
        .code
        .parse()
        .map_err(|_| format!("不支援的按鍵：{}", def.code))?;

    let mut mods = Modifiers::empty();
    if def.ctrl {
        mods |= Modifiers::CONTROL;
    }
    if def.alt {
        mods |= Modifiers::ALT;
    }
    if def.shift {
        mods |= Modifiers::SHIFT;
    }
    Ok(Shortcut::new(
        if mods.is_empty() { None } else { Some(mods) },
        code,
    ))
}

/// 停止熱鍵：錄影中就停；沒在錄影就只通知前端顯示提示，不要亂開東西。
fn on_stop_hotkey(
    app: &tauri::AppHandle,
    _sc: &tauri_plugin_global_shortcut::Shortcut,
    event: tauri_plugin_global_shortcut::ShortcutEvent,
) {
    use tauri_plugin_global_shortcut::ShortcutState;
    if event.state() != ShortcutState::Pressed {
        return;
    }
    // 低階鉤子也會收到同一顆鍵，這裡去重避免停止被執行兩次
    trace("[hotkey] 停止熱鍵觸發");
    if !hotkey_hook::allow(hotkey_hook::Action::Stop) {
        trace("[hotkey] 停止熱鍵去重，忽略");
        return;
    }
    let recording = app.state::<AppState>().recorder.lock().is_some();
    if recording {
        if let Err(e) = commands::stop_recording(app.clone()) {
            log::warn!("熱鍵停止錄影失敗：{e}");
        }
    } else {
        let _ = app.emit("hotkey-stop", ());
    }
}

/// 開始熱鍵：只在「沒在錄影」時開全螢幕錄影；已經在錄就完全不理它。
fn on_start_hotkey(
    app: &tauri::AppHandle,
    _sc: &tauri_plugin_global_shortcut::Shortcut,
    event: tauri_plugin_global_shortcut::ShortcutEvent,
) {
    use std::sync::atomic::Ordering;
    use tauri_plugin_global_shortcut::ShortcutState;
    if event.state() != ShortcutState::Pressed {
        return;
    }
    // 低階鉤子也會收到同一顆鍵，這裡去重
    trace("[hotkey] 開始熱鍵觸發");
    if !hotkey_hook::allow(hotkey_hook::Action::Start) {
        trace("[hotkey] 開始熱鍵去重，忽略");
        return;
    }

    let config_now = app.state::<AppState>().config.lock().clone();
    let (recording, starting) = {
        let st = app.state::<AppState>();
        let recording = st.recorder.lock().is_some();
        let starting = st.starting.load(Ordering::SeqCst);
        (recording, starting)
    };
    // 啟動流程本身也會擋，這裡先擋掉避免連點堆一堆執行緒
    if recording || starting {
        return;
    }

    // 依「目前選定的模式」啟動：全螢幕直接錄、區域跳框選、視窗跳選窗
    let mode = config_now.record_mode.clone();
    let handle = app.clone();
    std::thread::spawn(move || {
        let result = match mode.as_str() {
            "area" => commands::start_recording(handle.clone(), true, config_now),
            "window" => commands::pick_window_to_record(handle.clone()),
            _ => commands::start_recording(handle.clone(), false, config_now),
        };
        if let Err(e) = result {
            log::warn!("開始熱鍵啟動錄影失敗：{e}");
            trace(&format!("[hotkey] 開始失敗：{e}"));
        }
    });
}

/// 暫停熱鍵：正在錄影就切換暫停／繼續，沒在錄就完全不理它。
fn on_pause_hotkey(
    app: &tauri::AppHandle,
    _sc: &tauri_plugin_global_shortcut::Shortcut,
    event: tauri_plugin_global_shortcut::ShortcutEvent,
) {
    use tauri_plugin_global_shortcut::ShortcutState;
    if event.state() != ShortcutState::Pressed {
        return;
    }
    trace("[hotkey] 暫停熱鍵觸發");
    if !hotkey_hook::allow(hotkey_hook::Action::Pause) {
        trace("[hotkey] 暫停熱鍵去重，忽略");
        return;
    }
    if let Err(e) = commands::toggle_pause(app.clone()) {
        trace(&format!("[hotkey] 暫停切換失敗：{e}"));
    }
}

/// 重新註冊兩顆全域熱鍵（停止 / 開始錄影）。
/// 回傳**實際生效**的設定（撞鍵或註冊失敗時會自動換候選鍵）。
pub fn apply_hotkeys(
    app: &tauri::AppHandle,
    stop: &config::HotkeyDef,
    start: &config::HotkeyDef,
    pause: &config::HotkeyDef,
) -> Result<(config::HotkeyDef, config::HotkeyDef, config::HotkeyDef), String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;

    let gs = app.global_shortcut();
    // unregister_all 會一次清掉兩顆，所以兩顆必須在同一個地方一起重註冊
    gs.unregister_all().map_err(|e| e.to_string())?;

    let stop_shortcut = build_shortcut(stop)?;
    trace(&format!("[hotkey] 註冊停止熱鍵 = {}", stop.label()));
    gs.on_shortcut(stop_shortcut, on_stop_hotkey).map_err(|e| {
        trace(&format!("[hotkey] 停止熱鍵失敗 = {}", stop.label()));
        format!("停止熱鍵註冊失敗（可能被其他程式占用，或同時開了兩份本程式）：{e}")
    })?;
    trace(&format!("[hotkey] 停止熱鍵 OK = {}", stop.label()));

    // 開始熱鍵候選：使用者設定 → 預設 F10 → 其他安全牌
    let mut candidates: Vec<config::HotkeyDef> = vec![start.clone(), config::HotkeyDef::start_default()];
    for code in ["F11", "F12", "F7", "F6"] {
        candidates.push(config::HotkeyDef {
            code: code.into(),
            ..config::HotkeyDef::start_default()
        });
    }

    let mut applied_start: Option<config::HotkeyDef> = None;
    let mut last_err = String::new();
    for cand in candidates {
        // 跟停止熱鍵同一顆 = 一定註冊失敗，直接跳過
        if cand == *stop {
            continue;
        }
        let shortcut = match build_shortcut(&cand) {
            Ok(s) => s,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        match gs.on_shortcut(shortcut, on_start_hotkey) {
            Ok(_) => {
                if cand != *start {
                    trace(&format!(
                        "[hotkey] 開始熱鍵 {} 註冊不了，改用 {}",
                        start.label(),
                        cand.label()
                    ));
                }
                trace(&format!("[hotkey] 開始熱鍵 OK = {}", cand.label()));
                applied_start = Some(cand);
                break;
            }
            Err(e) => {
                trace(&format!("[hotkey] 開始熱鍵失敗 = {}（{e}）", cand.label()));
                last_err = e.to_string();
            }
        }
    }

    let applied_start = applied_start.ok_or_else(|| {
        format!("開始熱鍵註冊失敗（可能被其他程式占用，或同時開了兩份本程式）：{last_err}")
    })?;

    // 暫停熱鍵：註冊失敗不致命（錄影照樣能用），只是沒有暫停快捷
    let mut pause_candidates: Vec<config::HotkeyDef> =
        vec![pause.clone(), config::HotkeyDef::pause_default()];
    for code in ["F7", "F6", "F12", "F5"] {
        pause_candidates.push(config::HotkeyDef {
            code: code.into(),
            ..config::HotkeyDef::pause_default()
        });
    }
    let mut applied_pause = config::HotkeyDef {
        code: String::new(),
        ctrl: false,
        alt: false,
        shift: false,
    };
    for cand in pause_candidates {
        if cand.code.trim().is_empty() || cand == *stop || cand == applied_start {
            continue;
        }
        let shortcut = match build_shortcut(&cand) {
            Ok(s) => s,
            Err(_) => continue,
        };
        if gs.on_shortcut(shortcut, on_pause_hotkey).is_ok() {
            trace(&format!("[hotkey] 暫停熱鍵 OK = {}", cand.label()));
            applied_pause = cand;
            break;
        }
        trace(&format!("[hotkey] 暫停熱鍵失敗 = {}", cand.label()));
    }
    if applied_pause.code.is_empty() {
        trace("[hotkey] 暫停熱鍵一顆都沒註冊成功");
    }

    hotkey_hook::update(&applied_start, stop, &applied_pause);
    Ok((stop.clone(), applied_start, applied_pause))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // 必須在任何視窗建立前宣告 Per-Monitor V2，
    // 否則 150% 縮放下整個視窗會被系統當成 96dpi 放大，座標系也會錯（3840x2160）。
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        let ok = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        trace(&format!("[dpi] set context ok={}", ok.is_ok()));
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            commands::get_config,
            commands::get_hotkey_state,
            commands::save_config,
            commands::pick_video,
            commands::get_video_preview_info,
            commands::pick_output_dir,
            commands::pick_record_dir,
            commands::open_output_dir,
            commands::cancel_convert,
            commands::pick_roi,
            commands::start_convert,
            commands::start_recording,
            commands::start_window_recording,
            commands::pick_window_to_record,
            commands::list_capture_windows,
            commands::stop_recording,
            commands::cancel_region,
            commands::get_roi_context,
            commands::apply_roi,
            commands::cancel_roi,
            commands::set_hotkey,
            commands::set_start_hotkey,
            commands::set_pause_hotkey,
            commands::toggle_pause,
            commands::set_recbar_mode,
            commands::set_audio_monitor,
            commands::get_record_mode,
            commands::set_record_mode,
            commands::reset_config,
        ])
        .setup(|app| {
            let cfg = config::load();
            let saved_pos = cfg.window_pos;
            let hotkey = cfg.hotkey.clone();
            let start_hotkey = cfg.start_hotkey.clone();
            let pause_hotkey = cfg.pause_hotkey.clone();

            app.manage(AppState {
                app: app.handle().clone(),
                config: Mutex::new(cfg),
                current_video: Mutex::new(None),
                last_output_dir: Mutex::new(None),
                cancel: Arc::new(AtomicBool::new(false)),
                recorder: Mutex::new(None),
                roi_context: Mutex::new(None),
                starting: AtomicBool::new(false),
                roi_opening: AtomicBool::new(false),
                hotkey_state: Mutex::new(HotkeyState::default()),
            });

            if let Some(win) = app.get_webview_window("main") {
                // 等視窗掛上螢幕後再定位（Win32 呼叫本身跨執行緒安全）。
                let w = win.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(600));
                    trace("[fit] thread start");
                    fit_window(&w, saved_pos);
                });
                watch_window_position(&win, app.handle().clone());
            }

            let _ = AUDIO_APP.set(app.handle().clone());

            // 通知區域圖示：待機 / 錄影 / 暫停三態，tooltip 順便顯示累計時間。
            if let Err(e) = tray::setup(app.handle()) {
                trace(&format!("[tray] 建立失敗：{e}"));
            }
            {
                // 每秒重畫一次 tray（只有真的有變化時才換圖，成本可忽略）。
                let handle = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    tray::refresh(&handle);
                });
            }

            // 低階鉤子先裝、先套設定值：就算等一下 RegisterHotKey 兩顆都註冊不了，
            // 全螢幕獨占遊戲那條路還是能按（這就是 8.2 的實質解法）。
            hotkey_hook::install(app.handle().clone());
            hotkey_hook::update(&start_hotkey, &hotkey, &pause_hotkey);

            // 熱鍵註冊結果一定要讓使用者看得到：註冊失敗時 RegisterHotKey 只是靜靜
            // 回 Err，前端沒有提示的話，使用者只會覺得「熱鍵壞了」。
            let hk = {
                let first = apply_hotkeys(app.handle(), &hotkey, &start_hotkey, &pause_hotkey);
                match first {
                    Ok((s, st, p)) => HotkeyState {
                        ok: true,
                        stop: s.label(),
                        start: st.label(),
                        pause: p.label(),
                        message: if p.code.is_empty() {
                            format!("熱鍵：{} 開始 / {} 停止（暫停鍵沒註冊成功）", st.label(), s.label())
                        } else {
                            format!(
                                "熱鍵：{} 開始 / {} 停止 / {} 暫停",
                                st.label(),
                                s.label(),
                                p.label()
                            )
                        },
                    },
                    Err(e) => {
                        log::warn!(
                            "熱鍵註冊失敗（{} / {}），改用預設 F9 + F10：{e}",
                            hotkey.label(),
                            start_hotkey.label()
                        );
                        match apply_hotkeys(
                            app.handle(),
                            &config::HotkeyDef::default(),
                            &config::HotkeyDef::start_default(),
                            &config::HotkeyDef::pause_default(),
                        ) {
                            Ok((s, st, p)) => HotkeyState {
                                ok: false,
                                stop: s.label(),
                                start: st.label(),
                                pause: p.label(),
                                message: format!(
                                    "設定的熱鍵被占用，暫時改用 {} 開始 / {} 停止",
                                    st.label(),
                                    s.label()
                                ),
                            },
                            Err(e2) => {
                                log::warn!("連預設熱鍵都註冊不了：{e2}");
                                HotkeyState {
                                    ok: false,
                                    stop: String::new(),
                                    start: String::new(),
                                    pause: String::new(),
                                    message: format!("熱鍵註冊失敗：{e2}"),
                                }
                            }
                        }
                    }
                }
            };
            trace(&format!(
                "[hotkey] 啟動結果 ok={} stop={} start={} pause={} ({})",
                hk.ok, hk.stop, hk.start, hk.pause, hk.message
            ));
            *app.state::<AppState>().hotkey_state.lock() = hk.clone();
            let _ = app.emit("hotkey-state", hk);

            // 開發期驗證用：帶環境變數啟動可直接開框選遮罩
            #[cfg(debug_assertions)]
            {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1800));
                    if std::env::var("AGENTGRID_TEST_OVERLAY").is_ok() {
                        let _ = region_overlay::show(handle.clone());
                    }
                    if std::env::var("AGENTGRID_TEST_WINPICKER").is_ok() {
                        let _ = commands::pick_window_to_record(handle.clone());
                    }
                    if std::env::var("AGENTGRID_TEST_RECBAR").is_ok() {
                        let _ = commands::show_recbar(&handle);
                    }
                    // 開發驗證用：自動開始錄影，幾秒後停止（驗錄影中的音量條）
                    if std::env::var("AGENTGRID_TEST_RECORD").is_ok() {
                        let h = handle.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(2500));
                            let cfg = h.state::<AppState>().config.lock().clone();
                            trace("[test] 自動開始錄影");
                            let _ = commands::start_recording(h.clone(), false, cfg);
                            std::thread::sleep(std::time::Duration::from_millis(9000));
                            trace("[test] 自動停止錄影");
                            let _ = commands::stop_recording(h.clone());
                        });
                    }
                    // 開發驗證用：直接餵一支影片給前端（走跟「錄影完成」同一條事件）
                    if let Ok(vp) = std::env::var("AGENTGRID_TEST_VIDEO") {
                        let h = handle.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(1500));
                            let _ = h.emit(
                                "recording-done",
                                serde_json::json!({
                                    "ok": true,
                                    "videoPath": vp,
                                    "message": "測試載入",
                                }),
                            );
                        });
                    }
                    // 自動錄影 N 秒後停止（驗證錄影 / 音訊 / 格式轉換用）
                    if let Ok(secs) = std::env::var("AGENTGRID_TEST_RECORD") {
                        let h = handle.clone();
                        let secs: u64 = secs.parse().unwrap_or(3);
                        std::thread::spawn(move || {
                            let config = h.state::<AppState>().config.lock().clone();
                            if let Err(e) = commands::start_recording(h.clone(), false, config) {
                                trace(&format!("[test] start_recording err {e}"));
                                return;
                            }
                            // 暫停驗證：REC_PAUSE_MS 指定「錄幾秒後暫停」，再過 N 秒自動繼續
                            if let Ok(pause_after) = std::env::var("AGENTGRID_TEST_PAUSE_AT") {
                                let at: u64 = pause_after.parse().unwrap_or(1);
                                let hold: u64 = std::env::var("AGENTGRID_TEST_PAUSE_HOLD")
                                    .ok()
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or(2);
                                std::thread::sleep(std::time::Duration::from_secs(at));
                                trace("[test] 暫停");
                                let _ = commands::toggle_pause(h.clone());
                                std::thread::sleep(std::time::Duration::from_secs(hold));
                                trace("[test] 繼續");
                                let _ = commands::toggle_pause(h.clone());
                                std::thread::sleep(std::time::Duration::from_secs(
                                    secs.saturating_sub(at).saturating_sub(hold),
                                ));
                            } else {
                                std::thread::sleep(std::time::Duration::from_secs(secs));
                            }
                            if let Err(e) = commands::stop_recording(h) {
                                trace(&format!("[test] stop_recording err {e}"));
                            }
                        });
                    }
                    // 自動「視窗」錄影 N 秒（跳過選視窗遮罩，直接指定 hwnd）
                    if let Ok(hwnd_s) = std::env::var("AGENTGRID_TEST_WINDOW_REC") {
                        let h = handle.clone();
                        let hwnd_s = hwnd_s.clone();
                        let secs: u64 = std::env::var("AGENTGRID_TEST_WIN_SECS")
                            .ok()
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(3);
                        std::thread::spawn(move || {
                            let hwnd: i64 = match hwnd_s.parse() {
                                Ok(v) => v,
                                Err(_) => {
                                    trace("[test] window rec: 壞掉的 hwnd");
                                    return;
                                }
                            };
                            if let Err(e) = commands::start_window_recording(h.clone(), hwnd) {
                                trace(&format!("[test] window start err {e}"));
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_secs(secs));
                            if let Err(e) = commands::stop_recording(h) {
                                trace(&format!("[test] window stop err {e}"));
                            }
                        });
                    }
                    // 自動「區域」錄影 N 秒（跳過拉框遮罩，驗證 gdigrab + 音訊合併）
                    if let Ok(secs) = std::env::var("AGENTGRID_TEST_RECORD_AREA") {
                        let h = handle.clone();
                        let secs: u64 = secs.parse().unwrap_or(3);
                        std::thread::spawn(move || {
                            if let Err(e) = commands::start_area_recording(h.clone(), (200, 200, 640, 480)) {
                                trace(&format!("[test] area start err {e}"));
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_secs(secs));
                            if let Err(e) = commands::stop_recording(h) {
                                trace(&format!("[test] area stop err {e}"));
                            }
                        });
                    }
                    // 模擬使用者回報的重現步驟：先跑一次完整轉檔，完成後立刻點「框選範圍」。
                    // 這是原本必死的時機窗（轉檔剛結束、主執行緒正在收 UI 事件）。
                    if let Ok(vp) = std::env::var("AGENTGRID_TEST_CONVERT_THEN_ROI") {
                        use tauri::Listener;
                        let h_listen = handle.clone();
                        let vp_listen = vp.clone();
                        let _ = handle.listen("convert-done", move |_| {
                            let h = h_listen.clone();
                            let vp = vp_listen.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(120));
                                trace("[test] convert-done -> pick_roi");
                                if let Err(e) = commands::pick_roi(h, vp) {
                                    trace(&format!("[test] pick_roi err {e}"));
                                }
                            });
                        });
                        let cfg = handle.state::<AppState>().config.lock().clone();
                        let _ = commands::start_convert(handle.clone(), vp, cfg);
                    }
                    if let Ok(vp) = std::env::var("AGENTGRID_TEST_ROI") {
                        let _ = commands::pick_roi(handle.clone(), vp.clone());

                        // 視窗已經開著時再點一次「框選範圍」：
                        // 不能走 close→build（同 label 立刻重建會失敗、又是白窗）
                        if std::env::var("AGENTGRID_TEST_ROI_REOPEN").is_ok() {
                            let h2 = handle.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(2500));
                                trace("[test] reopen pick_roi");
                                if let Err(e) = commands::pick_roi(h2, vp) {
                                    trace(&format!("[test] reopen err {e}"));
                                }
                            });
                        }
                    }
                    if std::env::var("AGENTGRID_TEST_ROI_APPLY").is_ok() {
                        // 抽幀與建視窗都在背景執行緒了，這裡先等視窗真的出現再觸發套用
                        for _ in 0..60 {
                            if handle.get_webview_window("roi").is_some() {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1800));
                        if let Some(w) = handle.get_webview_window("roi") {
                            let _ = w.eval("window.__testApply && window.__testApply()");
                            trace("[test] roi apply eval sent");
                        }
                    }
                    // P0 驗證：自動叫一次目錄 / 選檔對話框，確認整窗不會被鎖死
                    // 用法：AGENTGRID_TEST_PICKDIR=output|record|video
                    if let Ok(which) = std::env::var("AGENTGRID_TEST_PICKDIR") {
                        let h = handle.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(1200));
                            trace(&format!("[test] pickdir start `{which}`"));
                            let res: Result<Option<String>, String> = if which == "record" {
                                let st = h.state::<AppState>();
                                tauri::async_runtime::block_on(commands::pick_record_dir(
                                    h.clone(),
                                    st,
                                ))
                            } else if which == "video" {
                                let st = h.state::<AppState>();
                                tauri::async_runtime::block_on(commands::pick_video(h.clone(), st))
                                    .map(|v| v.map(|x| x.path))
                            } else {
                                let st = h.state::<AppState>();
                                tauri::async_runtime::block_on(commands::pick_output_dir(
                                    h.clone(),
                                    st,
                                ))
                            };
                            trace(&format!("[test] pickdir done -> {res:?}"));
                        });
                    }
                });
            }
            let _ = app
                .app_handle()
                .emit("app-ready", serde_json::json!({ "version": env!("CARGO_PKG_VERSION") }));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("AgentGrid 啟動失敗");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_position_is_reused_when_visible() {
        let work = [0, 0, 3840, 2100];
        assert_eq!(
            decide_position(work, 1192, 1346, Some([100, 100])),
            (100, 100)
        );
    }

    #[test]
    fn offscreen_position_falls_back_to_center() {
        let work = [0, 0, 3840, 2100];
        let (x, y) = decide_position(work, 1192, 1346, Some([9999, 100]));
        assert_eq!((x, y), ((3840 - 1192) / 2, (2100 - 1346) / 2));
    }

    #[test]
    fn none_means_center() {
        let work = [0, 0, 1920, 1080];
        assert_eq!(decide_position(work, 800, 600, None), (560, 240));
    }

    /// P0 回歸守門：起始資料夾取值必須只碰一次鎖，優先序也要對。
    ///
    /// 舊寫法 `lock().output_dir.clone().or_else(|| lock().last_dir.clone())` 會在同一行
    /// 對 parking_lot::Mutex 再 lock 一次，同執行緒直接死鎖，整窗凍住。
    #[test]
    fn dialog_start_dir_prefers_configured_then_last() {
        let out = Some("D:\\out".to_string());
        let last = Some("D:\\videos".to_string());
        assert_eq!(
            commands::dialog_start_dir(&out, &last),
            Some("D:\\out".to_string())
        );
        assert_eq!(
            commands::dialog_start_dir(&None, &last),
            Some("D:\\videos".to_string())
        );
        assert_eq!(commands::dialog_start_dir(&None, &None), None);
    }

    /// 前端捕捉的是 KeyboardEvent.code，名稱必須能被 global-hotkey 的 Code 解析。
    #[test]
    fn frontend_codes_parse_as_hotkey_codes() {
        use tauri_plugin_global_shortcut::Code;
        for code in [
            "F9", "F10", "F11", "F12", "F1", "KeyR", "Digit1", "Numpad5", "PrintScreen", "Home",
            "End", "PageUp", "PageDown", "Insert", "Delete", "Space", "Tab", "ArrowUp",
        ] {
            assert!(
                code.parse::<Code>().is_ok(),
                "KeyboardEvent.code `{code}` 無法解析成熱鍵"
            );
        }
    }
}
