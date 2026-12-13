fn main() {
    tauri_build::build();

    println!("cargo:rerun-if-changed=binaries/ffmpeg.exe");
    // 前端是純靜態檔案（無打包器）：改 HTML/CSS/JS 也要重新嵌入資源
    println!("cargo:rerun-if-changed=../src");
    println!("cargo::rustc-check-cfg=cfg(has_bundled_ffmpeg)");

    let src = std::path::Path::new("binaries/ffmpeg.exe");
    if !src.exists() {
        println!("cargo:warning=binaries/ffmpeg.exe 不存在：抽幀會改用系統 PATH 的 ffmpeg");
        return;
    }

    let raw_len = std::fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    println!("cargo:rustc-env=FFMPEG_RAW_LEN={raw_len}");
    println!("cargo:rustc-cfg=has_bundled_ffmpeg");

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let dst = out_dir.join("ffmpeg.exe.zst");

    // 已經壓過就不重做（cargo 只在 binaries 變更時重跑本腳本）
    if let Ok(m) = std::fs::metadata(&dst) {
        if m.len() > 0 {
            return;
        }
    }

    let data = match std::fs::read(src) {
        Ok(d) => d,
        Err(e) => {
            println!("cargo:warning=讀取 ffmpeg.exe 失敗：{e}");
            return;
        }
    };
    // level 10：在編譯時間與體積間取平衡
    match zstd::encode_all(&data[..], 10) {
        Ok(compressed) => {
            if let Err(e) = std::fs::write(&dst, &compressed) {
                println!("cargo:warning=寫入 ffmpeg.exe.zst 失敗：{e}");
            }
        }
        Err(e) => println!("cargo:warning=壓縮 ffmpeg.exe 失敗：{e}"),
    }
}
