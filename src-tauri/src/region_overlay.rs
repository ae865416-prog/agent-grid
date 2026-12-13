//! 原生 Win32 框選遮罩（取代原本的 Tauri WebView 版本）。
//!
//! 為什麼不用 WebView 視窗：
//! 實測 Tauri 的透明 WebView2 視窗（`WS_EX_NOREDIRECTIONBITMAP` + DirectComposition）
//! 一覆蓋上去，底下 Chromium 的硬體加速影片層就會整個消失變黑（YouTube 直接黑畫面）。
//! 純 GDI 的 layered 視窗（`SetLayeredWindowAttributes` + `LWA_ALPHA`）不會——
//! 影片照常播放，只有一層極淡的暗幕。Windows 內建的剪取工具也是同樣的做法。
//!
//! 行為：
//! - 全螢幕、無邊框、topmost、半透明暗幕 + 十字準星（跟隨游標）
//! - 左鍵拖曳框選，放開且範圍 >= 32x32 就開始錄影
//! - `Esc` 或滑鼠右鍵取消，不啟動錄影、還原主視窗

use std::sync::atomic::{AtomicIsize, AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateRectRgn, CreateSolidBrush, DeleteObject, DrawTextW,
    EndPaint, FillRect, InvalidateRect, LineTo, MoveToEx, SelectObject, SetBkMode,
    SetTextColor, UpdateWindow, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_SINGLELINE, DT_VCENTER, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_BOLD,
    PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor, GetClassNameW,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindow, GetWindowRect,
    GetWindowTextW,
    GetWindowThreadProcessId, GetSystemMetrics, IsIconic, IsWindowVisible, LoadCursorW,
    PostMessageW, PostQuitMessage, RegisterClassW, SetCursor, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow, TranslateMessage,
    WindowFromPoint,
    CS_HREDRAW, CS_VREDRAW, GA_ROOT, GW_HWNDNEXT, IDC_CROSS, IDC_HAND, LWA_ALPHA, MSG, SW_SHOW,
    SM_CXSCREEN,
    WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

use crate::util::trace;

/// 目前開著的遮罩視窗（0 = 沒有）。避免連點開出兩個。
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);

/// 遮罩用途：框選區域 / 懸停選視窗
const MODE_REGION: u8 = 0;
const MODE_WINDOW: u8 = 1;
static MODE: AtomicU8 = AtomicU8::new(MODE_REGION);

/// 遮罩暗幕的不透明度（0~255）：約 0.28，夠辨識又不擋畫面。
const OVERLAY_ALPHA: u8 = 72;
/// 選視窗模式的不透明度：約 0.05，只留一層幾乎看不見的互動層。
const PICKER_ALPHA: u8 = 12;
/// 選取範圍小於這個就當誤觸。
const MIN_SIDE: i32 = 32;
/// 視窗錄影低於這個尺寸就當作小工具／提示條，不給選。
const MIN_WINDOW_SIDE: i32 = 64;
/// 關閉遮罩後等 Chromium 恢復硬體加速渲染再開始錄影。
const RESUME_DELAY: Duration = Duration::from_millis(700);

const CLASS_NAME: windows::core::PCWSTR = w!("AgentGridRegionOverlay");
/// 提示文字用的小視窗（不透明，才不會被主遮罩的 alpha 一起淡掉）
const TIP_CLASS: windows::core::PCWSTR = w!("AgentGridRegionTip");
const TIP_W: i32 = 880;
const TIP_H: i32 = 72;

/// 提示視窗 handle
static TIP_HWND: AtomicIsize = AtomicIsize::new(0);

/// 選取框 handle：紅色框線畫在「自己的不透明視窗」上，
/// 這樣紅框是實色、不會被主遮罩的 0.28 alpha 一起淡掉。
const FRAME_CLASS: windows::core::PCWSTR = w!("AgentGridRegionFrame");
const FRAME_THICK: i32 = 4;
static FRAME_HWND: AtomicIsize = AtomicIsize::new(0);

/// 尺寸標籤（紅底白字、不透明的小視窗）
const LABEL_CLASS: windows::core::PCWSTR = w!("AgentGridRegionLabel");
/// 框選模式：只顯示「寬 × 高」
const LABEL_W: i32 = 190;
const LABEL_H: i32 = 42;
/// 選視窗模式：兩行（視窗標題 + 寬 × 高），要寬一點
const LABEL_W_WIDE: i32 = 560;
const LABEL_H_WIDE: i32 = 84;
static LABEL_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Default, Clone)]
struct LabelText {
    title: String,
    size: String,
}

static LABEL_TEXT: Mutex<LabelText> = Mutex::new(LabelText {
    title: String::new(),
    size: String::new(),
});

/// 提示文字（依模式切換）
static TIP_TEXT: Mutex<String> = Mutex::new(String::new());

#[derive(Default)]
struct HoverTarget {
    hwnd: isize,
    title: String,
    /// 這個視窗能不能錄（false = 亮框但不給點）
    valid: bool,
}

#[derive(Default)]
struct Overlay {
    dragging: bool,
    sx: i32,
    sy: i32,
    cx: i32,
    cy: i32,
    /// 拖曳完成後要錄的區域（物理像素）
    picked: Option<(i32, i32, i32, i32)>,
    mouse: POINT,
    /// 選視窗模式：滑鼠目前吸附到的視窗
    hover: Option<HoverTarget>,
    /// 上次畫出來的框，用來避免每 16ms 都 SetWindowPos
    drawn: (isize, i32, i32, i32, i32),
    /// 滑鼠左鍵是否已放開過一次（避免點按鈕的那一下直接觸發錄影）
    armed: bool,
    /// 選視窗模式：點到的目標
    picked_hwnd: Option<isize>,
}

static STATE: Mutex<Option<Overlay>> = Mutex::new(None);

/// 開框選遮罩（拖曳框選區域錄影）。
pub fn show(app: AppHandle) -> Result<(), String> {
    spawn(app, MODE_REGION)
}

/// 開選視窗遮罩（滑鼠懸停吸附、點一下鎖定該視窗錄影）。
pub fn show_window_picker(app: AppHandle) -> Result<(), String> {
    spawn(app, MODE_WINDOW)
}

fn spawn(app: AppHandle, mode: u8) -> Result<(), String> {
    // 已經開著就拉到前景，不要重複建
    let existing = OVERLAY_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        unsafe {
            let _ = SetForegroundWindow(HWND(existing as *mut _));
        }
        return Ok(());
    }

    std::thread::spawn(move || match run_overlay(mode) {
        None => {
            trace("[overlay] cancelled");
            restore_main(&app, "已取消");
        }
        Some(Outcome::Region(x, y, w, h)) => {
            trace(&format!("[region] picked {w}x{h} at {x},{y}"));
            // 遮罩消失後給 Chromium 一點時間把影片層接回去，不然錄到的前幾格會是黑的
            std::thread::sleep(RESUME_DELAY);
            if let Err(e) = crate::commands::start_area_recording(app.clone(), (x, y, w, h)) {
                trace(&format!("[area] failed: {e}"));
                restore_main(&app, &e);
            }
        }
        Some(Outcome::Window(hwnd, title)) => {
            trace(&format!("[window] picked hwnd={hwnd} 《{title}》"));
            std::thread::sleep(RESUME_DELAY);
            if let Err(e) = crate::commands::start_window_recording(app.clone(), hwnd) {
                trace(&format!("[window] failed: {e}"));
                restore_main(&app, &e);
            }
        }
    });

    Ok(())
}

/// 遮罩結束時帶出來的結果。
enum Outcome {
    /// 框選的區域 (x, y, w, h)
    Region(i32, i32, i32, i32),
    /// 選中的視窗 (hwnd, 標題)
    Window(i64, String),
}

/// 從外部關閉遮罩（例如主視窗按取消）。
pub fn close() {
    let h = OVERLAY_HWND.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

fn restore_main(app: &AppHandle, message: &str) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    let _ = app.emit(
        "recording-state",
        serde_json::json!({ "recording": false, "message": message }),
    );
}

/// 建立視窗、跑 message loop；回傳選到的結果（取消則 None）。
fn run_overlay(mode: u8) -> Option<Outcome> {
    unsafe {
        let hinstance = GetModuleHandleW(None).ok()?;

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // 重複註冊會失敗，但那是「已經註冊過」，忽略即可
        RegisterClassW(&wc);

        let tip_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tip_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: TIP_CLASS,
            ..Default::default()
        };
        RegisterClassW(&tip_wc);

        let frame_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(frame_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: FRAME_CLASS,
            ..Default::default()
        };
        RegisterClassW(&frame_wc);

        let label_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(label_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: LABEL_CLASS,
            ..Default::default()
        };
        RegisterClassW(&label_wc);

        let (sw, sh) = crate::recorder::display_size();
        let (sw, sh) = (sw as i32, sh as i32);

        MODE.store(mode, Ordering::SeqCst);
        *TIP_TEXT.lock() = if mode == MODE_WINDOW {
            "點選視窗開始錄影　·　Esc / 右鍵 取消".to_string()
        } else {
            "拖曳滑鼠框選要錄製的區域　·　Esc / 右鍵 取消".to_string()
        };
        *STATE.lock() = Some(Overlay::default());

        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS_NAME,
            w!("框選錄影區域"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            sw,
            sh,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                trace(&format!("[region] CreateWindowExW failed: {e}"));
                return None;
            }
        };
        trace(&format!("[overlay] hwnd={:?} {sw}x{sh} mode={mode}", hwnd));

        // 半透明：整窗 alpha，底下的桌面與影片會直接透出來（實測 Chromium 影片不會黑）
        let alpha = if mode == MODE_WINDOW { PICKER_ALPHA } else { OVERLAY_ALPHA };
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);
        force_foreground(hwnd);

        // 提示文字獨立成不透明小視窗：主遮罩是整窗 alpha，字畫在上面會一起被淡掉，
        // 而且準星每 16ms 重繪時文字會跟著閃
        if let Ok(tip) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            TIP_CLASS,
            w!(""),
            WS_POPUP | WS_VISIBLE,
            sw / 2 - TIP_W / 2,
            46,
            TIP_W,
            TIP_H,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) {
            let _ = ShowWindow(tip, SW_SHOW);
            // 光靠 CreateWindowExW 的 WS_EX_TOPMOST 只是「建立當下」的 z 序，
            // 之後有視窗被 activate 就可能被蓋掉；顯式再提一次才穩。
            let _ = SetWindowPos(
                tip,
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                sw / 2 - TIP_W / 2,
                46,
                TIP_W,
                TIP_H,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW,
            );
            let _ = UpdateWindow(tip);
            TIP_HWND.store(tip.0 as isize, Ordering::SeqCst);
        }

        // 紅色選取框：獨立的不透明視窗 + 空心 RGN，只有 3px 邊框屬於視窗，
        // 內部完全不擋畫面，紅線是實色
        if let Ok(frame) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            FRAME_CLASS,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) {
            FRAME_HWND.store(frame.0 as isize, Ordering::SeqCst);
        }

        if let Ok(label) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            LABEL_CLASS,
            w!(""),
            WS_POPUP,
            0,
            0,
            if mode == MODE_WINDOW { LABEL_W_WIDE } else { LABEL_W },
            if mode == MODE_WINDOW { LABEL_H_WIDE } else { LABEL_H },
            None,
            None,
            Some(hinstance.into()),
            None,
        ) {
            LABEL_HWND.store(label.0 as isize, Ordering::SeqCst);
        }

        // 用來更新準星／吸附的紅框
        let _ = SetTimer(Some(hwnd), 1, 16, None);

        OVERLAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = UpdateWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let picked = STATE.lock().take().and_then(|s| {
            if mode == MODE_WINDOW {
                let hwnd = s.picked_hwnd?;
                let title = s.hover.map(|h| h.title).unwrap_or_default();
                Some(Outcome::Window(hwnd as i64, title))
            } else {
                let (x, y, w, h) = s.picked?;
                Some(Outcome::Region(x, y, w, h))
            }
        });
        for h in [
            TIP_HWND.swap(0, Ordering::SeqCst),
            FRAME_HWND.swap(0, Ordering::SeqCst),
            LABEL_HWND.swap(0, Ordering::SeqCst),
        ] {
            if h != 0 {
                let _ = DestroyWindow(HWND(h as *mut _));
            }
        }
        OVERLAY_HWND.store(0, Ordering::SeqCst);
        picked
    }
}

/// 更新紅色選取框的位置與大小（內部挖空，只有邊框會顯示）＋標籤。
/// 框選模式標籤是單行「寬 × 高」；選視窗模式是雙行「標題 / 寬 × 高」。
fn update_frame(x: i32, y: i32, w: i32, h: i32) {
    let hw = FRAME_HWND.load(Ordering::SeqCst);
    let lw = LABEL_HWND.load(Ordering::SeqCst);
    let frame = if hw != 0 { Some(HWND(hw as *mut _)) } else { None };
    let label = if lw != 0 { Some(HWND(lw as *mut _)) } else { None };
    let wide = MODE.load(Ordering::SeqCst) == MODE_WINDOW;
    let (lw_w, lw_h) = if wide {
        (LABEL_W_WIDE, LABEL_H_WIDE)
    } else {
        (LABEL_W, LABEL_H)
    };
    unsafe {
        if w < 1 || h < 1 {
            if let Some(f) = frame {
                let _ = ShowWindow(f, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
            if let Some(l) = label {
                let _ = ShowWindow(l, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            }
            return;
        }
        if let Some(f) = frame {
            let _ = SetWindowPos(
                f,
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                x,
                y,
                w,
                h,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW,
            );
            // 空心邊框：外框減內框
            let outer = CreateRectRgn(0, 0, w, h);
            let inner = CreateRectRgn(
                FRAME_THICK,
                FRAME_THICK,
                (w - FRAME_THICK).max(FRAME_THICK + 1),
                (h - FRAME_THICK).max(FRAME_THICK + 1),
            );
            let _ = windows::Win32::Graphics::Gdi::CombineRgn(
                Some(outer),
                Some(outer),
                Some(inner),
                windows::Win32::Graphics::Gdi::RGN_DIFF,
            );
            // SetWindowRgn 會接管 region 的所有權，不能自己刪 outer
            let _ = windows::Win32::Graphics::Gdi::SetWindowRgn(f, Some(outer), true);
            let _ = DeleteObject(inner.into());
        }
        if let Some(l) = label {
            let size = format!("{w} × {h}");
            let mut repaint = false;
            {
                let mut t = LABEL_TEXT.lock();
                if t.size != size {
                    t.size = size;
                    repaint = true;
                }
            }
            // 標籤放在框的左上角外面；太上面就塞進框內
            let ly = if y > lw_h + 58 {
                y - lw_h - 8
            } else {
                y + FRAME_THICK + 6
            };
            // 寬版標籤靠右邊界時往左收，避免超出螢幕
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let lx = if wide {
                x.min(screen_w - lw_w - 8).max(0)
            } else {
                x
            };
            let _ = SetWindowPos(
                l,
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                lx,
                ly,
                lw_w,
                lw_h,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW,
            );
            if repaint {
                let _ = InvalidateRect(Some(l), None, true);
            }
        }
    }
}

// ── 選視窗模式：滑鼠懸停吸附 ──────────────────────────────────────

/// 這些視窗類名是桌面／工作列／UWP 殼，WGC 錄不了或錄了也只是黑畫面。
const CLASS_BLOCKED: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "ApplicationFrameWindow",
    "Windows.UI.Core.CoreWindow",
    "Windows.Internal.Shell.TabProxyWindow",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "ForegroundStaging",
];

fn is_own_window(h: HWND) -> bool {
    let id = h.0 as isize;
    if id == 0 {
        return false;
    }
    let ids = [
        OVERLAY_HWND.load(Ordering::SeqCst),
        FRAME_HWND.load(Ordering::SeqCst),
        LABEL_HWND.load(Ordering::SeqCst),
        TIP_HWND.load(Ordering::SeqCst),
    ];
    ids.contains(&id)
}

/// 游標正下方（扣掉我們自己的遮罩）最上層、而且真的蓋住游標的頂層視窗。
unsafe fn probe_top_window(pt: POINT) -> Option<HWND> {
    let mut cur = WindowFromPoint(pt);
    let mut hops = 0;
    // 遮罩是 topmost 又吃滑鼠，WindowFromPoint 一定先拿到它 → 沿 Z 序往下一路跳過
    // 自家視窗與「不含游標」的視窗，直到找到真正蓋住游標的那一個。
    loop {
        if cur.0.is_null() {
            return None;
        }
        let root = GetAncestor(cur, GA_ROOT);
        if root.0.is_null() {
            return None;
        }
        if !is_own_window(root) {
            if let Some(r) = frame_bounds(root) {
                if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                    return Some(root);
                }
            }
        }
        match GetWindow(root, GW_HWNDNEXT) {
            Ok(next) if !next.0.is_null() => cur = next,
            _ => return None,
        }
        hops += 1;
        if hops > 64 {
            return None;
        }
    }
}

/// 最近 trace 過的視窗（hover 會在幾顆視窗之間來回跳，只記一顆會一直重印）
static TRACED_HWNDS: [AtomicIsize; 4] = [
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
    AtomicIsize::new(0),
];
static TRACED_IDX: AtomicUsize = AtomicUsize::new(0);

/// 不含陰影的精準視窗矩形；DWM 失敗就退回 GetWindowRect。
unsafe fn frame_bounds(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    let dwm = DwmGetWindowAttribute(
        h,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut r as *mut _ as *mut std::ffi::c_void,
        std::mem::size_of::<RECT>() as u32,
    );
    if dwm.is_ok() && r.right > r.left && r.bottom > r.top {
        trace_bounds(h, "dwm", &r);
        return Some(r);
    }
    let mut fb = RECT::default();
    if GetWindowRect(h, &mut fb).is_ok() && fb.right > fb.left && fb.bottom > fb.top {
        // 這條會含 8~16px 的陰影，紅框看起來就會比視窗大一圈
        trace_bounds(h, "getwindowrect(fallback)", &fb);
        return Some(fb);
    }
    None
}

/// 純觀測：把每顆視窗實際拿到的 rect / DPI 記下來，之後才不會憑猜改 8.3。
/// 只在第一次看到這顆視窗時寫一行。
unsafe fn trace_bounds(h: HWND, src: &str, r: &RECT) {
    let key = h.0 as isize;
    for slot in TRACED_HWNDS.iter() {
        if slot.load(Ordering::Relaxed) == key {
            return;
        }
    }
    let idx = TRACED_IDX.fetch_add(1, Ordering::Relaxed) % TRACED_HWNDS.len();
    TRACED_HWNDS[idx].store(key, Ordering::Relaxed);
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(h);
    let (w, ht) = (r.right - r.left, r.bottom - r.top);
    let title = window_title(h);
    trace(&format!(
        "[window] hwnd=0x{key:x} src={src} rect=({},{},{},{}) size={w}x{ht} dpi={dpi} title={title:?}",
        r.left, r.top, r.right, r.bottom
    ));
}

/// UWP 背景／被系統隱藏的視窗會是 cloaked，肉眼看不到但 WindowFromPoint 抓得到。
unsafe fn is_cloaked(h: HWND) -> bool {
    let mut v: u32 = 0;
    let ok = DwmGetWindowAttribute(
        h,
        DWMWA_CLOAKED,
        &mut v as *mut _ as *mut std::ffi::c_void,
        std::mem::size_of::<u32>() as u32,
    );
    ok.is_ok() && v != 0
}

unsafe fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(h, &mut buf);
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
        .trim()
        .to_string()
}

unsafe fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = GetClassNameW(h, &mut buf);
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

/// 檢查一個候選視窗到底能不能錄：回傳 (標題, 矩形, 可錄)。
unsafe fn inspect_window(h: HWND) -> (String, RECT, bool) {
    let none = (String::new(), RECT::default(), false);
    if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || is_cloaked(h) {
        return none;
    }
    let class = class_name(h);
    if CLASS_BLOCKED.iter().any(|c| class.eq_ignore_ascii_case(c)) {
        return none;
    }
    let title = window_title(h);
    if title.is_empty() {
        return none;
    }
    let Some(rect) = frame_bounds(h) else {
        return none;
    };
    if rect.right - rect.left < MIN_WINDOW_SIDE || rect.bottom - rect.top < MIN_WINDOW_SIDE {
        return (title, rect, false);
    }
    // UWP 框架殼（ApplicationFrameHost 等）WGC 一定失敗；自己的視窗也不要錄到自己
    let w = windows_capture::window::Window::from_raw_hwnd(h.0);
    if let Ok(proc) = w.process_name() {
        if proc.eq_ignore_ascii_case("agent-grid.exe") || is_blocked_process(&proc) {
            return (title, rect, false);
        }
    }
    (title, rect, true)
}

fn is_blocked_process(name: &str) -> bool {
    const BLOCKED: &[&str] = &[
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
    BLOCKED.iter().any(|p| name.eq_ignore_ascii_case(p))
}

/// 更新吸附結果並把紅框／標籤貼到目標視窗上。
/// 回傳可錄的目標 (hwnd, 矩形)，沒有就 None（框會收起來）。
fn refresh_hover(p: POINT) -> Option<(isize, RECT)> {
    let cand = unsafe { probe_top_window(p) };
    let (prev_id, prev_title, prev_valid) = {
        let guard = STATE.lock();
        match guard.as_ref().and_then(|s| s.hover.as_ref()) {
            Some(hv) => (Some(hv.hwnd), hv.title.clone(), hv.valid),
            None => (None, String::new(), false),
        }
    };

    // 沒有目標：收框 + 清狀態
    let Some(h) = cand else {
        let changed = {
            let mut guard = STATE.lock();
            let Some(st) = guard.as_mut() else {
                return None;
            };
            let had = st.hover.take().is_some() || st.drawn.0 != 0;
            st.drawn = (0, 0, 0, 0, 0);
            had
        };
        if changed {
            update_frame(0, 0, 0, 0);
        }
        return None;
    };

    let id = h.0 as isize;
    let same = prev_id == Some(id);
    let (title, rect, valid) = if same {
        // 同一個視窗：只更新位置（視窗可能被拖動 / 改變大小）
        match unsafe { frame_bounds(h) } {
            Some(r) => (prev_title.clone(), r, prev_valid),
            None => (prev_title.clone(), RECT::default(), false),
        }
    } else {
        unsafe { inspect_window(h) }
    };
    let title_changed = !same || title != prev_title;
    if title_changed {
        let mut t = LABEL_TEXT.lock();
        t.title = if valid { title.clone() } else { String::new() };
    }

    let (w, hgt) = if valid {
        (rect.right - rect.left, rect.bottom - rect.top)
    } else {
        (0, 0)
    };

    // 只有框真的變了才動視窗，省掉每 16ms 的 SetWindowPos + RGN 重建
    let need = {
        let mut guard = STATE.lock();
        let Some(st) = guard.as_mut() else {
            return None;
        };
        st.hover = Some(HoverTarget {
            hwnd: id,
            title,
            valid,
        });
        let want = (id, rect.left, rect.top, w, hgt);
        if st.drawn != want {
            st.drawn = want;
            true
        } else {
            false
        }
    };
    if need {
        update_frame(rect.left, rect.top, w, hgt);
    }
    if valid {
        Some((id, rect))
    } else {
        None
    }
}

/// 紅色選取框視窗：RGN 已經把內部挖掉，這裡只要把整個 client 填紅＋1px 白描邊，
/// 白邊讓紅線在深色與亮色背景上都看得清楚。
unsafe extern "system" fn frame_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let red = CreateSolidBrush(COLORREF(0x005B48F2)); // #f2485b
            FillRect(hdc, &rc, red);
            let _ = DeleteObject(red.into());
            let white = CreateSolidBrush(COLORREF(0x00FFFFFF));
            let _ = windows::Win32::Graphics::Gdi::FrameRect(hdc, &rc, white);
            let _ = DeleteObject(white.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 尺寸標籤：紅底白字、不透明。
unsafe extern "system" fn label_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let bg = CreateSolidBrush(COLORREF(0x001C1CDC)); // #DC2626 的 BGR
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg.into());

            let info = LABEL_TEXT.lock().clone();
            let font = CreateFontW(
                26,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(0),
                0,
                w!("Microsoft JhengHei UI"),
            );
            let old = SelectObject(hdc, font.into());
            SetTextColor(hdc, COLORREF(0x00FFFFFF));
            SetBkMode(hdc, TRANSPARENT);
            if info.title.is_empty() {
                // 框選模式：單行尺寸置中
                let mut text = to_wide(&info.size);
                let mut text_rc = rc;
                DrawTextW(hdc, &mut text, &mut text_rc, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
            } else {
                // 選視窗模式：第一行標題（過長省略），第二行尺寸
                const PAD: i32 = 14;
                let mut title = to_wide(&info.title);
                let mut title_rc = RECT {
                    left: rc.left + PAD,
                    top: rc.top + 6,
                    right: rc.right - PAD,
                    bottom: rc.top + rc.bottom / 2 + 2,
                };
                DrawTextW(
                    hdc,
                    &mut title,
                    &mut title_rc,
                    DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_VCENTER,
                );
                let mut size = to_wide(&info.size);
                let mut size_rc = RECT {
                    left: rc.left + PAD,
                    top: rc.top + rc.bottom / 2,
                    right: rc.right - PAD,
                    bottom: rc.bottom,
                };
                DrawTextW(
                    hdc,
                    &mut size,
                    &mut size_rc,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                );
            }
            SelectObject(hdc, old);
            let _ = DeleteObject(font.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 搶前景與鍵盤焦點。單純 `SetForegroundWindow` 在背景程序常常被系統拒絕，
/// 要先把前景執行緒 attach 進來才搶得到，否則 Esc 收不到。
unsafe fn force_foreground(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let mut fg_pid = 0u32;
    let fg_tid = GetWindowThreadProcessId(fg, Some(&mut fg_pid));
    let my_tid = GetCurrentThreadId();
    let attached = AttachThreadInput(fg_tid, my_tid, true).as_bool();
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(Some(hwnd));
    if attached {
        let _ = AttachThreadInput(fg_tid, my_tid, false);
    }
}

/// 取消：清掉結果後關窗，message loop 會自然結束。
fn cancel(hwnd: HWND) {
    if let Some(st) = STATE.lock().as_mut() {
        st.picked = None;
        st.picked_hwnd = None;
        st.dragging = false;
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            let picker = MODE.load(Ordering::SeqCst) == MODE_WINDOW;
            if let Ok(cur) = LoadCursorW(None, if picker { IDC_HAND } else { IDC_CROSS }) {
                let _ = SetCursor(Some(cur));
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            if MODE.load(Ordering::SeqCst) == MODE_WINDOW {
                // 點一下就鎖定目前吸附的視窗；沒吸附到東西就忽略，不要誤取消
                let picked = {
                    let guard = STATE.lock();
                    guard.as_ref().and_then(|st| {
                        st.hover
                            .as_ref()
                            .filter(|hv| hv.valid)
                            .map(|hv| hv.hwnd)
                    })
                };
                if let Some(id) = picked {
                    if let Some(st) = STATE.lock().as_mut() {
                        st.picked_hwnd = Some(id);
                    }
                    trace(&format!("[window] click pick hwnd={id}"));
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            let (x, y) = (loword(lp), hiword(lp));
            trace(&format!("[region] ldown {x},{y}"));
            let mut guard = STATE.lock();
            if let Some(st) = guard.as_mut() {
                st.dragging = true;
                st.sx = x;
                st.sy = y;
                st.cx = x;
                st.cy = y;
            }
            drop(guard);
            unsafe {
                SetCapture(hwnd);
            }
            update_frame(x, y, 0, 0);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = (loword(lp), hiword(lp));
            let mut rect = None;
            {
                let mut guard = STATE.lock();
                if let Some(st) = guard.as_mut() {
                    if st.dragging {
                        st.cx = x;
                        st.cy = y;
                        rect = Some((
                            st.sx.min(x),
                            st.sy.min(y),
                            (st.sx - x).abs(),
                            (st.sy - y).abs(),
                        ));
                    }
                }
            }
            if let Some((rx, ry, rw, rh)) = rect {
                update_frame(rx, ry, rw.max(1), rh.max(1));
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = (loword(lp), hiword(lp));
            unsafe {
                let _ = ReleaseCapture();
            }
            let mut done = false;
            {
                let mut guard = STATE.lock();
                let Some(st) = guard.as_mut() else {
                    return LRESULT(0);
                };
                if !st.dragging {
                    return LRESULT(0);
                }
                st.dragging = false;
                st.cx = x;
                st.cy = y;
                let (x0, y0) = (st.sx.min(st.cx), st.sy.min(st.cy));
                let (w, h) = ((st.sx - st.cx).abs(), (st.sy - st.cy).abs());
                if w < MIN_SIDE || h < MIN_SIDE {
                    // 誤觸：回到「還沒框」的狀態讓使用者重來
                    trace(&format!("[region] too small {w}x{h}, reset"));
                    st.sx = 0;
                    st.sy = 0;
                    st.cx = 0;
                    st.cy = 0;
                } else {
                    trace(&format!("[region] lup {x},{y} -> {w}x{h}"));
                    st.picked = Some((x0, y0, w, h));
                    done = true;
                }
            }
            update_frame(0, 0, 0, 0);
            if done {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            } else {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            cancel(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 as u32 == VK_ESCAPE.0 as u32 {
                cancel(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            // Esc / 右鍵保險：不靠焦點，直接問鍵盤與按鍵狀態（搶不到前景時 WM_KEYDOWN 收不到）
            let esc = (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0;
            let rbtn = (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0;
            if esc || rbtn {
                cancel(hwnd);
                return LRESULT(0);
            }

            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }

            if MODE.load(Ordering::SeqCst) == MODE_WINDOW {
                // 滑鼠懸停吸附：每 16ms 重新問一次游標下面是哪個視窗
                let target = refresh_hover(p);
                // 放開左鍵一次才允許觸發，避免「點按鈕那一下」直接穿透成錄影
                let lbtn = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
                let armed = {
                    let mut guard = STATE.lock();
                    match guard.as_mut() {
                        Some(st) => {
                            if !lbtn {
                                st.armed = true;
                            }
                            st.armed
                        }
                        None => false,
                    }
                };
                if lbtn && armed {
                    if let Some((id, _)) = target {
                        if let Some(st) = STATE.lock().as_mut() {
                            st.picked_hwnd = Some(id);
                        }
                        trace(&format!("[window] poll pick hwnd={id}"));
                        let _ = DestroyWindow(hwnd);
                    }
                }
                return LRESULT(0);
            }

            // 十字準星跟著游標跑：只重畫「舊位置 ∪ 新位置」那塊，
            // 整窗重繪會讓畫面一直閃
            let mut dirty = RECT::default();
            let mut changed = false;
            {
                let mut guard = STATE.lock();
                if let Some(st) = guard.as_mut() {
                    if st.mouse.x != p.x || st.mouse.y != p.y {
                        let old = st.mouse;
                        st.mouse = p;
                        changed = true;
                        const R: i32 = 64;
                        dirty = RECT {
                            left: (old.x.min(p.x) - R).max(0),
                            top: (old.y.min(p.y) - R).max(0),
                            right: old.x.max(p.x) + R,
                            bottom: old.y.max(p.y) + R,
                        };
                    }
                }
            }
            if changed {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&dirty), false);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 提示小視窗：不透明的深底白字，滑鼠事件穿透給下面的遮罩。
unsafe extern "system" fn tip_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);

            let bg = CreateSolidBrush(COLORREF(0x001B1818)); // #18181B
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg.into());
            let frame = CreateSolidBrush(COLORREF(0x00433A3A)); // #3A3A43
            let _ = windows::Win32::Graphics::Gdi::FrameRect(hdc, &rc, frame);
            let _ = DeleteObject(frame.into());

            let mut text = to_wide(&TIP_TEXT.lock().clone());
            let font = CreateFontW(
                26,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(0),
                0,
                w!("Microsoft JhengHei UI"),
            );
            let old = SelectObject(hdc, font.into());
            SetTextColor(hdc, COLORREF(0x00EFECEC));
            SetBkMode(hdc, TRANSPARENT);
            let mut text_rc = rc;
            DrawTextW(hdc, &mut text, &mut text_rc, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
            SelectObject(hdc, old);
            let _ = DeleteObject(font.into());

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[inline]
fn loword(lp: LPARAM) -> i32 {    (lp.0 as i32) & 0xFFFF
}

#[inline]
fn hiword(lp: LPARAM) -> i32 {
    ((lp.0 as i32) >> 16) & 0xFFFF
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut win = RECT::default();
    let _ = GetClientRect(hwnd, &mut win);

    // 整片暗幕（視窗本身是黑色，這裡只負責填黑；透明度交給 LWA_ALPHA）
    let bg = CreateSolidBrush(COLORREF(0));
    FillRect(hdc, &win, bg);
    let _ = DeleteObject(bg.into());

    let guard = STATE.lock();
    let Some(st) = guard.as_ref() else {
        let _ = EndPaint(hwnd, &ps);
        return;
    };

    // 選取框與尺寸標籤都在各自的 opaque 視窗上，這裡只負責準星
    // 未拖曳時不畫文字：整窗 0.28 alpha 會把字淡掉，
    // 提示改由獨立的 opaque 小視窗顯示（見 `tip_wndproc`）

    // 選視窗模式只留極淡暗幕，不畫準星（紅框已經標示游標底下的視窗）
    if MODE.load(Ordering::SeqCst) == MODE_WINDOW {
        drop(guard);
        let _ = EndPaint(hwnd, &ps);
        return;
    }

    // 十字準星
    let p = st.mouse;
    let cross_pen = CreatePen(PS_SOLID, 1, COLORREF(0x00FFFFFF));
    let old_pen = SelectObject(hdc, cross_pen.into());
    let _ = MoveToEx(hdc, p.x - 60, p.y, None);
    let _ = LineTo(hdc, p.x + 60, p.y);
    let _ = MoveToEx(hdc, p.x, p.y - 60, None);
    let _ = LineTo(hdc, p.x, p.y + 60);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(cross_pen.into());

    drop(guard);
    let _ = EndPaint(hwnd, &ps);
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
