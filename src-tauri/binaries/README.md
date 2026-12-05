# binaries/

這裡放「內嵌進 exe」的 ffmpeg，**不進版控**（`.gitignore` 已排除 `*.exe`）。

## 為什麼非放不可

`src-tauri/build.rs` 會在編譯期把這支 ffmpeg 用 zstd 壓成 `OUT_DIR/ffmpeg.exe.zst` 再嵌進 exe。
**檔案不在就直接編譯失敗**，所以新 clone 下來的第一件事就是把它補齊。

## 檔案規格

| 項目 | 值 |
| --- | --- |
| 檔名 | `ffmpeg.exe` |
| 位置 | `src-tauri/binaries/ffmpeg.exe` |
| 來源 | [gyan.dev FFmpeg Builds](https://www.gyan.dev/ffmpeg/builds/) 的 `ffmpeg-release-essentials.zip` |
| 版本 | 9.1（本專案開發時的版本） |
| 大小 | 110,590,976 bytes（約 105 MB） |
| 授權 | **GPL build** — 要公開發佈前請換 LGPL，或附上授權與源碼連結 |

## 怎麼放

1. 從上面來源下載 `ffmpeg-release-essentials.zip`
2. 解壓後把 `bin\ffmpeg.exe` 複製到這個資料夾，檔名就叫 `ffmpeg.exe`
3. `cd src-tauri && cargo build`，`build.rs` 會自動壓縮並內嵌

只放 `ffmpeg.exe` 就好，**`ffprobe.exe` 不用**：本專案靠解析 `ffmpeg -i` 的 stderr 取得寬高與時長，省下另外 110MB。

## 注意

- 這支是**開發期素材**；執行期實際用的是解壓後的快取 `%LOCALAPPDATA%\AgentGrid\bin\ffmpeg.exe`
- 換 ffmpeg 版本後，首次啟動會比對檔案大小，不一樣就重新解壓
- 本機這顆是 gyan essentials 9.1。若想啟用 NVENC，可換 BtbN 的 `ffmpeg-n8.1-latest-win64-*`
  （ffmpeg 9.1 需要 NVENC API 13.1，較舊驅動只到 13.0，區域錄影會自動 fallback 到 libx264）
