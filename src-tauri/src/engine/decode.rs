//! 用 ffmpeg 解碼抽幀，再交給 compose 做過濾與拼圖。
//!
//! 流程嚴格照規格：
//! 1. 依 fps 抽樣（ffmpeg `fps` 濾鏡，不做任何跳格）
//! 2. **先做 ROI 裁切**
//! 3. 再算「灰階差 > 8 的像素佔比」決定要不要保留
//! 4. 保留的依序縮到單格寬度、存起來，最後分頁拼貼

use std::io::{BufReader, ErrorKind, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use image::{imageops, RgbImage};

use crate::config::AppConfig;
use crate::engine::compose::{
    cell_height, cell_width, crop_roi, raw_frame_name, save_png, should_keep, PlacedFrame,
    RESIZE_FILTER,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct VideoMeta {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
}

fn ffmpeg_cmd(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 讀取影片寬高與長度（用 `ffmpeg -i` 的 stderr 訊息解析，不額外背 ffprobe）。
pub fn probe(exe: &Path, video: &Path) -> Result<VideoMeta> {
    let out = ffmpeg_cmd(exe)
        .args(["-hide_banner", "-i"])
        .arg(video)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| "無法執行 ffmpeg")?;

    let text = String::from_utf8_lossy(&out.stderr);
    let mut dims = None;
    for line in text.lines() {
        if line.contains("Video:") {
            if let Some(d) = parse_dimensions(line) {
                dims = Some(d);
                break;
            }
        }
    }
    let Some((width, height)) = dims else {
        return Err(anyhow!("讀不到影片解析度，可能不是支援的格式"));
    };
    let duration = parse_duration(&text).unwrap_or(0.0);
    Ok(VideoMeta {
        width,
        height,
        duration,
    })
}

fn parse_dimensions(line: &str) -> Option<(u32, u32)> {
    let bytes = line.as_bytes();
    for i in 1..bytes.len() {
        if bytes[i] != b'x' {
            continue;
        }
        let mut s = i;
        while s > 0 && bytes[s - 1].is_ascii_digit() {
            s -= 1;
        }
        let mut e = i + 1;
        while e < bytes.len() && bytes[e].is_ascii_digit() {
            e += 1;
        }
        if s >= i || e <= i + 1 || i - s > 5 || e - i > 6 {
            continue;
        }
        if let (Ok(w), Ok(h)) = (line[s..i].parse::<u32>(), line[i + 1..e].parse::<u32>()) {
            if (200..=16384).contains(&w) && (100..=16384).contains(&h) {
                return Some((w, h));
            }
        }
    }
    None
}

fn parse_duration(text: &str) -> Option<f64> {
    let pos = text.find("Duration: ")? + "Duration: ".len();
    let rest = &text[pos..];
    let end = rest.find(',').unwrap_or(rest.len());
    let stamp = rest[..end].trim();
    let parts: Vec<&str> = stamp.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let s: f64 = parts[2].parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

/// 原生 100% 模式最多保留幾幀（安全保護上限，見 HANDOFF 7.5 路線二）。
///
/// 記憶體是硬帳：4K 一幀 3840×2160×3 ≈ 23.7MB，120 幀就要 2.8GB，
/// 還沒算整頁畫布。與其讓它默默吃到 14GB 把整台電腦拖垮，
/// 不如在這裡就停手，把實際尺寸跟估算用量講清楚。
pub const NATIVE_MAX_FRAMES: usize = 120;

/// 抽幀 + 過濾 + 縮圖（或保留原圖），回傳可直接拼貼的畫格。
///
/// `progress` 收 (0.0~1.0, 目前已保留幀數)，第二個值讓 UI 能顯示
/// 「已保留 N 幀」，幾百張的長片才不會看起來像卡死。
/// `raw_dir` 有值時，每一張保留的幀都會先以 **原圖** 存成 `raw_frames/NNN.png`。
pub fn extract(
    exe: &Path,
    video: &Path,
    meta: &VideoMeta,
    cfg: &AppConfig,
    raw_dir: Option<&Path>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f64, usize),
) -> Result<Vec<PlacedFrame>> {
    let (cols, _rows) = cfg.grid_spec();
    let cw = cell_width(cols);
    let native = cfg.native_paste;

    let mut child = ffmpeg_cmd(exe)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
        .arg("-i")
        .arg(video)
        .args(["-vf", &format!("fps={}", cfg.fps)])
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| "無法啟動 ffmpeg 解碼")?;

    let stdout = child.stdout.take().ok_or_else(|| anyhow!("拿不到 ffmpeg 輸出"))?;
    let mut reader = BufReader::with_capacity(1 << 20, stdout);

    let (w, h) = (meta.width, meta.height);
    let frame_bytes = (w as usize) * (h as usize) * 3;
    let mut buf: Vec<u8> = vec![0u8; frame_bytes];

    let expected = ((meta.duration.max(1.0) * cfg.fps as f64) as u64).max(1);
    let mut idx: u64 = 0;
    let mut prev_kept: Option<RgbImage> = None;
    let mut frames: Vec<PlacedFrame> = Vec::new();
    let started = Instant::now();

    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            bail!("已取消");
        }
        match reader.read_exact(&mut buf) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => {
                let _ = child.kill();
                return Err(e).context("讀取 ffmpeg 畫面失敗");
            }
        }

        let data = std::mem::take(&mut buf);
        buf = vec![0u8; frame_bytes];

        let raw = match RgbImage::from_raw(w, h, data) {
            Some(img) => img,
            None => break,
        };

        let time = idx as f64 / cfg.fps as f64;
        idx += 1;

        // 1) 先裁切
        let cropped = if cfg.roi_enabled {
            crop_roi(&raw, cfg.roi)
        } else {
            raw
        };

        // 2) 再判斷是否為靜止畫面
        //    原生模式 frames 裡存的就是原圖，直接拿上一張保留的來比，
        //    不必再額外留一份原圖基準（4K 一份就是 23.7MB）。
        let keep = if native {
            match frames.last() {
                None => true,
                Some(prev) => !cfg.smart_filter || should_keep(&prev.image, &cropped, cfg.sensitivity),
            }
        } else {
            match &prev_kept {
                None => true,
                Some(prev) => !cfg.smart_filter || should_keep(prev, &cropped, cfg.sensitivity),
            }
        };

        if keep {
            let index = frames.len() + 1;

            // 3) 原生模式的記憶體上限：邊抽邊擋，不能等整支抽完才發現爆掉
            if native && frames.len() >= NATIVE_MAX_FRAMES {
                let _ = child.kill();
                let per_mb = (cropped.width() as u64 * cropped.height() as u64 * 3) as f64 / 1e6;
                let total_mb = per_mb * NATIVE_MAX_FRAMES as f64;
                // 小影片別顯示成「約 0.0 GB」，看起來像在開玩笑
                let total = if total_mb >= 1000.0 {
                    format!("{:.1} GB", total_mb / 1000.0)
                } else {
                    format!("{:.0} MB", total_mb)
                };
                bail!(
                    "原生 100% 模式最多保留 {} 幀（{}×{}，一幀約 {:.1} MB，全部約 {} 記憶體）。\
                     建議先開啟智慧過濾、降低抽幀頻率，或縮短片段再跑。",
                    NATIVE_MAX_FRAMES,
                    cropped.width(),
                    cropped.height(),
                    per_mb,
                    total
                );
            }

            // 4) 單幀原圖先存檔：一定要在 resize 之前，
            //    否則存到的是已經被縮小的版本，Agent 放大看還是糊的。
            if let Some(dir) = raw_dir {
                save_png(&cropped, &dir.join(raw_frame_name(index)))?;
            }

            // 5) 原生模式 1:1 直接留著（move，不再 clone）；否則縮到單格寬度。
            //    濾鏡固定 Lanczos3：1600px 寬的全螢幕截圖縮到 750/500px 時，
            //    Nearest / Triangle 會讓小字筆畫斷掉，Lanczos3 還能保住對比。
            if native {
                frames.push(PlacedFrame {
                    image: cropped,
                    time,
                    index,
                });
            } else {
                let ch = cell_height(cw, cropped.width(), cropped.height());
                let scaled = imageops::resize(&cropped, cw, ch, RESIZE_FILTER);
                frames.push(PlacedFrame {
                    image: scaled,
                    time,
                    index,
                });
                prev_kept = Some(cropped);
            }
        }

        if idx % 5 == 0 {
            let p = (idx as f64 / expected as f64).clamp(0.0, 1.0);
            progress(p, frames.len());
        }
        // 保險：極長影片也不讓 UI 卡死
        if started.elapsed().as_secs() > 3600 {
            let _ = child.kill();
            bail!("單次轉換超過一小時，已中止");
        }
    }

    let _ = child.wait();
    progress(1.0, frames.len());
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dimensions_from_stream_line() {
        let line = "  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), \
                    yuv420p(tv, bt709, progressive), 1648x1080 [SAR 1:1 DAR 206:135], \
                    2649 kb/s, 30.18 fps, 30 tbr, 15360 tbn";
        assert_eq!(parse_dimensions(line), Some((1648, 1080)));
    }

    #[test]
    fn parses_duration() {
        let text = "  Duration: 00:00:19.24, start: 0.000000, bitrate: 2651 kb/s";
        let d = parse_duration(text).unwrap();
        assert!((d - 19.24).abs() < 0.01);
    }

    /// 原生模式的記憶體安全上限就是 120 幀（HANDOFF 7.5 路線二）。
    /// 動這個數字等於動安全邊界，要連同交接文件一起改。
    #[test]
    fn native_frame_cap_is_120() {
        assert_eq!(NATIVE_MAX_FRAMES, 120);
    }

    /// 單幀原圖檔名：`001.png`，編號跟大圖 `#N`、`PlacedFrame.index` 同一個流水號。
    #[test]
    fn raw_frame_names_are_three_digit_png() {
        use crate::engine::compose::raw_frame_name;
        assert_eq!(raw_frame_name(1), "001.png");
        assert_eq!(raw_frame_name(12), "012.png");
        assert_eq!(raw_frame_name(120), "120.png");
    }

    /// 用專案內的測試影片跑完整管線（解碼→過濾→拼圖→JPEG）。
    /// `cargo test --lib convert_sample_video -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn convert_sample_video() {
        use crate::engine::compose::{compose_page, page_filename, save_jpeg};
        use crate::engine::ffmpeg;
        use crate::config::AppConfig;

        let exe = ffmpeg::ensure().expect("ffmpeg 不可用");
        let video = std::path::Path::new("../DSH Tauri 2026-12-05 15-10-15.mp4");
        let meta = probe(&exe, video).expect("讀不到影片資訊");
        println!("meta = {meta:?}");

        let mut cfg = AppConfig::default();
        cfg.fps = 1;
        cfg.grid = "3x4".into();
        let cancel = AtomicBool::new(false);
        let frames = extract(&exe, video, &meta, &cfg, None, &cancel, |_, _| {})
            .expect("抽幀失敗");
        println!("kept {} frames", frames.len());
        assert!(!frames.is_empty(), "應該要抽到畫格");

        let out = std::path::Path::new("../artifacts/test_out");
        std::fs::create_dir_all(out).unwrap();
        for (i, chunk) in frames.chunks(12).enumerate() {
            let page = compose_page(chunk, 3, 4, false);
            let path = out.join(page_filename("dsh", i + 1, false));
            save_jpeg(&page, &path).expect("存檔失敗");
            println!("wrote {} ({}x{})", path.display(), page.width(), page.height());
        }
    }

    /// 產 2x3（單格 750px）的 JPG 92 與 PNG 各一張，肉眼比對細字清晰度。
    /// `cargo test --lib render_sample_2x3_formats -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn render_sample_2x3_formats() {
        use crate::config::AppConfig;
        use crate::engine::compose::{compose_page, page_filename, save_page};
        use crate::engine::ffmpeg;

        let exe = ffmpeg::ensure().expect("ffmpeg 不可用");
        let video = std::path::Path::new("../DSH Tauri 2026-12-05 15-10-15.mp4");
        let meta = probe(&exe, video).expect("讀不到影片資訊");
        let mut cfg = AppConfig::default();
        cfg.fps = 1;
        cfg.grid = "2x3".into();
        let cancel = AtomicBool::new(false);
        let frames = extract(&exe, video, &meta, &cfg, None, &cancel, |_, _| {})
            .expect("抽幀失敗");

        let (cols, rows) = cfg.grid_spec();
        std::fs::create_dir_all("../artifacts").unwrap();
        for png in [false, true] {
            let chunk = &frames[..frames.len().min(6)];
            let page = compose_page(chunk, cols, rows, false);
            let name = if png { "sample_grid_2x3.png" } else { "sample_grid_2x3.jpg" };
            let path = std::path::Path::new("../artifacts").join(name);
            save_page(&page, &path, png).expect("存檔失敗");
            println!("wrote {} ({}x{})", page_filename("sample", 1, png), page.width(), page.height());
        }
    }
}
