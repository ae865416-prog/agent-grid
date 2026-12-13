# AgentGrid 交接

> 最後更新：2026-12-13 12:40（Asia/Taipei）

## 現在狀態

- 版本 **v1.1.0**（tag 已發佈），分支 `main`，最近 commit `98f97c8` ＋ 本階段未提交變更
- 定位：Windows 桌面小工具 —— 螢幕錄影 / 讀影片 → 抽幀 → 拼成 AI 看得清楚的網格大圖
- 技術：Rust + Tauri 2，前端純 HTML/CSS/JS（無打包器），單一 exe
- 錄影：三模式（全螢幕 / 框選區域 / 視窗）、五種容器、系統聲＋麥克風、
  F8 開始 / F9 暫停 / F10 停止（三顆都可在設定頁改）、暫停時間軸源頭扣除、
  錄影控制列不被錄進成品

### 常用指令

```powershell
cd src-tauri
cargo test --offline --lib   # 49 passed / 7 ignored
cargo build --release --offline
# 成品：src-tauri/target/release/agent-grid.exe（桌面捷徑指這裡）
```

### 兩個必知的環境前提

1. **錄 elevated 遊戲（如「卡厄思夢境」/ ssr-stove-shield）時，AgentGrid 必須用管理員身分執行**，
   否則 WGC 受 UIPI 限制抓不到該視窗畫面（錄出來只有桌面）。
2. `vendor/windows-capture` 是本地改過的 crate（加了 `set_timestamp_offset`），
   `src-tauri/Cargo.toml` 用 `[patch.crates-io]` 指過去。**不要刪掉這個目錄**，
   否則依賴會退回 registry 版本、暫停時間軸補償失效。

## 本階段已完成（2026-12-13）：tray ＋ 頂部膠囊 ＋ 防錄影隱藏

### 1. 防錄影隱藏 — `src-tauri/src/hide.rs`

- 錄影開始時，**主視窗與膠囊**都套 `WDA_EXCLUDEFROMCAPTURE`（Win10 2004+）；
  失敗才退回 `WDA_MONITOR`（舊版 Win10：使用者看得到，成品裡是一塊黑）。
- 錄影結束（`commands::close_recbar`）會把主視窗恢復成可擷取（`show_in_capture`），
  所以**平常**要截 AgentGrid 介面回報問題是正常的，只有錄影中才會隱形。
- 已實測：錄影中 DPI-aware 全螢幕截圖，膠囊完全不見。
- 除錯開關：環境變數 `AGENTGRID_SHOW_CAPTURE=1` 可以整段跳過（要截圖看 UI 時用）。

### 2. 系統工作列圖示 — `src-tauri/src/tray.rs`

- 純 Rust 畫 32x32 RGBA：待機灰 / 錄影紅 / 暫停黃（暫停時中間兩道深色直槓）。
- tooltip：`AgentGrid · 錄影中 00:12`，每秒巡一次，**只有狀態或秒數變了才重畫**。
- 右鍵選單：顯示主視窗 / 開始錄影（全螢幕）/ 暫停·繼續 / 停止錄影 / 結束。
- 左鍵點圖示 = 叫回主視窗。
- ⚠️ `build()` 回傳的 `TrayIcon` 一定要留著（現在存 static `TRAY`）；
  它是引用計數的，drop 掉最後一份就等於把圖示從通知區域移除。
- ⚠️ Windows 11 預設會把新圖示收進右下角「^」的隱藏區，不是 bug。

### 3. 頂部自動收合膠囊 — `src-tauri/src/hud.rs` ＋ `src/recbar.{html,css,js}`

- 尺寸 224x34、圓角半透明，貼主螢幕工作區頂端置中；滑鼠離開 2 秒 → 縮成 48x6 小藥丸
  （紅／黃），滑鼠回到頂部中央附近、或按暫停熱鍵切換狀態時再展開。
- 待機（沒錄影）時整個視窗關掉，不佔位。
- 時間由前端自己計時，暫停時凍結；`recording-paused` 事件會讓前端跟後端對齊。
- 幾何**全部用物理像素**算，設定完還會回讀 `outer_position/outer_size` 校正；
  這台 150% 縮放，混用邏輯座標會把膠囊丟到螢幕右邊（詳見 PITFALLS）。
- 停止鈕、暫停鈕圖示化（⏸ / ▶ / ⏹），快捷鍵資訊放 `title`。

### 驗證方式（都跑過）

```powershell
# 只看控制列，不真的錄影
$env:AGENTGRID_TEST_RECBAR=1

# 真的錄 12 秒，第 3 秒暫停、停 5 秒（驗紅→黃→紅與 tray 狀態）
$env:AGENTGRID_TEST_RECORD=12; $env:AGENTGRID_TEST_PAUSE_AT=3; $env:AGENTGRID_TEST_PAUSE_HOLD=5
```

驗證小抄：截圖時務必用 DPI-aware 的方式抓，不然量到的位置全部會對不上（PITFALLS 有寫）。


## 本階段已完成（2026-12-13 下半場）：主視窗雙欄重構 + 影片預覽

### 4. 影片預覽（`commands::get_video_preview_info`）

- 選檔後由 Rust + ffmpeg 抽第一幀（`-ss 0.100`，失敗自動退回 `-ss 0`），存成 640 寬 JPG 到 `%TEMP%`。
- 縮圖檔名用「影片路徑＋大小＋mtime」hash 快取，同一支影片不會重抽。
- 回傳 `thumbPath / durationText / resolutionText / fileSizeText`，前端用 `convertFileSrc()` 轉 `asset://` 顯示。
  → HEVC 在 Win10 的 `<video>` 解不開，所以**不要**想改用影片元素做預覽。
- `tauri.conf.json` 的 `assetProtocol.scope` 目前是 `["**"]`（全部可讀）；之後若要收緊，記得保留 `$TEMP/**`，否則縮圖會載不到。

### 5. 前端：左右雙欄工作區

- 視窗預設 **980×640**（最小 860×580、可縮放），`100vh` grid 佈局，正常尺寸下**零捲軸**。
- 左欄：媒體卡（未載入＝虛線拖曳框；已載入＝滿版 `object-fit: cover` 縮圖＋ hover 播放鈕與「更換影片」提示）
  → 檔名＋ `[解析度] [時長] [大小]` 三顆 badge → 儲存位置卡（路徑 ellipsis＋`title` 完整路徑）。
- 右欄：`[🔴 螢幕錄影]` / `[🧩 AI 網格大圖]` 分段切換（選擇會記在 localStorage），
  熱鍵以 `kbd` keycap 直接標在按鈕上（會跟設定頁同步，成功時不再顯示重複的灰字說明），
  長句說明全部收進選項旁的 `(?)` 懸浮提示（`.hint-dot[data-tip]`）。
- 底部 Action Bar：左側狀態燈、右側開啟資料夾 / 取消 / 開始轉換。

### 驗證方式

```powershell
cd src-tauri
cargo test --offline --lib      # 49 passed
cargo build --offline           # 前端改動會自動重新嵌入（build.rs 有監看 ../src）
```

實測小抄（自動化用）：

- 截自家視窗千萬別用一般截圖：用 `PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT=2)` 才不會被其他視窗蓋住。
- 選檔對話框自動化：`Set-Clipboard` 放好影片路徑 → 點 dropzone → 找到 `#32770` 對話框 → Ctrl+V、Enter。
## 本階段已完成（2026-12-13 晚）：即時音量條 + 版面精修

### 6. 即時音量條（System / Mic）

- 峰值換算只有一份：`audio::peak_to_percent()`，把線性峰值對應到 -60dB~0dB → 0~100。
- **錄影中**：`mix_loop` 每 40ms 把兩路峰值 emit `audio-levels {system, mic}`；暫停與收尾會補一次 `(0,0)`。
- **待機預覽**：`AudioMonitor` 開 WASAPI 讀峰值但**不寫 WAV**，前端 `set_audio_monitor` 依勾選開關；
  `start_audio()` 會先 `stop_monitor()` 讓出裝置，錄影結束再依設定接回來（錄影中前端呼叫會被忽略）。
- 前端兩條軌道是「固定漸層 + 遮罩」：漸層貼在整條軌道上，遮罩從目前音量往右蓋，
  所以低音量只會看到綠色、過 70% 才轉黃、接近滿格才紅。未勾選的音軌整條半透明。

### 7. 版面精修（依 2026-12-13 需求）

- 視窗 `960×530`（最小 860×500）。
- 左欄媒體卡 `flex: 1; min-height: 220px`、右欄面板 `flex: 1`，兩邊都撐滿不再留大片空白。
- 所有 `(?)` 徽章都有 `?` 字（`#9ca3af`）；tooltip 改成**向上**彈出、面板拿掉 `overflow: hidden`，不再被裁切。
- 「開始 / 暫停 / 停止」右側那排重複熱鍵列已刪除；要改鍵直接點按鈕上的 keycap 徽章。
- 注意：作者樣式（`display:flex`）會蓋掉 `[hidden]`，`styles.css` 已加 `[hidden]{display:none!important}`。

### 開發用環境變數（僅 debug 版）

- `AGENTGRID_TEST_VIDEO=<影片路徑>`：啟動後直接餵一支影片給前端（驗預覽）。
- `AGENTGRID_TEST_RECORD=1`：啟動 2.5 秒後自動錄影、9 秒後停止（驗錄影中音量條）。
## 下一步

- 等風看過新版雙欄介面的間距與比例（`.panel` 目前是高度自適應，右欄下方刻意留白）。
- 右欄在最小視窗（860×580）下要再確認一次沒有捲軸。
- 膠囊/tray 那組沒有改動，維持原樣。
- release 版已隨本階段重建，桌面捷徑即為最新版。

## 索引

- 踩過的坑（依症狀查）：[`docs/PITFALLS.md`](PITFALLS.md)
- 架構決策：[`docs/adr/`](adr/)
- 改了什麼：`git log`
- 各階段進度：`git log --oneline`（舊版 HANDOFF 的歷史已移除）