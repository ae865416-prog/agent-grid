//! 低階鍵盤鉤子（`WH_KEYBOARD_LL`）備援熱鍵。
//!
//! 為什麼要另一套：`RegisterHotKey` 是靠 `WM_HOTKEY` 訊息送到我們自己的視窗，
//! 但「真正的全螢幕獨占遊戲（Exclusive）」會讓 DWM 退出、輸入被遊戲獨占，
//! 那種場合下 `WM_HOTKEY` 常常根本收不到——風實測就是這樣（切回桌面按就正常）。
//! 低階鉤子是在輸入進入遊戲之前就攔到，獨占場景一樣有效。
//!
//! 設計重點：
//! - 回呼本身只做「比對按鍵 → 丟 channel」，絕不做重活（超過 LowLevelHooksTimeout 會被系統拔鉤子）。
//! - 按鍵**不吞掉**，照樣傳給遊戲（`CallNextHookEx`）。
//! - 跟 `RegisterHotKey` 兩套會同時收到，所以共用 `allow()` 做 200ms 去重。
//! - 觸發時補一聲提示音：獨占全螢幕下 recbar 根本蓋不上去，沒聲音的話使用者只會覺得「沒反應」。

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use crossbeam_channel::{unbounded, Sender};
use tauri::Manager;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

use crate::config::HotkeyDef;
use crate::util::trace;

/// 熱鍵想做什麼
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Pause,
}

static ACTIONS: OnceLock<Sender<Action>> = OnceLock::new();

static START_VK: AtomicU32 = AtomicU32::new(0);
static START_MODS: AtomicU32 = AtomicU32::new(0);
static STOP_VK: AtomicU32 = AtomicU32::new(0);
static STOP_MODS: AtomicU32 = AtomicU32::new(0);
static PAUSE_VK: AtomicU32 = AtomicU32::new(0);
static PAUSE_MODS: AtomicU32 = AtomicU32::new(0);

const MOD_CTRL: u32 = 1;
const MOD_ALT: u32 = 2;
const MOD_SHIFT: u32 = 4;

static BOOT: OnceLock<Instant> = OnceLock::new();
static LAST_START: AtomicU64 = AtomicU64::new(0);
static LAST_STOP: AtomicU64 = AtomicU64::new(0);
static LAST_PAUSE: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    BOOT.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 兩套熱鍵機制（`RegisterHotKey` 與低階鉤子）會同時觸發同一個動作，
/// 這裡做 200ms 去重，避免「停止」被執行兩次（第二次會把主視窗拉到前景、踢出遊戲）。
pub fn allow(action: Action) -> bool {
    let now = now_ms();
    // 剛啟動時 BOOT 才被初始化，elapsed 會是 0；這段期間不做去重，
    // 否則第一次按鍵會被誤判成「重複觸發」直接吞掉。
    if now < 500 {
        return true;
    }
    let cell = match action {
        Action::Start => &LAST_START,
        Action::Stop => &LAST_STOP,
        Action::Pause => &LAST_PAUSE,
    };
    let last = cell.swap(now, Ordering::SeqCst);
    now.saturating_sub(last) > 200
}

fn mods_mask(def: &HotkeyDef) -> u32 {
    let mut m = 0;
    if def.ctrl {
        m |= MOD_CTRL;
    }
    if def.alt {
        m |= MOD_ALT;
    }
    if def.shift {
        m |= MOD_SHIFT;
    }
    m
}

/// keyboard-types 的 `Code` 名稱 → Windows 虛擬鍵碼。
pub fn vk_of(code: &str) -> Option<u32> {
    if let Some(rest) = code.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
    }
    if let Some(rest) = code.strip_prefix("Key") {
        if rest.len() == 1 {
            let c = rest.chars().next()?.to_ascii_uppercase();
            if c.is_ascii_uppercase() {
                return Some(c as u32);
            }
        }
    }
    if let Some(rest) = code.strip_prefix("Digit") {
        if let Ok(n) = rest.parse::<u32>() {
            if n <= 9 {
                return Some(0x30 + n);
            }
        }
    }
    Some(match code {
        "Escape" => 0x1B,
        "Space" => 0x20,
        "Enter" => 0x0D,
        "Tab" => 0x09,
        "Backspace" => 0x08,
        "Insert" => 0x2D,
        "Delete" => 0x2E,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "ArrowUp" => 0x26,
        "ArrowDown" => 0x28,
        "ArrowLeft" => 0x25,
        "ArrowRight" => 0x27,
        "PrintScreen" => 0x2C,
        "ScrollLock" => 0x91,
        "Pause" => 0x13,
        "Minus" => 0xBD,
        "Equal" => 0xBB,
        "BracketLeft" => 0xDB,
        "BracketRight" => 0xDD,
        "Backslash" => 0xDC,
        "Semicolon" => 0xBA,
        "Quote" => 0xDE,
        "Backquote" => 0xC0,
        "Comma" => 0xBC,
        "Period" => 0xBE,
        "Slash" => 0xBF,
        _ => return None,
    })
}

/// 熱鍵改了就要跟著更新（`apply_hotkeys` 成功後呼叫）。
pub fn update(start: &HotkeyDef, stop: &HotkeyDef, pause: &HotkeyDef) {
    START_VK.store(vk_of(&start.code).unwrap_or(0), Ordering::SeqCst);
    START_MODS.store(mods_mask(start), Ordering::SeqCst);
    STOP_VK.store(vk_of(&stop.code).unwrap_or(0), Ordering::SeqCst);
    STOP_MODS.store(mods_mask(stop), Ordering::SeqCst);
    PAUSE_VK.store(vk_of(&pause.code).unwrap_or(0), Ordering::SeqCst);
    PAUSE_MODS.store(mods_mask(pause), Ordering::SeqCst);
}

/// 裝一次就好。之後靠 `update()` 換鍵。
pub fn install(app: tauri::AppHandle) {
    if ACTIONS.get().is_some() {
        return;
    }
    // 先把時間基準打起來，不然第一次按鍵會被 allow() 誤判成重複
    let _ = BOOT.set(Instant::now());
    let (tx, rx) = unbounded();
    if ACTIONS.set(tx).is_err() {
        return;
    }

    // 消費端：這裡才可以呼叫录制流程（回呼裡不行）
    std::thread::spawn(move || {
        while let Ok(action) = rx.recv() {
            if !allow(action) {
                continue;
            }
            let recording = app.state::<crate::AppState>().recorder.lock().is_some();
            match action {
                Action::Start => {
                    if recording {
                        continue;
                    }
                    let cfg = app.state::<crate::AppState>().config.lock().clone();
                    beep();
                    let mode = cfg.record_mode.clone();
                    let result = match mode.as_str() {
                        "area" => crate::commands::start_recording(app.clone(), true, cfg),
                        "window" => crate::commands::pick_window_to_record(app.clone()),
                        _ => crate::commands::start_recording(app.clone(), false, cfg),
                    };
                    match result {
                        Ok(()) => trace(&format!("[hook] 熱鍵觸發：開始錄影（{mode}）")),
                        Err(e) => trace(&format!("[hook] 熱鍵開始錄影失敗：{e}")),
                    }
                }
                Action::Stop => {
                    if !recording {
                        continue;
                    }
                    match crate::commands::stop_recording(app.clone()) {
                        Ok(()) => {
                            trace("[hook] 熱鍵觸發：停止錄影");
                            beep();
                        }
                        Err(e) => trace(&format!("[hook] 熱鍵停止錄影失敗：{e}")),
                    }
                }
                Action::Pause => {
                    if !recording {
                        continue;
                    }
                    match crate::commands::toggle_pause(app.clone()) {
                        Ok(paused) => {
                            trace(&format!(
                                "[hook] 熱鍵切換暫停：{}",
                                if paused { "暫停" } else { "繼續" }
                            ));
                            beep();
                        }
                        Err(e) => trace(&format!("[hook] 熱鍵暫停失敗：{e}")),
                    }
                }
            }
        }
    });

    // 鉤子執行緒：低階鉤子必須有 message loop 才會收到回呼
    std::thread::spawn(|| unsafe {
        let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) {
            Ok(h) => h,
            Err(e) => {
                trace(&format!("[hook] 安裝失敗（獨占遊戲熱鍵不會生效）：{e}"));
                return;
            }
        };
        trace("[hook] WH_KEYBOARD_LL 已安裝（支援全螢幕獨占遊戲）");
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
    });
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let is_down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
        if is_down && lparam.0 != 0 {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let vk = kb.vkCode;
            if vk != 0 {
                if vk == START_VK.load(Ordering::Relaxed)
                    && mods_match(START_MODS.load(Ordering::Relaxed))
                {
                    trace(&format!("[hook] 攔到開始鍵 vk=0x{vk:02X}"));
                    if let Some(tx) = ACTIONS.get() {
                        let _ = tx.try_send(Action::Start);
                    }
                } else if vk == STOP_VK.load(Ordering::Relaxed)
                    && mods_match(STOP_MODS.load(Ordering::Relaxed))
                {
                    trace(&format!("[hook] 攔到停止鍵 vk=0x{vk:02X}"));
                    if let Some(tx) = ACTIONS.get() {
                        let _ = tx.try_send(Action::Stop);
                    }
                } else if vk == PAUSE_VK.load(Ordering::Relaxed)
                    && mods_match(PAUSE_MODS.load(Ordering::Relaxed))
                {
                    trace(&format!("[hook] 攔到暫停鍵 vk=0x{vk:02X}"));
                    if let Some(tx) = ACTIONS.get() {
                        let _ = tx.try_send(Action::Pause);
                    }
                }
            }
        }
    }
    // 不吞按鍵，讓遊戲也收到
    CallNextHookEx(None, code, wparam, lparam)
}

fn mods_match(mask: u32) -> bool {
    let down = |vk: i32| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
    ((mask & MOD_CTRL != 0) == down(0x11))
        && ((mask & MOD_ALT != 0) == down(0x12))
        && ((mask & MOD_SHIFT != 0) == down(0x10))
}

/// 獨占全螢幕蓋不住 recbar，只能靠耳朵確認有按到。
fn beep() {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBeep(u_type: u32) -> i32;
        }
        // MB_ICONASTERISK
        unsafe {
            let _ = MessageBeep(0x40);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_keys_map_to_vk() {
        assert_eq!(vk_of("F9"), Some(0x78));
        assert_eq!(vk_of("F10"), Some(0x79));
        assert_eq!(vk_of("F24"), Some(0x87));
        assert_eq!(vk_of("KeyR"), Some(0x52));
        assert_eq!(vk_of("Digit0"), Some(0x30));
        assert_eq!(vk_of("PrintScreen"), Some(0x2C));
        assert_eq!(vk_of("NoSuchKey"), None);
    }
}
