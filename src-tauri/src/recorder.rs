//! 螢幕錄影：Windows Graphics Capture（含滑鼠游標）+ Media Foundation H.264/H.265 硬體編碼。
//!
//! 停止流程刻意拆成「外部旗標 + 共用 encoder」：
//! - `stop` 旗標讓 handler 不再送新幀
//! - encoder 放在 `Arc<Mutex<Option<_>>>`，由外部 `take()` 後 `finish()`，
//!   這樣就算畫面完全靜止、WGC 不送幀，檔案也一定收得乾淨。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;

use windows_capture::capture::{CaptureControl, Context as CapContext, GraphicsCaptureApiHandler};
use windows_capture::encoder::{
    AudioSettingsBuilder, ContainerSettingsBuilder, ContainerSettingsSubType, VideoEncoder,
    VideoSettingsBuilder, VideoSettingsSubType,
};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

pub type HandlerError = Box<dyn std::error::Error + Send + Sync>;
pub type SharedEncoder = Arc<Mutex<Option<VideoEncoder>>>;
/// 記錄「實際上用哪種編碼器建成功的」：`"hevc"` 或 `"h264"`。
pub type SharedCodec = Arc<Mutex<String>>;

pub struct RecFlags {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub path: PathBuf,
    pub encoder: SharedEncoder,
    pub stop: Arc<AtomicBool>,
    /// 要求用 HEVC（H.265）
    pub hevc: bool,
    /// 實際建成功的編碼；HEVC 不可用而降級時這裡會是 `"h264"`
    pub codec_used: SharedCodec,
}

pub struct ScreenRecorder {
    encoder: SharedEncoder,
    stop: Arc<AtomicBool>,
}

impl GraphicsCaptureApiHandler for ScreenRecorder {
    type Flags = RecFlags;
    type Error = HandlerError;

    fn new(ctx: CapContext<Self::Flags>) -> std::result::Result<Self, Self::Error> {
        let flags = &ctx.flags;
        let build = |sub: VideoSettingsSubType| {
            VideoEncoder::new(
                VideoSettingsBuilder::new(flags.width, flags.height)
                    .sub_type(sub)
                    .frame_rate(flags.fps)
                    .bitrate(bitrate_for(flags.width, flags.height, flags.fps)),
                AudioSettingsBuilder::new().disabled(true),
                ContainerSettingsBuilder::new().sub_type(ContainerSettingsSubType::MPEG4),
                &flags.path,
            )
        };

        // 系統沒有「HEVC 視訊擴充」時 VideoEncoder::new(HEVC) 會直接失敗。
        // 這裡降級回 H.264 並記錄下來，不能讓整段錄影掛掉。
        //
        // 注意：一定要用 if/else 分流，不能寫 `match (hevc, build(HEVC))`——
        // 那會在 hevc=false 時也先把 HEVC 建起來，把輸出檔案鎖住，
        // 接著 H.264 就開不了同一個檔案（os error 32）。
        let (encoder, used) = if flags.hevc {
            match build(VideoSettingsSubType::HEVC) {
                Ok(enc) => (enc, "hevc"),
                Err(e) => {
                    log::warn!("HEVC 編碼器不可用（{e}），降級回 H.264");
                    (
                        build(VideoSettingsSubType::H264)
                            .map_err(|e| anyhow!("建立編碼器失敗：{e}"))?,
                        "h264",
                    )
                }
            }
        } else {
            (
                build(VideoSettingsSubType::H264).map_err(|e| anyhow!("建立編碼器失敗：{e}"))?,
                "h264",
            )
        };

        *flags.codec_used.lock() = used.to_string();
        *flags.encoder.lock() = Some(encoder);

        Ok(Self {
            encoder: flags.encoder.clone(),
            stop: flags.stop.clone(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> std::result::Result<(), Self::Error> {
        if self.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        // 這裡的 lock 同時保護「外部 finish」與「送幀」，不會有半途截斷
        let mut guard = self.encoder.lock();
        if let Some(enc) = guard.as_mut() {
            enc.send_frame(frame).map_err(|e| anyhow!("送幀失敗：{e}"))?;
        }
        Ok(())
    }

    fn on_closed(&mut self) -> std::result::Result<(), Self::Error> {
        self.stop.store(true, Ordering::SeqCst);
        Ok(())
    }
}

fn bitrate_for(width: u32, height: u32, fps: u32) -> u32 {
    let per_sec = width as f64 * height as f64 * fps as f64;
    ((per_sec * 0.09) as u32).clamp(4_000_000, 40_000_000)
}

pub struct StartedRecording {
    pub control: CaptureControl<ScreenRecorder, HandlerError>,
    pub encoder: SharedEncoder,
    pub stop: Arc<AtomicBool>,
    pub size: (u32, u32),
    /// 實際使用的編碼（"hevc" / "h264"）
    pub codec_used: SharedCodec,
    /// 使用者要求的是不是 HEVC（用來判斷有沒有發生降級）
    pub hevc_requested: bool,
}

impl StartedRecording {
    /// 要求 HEVC 但實際只拿到 H.264 → 有降級
    pub fn hevc_downgraded(&self) -> bool {
        self.hevc_requested && self.codec_used.lock().as_str() != "hevc"
    }
}

/// 螢幕像素尺寸（純 Win32，不碰 WinRT / COM，可安全在 IPC 執行緒呼叫）。
pub fn display_size() -> (u32, u32) {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
        };
        (
            GetSystemMetrics(SM_CXSCREEN).max(1) as u32,
            GetSystemMetrics(SM_CYSCREEN).max(1) as u32,
        )
    }
    #[cfg(not(windows))]
    {
        (1920, 1080)
    }
}

/// 依設定換算目標錄影尺寸。
pub fn target_size(resolution: &str) -> Result<(u32, u32)> {
    let (sw, sh) = display_size();
    Ok(match resolution {
        "1080" => (1920, 1080),
        "720" => (1280, 720),
        _ => (sw, sh),
    })
}

/// 開始錄製主螢幕。`path` 是 mp4 原始檔路徑；`hevc` 決定要 H.265 還是 H.264。
pub fn start(path: PathBuf, fps: u32, size: (u32, u32), hevc: bool) -> Result<StartedRecording> {
    let monitor = Monitor::primary().map_err(|e| anyhow!("抓不到主螢幕：{e}"))?;

    let encoder: SharedEncoder = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));
    let codec_used: SharedCodec = Arc::new(Mutex::new("h264".to_string()));

    let flags = RecFlags {
        width: size.0,
        height: size.1,
        fps,
        path,
        encoder: encoder.clone(),
        stop: stop.clone(),
        hevc,
        codec_used: codec_used.clone(),
    };

    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::WithCursor,
        // 這台系統不支援切換擷取邊框（需要較新的 Windows API），沿用系統預設
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Rgba8,
        flags,
    );

    let control = ScreenRecorder::start_free_threaded(settings)
        .map_err(|e| anyhow!("啟動螢幕擷取失敗：{e}"))?;

    Ok(StartedRecording {
        control,
        encoder,
        stop,
        size,
        codec_used,
        hevc_requested: hevc,
    })
}

/// 錄製單一應用程式視窗（WGC 鎖定該視窗，自動貼合它的解析度）。
pub fn start_window(
    hwnd: isize,
    path: PathBuf,
    fps: u32,
    hevc: bool,
) -> Result<StartedRecording> {
    use windows_capture::window::Window;

    let window = Window::from_raw_hwnd(hwnd as *mut std::ffi::c_void);
    if !window.is_valid() {
        return Err(anyhow!("這個視窗已經關閉或無法擷取"));
    }
    let w = window.width().unwrap_or(0).max(0) as u32;
    let h = window.height().unwrap_or(0).max(0) as u32;
    if w < 64 || h < 64 {
        return Err(anyhow!("視窗太小（{w}x{h}），無法錄影"));
    }
    // H.264/H.265 都要求偶數邊長
    let size = ((w / 2) * 2, (h / 2) * 2);

    let encoder: SharedEncoder = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));
    let codec_used: SharedCodec = Arc::new(Mutex::new("h264".to_string()));

    let flags = RecFlags {
        width: size.0,
        height: size.1,
        fps,
        path,
        encoder: encoder.clone(),
        stop: stop.clone(),
        hevc,
        codec_used: codec_used.clone(),
    };

    let settings = Settings::new(
        window,
        CursorCaptureSettings::WithCursor,
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Rgba8,
        flags,
    );

    let control = ScreenRecorder::start_free_threaded(settings)
        .map_err(|e| anyhow!("啟動視窗擷取失敗：{e}"))?;

    Ok(StartedRecording {
        control,
        encoder,
        stop,
        size,
        codec_used,
        hevc_requested: hevc,
    })
}

/// 停止並完成檔案。呼叫後 mp4 一定可以播放。
pub fn stop(rec: StartedRecording) -> Result<()> {
    rec.stop.store(true, Ordering::SeqCst);

    let guard = rec.encoder.lock().take();
    if let Some(enc) = guard {
        enc.finish().map_err(|e| anyhow!("結束編碼失敗：{e}"))?;
    }

    // 等擷取執行緒結束（handler 已經不再送幀）
    let _ = rec.control.stop();
    Ok(())
}

/// 錄影檔名：`錄影_20261205_164530.mp4`
pub fn recording_filename(stamp: &str, ext: &str) -> String {
    format!("錄影_{stamp}.{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_stays_in_sane_range() {
        assert!(bitrate_for(3840, 2160, 60) <= 40_000_000);
        assert!(bitrate_for(1280, 720, 15) >= 4_000_000);
    }

    #[test]
    fn filename_shape() {
        assert_eq!(recording_filename("20261205_164530", "mp4"), "錄影_20261205_164530.mp4");
    }

    /// 真的錄 3 秒桌面，驗證 mp4 收得乾淨。
    /// `cargo test --lib record_three_seconds -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn record_three_seconds() {
        use std::time::Duration;

        std::fs::create_dir_all("../artifacts").ok();
        let path = std::path::PathBuf::from("../artifacts/test_rec.mp4");
        let _ = std::fs::remove_file(&path);

        let started = start(path.clone(), 30, (1280, 720), false).expect("啟動錄影失敗");
        println!("recording 3s ...");
        std::thread::sleep(Duration::from_secs(3));
        stop(started).expect("停止錄影失敗");

        let len = std::fs::metadata(&path).expect("找不到錄影檔").len();
        println!("file size = {len} bytes");
        assert!(len > 20_000, "檔案太小，可能沒錄到幀：{len}");
    }
}
