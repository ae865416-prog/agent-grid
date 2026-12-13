# ADR 0001：錄影暫停採「時間軸源頭扣除」

- 日期：2026-12-13
- 狀態：已採用

## 背景

錄影需要「暫停」：暫停期間不錄，成品必須是連續的，不能留空白也不能膨脹。

WGC 送來的每一幀都帶 QPC 時間戳，`windows-capture` 直接把它寫進 MF sample。
暫停時不送幀，但時間戳照樣往前跑，檔案裡就會出現一段沒有畫面的空白。

## 考慮過的方案

1. **收尾用 ffmpeg `select + setpts` 剪掉暫停段**
   - 可行，但要整段重編碼（4K 長片很慢），剪點還得推算，容易偏。
2. **暫停時重複送最後一幀（定格）**
   - 不用重編碼，但成品會膨脹，暫停幾分鐘就多幾分鐘的定格畫面。
3. **在寫進 MF 之前就把累計暫停時長從時間戳扣掉**（採用）

## 決策

採用方案 3。但 `windows-capture::VideoEncoder::send_frame` 把
`frame.timestamp() - first_timestamp` 寫死，外部無法自訂時間戳，所以：

- 把 crate vendor 到 `vendor/windows-capture`，只新增 `set_timestamp_offset(i64)`。
- `src-tauri/Cargo.toml` 用 `[patch.crates-io]` 指向本地版本。
- 上游若有更新，要手動 rebase 這個 patch（差異只有一個欄位與兩個時間戳計算點）。

## 結果

- 暫停期間 handler 直接丟幀（不複製貼圖、不寫 sample），CPU/GPU 歸零。
- 恢復後送出的幀時間戳已扣除暫停時長，容器時間軸天然連續。
- 收尾 ffmpeg 不需要任何剪輯濾鏡，無縮放時可 `-c:v copy`。
- 音訊同步停止寫入，恢復前清空裝置緩衝，起點差 ≥30ms 才用 `-itsoffset` 補。

## 代價

- 多一個 vendored crate（編譯時間略增、上游更新要手動跟）。
- 暫停期間的畫面確實不存在於成品中（這是需求，不是缺陷）。