//! 螢幕錄影：Windows Graphics Capture（含滑鼠游標）+ Media Foundation H.264/H.265 硬體編碼。
//!
//! 停止流程刻意拆成「外部旗標 + 共用 encoder」：
//! - `stop` 旗標讓 handler 不再送新幀
//! - encoder 放在 `Arc<Mutex<Option<_>>>`，由外部 `take()` 後 `finish()`，
//!   這樣就算畫面完全靜止、WGC 不送幀，檔案也一定收得乾淨。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// 暫停時鐘：暫停期間不送幀，恢復後把「累計暫停時長」從時間軸扣掉。
///
/// 因為 mp4 的幀時間戳就是 WGC 給的 QPC 時間，暫停時不送幀會在檔案裡留下
/// 一段空白（時間軸照樣往前走）。這裡把累計暫停時長直接餵給編碼器，
/// 時間軸在「寫進 MF 之前」就已經是連續的，收尾不必再跑 select + setpts。
pub struct PauseClock {
    paused: AtomicBool,
    /// 這次暫停開始的瞬間
    pause_started_at: Mutex<Option<std::time::Instant>>,
    /// 歷史累計暫停總時長
    total_paused: Mutex<std::time::Duration>,
}

impl Default for PauseClock {
    fn default() -> Self {
        Self::new()
    }
}

impl PauseClock {
    pub fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            pause_started_at: Mutex::new(None),
            total_paused: Mutex::new(std::time::Duration::ZERO),
        }
    }

    #[inline]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// 累計暫停時長換成 100ns 單位（MF 的時間刻度）
    #[inline]
    pub fn offset_hns(&self) -> i64 {
        let d = *self.total_paused.lock();
        (d.as_nanos() / 100) as i64
    }

    pub fn pause(&self) -> std::time::Duration {
        let start = *self.pause_started_at.lock();
        if start.is_none() {
            *self.pause_started_at.lock() = Some(std::time::Instant::now());
            self.paused.store(true, Ordering::SeqCst);
            return std::time::Duration::ZERO;
        }
        std::time::Duration::ZERO
    }

    /// 恢復：把這段暫停的長度累加進總時長，之後送出的幀整體往前拉。
    pub fn resume(&self) -> std::time::Duration {
        let delta = self
            .pause_started_at
            .lock()
            .take()
            .map(|t| t.elapsed())
            .unwrap_or_default();
        let mut total = self.total_paused.lock();
        *total += delta;
        drop(total);
        self.paused.store(false, Ordering::SeqCst);
        delta
    }

    pub fn total(&self) -> std::time::Duration {
        *self.total_paused.lock()
    }
}

pub type HandlerError = Box<dyn std::error::Error + Send + Sync>;
pub type SharedEncoder = Arc<Mutex<Option<VideoEncoder>>>;
/// 記錄「實際上用哪種編碼器建成功的」：`"hevc"` 或 `"h264"`。
pub type SharedCodec = Arc<Mutex<String>>;

pub struct RecFlags {
    /// 編碼尺寸（必須等於來源實際像素，見 `create_encoder` 的說明）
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
    /// 真正送進編碼器的尺寸（第一幀進來才定案）
    pub size: SharedSize,
    /// 暫停時鐘：暫停期間直接丟幀，恢復後把累計暫停時長從時間軸扣掉
    pub pause: Arc<PauseClock>,
    /// 第一幀進來的時間點（影片時間軸的 t=0）。暫停剪輯要用它換算，
    /// 不然「錄影啟動」到「第一幀」那 0.x 秒的延遲會讓剪點偏掉。
    pub t0: SharedT0,
    /// 已經送進編碼器的幀數。影片時間 = 幀數 / fps，比牆鐘精確
    pub frames: Arc<AtomicU64>,
}

/// 第一幀的時間點
pub type SharedT0 = Arc<Mutex<Option<std::time::Instant>>>;

/// 實際錄出來的像素尺寸（給收尾流程判斷要不要縮放）
pub type SharedSize = Arc<Mutex<(u32, u32)>>;

pub struct ScreenRecorder {
    flags: RecFlags,
    encoder: SharedEncoder,
    stop: Arc<AtomicBool>,
    size: SharedSize,
    /// 上一次真正送進編碼器的時間（`fps` 被降級時用來丟掉多餘的幀）
    last_sent: std::time::Instant,
}

impl ScreenRecorder {
    /// H.264 的 MF 編碼器吃不下 4K60（需要 Level 5.2，實測會回 MF_E_INVALIDMEDIATYPE），
    /// 這種組合自動降到 30fps；HEVC 沒有這個限制。
    pub fn fit_fps(w: u32, h: u32, fps: u32, hevc: bool) -> u32 {
        if hevc {
            return fps;
        }
        let mbs = ((w.max(16) / 16) as u64) * ((h.max(16) / 16) as u64) * fps as u64;
        // H.264 Level 5.1 的 MaxMBPS = 983040（4K30 剛好塞得進去）
        if mbs <= 983_040 {
            fps
        } else {
            30
        }
    }
    /// 用「來源實際尺寸」建編碼器。
    ///
    /// 這裡不能沿用使用者選的 1080/720：WGC 送來的幀永遠是來源原生尺寸
    /// （主螢幕 3840×2160、視窗含標題列），而 MF 編碼器遇到「輸入比設定大」
    /// 不會縮放，只會從左上角裁掉——那正是「錄 1080 只錄到左上角」的成因。
    /// 所以一律用來源尺寸編碼，縮放留到錄完的 ffmpeg 後處理（見 commands::finish_recording）。
    fn make_encoder(flags: &RecFlags) -> std::result::Result<VideoEncoder, HandlerError> {
        // H.264/H.265 要求偶數邊長
        let (w, h) = (
            (flags.width.max(2) / 2) * 2,
            (flags.height.max(2) / 2) * 2,
        );
        let build = |sub: VideoSettingsSubType| {
            VideoEncoder::new(
                VideoSettingsBuilder::new(w, h)
                    .sub_type(sub)
                    .frame_rate(flags.fps)
                    .bitrate(bitrate_for(w, h, flags.fps)),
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
                    let enc = build(VideoSettingsSubType::H264)
                        .map_err(|e| anyhow!("建立編碼器失敗：{e}"))?;
                    (enc, "h264")
                }
            }
        } else {
            let enc =
                build(VideoSettingsSubType::H264).map_err(|e| anyhow!("建立編碼器失敗：{e}"))?;
            (enc, "h264")
        };

        *flags.codec_used.lock() = used.to_string();
        *flags.size.lock() = (w, h);
        crate::util::trace(&format!("[wgc] encoder {used} {w}x{h} @{}fps", flags.fps));
        Ok(encoder)
    }
}

impl GraphicsCaptureApiHandler for ScreenRecorder {
    type Flags = RecFlags;
    type Error = HandlerError;

    fn new(ctx: CapContext<Self::Flags>) -> std::result::Result<Self, Self::Error> {
        let flags = ctx.flags;
        // 一定在啟動時就把編碼器建好：WGC 在畫面完全靜止時可能好幾秒不送幀，
        // 若等到第一幀才建，停止時就會變成「沒有收到任何畫面」的空檔案。
        let encoder = ScreenRecorder::make_encoder(&flags)?;
        *flags.encoder.lock() = Some(encoder);
        Ok(Self {
            encoder: flags.encoder.clone(),
            stop: flags.stop.clone(),
            size: flags.size.clone(),
            last_sent: std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now),
            flags,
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

        // 第一幀定下影片時間軸的起點（暫停剪輯靠它換算，不然剪點會偏）
        {
            let mut slot = self.flags.t0.lock();
            if slot.is_none() {
                *slot = Some(std::time::Instant::now());
            }
        }

        // 暫停中：整幀丟掉不送編碼器（不複製貼圖、不進 FPS 節流、不寫 sample）
        if self.flags.pause.is_paused() {
            return Ok(());
        }

        // 只做一次檢查：編碼器尺寸必須 >= 幀尺寸，否則 MF 會從左上角裁掉
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            let (ew, eh) = *self.size.lock();
            let (fw, fh) = (frame.width(), frame.height());
            crate::util::trace(&format!(
                "[wgc] 幀 {fw}x{fh} / 編碼器 {ew}x{eh} 一致={}",
                fw <= ew && fh <= eh
            ));
            if fw > ew || fh > eh {
                crate::util::trace("[wgc] 警告：幀比編碼器大，畫面會被裁");
            }
        }

        // 幀率被降級時（4K + H.264），這裡把多出來的幀丟掉，
        // 讓檔案時間戳跟 SPS 宣告的 fps 一致，不然有些播放器會播得怪。
        if self.flags.fps > 0 {
            let gap = std::time::Duration::from_secs_f64(1.0 / self.flags.fps as f64);
            let now = std::time::Instant::now();
            if now.duration_since(self.last_sent) < gap.mul_f64(0.9) {
                return Ok(());
            }
            self.last_sent = now;
        }

        // 這裡的 lock 同時保護「外部 finish」與「送幀」，不會有半途截斷
        let mut guard = self.encoder.lock();
        if let Some(enc) = guard.as_mut() {
            // 暫停累計時長在「寫進 MF 之前」就扣掉，時間軸源頭就是連續的
            enc.set_timestamp_offset(self.flags.pause.offset_hns());
            enc.send_frame(frame).map_err(|e| anyhow!("送幀失敗：{e}"))?;
            self.flags.frames.fetch_add(1, Ordering::Relaxed);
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
    ((per_sec * 0.09) as u32).clamp(4_000_000, 25_000_000)
}

pub struct StartedRecording {
    pub control: CaptureControl<ScreenRecorder, HandlerError>,
    pub encoder: SharedEncoder,
    pub stop: Arc<AtomicBool>,
    /// 真正錄下來的尺寸
    pub size: SharedSize,
    /// 實際使用的幀率（4K + H.264 會自動降到 30）
    pub fps: u32,
    /// 實際使用的編碼（"hevc" / "h264"）
    pub codec_used: SharedCodec,
    /// 使用者要求的是不是 HEVC（用來判斷有沒有發生降級）
    pub hevc_requested: bool,
    /// 暫停時鐘（跟 RecFlags 共用同一個 Arc）
    pub pause: Arc<PauseClock>,
    /// 第一幀的時間點（影片時間軸的 t=0）
    pub t0: SharedT0,
    /// 已經寫進影片的幀數（暫停剪點用幀數換算最準）
    pub frames: Arc<AtomicU64>,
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
///
/// `size` 只是備援值；實際會用 `Monitor::width()/height()` 這個「來源真實像素尺寸」，
/// 因為 MF 編碼器不會縮放，尺寸小於來源就一定被裁（見 `ScreenRecorder::make_encoder`）。
pub fn start(path: PathBuf, fps: u32, size: (u32, u32), hevc: bool) -> Result<StartedRecording> {
    let monitor = Monitor::primary().map_err(|e| anyhow!("抓不到主螢幕：{e}"))?;
    // WGC 對整顆螢幕送來的幀就是這個尺寸（150% 縮放下是 3840×2160，不是 2560×1440）
    let native = match (monitor.width(), monitor.height()) {
        (Ok(w), Ok(h)) if w >= 64 && h >= 64 => (w, h),
        _ => size,
    };

    let encoder: SharedEncoder = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));
    let codec_used: SharedCodec = Arc::new(Mutex::new("h264".to_string()));
    let out_size: SharedSize = Arc::new(Mutex::new(native));
    let pause = Arc::new(PauseClock::new());
    let t0: SharedT0 = Arc::new(Mutex::new(None));
    let frames = Arc::new(AtomicU64::new(0));
    let wanted_fps = fps;
    let fps = ScreenRecorder::fit_fps(native.0, native.1, fps, hevc);
    if fps != wanted_fps {
        crate::util::trace(&format!(
            "[wgc] {native:?} 的 H.264 吃不下 {wanted_fps}fps，降到 {fps}fps"
        ));
    }

    let flags = RecFlags {
        width: native.0,
        height: native.1,
        fps,
        path,
        encoder: encoder.clone(),
        stop: stop.clone(),
        hevc,
        codec_used: codec_used.clone(),
        size: out_size.clone(),
        pause: pause.clone(),
        t0: t0.clone(),
        frames: frames.clone(),
    };

    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::WithCursor,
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
        size: out_size,
        fps,
        codec_used,
        hevc_requested: hevc,
        pause,
        t0,
        frames,
    })
}

/// 視窗的 DWM 框尺寸（含標題列、不含陰影）——這就是 WGC 送來的幀尺寸。
#[cfg(windows)]
fn window_frame_size(hwnd: isize) -> Option<(u32, u32)> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    unsafe {
        let mut r = RECT::default();
        let ok = DwmGetWindowAttribute(
            HWND(hwnd as *mut _),
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if ok.is_ok() && r.right > r.left && r.bottom > r.top {
            return Some(((r.right - r.left) as u32, (r.bottom - r.top) as u32));
        }
        None
    }
}

#[cfg(not(windows))]
fn window_frame_size(_hwnd: isize) -> Option<(u32, u32)> {
    None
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
    // `Window::width()` 是「客戶區」不含標題列，但 WGC 送來的幀是「DWM 框」
    // （含標題列、不含陰影）。尺寸抓錯就會裁掉標題列，所以優先用 DWM 框尺寸。
    let (fw, fh) = window_frame_size(hwnd).unwrap_or((w, h));
    let size = ((fw / 2) * 2, (fh / 2) * 2);
    let wanted_fps = fps;
    let fps = ScreenRecorder::fit_fps(size.0, size.1, fps, hevc);
    if fps != wanted_fps {
        crate::util::trace(&format!(
            "[wgc] 視窗 {size:?} 的 H.264 吃不下 {wanted_fps}fps，降到 {fps}fps"
        ));
    }

    let encoder: SharedEncoder = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));
    let codec_used: SharedCodec = Arc::new(Mutex::new("h264".to_string()));
    let out_size: SharedSize = Arc::new(Mutex::new(size));
    let pause = Arc::new(PauseClock::new());
    let t0: SharedT0 = Arc::new(Mutex::new(None));
    let frames = Arc::new(AtomicU64::new(0));

    let flags = RecFlags {
        width: size.0,
        height: size.1,
        fps,
        path,
        encoder: encoder.clone(),
        stop: stop.clone(),
        hevc,
        codec_used: codec_used.clone(),
        size: out_size.clone(),
        pause: pause.clone(),
        t0: t0.clone(),
        frames: frames.clone(),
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
        size: out_size,
        fps,
        codec_used,
        hevc_requested: hevc,
        pause,
        t0,
        frames,
    })
}

/// 停止並完成檔案。呼叫後 mp4 一定可以播放。
pub fn stop(rec: StartedRecording) -> Result<()> {
    rec.stop.store(true, Ordering::SeqCst);

    let guard = rec.encoder.lock().take();
    let Some(enc) = guard else {
        // 從頭到尾沒收到任何一幀（例如擷取來源一啟動就關掉）
        let _ = rec.control.stop();
        return Err(anyhow!("沒有收到任何畫面，這次錄影沒有產生內容"));
    };
    enc.finish().map_err(|e| anyhow!("結束編碼失敗：{e}"))?;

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

        let fps: u32 = std::env::var("REC_TEST_FPS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(30);
        let started = start(path.clone(), fps, (1280, 720), false).expect("啟動錄影失敗");
        println!("recording 3s @ {fps}fps ...");
        std::thread::sleep(Duration::from_secs(3));
        let (w, h) = *started.size.lock();
        println!("encoder size = {w}x{h}");
        stop(started).expect("停止錄影失敗");

        let len = std::fs::metadata(&path).expect("找不到錄影檔").len();
        println!("file size = {len} bytes");
        assert!(len > 20_000, "檔案太小，可能沒錄到幀：{len}");
    }
}
