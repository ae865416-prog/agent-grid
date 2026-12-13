//! 讓視窗對「螢幕擷取」隱形。
//!
//! 錄影工具自己也是螢幕上的視窗，全螢幕錄影時主視窗、控制列都會被錄進成品。
//! Windows 提供 `SetWindowDisplayAffinity` 讓視窗只存在於人眼、不存在於擷取畫面。

/// 讓視窗對螢幕擷取（WGC／PrintScreen／截圖 API）隱形，人眼照樣看得到。
///
/// - `WDA_EXCLUDEFROMCAPTURE`（Windows 10 2004+）：整個視窗從擷取畫面消失。
/// - 舊版 Win10 只認 `WDA_MONITOR`：視窗在成品裡會變成黑塊，至少能看出被擋。
///
/// 回傳 `true` 表示至少套用成功一種模式。
#[cfg(windows)]
pub fn hide_from_capture(win: &tauri::WebviewWindow) -> bool {
    // 開發／回報問題用：設了這個環境變數就維持正常顯示，方便截圖看介面。
    if std::env::var("AGENTGRID_SHOW_CAPTURE").is_ok() {
        crate::util::trace(&format!("[hide] {} 跳過（AGENTGRID_SHOW_CAPTURE）", win.label()));
        return false;
    }
    #[link(name = "user32")]
    extern "system" {
        fn SetWindowDisplayAffinity(hwnd: isize, affinity: u32) -> i32;
    }
    const WDA_MONITOR: u32 = 0x0000_0001;
    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

    let hwnd = match win.hwnd() {
        Ok(h) => h.0 as isize,
        Err(e) => {
            crate::util::trace(&format!("[hide] 拿不到 hwnd：{e}"));
            return false;
        }
    };

    unsafe {
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 {
            crate::util::trace(&format!("[hide] {} 排除擷取", win.label()));
            return true;
        }
        if SetWindowDisplayAffinity(hwnd, WDA_MONITOR) != 0 {
            crate::util::trace(&format!(
                "[hide] {} fallback WDA_MONITOR（舊版 Win10：成品會是黑塊）",
                win.label()
            ));
            return true;
        }
    }
    crate::util::trace(&format!("[hide] {} SetWindowDisplayAffinity 全部失敗", win.label()));
    false
}

#[cfg(not(windows))]
pub fn hide_from_capture(_win: &tauri::WebviewWindow) -> bool {
    false
}

/// 恢復正常（重新被擷取畫面拍到）。
#[cfg(windows)]
pub fn show_in_capture(win: &tauri::WebviewWindow) {
    #[link(name = "user32")]
    extern "system" {
        fn SetWindowDisplayAffinity(hwnd: isize, affinity: u32) -> i32;
    }
    const WDA_NONE: u32 = 0x0000_0000;

    if let Ok(h) = win.hwnd() {
        unsafe {
            SetWindowDisplayAffinity(h.0 as isize, WDA_NONE);
        }
        crate::util::trace(&format!("[hide] {} 恢復擷取", win.label()));
    }
}

#[cfg(not(windows))]
pub fn show_in_capture(_win: &tauri::WebviewWindow) {}
