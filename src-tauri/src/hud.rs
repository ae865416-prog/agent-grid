//! 頂部錄影膠囊（HUD）：尺寸切換與「滑鼠離開就自動收合」。
//!
//! 膠囊展開時是完整控制列，滑鼠離開 2 秒就縮成一顆 48x6 的小藥丸；
//! 滑鼠回到頂部中央附近、或按 F8 切換暫停時會自動再展開。
//!
//! 這裡全程用「物理像素」計算：這台機器是 150% 縮放，混用邏輯座標會讓
//! 膠囊跑到螢幕右邊（tauri 在視窗剛建立時給的 scale_factor 不一定是實際 DPI）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tauri::{AppHandle, Manager};

pub const EXPANDED_W: f64 = 224.0;
pub const EXPANDED_H: f64 = 34.0;
pub const COLLAPSED_W: f64 = 48.0;
pub const COLLAPSED_H: f64 = 6.0;
/// 滑鼠離開後多久收合
pub const COLLAPSE_DELAY: Duration = Duration::from_millis(2000);
/// 距螢幕頂端（工作區）留的邊距（CSS px）
const TOP_GAP: f64 = 6.0;
/// 滑鼠熱區外擴，避免要對準那條 6px 細線
const HOVER_PAD: f64 = 10.0;

struct Hud {
    expanded: AtomicBool,
    last_hover: Mutex<Instant>,
    started: AtomicBool,
}

fn hud() -> &'static Hud {
    static HUD: OnceLock<Hud> = OnceLock::new();
    HUD.get_or_init(|| Hud {
        expanded: AtomicBool::new(true),
        last_hover: Mutex::new(Instant::now()),
        started: AtomicBool::new(false),
    })
}

pub fn is_expanded() -> bool {
    hud().expanded.load(Ordering::Relaxed)
}

/// 視窗實際 DPI 縮放（GetDpiForWindow 最可靠）。
#[cfg(windows)]
fn dpi_scale(win: &tauri::WebviewWindow) -> Option<f64> {
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    // tauri 用 windows 0.62，這裡用 0.101：HWND 是兩個 crate 各自的型別，轉一下。
    let raw = win.hwnd().ok()?;
    let hwnd = windows::Win32::Foundation::HWND(raw.0 as *mut core::ffi::c_void);
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        None
    } else {
        Some(dpi as f64 / 96.0)
    }
}

#[cfg(not(windows))]
fn dpi_scale(_win: &tauri::WebviewWindow) -> Option<f64> {
    None
}

/// 主螢幕工作區（物理像素）：(x, y, w, h)。
fn work_area(app: &AppHandle) -> (f64, f64, f64, f64) {
    if let Ok(Some(m)) = app.primary_monitor() {
        let wa = m.work_area();
        return (
            wa.position.x as f64,
            wa.position.y as f64,
            wa.size.width as f64,
            wa.size.height as f64,
        );
    }
    let (w, h) = crate::recorder::display_size();
    (0.0, 0.0, w as f64, h as f64)
}

/// 把膠囊擺到頂部中央（依目前 expanded 狀態決定尺寸）。
pub fn place(app: &AppHandle) {
    let Some(win) = app.get_webview_window("recbar") else {
        return;
    };
    let expanded = is_expanded();
    let (pad_w, pad_h) = if expanded {
        (EXPANDED_W, EXPANDED_H)
    } else {
        (COLLAPSED_W, COLLAPSED_H)
    };
    let (wx, wy, ww, _wh) = work_area(app);
    let s = dpi_scale(&win)
        .or_else(|| win.scale_factor().ok())
        .unwrap_or(1.0);
    let pw = (pad_w * s).round().max(1.0);
    let ph = (pad_h * s).round().max(1.0);
    let px = wx + ((ww - pw) / 2.0).max(0.0);
    let py = wy + (TOP_GAP * s).round();
    let _ = win.set_size(tauri::PhysicalSize::new(pw as u32, ph as u32));
    let _ = win.set_position(tauri::PhysicalPosition::new(px as i32, py as i32));
    std::thread::sleep(Duration::from_millis(20));
    if let (Ok(ap), Ok(asize)) = (win.outer_position(), win.outer_size()) {
        crate::util::trace(&format!(
            "[hud] actual pos={},{} size={}x{}",
            ap.x, ap.y, asize.width, asize.height
        ));
    }
    crate::util::trace(&format!(
        "[hud] place expanded={expanded} scale={s:.2} pos={px:.0},{py:.0} size={pw:.0}x{ph:.0} work={wx:.0},{wy:.0},{ww:.0}"
    ));
}

fn set_expanded(app: &AppHandle, expanded: bool) {
    let h = hud();
    if h.expanded.swap(expanded, Ordering::Relaxed) == expanded {
        return;
    }
    place(app);
    crate::util::trace(if expanded {
        "[hud] 展開"
    } else {
        "[hud] 收合"
    });
}

/// 強制展開並重新計時（按 F8 切換狀態時用，讓使用者看得到變化）。
pub fn nudge(app: &AppHandle) {
    if !hud().started.load(Ordering::Relaxed) {
        start(app.clone());
    }
    *hud().last_hover.lock() = Instant::now();
    set_expanded(app, true);
}

/// 新一輪錄影開始：回到展開狀態並重新計時。
pub fn reset(app: &AppHandle) {
    *hud().last_hover.lock() = Instant::now();
    hud().expanded.store(true, Ordering::Relaxed);
    place(app);
}

/// 滑鼠是否落在熱區內（全部用物理像素比較）。
#[cfg(windows)]
fn cursor_in_hot_zone(app: &AppHandle) -> Option<bool> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let win = app.get_webview_window("recbar")?;
    let s = dpi_scale(&win)
        .or_else(|| win.scale_factor().ok())
        .unwrap_or(1.0);

    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return None;
    }
    let (wx, wy, ww, _wh) = work_area(app);
    let zone_w = EXPANDED_W * s;
    let zone_h = (EXPANDED_H + TOP_GAP * 2.0) * s;
    let pad = HOVER_PAD * s;
    let zone_x = wx + (ww - zone_w) / 2.0 - pad;
    let zone_y = wy - pad;
    let inside = (pt.x as f64) >= zone_x
        && (pt.x as f64) <= zone_x + zone_w + pad * 2.0
        && (pt.y as f64) >= zone_y
        && (pt.y as f64) <= zone_y + zone_h + pad * 2.0;
    Some(inside)
}

#[cfg(not(windows))]
fn cursor_in_hot_zone(_app: &AppHandle) -> Option<bool> {
    None
}

/// 啟動背景巡檢（只會啟動一次）。膠囊不存在時什麼都不做。
pub fn start(app: AppHandle) {
    let h = hud();
    if h.started.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(120));
        if app.get_webview_window("recbar").is_none() {
            // 錄影結束視窗關掉，下次開起來仍預設展開
            hud().expanded.store(true, Ordering::Relaxed);
            continue;
        }
        let inside = match cursor_in_hot_zone(&app) {
            Some(v) => v,
            None => continue,
        };
        if inside {
            *hud().last_hover.lock() = Instant::now();
            set_expanded(&app, true);
        } else if is_expanded() && hud().last_hover.lock().elapsed() >= COLLAPSE_DELAY {
            set_expanded(&app, false);
        }
    });
}
