use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 全域熱鍵定義（停止錄影用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HotkeyDef {
    /// 主鍵，例如 `F9` / `PrintScreen` / `KeyR`（keyboard-types 的 `Code` 名稱）
    pub code: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Default for HotkeyDef {
    fn default() -> Self {
        Self {
            code: "F9".into(),
            ctrl: false,
            alt: false,
            shift: false,
        }
    }
}

impl HotkeyDef {
    /// 「開始錄影」熱鍵的預設值，刻意跟停止熱鍵（F9）分開。
    pub fn start_default() -> Self {
        Self {
            code: "F10".into(),
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    /// 「暫停／繼續」熱鍵的預設值（F8）。
    pub fn pause_default() -> Self {
        Self {
            code: "F8".into(),
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    /// 給 UI 顯示用，例如 `Ctrl+Shift+F9`
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        parts.push(pretty_code(&self.code));
        parts.join("+")
    }
}

fn pretty_code(code: &str) -> String {
    if let Some(rest) = code.strip_prefix("Key") {
        rest.to_string()
    } else if let Some(rest) = code.strip_prefix("Digit") {
        rest.to_string()
    } else if let Some(rest) = code.strip_prefix("Numpad") {
        format!("Num{rest}")
    } else {
        code.to_string()
    }
}

/// 全部參數都會永久寫入 `%APPDATA%\AgentGrid\config.json`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    // ── 錄影 ──
    /// 30 / 60 / 15
    pub rec_fps: u32,
    /// "native" | "1080" | "720"
    pub rec_resolution: String,
    /// "mp4" | "mp4hevc" | "mov" | "mkv" | "webm"
    pub rec_format: String,
    /// 全域停止熱鍵（預設 F9）
    pub hotkey: HotkeyDef,
    /// 全域「開始錄影」熱鍵（預設 F10）
    pub start_hotkey: HotkeyDef,
    /// 全域「暫停／繼續」熱鍵（預設 F8）
    pub pause_hotkey: HotkeyDef,
    /// 目前選定的錄影模式："fullscreen" | "area" | "window"
    pub record_mode: String,
    /// 錄製電腦系統聲音（WASAPI loopback，預設播放裝置）
    pub audio_system: bool,
    /// 錄製麥克風（預設錄音裝置）
    pub audio_mic: bool,

    // ── 抽幀 / 排版 ──
    /// 1 / 2 / 3 / 4 / 5 / 8
    pub fps: u32,
    /// "2x3" | "3x3" | "3x4" | "4x4" | "4x5"
    pub grid: String,
    /// 圖組輸出格式："jpg"（品質 92，預設）| "png"（無損，細字最銳利）
    pub grid_format: String,
    pub smart_filter: bool,
    /// 百分比：0.05 / 0.1 / 0.5 / 1.5（單像素灰階色差 > 8 的像素佔比）
    pub sensitivity: f64,

    // ── 原生畫質輸出（預設都關，維持 v1.0.0 行為）──
    /// 保持原生 100% 解析度拼貼：跳過 resize，單格 1:1 原始像素
    pub native_paste: bool,
    /// 另外把每一幀原圖單獨匯出到 `raw_frames/`（給 Agent 放大調閱用）
    pub export_raw_frames: bool,

    // ── 自動化 ──
    /// 舊版單一開關。只為了讓舊 `config.json` 平滑升級：
    /// 寫檔時會同步成另外兩個的 OR，新版程式不再讀它。
    pub auto_convert: bool,
    /// 選檔 / 拖曳影片後直接轉成網格圖
    pub auto_convert_file: bool,
    /// 錄影結束後直接轉成網格圖
    pub auto_convert_recording: bool,
    pub open_folder: bool,

    // ── 局部裁切（0.0 ~ 1.0 的相對座標）──
    pub roi_enabled: bool,
    pub roi: [f64; 4],

    // ── 輸出 ──
    /// 網格圖組輸出目錄（null = 影片旁）
    pub output_dir: Option<String>,
    /// 錄影存檔目錄（null = 系統「影片」資料夾）
    pub record_dir: Option<String>,
    /// 上次選檔的資料夾（對話框起點）
    pub last_dir: Option<String>,

    // ── 視窗 ──
    /// 上次視窗左上角（物理像素）
    pub window_pos: Option<[i32; 2]>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            rec_fps: 30,
            rec_resolution: "native".into(),
            rec_format: "mp4".into(),
            hotkey: HotkeyDef::default(),
            start_hotkey: HotkeyDef::start_default(),
            pause_hotkey: HotkeyDef::pause_default(),
            record_mode: "fullscreen".into(),
            audio_system: false,
            audio_mic: false,

            fps: 1,
            grid: "3x4".into(),
            grid_format: "jpg".into(),
            smart_filter: true,
            sensitivity: 0.1,
            native_paste: false,
            export_raw_frames: false,

            auto_convert: true,
            auto_convert_file: true,
            auto_convert_recording: true,
            open_folder: true,

            roi_enabled: false,
            roi: [0.0, 0.0, 1.0, 1.0],

            output_dir: None,
            record_dir: None,
            last_dir: None,

            window_pos: None,
        }
    }
}

impl AppConfig {
    /// 正規化：夾在合法範圍內，避免手改 JSON 造成 panic。
    pub fn sanitize(&mut self) {
        if self.fps == 0 || self.fps > 60 {
            self.fps = 1;
        }
        if !matches!(self.grid.as_str(), "2x3" | "3x3" | "3x4" | "4x4" | "4x5") {
            self.grid = "3x4".into();
        }
        if !matches!(self.grid_format.as_str(), "jpg" | "png") {
            self.grid_format = "jpg".into();
        }
        if !matches!(self.rec_fps, 15 | 30 | 60) {
            self.rec_fps = 30;
        }
        if !matches!(self.rec_resolution.as_str(), "native" | "1080" | "720") {
            self.rec_resolution = "native".into();
        }
        if !matches!(
            self.rec_format.as_str(),
            "mp4" | "mp4hevc" | "mov" | "mkv" | "webm"
        ) {
            self.rec_format = "mp4".into();
        }
        if !(self.sensitivity > 0.0 && self.sensitivity <= 100.0) {
            self.sensitivity = 0.1;
        }
        if self.hotkey.code.trim().is_empty() {
            self.hotkey = HotkeyDef::default();
        }
        if self.start_hotkey.code.trim().is_empty() {
            self.start_hotkey = HotkeyDef::start_default();
        }
        if self.pause_hotkey.code.trim().is_empty() {
            self.pause_hotkey = HotkeyDef::pause_default();
        }
        if !matches!(self.record_mode.as_str(), "fullscreen" | "area" | "window") {
            self.record_mode = "fullscreen".into();
        }

        // 舊欄位只當相容用，永遠跟兩個新開關保持同步（給舊版程式讀的）
        self.auto_convert = self.auto_convert_file || self.auto_convert_recording;

        if self
            .output_dir
            .as_deref()
            .map(|d| d.trim().is_empty())
            .unwrap_or(false)
        {
            self.output_dir = None;
        }
        if self
            .record_dir
            .as_deref()
            .map(|d| d.trim().is_empty())
            .unwrap_or(false)
        {
            self.record_dir = None;
        }

        let [x0, y0, x1, y1] = self.roi;
        let clamp01 = |v: f64| v.clamp(0.0, 1.0);
        let (x0, x1) = (clamp01(x0), clamp01(x1));
        let (y0, y1) = (clamp01(y0), clamp01(y1));
        self.roi = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];

        if let Some([x, y]) = self.window_pos {
            // 明顯離譜的座標直接丟掉，避免視窗跑到外太空
            if !(-20000..20000).contains(&x) || !(-20000..20000).contains(&y) {
                self.window_pos = None;
            }
        }
    }

    /// 還原預設參數，但保留視窗位置（不然視窗會突然跳走）。
    pub fn reset_keep_position(&mut self) {
        let pos = self.window_pos;
        *self = AppConfig::default();
        self.window_pos = pos;
    }

    pub fn grid_spec(&self) -> (u32, u32) {
        match self.grid.as_str() {
            "2x3" => (2, 3),
            "3x3" => (3, 3),
            "3x4" => (3, 4),
            "4x4" => (4, 4),
            "4x5" => (4, 5),
            _ => (3, 4),
        }
    }

    /// 輸出格式是不是 PNG（否則一律走 JPEG 92）。
    ///
    /// 原生 100% 拼貼會強制 PNG：既然都特意保留 1:1 原始像素了，
    /// 最後再讓 JPEG 咬一次細字邊緣就白費工。
    pub fn wants_png(&self) -> bool {
        self.grid_format == "png" || self.native_paste
    }
}

/// 設定檔位置：`%APPDATA%\AgentGrid\config.json`
pub fn config_path() -> PathBuf {
    if let Some(dir) = dirs::config_dir() {
        dir.join("AgentGrid").join("config.json")
    } else {
        PathBuf::from("config.json")
    }
}

/// 解析設定文字（含舊版升級與 BOM 容錯）。抽成純函式方便測試。
pub fn parse(text: &str) -> AppConfig {
    // 使用者用記事本之類的編輯過會多出 BOM，不剝掉的話整份設定會被當成壞檔
    let text = text.trim_start_matches('\u{feff}');
    // 先解析成 Value，才看得出「這份設定是不是舊版寫的」——自動化開關要靠這個平滑升級
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(raw) => match serde_json::from_value::<AppConfig>(raw.clone()) {
            Ok(mut parsed) => {
                let legacy = raw
                    .get("autoConvert")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(parsed.auto_convert);
                // 舊設定只有一顆 autoConvert：兩個新開關都繼承它
                if raw.get("autoConvertFile").is_none() {
                    parsed.auto_convert_file = legacy;
                }
                if raw.get("autoConvertRecording").is_none() {
                    parsed.auto_convert_recording = legacy;
                }
                // 舊設定沒有暫停鍵：預設 F8（不能吃 HotkeyDef::default() 的 F9，那會跟停止撞）
                if raw.get("pauseHotkey").is_none() {
                    parsed.pause_hotkey = HotkeyDef::pause_default();
                }
                parsed
            }
            Err(e) => {
                crate::util::trace(&format!("[config] 欄位解析失敗，改用預設值：{e}"));
                AppConfig::default()
            }
        },
        Err(e) => {
            crate::util::trace(&format!("[config] JSON 壞掉，改用預設值：{e}"));
            AppConfig::default()
        }
    }
}

pub fn load() -> AppConfig {
    let path = config_path();
    let existed = path.exists();
    let mut cfg = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text),
        Err(_) => AppConfig::default(),
    };
    cfg.sanitize();
    if !existed {
        let _ = save(&cfg);
    }
    cfg
}

pub fn save(cfg: &AppConfig) -> anyhow::Result<()> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(cfg)?;
    // 先寫 tmp 再 rename，避免斷電留下半個 JSON。
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_label_is_readable() {
        let h = HotkeyDef {
            code: "F9".into(),
            ctrl: true,
            alt: false,
            shift: true,
        };
        assert_eq!(h.label(), "Ctrl+Shift+F9");

        let k = HotkeyDef {
            code: "KeyR".into(),
            ctrl: false,
            alt: true,
            shift: false,
        };
        assert_eq!(k.label(), "Alt+R");
    }

    /// 開始熱鍵預設 F10、不能跟停止熱鍵撞在一起，舊設定也要自動補上。
    #[test]
    fn start_hotkey_defaults_to_f10() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.start_hotkey.code, "F10");
        assert_ne!(cfg.start_hotkey, cfg.hotkey);

        // 舊 config 完全沒有這個欄位
        let legacy = parse(r#"{ "hotkey": { "code": "F8" } }"#);
        assert_eq!(legacy.start_hotkey, HotkeyDef::start_default());
        assert_eq!(legacy.hotkey.code, "F8");

        // 手改 JSON 留空 → sanitize 補回預設
        let mut broken = AppConfig {
            start_hotkey: HotkeyDef {
                code: "  ".into(),
                ..HotkeyDef::start_default()
            },
            ..AppConfig::default()
        };
        broken.sanitize();
        assert_eq!(broken.start_hotkey, HotkeyDef::start_default());
    }

    #[test]
    fn reset_keeps_window_position() {        let mut cfg = AppConfig {
            fps: 5,
            output_dir: Some("D:\\out".into()),
            window_pos: Some([100, 200]),
            ..AppConfig::default()
        };
        cfg.reset_keep_position();
        assert_eq!(cfg.fps, 1);
        assert!(cfg.output_dir.is_none());
        assert_eq!(cfg.window_pos, Some([100, 200]));
        assert_eq!(cfg.hotkey, HotkeyDef::default());
    }

    #[test]
    fn sanitize_drops_insane_window_pos() {
        let mut cfg = AppConfig {
            window_pos: Some([999_999, -999_999]),
            ..AppConfig::default()
        };
        cfg.sanitize();
        assert!(cfg.window_pos.is_none());
    }

    #[test]
    fn sanitize_rejects_unknown_rec_format() {
        let mut cfg = AppConfig {
            rec_format: "avi".into(),
            ..AppConfig::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.rec_format, "mp4");

        for ok in ["mp4", "mp4hevc", "mov", "mkv", "webm"] {
            let mut c = AppConfig {
                rec_format: ok.into(),
                ..AppConfig::default()
            };
            c.sanitize();
            assert_eq!(c.rec_format, ok);
        }
    }

    #[test]
    fn legacy_auto_convert_is_split_into_two() {
        let cfg = parse(r#"{ "autoConvert": false }"#);
        assert!(!cfg.auto_convert_file);
        assert!(!cfg.auto_convert_recording);

        let fresh = parse(r#"{ "autoConvert": true, "autoConvertFile": false }"#);
        assert!(!fresh.auto_convert_file);
        assert!(fresh.auto_convert_recording);
    }

    /// 圖組格式只認 jpg / png，預設 jpg（檔案小、92 品質）。
    #[test]
    fn grid_format_accepts_jpg_and_png_only() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.grid_format, "jpg");
        assert!(!cfg.wants_png());

        let mut png = AppConfig {
            grid_format: "png".into(),
            ..AppConfig::default()
        };
        png.sanitize();
        assert_eq!(png.grid_format, "png");
        assert!(png.wants_png());

        let mut junk = AppConfig {
            grid_format: "webp".into(),
            ..AppConfig::default()
        };
        junk.sanitize();
        assert_eq!(junk.grid_format, "jpg");
    }

    /// 原生 100% 拼貼一律無損 PNG：不讓 JPEG 再咬一次細字邊緣。
    #[test]
    fn natives_paste_forces_png() {
        let plain = AppConfig::default();
        assert!(!plain.native_paste);
        assert!(!plain.export_raw_frames);

        let native = AppConfig {
            grid_format: "jpg".into(),
            native_paste: true,
            ..AppConfig::default()
        };
        assert!(native.wants_png(), "勾原生拼貼就該強制 PNG");
    }

    /// 舊 config.json 沒有這兩個欄位 → 一律 false，維持 v1.0.0 行為。
    #[test]
    fn legacy_json_without_native_flags_keeps_old_behavior() {
        let cfg = parse(r#"{ "grid": "3x4", "smartFilter": true }"#);
        assert!(!cfg.native_paste);
        assert!(!cfg.export_raw_frames);
        assert!(!cfg.wants_png());
    }

    #[test]
    fn grid_spec_supports_2x3() {
        let mut cfg = AppConfig {
            grid: "2x3".into(),
            ..AppConfig::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.grid, "2x3");
        assert_eq!(cfg.grid_spec(), (2, 3));
    }

    /// 舊 config.json 沒有 gridFormat → 補成 jpg，不要整份重置。
    #[test]
    fn legacy_json_without_grid_format_defaults_to_jpg() {
        let cfg = parse(r#"{ "grid": "2x3", "fps": 2 }"#);
        assert_eq!(cfg.grid_format, "jpg");
        assert_eq!(cfg.grid, "2x3");
        assert_eq!(cfg.fps, 2);
    }

    #[test]
    fn bom_prefixed_config_still_parses() {
        let cfg = parse("\u{feff}{ \"recResolution\": \"720\", \"audioSystem\": true }");
        assert_eq!(cfg.rec_resolution, "720");
        assert!(cfg.audio_system);
    }

    #[test]
    fn broken_json_falls_back_to_default() {
        let cfg = parse("{ this is not json");
        assert_eq!(cfg.rec_format, "mp4");
        assert_eq!(cfg.rec_resolution, "native");
    }

    #[test]
    fn legacy_flag_stays_in_sync() {
        let mut cfg = AppConfig {
            auto_convert_file: false,
            auto_convert_recording: true,
            ..AppConfig::default()
        };
        cfg.sanitize();
        assert!(cfg.auto_convert);
    }

    #[test]
    fn blank_dirs_are_dropped() {
        let mut cfg = AppConfig {
            output_dir: Some("   ".into()),
            record_dir: Some("".into()),
            ..AppConfig::default()
        };
        cfg.sanitize();
        assert!(cfg.output_dir.is_none());
        assert!(cfg.record_dir.is_none());
    }
}
