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

## 下一步

- 等風看過膠囊的視覺細節（寬度、毛玻璃、按鈕間距都在 `hud.rs` 常數與 `recbar.css`）。
- 若要固定顯示 tray 圖示（不進隱藏區）得動使用者 registry，先不做。
- release 版還沒重建：確認這輪沒問題後 `cargo build --release --offline` 更新桌面捷徑那顆。
- 舊的 `commands::pick_window_to_record` 等流程不變，但之後若新增視窗記得也套 `hide::hide_from_capture`。

## 索引

- 踩過的坑（依症狀查）：[`docs/PITFALLS.md`](PITFALLS.md)
- 架構決策：[`docs/adr/`](adr/)
- 改了什麼：`git log`
- 各階段進度：`git log --oneline`（舊版 HANDOFF 的歷史已移除）