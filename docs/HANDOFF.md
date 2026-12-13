# AgentGrid 交接

> 最後更新：2026-12-13 11:50（Asia/Taipei）

## 現在狀態

- 版本 **v1.1.0**（tag 已發佈），分支 `main`，最近 commit `2165807`
- 定位：Windows 桌面小工具 —— 螢幕錄影 / 讀影片 → 抽幀 → 拼成 AI 看得清楚的網格大圖
- 技術：Rust + Tauri 2，前端純 HTML/CSS/JS（無打包器），單一 exe
- 錄影：三模式（全螢幕 / 框選區域 / 視窗）、五種容器、系統聲＋麥克風、
  F9 開始 / F10 停止 / F8 暫停（三顆都可在設定頁改）、暫停時間軸源頭扣除、
  錄影控制列不被錄進成品

### 常用指令

```powershell
cd src-tauri
cargo test --offline --lib   # 43 passed / 7 ignored
cargo build --release --offline
# 成品：src-tauri/target/release/agent-grid.exe（桌面捷徑指這裡）
```

### 兩個必知的環境前提

1. **錄 elevated 遊戲（如「卡厄思夢境」/ ssr-stove-shield）時，AgentGrid 必須用管理員身分執行**，
   否則 WGC 受 UIPI 限制抓不到該視窗畫面（錄出來只有桌面）。
2. `vendor/windows-capture` 是本地改過的 crate（加了 `set_timestamp_offset`），
   `src-tauri/Cargo.toml` 用 `[patch.crates-io]` 指過去。**不要刪掉這個目錄**，
   否則依賴會退回 registry 版本、暫停時間軸補償失效。

## 下一步（下一階段，尚未開工）

把右上角懸浮狀態字卡重構成「工作列圖示動態變色 ＋ 頂部自動收合膠囊」，
並確保 Windows 10 上任何控制列都不會被 WGC 錄進影片。

### 1. Win10 防錄影隱藏

- 主視窗與膠囊視窗建立/顯示時呼叫 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)`（`0x00000011`）。
- 舊版 Win10 若回傳失敗，fallback `WDA_MONITOR`（`0x00000001`）：使用者看得到、WGC 錄不到。
- 現況：目前只有 recbar 套了這個屬性（`commands::hide_from_capture`），主視窗還沒。

### 2. 系統工作列圖示（Tauri 2 tray）

- 純 Rust 動態生成 32x32 RGBA 圓形圖示，不需圖檔。
- 顏色與 tooltip 同步狀態：待機灰／錄影中紅（tooltip「● 錄影中 - 00:12」）／暫停琥珀（「⏸ 已暫停 - 00:12」）。
- 右鍵選單：暫停/繼續（F8）、停止並儲存、顯示主視窗。

### 3. 頂部自動收合膠囊

- 位置：螢幕正上方置中（y = 0），`decorations:false`、`transparent:true`、`alwaysOnTop:true`、`focusable:false`，同樣套 `WDA_EXCLUDEFROMCAPTURE`。
- 展開態：高 30px 圓角膠囊、半透明毛玻璃；只放狀態燈（紅呼吸燈／黃 ⏸）、等寬字體累計時間、`[⏸ / ▶]` 與 `[⏹]` 兩個極簡按鈕（快捷鍵放 title）。
- 自動收合：滑鼠離開 2000ms 且錄影/暫停中 → 縮成 48x6 圓角小藥丸，只留紅/黃指示燈。
- 展開時機：滑鼠移近細條、或按 F8 切換狀態（快捷鍵觸發則顯示 2 秒後若無滑鼠停留再收合）。
- 待機（未錄影）直接隱藏膠囊視窗。

### 收尾提醒

- 這階段會動到 `tauri.conf.json`、視窗管理與前端狀態事件，記得先確認 tray 權限設定。
- 改完請自己確認：待機/錄影/暫停三態的圖示、tooltip、膠囊收合行為，以及主視窗是否也該隱藏擷取。

## 索引

- 踩過的坑（依症狀查）：[`docs/PITFALLS.md`](PITFALLS.md)
- 架構決策：[`docs/adr/`](adr/)
- 改了什麼：`git log`
- 各階段進度：`git log --oneline`（舊版 HANDOFF 的歷史已移除）