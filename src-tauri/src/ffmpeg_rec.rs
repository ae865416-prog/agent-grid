//! 區域錄影：直接用 ffmpeg 的 gdigrab 只抓選取範圍（+ 滑鼠游標），
//! H.264/H.265 優先走 NVENC（RTX 卡），失敗才退回 libx264 / libx265。
//!
//! 停止方式是把 `q` 寫進 ffmpeg 的 stdin，讓它自己收尾（moov 才會寫乾淨）。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 螢幕上的矩形（物理像素）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Region {
    /// 太小或超出合理範圍的一律視為無效
    pub fn normalize(x: i32, y: i32, w: i32, h: i32) -> Option<Self> {
        let (x, y) = (x.min(i32::MAX - 1), y.min(i32::MAX - 1));
        let w = w;
        let h = h;
        if w < 32 || h < 32 || w > 16_384 || h > 16_384 || x < -16_384 || y < -16_384 {
            return None;
        }
        Some(Self { x, y, w, h })
    }

    /// 抓取用的邊長（gdigrab 需要偶數，h264/h265 也是）
    pub fn even_size(&self) -> (i32, i32) {
        ((self.w / 2) * 2, (self.h / 2) * 2)
    }
}

pub struct FfmpegRecorder {
    child: Mutex<Option<Child>>,
    pub path: PathBuf,
    pub region: Region,
    pub started: Instant,
    /// 實際使用的編碼：`"h264"` / `"hevc"`
    pub codec: String,
    /// 是不是走 NVENC（硬體）
    pub hw: bool,
    /// 使用者要求的編碼（用來判斷有沒有降級）
    pub codec_requested: String,
    stop_flag: Arc<AtomicBool>,
}

impl FfmpegRecorder {
    /// 要求 HEVC 但實際只拿到 H.264 → 有降級
    pub fn hevc_downgraded(&self) -> bool {
        self.codec_requested == "hevc" && self.codec != "hevc"
    }
}

fn cmd_base(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 用 lavfi 的 0.2 秒空畫面測某個編碼器能不能跑。
fn probe_encoder(exe: &Path, name: &str) -> bool {
    let mut cmd = cmd_base(exe);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "nullsrc=s=256x144:d=0.2",
        "-c:v",
        name,
        "-f",
        "null",
        "-",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

/// H.264 NVENC 是否可用（只偵測一次）。
pub fn has_nvenc(exe: &Path) -> bool {
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| probe_encoder(exe, "h264_nvenc"))
}

/// H.265 NVENC 是否可用（只偵測一次）。
pub fn has_hevc_nvenc(exe: &Path) -> bool {
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| probe_encoder(exe, "hevc_nvenc"))
}

/// 軟體 libx265 是否可用（只偵測一次）。
pub fn has_libx265(exe: &Path) -> bool {
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| probe_encoder(exe, "libx265"))
}

impl FfmpegRecorder {
    /// `scale_to_height`：例如 Some(1080) 就把區域等比縮到高 1080
    /// `hevc`：要求 H.265（沒有可用編碼器時自動降級成 H.264）
    pub fn start(
        exe: &Path,
        region: Region,
        fps: u32,
        scale_to_height: Option<u32>,
        hevc: bool,
        out: &Path,
    ) -> Result<Self> {
        let (w, h) = region.even_size();
        if w < 32 || h < 32 {
            return Err(anyhow!("選取範圍太小"));
        }

        // 先挑編碼器：HEVC 優先 NVENC，其次 libx265；都沒有就降回 H.264
        let (codec, hw) = if hevc {
            if has_hevc_nvenc(exe) {
                ("hevc", true)
            } else if has_libx265(exe) {
                ("hevc", false)
            } else {
                log::warn!("沒有可用的 HEVC 編碼器，區域錄影降級回 H.264");
                ("h264", has_nvenc(exe))
            }
        } else {
            ("h264", has_nvenc(exe))
        };

        let fps_s = fps.to_string();
        let ox = region.x.to_string();
        let oy = region.y.to_string();
        let size = format!("{w}x{h}");

        let vf = match scale_to_height {
            // -2 表示保持比例且自動取偶數
            Some(hh) => format!("scale=-2:{hh}"),
            None => "scale=trunc(iw/2)*2:trunc(ih/2)*2".to_string(),
        };

        let mut cmd = cmd_base(exe);
        cmd.args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "gdigrab",
            "-framerate",
            &fps_s,
            "-draw_mouse",
            "1",
            "-offset_x",
            &ox,
            "-offset_y",
            &oy,
            "-video_size",
            &size,
            "-i",
            "desktop",
            "-vf",
            &vf,
        ]);

        match (codec, hw) {
            ("hevc", true) => cmd.args([
                "-c:v", "hevc_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "26",
            ]),
            ("hevc", false) => cmd.args([
                "-c:v", "libx265", "-preset", "veryfast", "-crf", "28", "-tag:v", "hvc1",
            ]),
            (_, true) => cmd.args(["-c:v", "h264_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "23"]),
            _ => cmd.args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20"]),
        };
        cmd.args(["-pix_fmt", "yuv420p", "-movflags", "+faststart"]);
        cmd.arg(out);

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let child = cmd.spawn().map_err(|e| anyhow!("啟動 ffmpeg 失敗：{e}"))?;

        Ok(Self {
            child: Mutex::new(Some(child)),
            path: out.to_path_buf(),
            region,
            started: Instant::now(),
            codec: codec.to_string(),
            hw,
            codec_requested: if hevc { "hevc" } else { "h264" }.to_string(),
            stop_flag: Arc::new(AtomicBool::new(false)),
        })
    }

    /// 送出 q 讓 ffmpeg 正常收尾，然後等待行程結束。
    pub fn stop(&self) -> Result<()> {
        self.stop_flag.store(true, Ordering::SeqCst);
        let mut guard = self.child.lock();
        let Some(mut child) = guard.take() else {
            return Ok(());
        };

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"q");
            let _ = stdin.flush();
        }

        match child.wait() {
            Ok(status) => {
                if !status.success() {
                    // 檔案通常還是可播，這裡只記錄不擋流程
                    log::warn!("ffmpeg 收尾回傳 {status}");
                }
            }
            Err(e) => return Err(anyhow!("等待 ffmpeg 結束失敗：{e}")),
        }
        Ok(())
    }

    pub fn elapsed(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_rejects_tiny_or_absurd() {
        assert!(Region::normalize(0, 0, 10, 10).is_none());
        assert!(Region::normalize(0, 0, 100, 100).is_some());
        assert!(Region::normalize(0, 0, 99_999, 100).is_none());
    }

    #[test]
    fn even_size_truncates() {
        let r = Region::normalize(0, 0, 101, 55).unwrap();
        assert_eq!(r.even_size(), (100, 54));
    }

    /// 真的錄 3 秒指定區域，驗證 gdigrab 收尾正常。
    /// `cargo test --lib record_region_three_seconds -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn record_region_three_seconds() {
        use std::time::Duration;

        let exe = crate::engine::ffmpeg::ensure().expect("ffmpeg 不可用");
        std::fs::create_dir_all("../artifacts").ok();
        let path = PathBuf::from("../artifacts/test_region.mp4");
        let _ = std::fs::remove_file(&path);

        let region = Region::normalize(120, 120, 640, 480).unwrap();
        let rec =
            FfmpegRecorder::start(&exe, region, 30, None, false, &path).expect("啟動區域錄影失敗");
        println!("codec = {} hw = {}", rec.codec, rec.hw);
        std::thread::sleep(Duration::from_secs(3));
        rec.stop().expect("停止失敗");

        let len = std::fs::metadata(&path).expect("沒有輸出檔").len();
        println!("size = {len} bytes");
        assert!(len > 20_000, "檔案太小：{len}");
    }

    /// 真的錄 3 秒「要求 HEVC」的區域，確認編碼器挑選或降級都正常。
    /// `cargo test --lib record_region_hevc_three_seconds -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn record_region_hevc_three_seconds() {
        use std::time::Duration;

        let exe = crate::engine::ffmpeg::ensure().expect("ffmpeg 不可用");
        std::fs::create_dir_all("../artifacts").ok();
        let path = PathBuf::from("../artifacts/test_region_hevc.mp4");
        let _ = std::fs::remove_file(&path);

        let region = Region::normalize(120, 120, 640, 480).unwrap();
        let rec =
            FfmpegRecorder::start(&exe, region, 30, None, true, &path).expect("啟動區域錄影失敗");
        println!(
            "codec = {} hw = {} requested = {} downgraded = {}",
            rec.codec,
            rec.hw,
            rec.codec_requested,
            rec.hevc_downgraded()
        );
        std::thread::sleep(Duration::from_secs(3));
        rec.stop().expect("停止失敗");

        let len = std::fs::metadata(&path).expect("沒有輸出檔").len();
        println!("size = {len} bytes");
        assert!(len > 20_000, "檔案太小：{len}");
    }
}
