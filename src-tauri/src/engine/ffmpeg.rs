//! ffmpeg 執行檔管理：內嵌（zstd 壓縮）→ 首次啟動釋放到
//! `%LOCALAPPDATA%\AgentGrid\bin\ffmpeg.exe`，之後直接重用。

use std::path::PathBuf;

#[cfg(has_bundled_ffmpeg)]
static BUNDLED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ffmpeg.exe.zst"));

#[cfg(has_bundled_ffmpeg)]
fn bundled_raw_len() -> u64 {
    env!("FFMPEG_RAW_LEN").parse().unwrap_or(0)
}

fn bin_dir() -> PathBuf {
    crate::util::app_data_dir().join("bin")
}

/// 取得可用的 ffmpeg 路徑。
pub fn ensure() -> anyhow::Result<PathBuf> {
    let dir = bin_dir();
    let exe = dir.join("ffmpeg.exe");

    #[cfg(has_bundled_ffmpeg)]
    {
        let want = bundled_raw_len();
        let cached = std::fs::metadata(&exe)
            .map(|m| want == 0 || m.len() == want)
            .unwrap_or(false);
        if cached {
            return Ok(exe);
        }

        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join("ffmpeg.new.exe");
        {
            let mut decoder = zstd::Decoder::new(BUNDLED)?;
            let mut file = std::fs::File::create(&tmp)?;
            std::io::copy(&mut decoder, &mut file)?;
        }
        // 舊檔可能正在被使用，rename 失敗就退回直接用新檔
        if std::fs::rename(&tmp, &exe).is_err() {
            std::fs::copy(&tmp, &exe).ok();
            let _ = std::fs::remove_file(&tmp);
        }
        if exe.exists() {
            return Ok(exe);
        }
    }

    // 沒內嵌就找系統 PATH
    if let Ok(path) = which_ffmpeg() {
        return Ok(path);
    }

    anyhow::bail!("找不到 ffmpeg（既沒有內嵌版本，PATH 也沒有）")
}

fn which_ffmpeg() -> anyhow::Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("ffmpeg.exe");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("PATH 中沒有 ffmpeg.exe")
}
