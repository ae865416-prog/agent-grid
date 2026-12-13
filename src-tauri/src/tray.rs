//! Windows 通知區域（系統工作列）圖示。
//!
//! 圖示由程式即時畫出來，只有三態：待機灰、錄影紅、暫停黃，
//! tooltip 順便顯示錄影累計時間，滑鼠移上去就知道錄了多久。

use std::time::Duration;

use parking_lot::Mutex;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::commands;
use crate::AppState;

const TRAY_ID: &str = "agentgrid-tray";
const ICON_SIZE: u32 = 32;

/// 程式建立的 tray 圖示要自己留住：TrayIcon 是引用計數的，
/// drop 掉最後一份就等於把圖示從通知區域移除。
static TRAY: Mutex<Option<TrayIcon>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayState {
    Idle,
    Recording,
    Paused,
}

fn fmt_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn tooltip(state: TrayState, elapsed: Option<Duration>) -> String {
    match (state, elapsed) {
        (TrayState::Idle, _) => "AgentGrid · 待機".to_string(),
        (TrayState::Recording, Some(d)) => format!("AgentGrid · 錄影中 {}", fmt_elapsed(d)),
        (TrayState::Paused, Some(d)) => format!("AgentGrid · 已暫停 {}", fmt_elapsed(d)),
        (TrayState::Recording, None) => "AgentGrid · 錄影中".to_string(),
        (TrayState::Paused, None) => "AgentGrid · 已暫停".to_string(),
    }
}

/// 32x32 RGBA 圖示：一顆圓點，暫停時中間開兩道深色直槓。
fn icon_pixels(state: TrayState) -> Vec<u8> {
    let size = ICON_SIZE as f32;
    let c = size / 2.0 - 0.5;
    let radius = 13.0;
    let (cr, cg, cb) = match state {
        TrayState::Idle => (0x8Eu8, 0x8Eu8, 0x93u8),
        TrayState::Recording => (0xFFu8, 0x45u8, 0x3Au8),
        TrayState::Paused => (0xFFu8, 0xD6u8, 0x0Au8),
    };

    let mut buf = vec![0u8; (ICON_SIZE * ICON_SIZE * 4) as usize];
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let dist = (dx * dx + dy * dy).sqrt();
            let alpha = ((radius - dist).clamp(0.0, 1.0) * 255.0) as u8;
            if alpha == 0 {
                continue;
            }
            let i = ((y * ICON_SIZE + x) * 4) as usize;
            let is_bar = state == TrayState::Paused
                && (10..=21).contains(&y)
                && ((11..=13).contains(&x) || (18..=20).contains(&x));
            let (r, g, b) = if is_bar {
                (0x1Au8, 0x1Au8, 0x1Du8)
            } else {
                (cr, cg, cb)
            };
            buf[i] = r;
            buf[i + 1] = g;
            buf[i + 2] = b;
            buf[i + 3] = alpha;
        }
    }
    buf
}

fn current_state(app: &AppHandle) -> (TrayState, Option<Duration>) {
    let st = app.state::<AppState>();
    let guard = st.recorder.lock();
    match guard.as_ref() {
        None => (TrayState::Idle, None),
        Some(session) => match &session.rec {
            crate::ActiveRec::Full(rec) | crate::ActiveRec::Window(rec) => {
                let elapsed = session.started_at.elapsed().saturating_sub(rec.pause.total());
                let state = if rec.pause.is_paused() {
                    TrayState::Paused
                } else {
                    TrayState::Recording
                };
                (state, Some(elapsed))
            }
            crate::ActiveRec::Area(_) => (
                TrayState::Recording,
                Some(session.started_at.elapsed()),
            ),
        },
    }
}

/// 上一次畫過的狀態（狀態或秒數沒變就不重畫，避免通知區域每秒閃一下）。
static LAST: Mutex<Option<(TrayState, u64)>> = Mutex::new(None);

/// 依照目前錄影狀態重畫圖示與 tooltip（重複呼叫是安全的）。
pub fn refresh(app: &AppHandle) {
    let (state, elapsed) = current_state(app);
    let secs = elapsed.map(|d| d.as_secs()).unwrap_or(0);
    let previous = {
        let mut last = LAST.lock();
        let previous = *last;
        if previous == Some((state, secs)) {
            return;
        }
        *last = Some((state, secs));
        previous
    };

    let tray = TRAY.lock().clone().or_else(|| app.tray_by_id(TRAY_ID));
    let Some(tray) = tray else {
        crate::util::trace("[tray] 找不到圖示實例");
        return;
    };

    if let Err(e) = tray.set_icon(Some(Image::new_owned(
        icon_pixels(state),
        ICON_SIZE,
        ICON_SIZE,
    ))) {
        crate::util::trace(&format!("[tray] set_icon 失敗：{e}"));
    }
    if let Err(e) = tray.set_tooltip(Some(tooltip(state, elapsed))) {
        crate::util::trace(&format!("[tray] set_tooltip 失敗：{e}"));
    }
    if previous.map(|(s, _)| s) != Some(state) {
        crate::util::trace(&format!("[tray] 狀態 -> {:?}（{}）", state, tooltip(state, elapsed)));
    }
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn start_full_recording(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let cfg = app.state::<AppState>().config.lock().clone();
        if let Err(e) = commands::start_recording(app.clone(), false, cfg) {
            crate::util::trace(&format!("[tray] 開始錄影失敗：{e}"));
        }
        refresh(&app);
    });
}

/// 建立通知區域圖示（程式中只呼叫一次）。
pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "show", "顯示主視窗", true, None::<&str>)?,
            &MenuItem::with_id(app, "start", "開始錄影（全螢幕）", true, None::<&str>)?,
            &MenuItem::with_id(app, "pause", "暫停 / 繼續", true, None::<&str>)?,
            &MenuItem::with_id(app, "stop", "停止錄影", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", "結束 AgentGrid", true, None::<&str>)?,
        ],
    )?;

    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(Image::new_owned(
            icon_pixels(TrayState::Idle),
            ICON_SIZE,
            ICON_SIZE,
        ))
        .tooltip(tooltip(TrayState::Idle, None))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main(app),
            "start" => start_full_recording(app),
            "pause" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    if let Err(e) = commands::toggle_pause(app.clone()) {
                        crate::util::trace(&format!("[tray] 切換暫停失敗：{e}"));
                    }
                    refresh(&app);
                });
            }
            "stop" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    if let Err(e) = commands::stop_recording(app.clone()) {
                        crate::util::trace(&format!("[tray] 停止錄影失敗：{e}"));
                    }
                    refresh(&app);
                });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;

    // 一定要留著這份，不然圖示會跟著被釋放掉、從通知區域消失
    *TRAY.lock() = Some(tray);

    // 建立後先套一次目前狀態（保證圖示與實際錄影狀態一致）
    refresh(app);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn center_pixel(state: TrayState) -> (u8, u8, u8) {
        let buf = icon_pixels(state);
        let mid = ((ICON_SIZE / 2) * ICON_SIZE + ICON_SIZE / 2) as usize * 4;
        (buf[mid], buf[mid + 1], buf[mid + 2])
    }

    #[test]
    fn icon_buffer_is_32x32_rgba() {
        assert_eq!(icon_pixels(TrayState::Idle).len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
    }

    #[test]
    fn recording_icon_is_red() {
        let (r, g, b) = center_pixel(TrayState::Recording);
        assert!(r > 200 && g < 100 && b < 100, "{r},{g},{b} 不是紅色");
    }

    #[test]
    fn paused_icon_is_yellow() {
        let (r, g, b) = center_pixel(TrayState::Paused);
        assert!(r > 200 && g > 180 && b < 120, "{r},{g},{b} 不是黃色");
    }

    #[test]
    fn idle_icon_is_grey() {
        let (r, g, b) = center_pixel(TrayState::Idle);
        let luma = (r as u16 + g as u16 + b as u16) / 3;
        assert!(luma > 100 && luma < 180, "{r},{g},{b} 不是灰色");
    }

    #[test]
    fn tooltip_shows_elapsed_time() {
        assert_eq!(tooltip(TrayState::Idle, None), "AgentGrid · 待機");
        assert_eq!(
            tooltip(TrayState::Recording, Some(Duration::from_secs(72))),
            "AgentGrid · 錄影中 01:12"
        );
        assert_eq!(
            tooltip(TrayState::Paused, Some(Duration::from_secs(9))),
            "AgentGrid · 已暫停 00:09"
        );
    }

    #[test]
    fn elapsed_formatting_pads() {
        assert_eq!(fmt_elapsed(Duration::from_secs(0)), "00:00");
        assert_eq!(fmt_elapsed(Duration::from_secs(59)), "00:59");
        assert_eq!(fmt_elapsed(Duration::from_secs(600)), "10:00");
    }
}