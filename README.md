# AgentGrid — 螢幕錄影 ➔ AI 網格大圖

**v1.2.0**｜Windows 桌面小工具：螢幕錄影 / 讀取既有影片 ➔ 抽幀 ➔ 過濾靜止畫面 ➔ 依實戰參數拼成
AI 視覺模型看得清楚的網格大圖（單張寬度鎖在 1500~1600px）。

- 技術棧：Rust + Tauri 2（無打包器，前端純 HTML/CSS/JS）
- 目標產物：單一免安裝 `.exe`（約 39.7MB）

## 目前進度（v1.2.0 完成）

| 項目 | 狀態 |
| --- | --- |
| Tauri 2 專案骨架、視窗尺寸鎖定（resizable/maximizable 關閉） | ✅ |
| 深色介面照截圖重刻（紅 `#F2485B` 主操作、卡片式排版） | ✅ |
| 底部按鈕不再被擠扁（`flex:0 0 auto` + 固定 40px 高度 + 視窗高度鎖在工作區內） | ✅ |
| 參數全部永久記憶（`%APPDATA%\AgentGrid\config.json`，變更即寫、重開即載） | ✅ |
| 視窗位置記憶（拖到哪、下次開就在哪；位置失效才回置中） | ✅ |
| 選檔 / 輸出目錄對話框記住上次資料夾 | ✅ |
| 停止／開始兩顆全域熱鍵可自訂（預設 F9 / F10，支援 Ctrl/Alt/Shift 組合） | ✅ |
| 還原預設設定按鈕（保留視窗位置） | ✅ |
| 選檔 / 拖放 / 指定目錄 / 開啟輸出資料夾 | ✅ |
| 抽幀後拼圖核心：過濾、ROI 裁切、2/3/4 欄動態格寬、分頁命名、紅底白字標籤 | ✅（含單元測試） |
| 影片解碼引擎（內嵌 ffmpeg，mp4/mov/mkv/avi/webm 全吃） | ✅ |
| 完整轉換流程（解碼→過濾→拼圖→輸出→開資料夾）＋進度事件＋取消 | ✅ |
| 圖組輸出格式 JPG（品質 92）/ PNG（無損） | ✅ |
| 縮圖一律 Lanczos3（細字縮小後仍保清晰） | ✅ |
| 排版 2x3 (6格) 大格模式（單格 750px、總寬 1548px） | ✅ |
| 螢幕錄影（WGC 擷取含游標 + Media Foundation H.264/HEVC 硬編碼） | ✅ 全螢幕 |
| 框選區域錄影（半透明遮罩拖曳 → ffmpeg gdigrab 只錄選取範圍） | ✅ |
| 單一視窗錄影（滑鼠懸停吸附、點擊鎖定、顯示標題與尺寸） | ✅ |
| 錄影控制條（秒數 / 停止）、全域熱鍵、主視窗自動最小化、錄完自動載入 | ✅ |
| 錄影格式 mp4 / mp4(H.265) / mkv（remux）/ webm（VP9 重編碼） | ✅ |
| 影片第一幀 ROI 框選視窗（拖紅框、百分比座標、套用回寫） | ✅ |
| 單一 exe 打包（`cargo build --release --no-bundle` 等價） | ✅ 約 39.7MB |
| 原生 100% 解析度拼貼（跳過 resize、1:1 原始像素、強制 PNG） | ✅ v1.1.0 |
| 原生畫質單幀匯出（`raw_frames/001.png`…，編號對應大圖 `#N`） | ✅ v1.1.0 |
| 原生模式記憶體安全上限（120 幀，超過即中止並提示） | ✅ v1.1.0 |
| 主視窗雙欄重構：左媒體卡＋右分頁設定（錄影 / 網格） | ✅ v1.2.0 |
| 影片第一幀縮圖預覽（內嵌 ffmpeg 抽幀，HEVC 也支援，帶快取） | ✅ v1.2.0 |
| 即時音量條：系統聲 / 麥克風雙軌 VU（待機即監聽、錄影中同步） | ✅ v1.2.0 |
| 系統匣三態圖示＋頂部自動收合膠囊＋視窗防擷取 | ✅ v1.1.0 |

## 目錄結構

```
agent-grid/
├─ src/                       前端（Tauri frontendDist 直接指這裡）
│  ├─ index.html
│  ├─ styles.css              深色主題、卡片、按鈕、核取方塊
│  ├─ app.js                  設定讀寫、拖放、IPC 綁定
│  ├─ recbar.html/.js/.css    置頂錄影控制條（秒數／停止）
│  └─ roi.html/.js/.css       ROI 框選視窗
├─ src-tauri/
│  ├─ tauri.conf.json         視窗 780x920 邏輯、不可縮放/最大化
│  ├─ capabilities/           權限（dialog / opener / global-shortcut）
│  ├─ binaries/               內嵌 ffmpeg（不進版控）
│  └─ src/
│     ├─ lib.rs               啟動、DPI 宣告、視窗定位、全域熱鍵
│     ├─ config.rs            AppConfig + JSON 持久化（tmp→rename 防斷電）
│     ├─ commands.rs          IPC：設定、選檔、錄影、轉換、ROI
│     ├─ recorder.rs          WGC 螢幕／單一視窗擷取 + MF 硬體編碼
│     ├─ ffmpeg_rec.rs        區域錄影（gdigrab）與容器轉換
│     ├─ audio.rs             系統聲／麥克風混音
│     ├─ region_overlay.rs    原生 GDI 遮罩：框選區域 + 滑鼠懸停選視窗
│     ├─ util.rs              輸出路徑解析、檔案總管開啟、選檔對話框
│     └─ engine/
│        ├─ compose.rs        核心：灰階差異過濾、ROI 裁切、網格拼圖、JPG/PNG
│        ├─ decode.rs         ffmpeg 抽幀 + Lanczos3 縮圖
│        └─ font.rs           5x7 點陣字型（標籤用，不背字型檔）
└─ artifacts/                 開發期截圖與樣張（不進版控）
```

## 關鍵參數（已照規格實作）

- 單格寬度：**2 欄 = 750px**（總寬 2×750+3×16 = 1548）、**3 欄 = 500px**（1564）、**4 欄 = 380px**（1600）
- 邊距 **16px `#1C1C1E`**、標籤 **`#DC2626` 紅底白字**
- 輸出格式：**JPG 品質 92**（預設，檔小且文字無明顯壓縮毛邊）或 **PNG 無損**（細字最銳利）
- 縮圖濾鏡：**`FilterType::Lanczos3`**（全專案共用 `compose::RESIZE_FILTER`）
- 靜止畫面判定：相鄰幀「單像素灰階差 > 8 的像素佔比」> 靈敏度（預設 0.1%）
- 流程順序：**先 ROI 裁切 → 再算灰階差異 → 再拼貼**（避免空白區干擾判定）
- 超過單頁格數自動分頁：`{影片名}_grid_01.jpg` / `.png`

## 原生畫質輸出（v1.1.0）

兩顆獨立勾選，**預設都不勾**（維持 v1.0.0 行為），狀態自動記憶：

| 勾選 | 行為 |
| --- | --- |
| ① 保持原生 100% 解析度拼貼 | 完全跳過 resize，單格 = 原圖 1:1 像素；**強制無損 PNG**（格式下拉會鎖住） |
| ② 同時匯出原生畫質單幀 | 輸出資料夾建立 `raw_frames/001.png`、`002.png`…，每張是原圖，編號對應大圖 `#1`、`#2` |

- 1280×720、3x3 排版實測：原生大圖 **3904×2296**（= 3×1280+4×16 寬），未勾時 1564×979
- 只想拿單幀、不想大圖變胖？只勾② 即可：大圖照舊縮圖，但 `raw_frames/` 仍是原圖
- **原生模式記憶體上限 120 幀**：4K 一幀約 23.7MB，120 幀 ≈ 2.8GB。超過會直接中止並提示
  實際尺寸與估算用量，不會讓程式吃到 OOM。長片請先開智慧過濾、降 fps 或縮短片段
- `raw_frames/` 每次轉換前會清掉舊的 png，避免上次的殘檔讓 Agent 對錯編號

## Rust Crates

| crate | 用途 |
| --- | --- |
| `tauri` 2.13 / `tauri-build` / `tauri-plugin-dialog` / `tauri-plugin-opener` / `tauri-plugin-global-shortcut` | 視窗、IPC、選檔、開啟資料夾、F9 |
| `windows-capture` 2.0.1 | WGC 螢幕擷取 + 內建 Media Foundation 硬體編碼（含滑鼠游標） |
| `windows` 0.101 | Win32：DPI、SetWindowPos、Media Foundation |
| `image` 0.25（jpeg/png） | 縮放（Lanczos3）、裁切、JPEG 編碼 |
| `rayon` | 抽幀/縮放平行化 |
| `serde` / `serde_json` | 設定檔 |
| `parking_lot` / `crossbeam-channel` / `chrono` / `anyhow` / `thiserror` / `dirs` / `env_logger` | 狀態、執行緒、時間、錯誤、路徑、日誌 |

## ffmpeg（抽幀解碼）

- `src-tauri/binaries/ffmpeg.exe`（gyan.dev essentials build 9.1，約 110MB）**不進版控**
- `build.rs` 用 zstd 壓成 **34.6MB** 內嵌進 exe
- 首次啟動釋放到 `%LOCALAPPDATA%\AgentGrid\bin\ffmpeg.exe`（之後直接重用，比對檔案大小）
- 目前 debug exe ≈ **53MB**，release 會再小一些
- ⚠️ gyan essentials 是 **GPL build**；若之後要公開發佈，建議換成 LGPL build 或附上 ffmpeg 授權/源碼連結

## 設定記憶與熱鍵

- 所有參數（錄影、抽幀、排版、勾選、ROI、輸出目錄）即時寫入
  `%APPDATA%\AgentGrid\config.json`（先寫 `.tmp` 再 rename，斷電不會留半份）
- **視窗位置**：`Moved` 事件會記錄左上角物理座標（900ms 節流寫檔），
  下次啟動沿用；若記住的位置已不在工作區內就自動回到置中
- **選檔 / 指定目錄**：對話框記住上次使用的資料夾（`lastDir`）
- **停止熱鍵**：點介面上的熱鍵按鈕 → 按下想用的鍵即可，支援 `Ctrl/Alt/Shift` 組合，
  存成 `{ code, ctrl, alt, shift }`（主鍵名稱就是 `KeyboardEvent.code`，例如 `F9` / `KeyR` / `PrintScreen`）；
  註冊失敗（被其他程式占用）會直接顯示錯誤，不會偷偷失效
- **還原預設設定**：一鍵把參數回復出廠值，但保留視窗位置（免得視窗突然跳走）
- 前端存設定時不會覆蓋 `windowPos` / `lastDir`，那兩個由後端維護

## 錄影設計要點

- 全螢幕：`windows-capture` 的 WGC（`CursorCaptureSettings::WithCursor` 保證游標入鏡）+ Media Foundation H.264（MPEG4 容器）
- 區域：`ffmpeg -f gdigrab -offset_x/-offset_y/-video_size` 只抓選取範圍（含游標），
  編碼優先 NVENC，偵測不到才退回 libx264；停止是把 `q` 寫進 ffmpeg stdin，讓它自己收尾
- 停止可靠性的關鍵：encoder 放在 `Arc<Mutex<Option<VideoEncoder>>>`，
  由外部 `take()` 後 `finish()`，所以就算畫面完全靜止、WGC 不送幀，檔案仍收得乾淨
- **所有視窗建立與 WinRT 呼叫都丟到一般執行緒**：在 Tauri 的 IPC 執行緒直接
  `WebviewWindowBuilder::build()` 或 `Monitor::primary()` 會死鎖（實測會整個卡住），
  因此 command 只做參數驗證後派工給背景執行緒
- 控制條視窗先以 `visible(false)` 建立、等 WebView 畫好再 `show()`，避免閃出白底/灰底方塊
- 這台機器的 WGC 不支援切換擷取邊框（`DrawBorderSettings::WithoutBorder` 會報錯），因此沿用系統預設
- mkv 用 `ffmpeg -c copy` remux（零損失、秒級）；webm 走 `libvpx-vp9 -crf 32` 重編碼（較慢）

## ROI 框選視窗

- 點「框選範圍...」→ `pick_roi` 用 ffmpeg 抽第一幀到 `%TEMP%\AgentGrid\roi_frame.png`
  → 開 `roi` 視窗（`roi.html`），透過 asset protocol 顯示
- 拖曳畫紅框 → 即時顯示百分比座標與像素尺寸 → 「套用」寫回 config 並自動勾選 ROI
- 確認後才執行「先 ROI 裁切 → 再算灰階差 → 拼貼」的流程

## 打包

```powershell
cd src-tauri
cargo build --release
```

前端是純靜態、編譯期嵌入，`cargo build --release` 就會把最新前端一起打進 exe，
不需要 `node_modules`（原本那條 `node node_modules/@tauri-apps/cli/tauri.js` 在沒裝依賴的機器會 `MODULE_NOT_FOUND`）。

產出：`src-tauri/target/release/agent-grid.exe`（單一檔案，約 **39.7MB**）
第一次啟動會把內嵌的 ffmpeg 解壓到 `%LOCALAPPDATA%\AgentGrid\bin\ffmpeg.exe`（約 105MB）。

## 開發指令

```powershell
cd src-tauri
cargo run            # 開發啟動
cargo test --lib     # 單元測試（42 個）
cargo test --lib render_sample_grid -- --ignored   # 產出合成樣張
cargo test --lib render_sample_2x3_formats -- --ignored   # 產出 2x3 JPG/PNG 樣張
cargo test --lib convert_sample_video -- --ignored --nocapture  # 用專案內測試影片跑完整管線
pnpm tauri build     # 打包（NSIS）
```

> 注意：若 `pnpm` shim 故障（直接空跑或報 `Join-Path` 錯），改用 Node 直接執行 pnpm 核心腳本：
> `node "<pnpm 安裝路徑>\bin\pnpm.cjs" install`。