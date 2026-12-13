# 踩坑索引

> 只記「症狀 → 原因 → 解法」。歷史脈絡查 `git log`，決策查 `docs/adr/`。

## 錄影 / 擷取

| 症狀 | 原因 | 解法 | 位置 |
| --- | --- | --- | --- |
| 錄 1080 只錄到畫面左上角 | WGC 送來的是來源原生尺寸，MF 不會縮放只會裁切 | 一律用來源尺寸編碼，縮放留到收尾 ffmpeg | `recorder::make_encoder` |
| 4K + H.264 + 60fps 建編碼器失敗 `0xC00D6D60` | MF H.264 吃不下 Level 5.2 的 MaxMBPS | `fit_fps()` 超標降 30fps，UI 提示「要 60fps 請選 H.265」 | `recorder::fit_fps` |
| 錄影控制列被錄進影片 | 它就是螢幕上的一個視窗 | `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` | `commands::hide_from_capture` |
| 想截圖驗證 recbar 卻只拍到桌面 | 同上，排除擷取對所有截取 API 都生效（含 BitBlt） | 這不是 bug，UI 只能人眼驗 | — |
| 暫停後影片中間卡一段空白 | 幀時間戳是 QPC 牆鐘時間，暫停不送幀仍會留 gap | 恢復後把累計暫停時長從時間戳扣掉 | `recorder::PauseClock` + vendored crate |
| 想自訂幀時間戳卻改不動 | `windows-capture::send_frame` 把 `frame.timestamp()` 寫死 | vendor 一份，加 `set_timestamp_offset()` | `vendor/windows-capture/src/encoder.rs` |
| 錄 elevated 遊戲只有桌面、沒有遊戲畫面 | UIPI 讓普通權限的 WGC 抓不到較高完整性層級的視窗 | AgentGrid 用管理員身分執行 | 執行方式 |
| 全螢幕獨占遊戲熱鍵完全沒反應 | `RegisterHotKey` 靠 `WM_HOTKEY`，獨占時收不到 | `WH_KEYBOARD_LL` 低階鉤子當第二套，兩套共用 200ms 去重 | `hotkey_hook.rs` |
| 熱鍵兩套都收到、停止被執行兩次 | RegisterHotKey 與低階鉤子同時觸發 | `hotkey_hook::allow()` 去重（啟動 500ms 內不判斷） | `hotkey_hook::allow` |
| 停止錄影會把全螢幕遊戲踢出去 | 沒在錄影也 `set_focus` 主視窗 | `recorder` 為 None 就直接 return | `commands::stop_recording` |

## 音訊

| 症狀 | 原因 | 解法 | 位置 |
| --- | --- | --- | --- |
| 暫停恢復瞬間爆音 / 延遲 | 裝置緩衝在暫停期間繼續累積 | 恢復前 Flush 兩路 `IAudioCaptureClient` + 重設 resampler 相位 | `audio::Track::flush` |
| 聲音比畫面早 | WASAPI 初始化比 WGC 慢 | 記錄第一筆 PCM 時間，差 ≥30ms 用 `-itsoffset` 補 | `commands::finish_recording` |
| 成品尾端被切掉 | `-shortest` 以較短的軌為準 | 移除 `-shortest` | `finish_recording` |

## 設定 / 前端

| 症狀 | 原因 | 解法 | 位置 |
| --- | --- | --- | --- |
| 新增熱鍵欄位後，暫停鍵變成 F9 跟停止撞 | `serde(default)` 用到 `HotkeyDef::default()` 而不是該欄位的預設 | `config::parse` 檢查 JSON 缺欄位時明確指定預設值 | `config::parse` |
| 兩顆目錄按鈕一點就整窗凍住 | `parking_lot::Mutex` 不可重入，同一行暫存 guard 又 lock 一次 | 抽出純函式 `dialog_start_dir`，一把鎖只 lock 一次 | `commands::dialog_start_dir` |
| 視窗位移把視窗拖到螢幕外 | 記住的位置沒驗證 | `decide_position` 檢查是否還在實際工作區內 | `lib::decide_position` |
| 150% 縮放下座標系全錯 | 沒宣告 Per-Monitor V2 | 啟動最前面 `SetProcessDpiAwarenessContext` | `lib::run` |

## 選視窗 / 框選

| 症狀 | 原因 | 解法 | 位置 |
| --- | --- | --- | --- |
| 紅框會在 1x1 / 16x16 隱藏小視窗之間亂跳 | 這些工具視窗也是可見頂層視窗 | 未修，等回報 | `region_overlay::probe_top_window` |
| 視窗錄影少一條標題列 | `Window::width()` 是客戶區 | 改用 `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)` | `recorder::window_frame_size` |