//! WASAPI 音訊擷取：系統聲（loopback）＋ 麥克風，混成 48kHz / 立體聲 / 16-bit PCM 的 WAV。
//!
//! 為什麼是「先錄成 WAV、停止後再合併」而不是即時餵進編碼器：
//! - 全螢幕走 MF encoder、區域走 ffmpeg，兩條管線的即時餵音方式完全不同；
//! - 區域錄影的 ffmpeg stdin 已經拿去送 `q` 停止訊號，塞不進 PCM；
//! - 統一錄成 WAV 後用 `-c:v copy -c:a aac` 合併，影像零重編碼、流程單純、
//!   停止流程完全不用改，而且失敗了影片還是好的。
//!
//! 任何一路開不起來（沒麥克風、被占用、沒權限）都只會記一筆 note 然後略過，
//! 絕不讓錄影失敗。

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const OUT_RATE: u32 = 48_000;
const OUT_CHANNELS: u16 = 2;

use windows::core::IUnknown;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, EDataFlow,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// 給錄影流程用的音訊控制把手（跨執行緒操作暫停／清緩衝）。
#[derive(Clone)]
pub struct AudioControl {
    /// 錄影暫停中：完全不 GetBuffer、不寫 WAV（連靜音都不寫）
    pub paused: Arc<AtomicBool>,
    /// 要求清空兩路裝置緩衝（恢復前呼叫）
    pub flush_req: Arc<AtomicBool>,
    /// 清完了
    pub flush_ack: Arc<AtomicBool>,
}

impl AudioControl {
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, on: bool) {
        self.paused.store(on, Ordering::SeqCst);
    }

    /// 要求清空緩衝並等它完成（最多 800ms，避免卡住暫停切換）。
    pub fn flush_blocking(&self) {
        self.flush_ack.store(false, Ordering::SeqCst);
        self.flush_req.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_millis(800);
        while !self.flush_ack.load(Ordering::SeqCst) {
            if std::time::Instant::now() > deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// 音訊擷取器。`stop()`（或 drop）會把 WAV 收尾。
pub struct AudioMixer {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    pub path: PathBuf,
    /// 哪一路沒開起來之類的提示，要顯示給使用者
    pub notes: Vec<String>,
    /// 至少有一路擷取成功
    pub active: bool,
    /// 暫停／清緩衝的控制把手
    pub control: AudioControl,
    /// 第一筆有效 PCM 真正寫進 WAV 的時間點（收尾對齊影格起點用）
    first_write: Arc<Mutex<Option<std::time::Instant>>>,
}

impl AudioMixer {
    /// 音訊時間軸的起點；None = 還沒寫過任何資料。
    pub fn first_write_at(&self) -> Option<std::time::Instant> {
        *self.first_write.lock().ok()?
    }
}

impl AudioMixer {
    /// `system` = 系統聲音（WASAPI loopback）、`mic` = 麥克風。
    /// WAV 會寫到 `wav_path`。
    pub fn start(system: bool, mic: bool, wav_path: &Path) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<Vec<String>>();

        let paused = Arc::new(AtomicBool::new(false));
        let flush_req = Arc::new(AtomicBool::new(false));
        let flush_ack = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let active_thread = active.clone();
        let paused_thread = paused.clone();
        let flush_req_thread = flush_req.clone();
        let flush_ack_thread = flush_ack.clone();
        let first_write: Arc<Mutex<Option<std::time::Instant>>> = Arc::new(Mutex::new(None));
        let first_write_thread = first_write.clone();
        let wav = wav_path.to_path_buf();
        let handle = std::thread::spawn(move || {
            // COM 與裝置都必須在「實際使用它的那條執行緒」開啟：
            // windows-rs 的 COM 介面沒有 Send，跨 apartment 搬過去會出事。
            let mut notes: Vec<String> = Vec::new();
            let tracks = open_tracks(system, mic, &mut notes);
            active_thread.store(!tracks.is_empty(), Ordering::SeqCst);
            let _ = tx.send(notes);

            if tracks.is_empty() {
                return;
            }
            mix_loop(
                tracks,
                &wav,
                &stop_thread,
                &paused_thread,
                &flush_req_thread,
                &flush_ack_thread,
                &first_write_thread,
            );
        });

        // 等裝置開好（最多 5 秒）才知道哪一路失敗，失敗資訊要顯示給使用者
        let notes = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| {
            vec!["音訊裝置啟動逾時，已略過音軌".to_string()]
        });

        Self {
            stop,
            handle: Some(handle),
            path: wav_path.to_path_buf(),
            notes,
            active: active.load(Ordering::SeqCst),
            control: AudioControl {
                paused,
                flush_req,
                flush_ack,
            },
            first_write,
        }
    }

    /// 停止擷取並把 WAV 的 header 補完。可重複呼叫。
    pub fn stop(&mut self) {
        if self.handle.is_none() {
            return;
        }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioMixer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 在呼叫端執行緒開啟所有要求的音軌（失敗的只記 note 不中斷）。
fn open_tracks(system: bool, mic: bool, notes: &mut Vec<String>) -> Vec<Track> {
    let mut tracks: Vec<Track> = Vec::new();

    if system {
        match Track::open(eRender, true, "系統聲音") {
            Ok(t) => tracks.push(t),
            Err(e) => {
                crate::util::trace(&format!("[audio] {e}"));
                notes.push(e);
            }
        }
    }
    if mic {
        match Track::open(eCapture, false, "麥克風") {
            Ok(t) => tracks.push(t),
            Err(e) => {
                crate::util::trace(&format!("[audio] {e}"));
                notes.push(e);
            }
        }
    }
    tracks
}

fn mix_loop(
    mut tracks: Vec<Track>,
    wav: &Path,
    stop: &AtomicBool,
    paused: &AtomicBool,
    flush_req: &AtomicBool,
    flush_ack: &AtomicBool,
    first_write: &Mutex<Option<std::time::Instant>>,
) {
    let mut writer = match WavWriter::create(wav) {
        Ok(w) => w,
        Err(e) => {
            crate::util::trace(&format!("[audio] 開不了 WAV：{e}"));
            return;
        }
    };

    let mut pending: Vec<VecDeque<(f32, f32)>> = tracks.iter().map(|_| VecDeque::new()).collect();
    let max_pending = (OUT_RATE * 2) as usize; // 單路最多積 2 秒，避免某路停擺時記憶體爆掉
    let mut pcm: Vec<i16> = Vec::with_capacity(OUT_RATE as usize);

    // 音量條：每一路是系統聲還是麥克風，以及節流用的計時
    let sys_flags: Vec<bool> = tracks.iter().map(|t| t.is_system).collect();
    let mut last_level = std::time::Instant::now();
    let mut emitted_sys = 0u8;
    let mut emitted_mic = 0u8;

    while !stop.load(Ordering::Relaxed) {
        // 要求清緩衝（恢復前）：把兩路裝置裡積的舊封包全部讀掉丟棄，
        // 順便把 resampler 的相位歸零，避免恢復瞬間爆音或延遲。
        if flush_req.swap(false, Ordering::SeqCst) {
            for (i, t) in tracks.iter_mut().enumerate() {
                t.flush();
                pending[i].clear();
            }
            flush_ack.store(true, Ordering::SeqCst);
            continue;
        }

        // 錄影暫停中：完全不碰 GetBuffer，也不寫任何資料到 WAV（連靜音都不寫），
        // 用省電的低頻休眠讓 CPU 佔用趨近 0。音量條同時歸零。
        if paused.load(Ordering::Relaxed) {
            if emitted_sys != 0 || emitted_mic != 0 {
                emitted_sys = 0;
                emitted_mic = 0;
                crate::emit_audio_levels(0, 0);
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }

        for (i, t) in tracks.iter_mut().enumerate() {
            t.pump(&mut pending[i], max_pending);
        }

        let n = pending.iter().map(|q| q.len()).min().unwrap_or(0);
        if n > 0 {
            pcm.clear();
            let lanes = pending.len() as f32;
            let mut sys_peak = 0.0f32;
            let mut mic_peak = 0.0f32;
            for _ in 0..n {
                let mut l = 0.0f32;
                let mut r = 0.0f32;
                for (i, q) in pending.iter_mut().enumerate() {
                    if let Some((a, b)) = q.pop_front() {
                        l += a;
                        r += b;
                        let mag = a.abs().max(b.abs());
                        if sys_flags[i] {
                            if mag > sys_peak {
                                sys_peak = mag;
                            }
                        } else if mag > mic_peak {
                            mic_peak = mag;
                        }
                    }
                }
                // 多路相加除以路數，避免 clipping
                l /= lanes;
                r /= lanes;
                pcm.push((l.clamp(-1.0, 1.0) * 32767.0) as i16);
                pcm.push((r.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
            if let Err(e) = writer.write(&pcm) {
                crate::util::trace(&format!("[audio] 寫 WAV 失敗：{e}"));
                break;
            }
            // 第一筆資料寫進去的瞬間 = 音訊時間軸的 0（收尾要跟影像起點對齊）
            if let Ok(mut slot) = first_write.lock() {
                if slot.is_none() {
                    *slot = Some(std::time::Instant::now());
                }
            }

            // 音量條：25fps 節流，避免每 10ms 就噴一次 IPC
            if last_level.elapsed() >= Duration::from_millis(40) {
                emitted_sys = peak_to_percent(sys_peak);
                emitted_mic = peak_to_percent(mic_peak);
                crate::emit_audio_levels(emitted_sys, emitted_mic);
                last_level = std::time::Instant::now();
            }
        }

        std::thread::sleep(Duration::from_millis(10));
    }

    crate::emit_audio_levels(0, 0);

    for t in tracks.iter_mut() {
        t.close();
    }
    if let Err(e) = writer.finish() {
        crate::util::trace(&format!("[audio] 收尾 WAV 失敗：{e}"));
    }
}

/// 峰值（線性 0~1）→ VU 條百分比（-60dB ~ 0dB 映射到 0~100）。
fn peak_to_percent(peak: f32) -> u8 {
    if peak <= 1e-5 {
        return 0;
    }
    let db = 20.0 * peak.clamp(1e-5, 1.0).log10();
    (((db + 60.0) / 60.0) * 100.0).clamp(0.0, 100.0).round() as u8
}

// ── 待機預覽監聽（只讀峰值、不寫 WAV）──────────────────────

/// 待機時的音量監聽器：勾了系統聲或麥克風就先開 WASAPI 讀峰值，
/// 讓音量條在按下錄影之前就能確認有沒有收到聲音。
pub struct AudioMonitor {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl AudioMonitor {
    pub fn start(system: bool, mic: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            // COM 與裝置都要在這條執行緒開（同 mix_loop 的理由）
            let mut notes = Vec::new();
            let tracks = open_tracks(system, mic, &mut notes);
            for n in &notes {
                crate::util::trace(&format!("[audio] 監聽：{n}"));
            }
            if tracks.is_empty() {
                return;
            }
            monitor_loop(tracks, &flag);
        });
        Self {
            stop,
            handle: Some(handle),
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 跟 mix_loop 一樣是 10ms 一輪，但讀到的資料直接丟掉，只留每 40ms 的最大峰值。
fn monitor_loop(mut tracks: Vec<Track>, stop: &AtomicBool) {
    let sys_flags: Vec<bool> = tracks.iter().map(|t| t.is_system).collect();
    let mut pending: Vec<VecDeque<(f32, f32)>> = tracks.iter().map(|_| VecDeque::new()).collect();
    let max_pending = (OUT_RATE * 2) as usize;
    let mut last_level = std::time::Instant::now();

    while !stop.load(Ordering::Relaxed) {
        for (i, t) in tracks.iter_mut().enumerate() {
            t.pump(&mut pending[i], max_pending);
        }

        let mut sys_peak = 0.0f32;
        let mut mic_peak = 0.0f32;
        for (i, q) in pending.iter_mut().enumerate() {
            let mut peak = 0.0f32;
            while let Some((a, b)) = q.pop_front() {
                peak = peak.max(a.abs()).max(b.abs());
            }
            if sys_flags[i] {
                if peak > sys_peak {
                    sys_peak = peak;
                }
            } else if peak > mic_peak {
                mic_peak = peak;
            }
        }

        if last_level.elapsed() >= Duration::from_millis(40) {
            crate::emit_audio_levels(peak_to_percent(sys_peak), peak_to_percent(mic_peak));
            last_level = std::time::Instant::now();
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    crate::emit_audio_levels(0, 0);
    for t in tracks.iter_mut() {
        t.close();
    }
}

/// 全域只留一份監聽器（設定變更時整個重建最單純）。
static MONITOR: Mutex<Option<AudioMonitor>> = Mutex::new(None);

/// 依勾選狀態開關待機監聽；兩者都沒勾就收掉，音量條歸零。
pub fn set_monitor(system: bool, mic: bool) {
    let Ok(mut guard) = MONITOR.lock() else {
        return;
    };
    if let Some(mut old) = guard.take() {
        old.stop();
    }
    if !system && !mic {
        crate::emit_audio_levels(0, 0);
        return;
    }
    *guard = Some(AudioMonitor::start(system, mic));
}

/// 錄影要用 WASAPI，先讓出裝置（監聽器會關掉裝置控制項）。
pub fn stop_monitor() {
    let Ok(mut guard) = MONITOR.lock() else {
        return;
    };
    if let Some(mut old) = guard.take() {
        old.stop();
    }
}

// ── 單一裝置的擷取 ──────────────────────────────────────────

/// windows-rs 的 COM 介面沒有 `Send`，但 WASAPI 的 IAudioClient 在 MTA 下
/// 從單一執行緒獨佔使用是完全安全的（我們每個 Track 只給一條 thread 用）。
#[repr(transparent)]
struct Sendable<T>(T);
unsafe impl<T> Send for Sendable<T> {}

struct Track {
    client: Sendable<IAudioClient>,
    capture: Sendable<IAudioCaptureClient>,
    channels: usize,
    /// true = 系統聲音（loopback），false = 麥克風；音量條要靠它分軌顯示
    is_system: bool,
    /// 原始取樣率（只拿來寫 trace，實際轉換由 Resampler 負責）
    #[allow(dead_code)]
    rate: u32,
    bits: u16,
    is_float: bool,
    resampler: Resampler,
    name: &'static str,
}

impl Track {
    fn open(flow: EDataFlow, loopback: bool, name: &'static str) -> Result<Self, String> {
        unsafe {
            // 每個執行緒都要自己進 COM apartment；失敗（已經初始化過）不影響
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)
                    .map_err(|e| format!("{name}：找不到裝置管理員（{e}）"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(flow, eConsole)
                .map_err(|e| format!("{name}：沒有可用的預設裝置（{e}）"))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("{name}：裝置無法啟用（{e}）"))?;

            let fmt_ptr = client
                .GetMixFormat()
                .map_err(|e| format!("{name}：拿不到混音格式（{e}）"))?;
            let fmt: WAVEFORMATEX = *fmt_ptr;

            let mut flags = 0u32;
            if loopback {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            // 200ms 緩衝，10ms 抓一次的節奏很夠用
            let init = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                2_000_000,
                0,
                fmt_ptr,
                None,
            );
            if let Err(e) = init {
                CoTaskMemFree(Some(fmt_ptr as *const _));
                return Err(format!("{name}：開啟音訊串流失敗（{e}）"));
            }

            let capture: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("{name}：拿不到擷取介面（{e}）"))?;

            // 解析格式：EXTENSIBLE 要看 SubFormat 的前 4 bytes（就是 wFormatTag）
            let mut tag = fmt.wFormatTag;
            let mut bits = fmt.wBitsPerSample;
            if tag == WAVE_FORMAT_EXTENSIBLE {
                let ext = &*(fmt_ptr as *const WAVEFORMATEXTENSIBLE);
                tag = (ext.SubFormat.data1 & 0xFFFF) as u16;
                // Samples 是 union，wBitsPerSample 已經在 Format 裡
                bits = ext.Format.wBitsPerSample;
            }
            let is_float = tag == WAVE_FORMAT_IEEE_FLOAT;
            let is_pcm = tag == WAVE_FORMAT_PCM;
            if !is_float && !is_pcm {
                CoTaskMemFree(Some(fmt_ptr as *const _));
                return Err(format!("{name}：不支援的音訊格式（tag={tag:#06x}）"));
            }

            let channels = fmt.nChannels.max(1) as usize;
            let rate = fmt.nSamplesPerSec.max(8_000);
            CoTaskMemFree(Some(fmt_ptr as *const _));

            client.Start().map_err(|e| {
                format!("{name}：啟動音訊串流失敗（{e}）")
            })?;

            crate::util::trace(&format!(
                "[audio] {name} 開啟成功 {rate}Hz {channels}ch {bits}bit float={is_float}"
            ));

            Ok(Self {
                client: Sendable(client),
                capture: Sendable(capture),
                channels,
                is_system: loopback,
                rate,
                bits,
                is_float,
                resampler: Resampler::new(rate),
                name,
            })
        }
    }

    /// 把裝置緩衝裡剩下的封包全部讀掉丟棄，並重設 resampler 相位。
    ///
    /// 暫停恢復前一定要做：暫停期間 loopback 仍在累積，不丢掉的話
    /// 恢復瞬間會先播出「暫停前後混在一起」的舊音訊。
    fn flush(&mut self) {
        unsafe {
            loop {
                let packet = match self.capture.0.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(_) => break,
                };
                if packet == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames: u32 = 0;
                let mut flags: u32 = 0;
                if self
                    .capture
                    .0
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                let _ = self.capture.0.ReleaseBuffer(frames);
            }
        }
        self.resampler.reset();
    }

    /// 把目前裝置緩衝區裡的所有封包讀完，轉成 48kHz 立體聲推進 `out`。
    fn pump(&mut self, out: &mut VecDeque<(f32, f32)>, max: usize) {
        unsafe {
            loop {
                let packet = match self.capture.0.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(_) => break,
                };
                if packet == 0 {
                    break;
                }

                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames: u32 = 0;
                let mut flags: u32 = 0;
                if self
                    .capture
                    .0
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }

                if frames > 0 {
                    let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                    let samples = self.decode(data, frames, silent);
                    self.resampler.run(&samples, out);
                }
                let _ = self.capture.0.ReleaseBuffer(frames);
            }

            // 某一路停擺時不要無限長大
            while out.len() > max {
                out.pop_front();
            }
        }
    }

    /// 把原始封包轉成 (左, 右) 的 f32
    fn decode(&self, data: *const u8, frames: u32, silent: bool) -> Vec<(f32, f32)> {
        let n = frames as usize;
        let mut out = Vec::with_capacity(n);
        if silent {
            out.resize(n, (0.0, 0.0));
            return out;
        }
        if data.is_null() {
            out.resize(n, (0.0, 0.0));
            return out;
        }

        unsafe {
            match (self.is_float, self.bits) {
                (true, 32) => {
                    let p = data as *const f32;
                    for i in 0..n {
                        let base = i * self.channels;
                        let l = *p.add(base);
                        let r = if self.channels > 1 { *p.add(base + 1) } else { l };
                        out.push((l, r));
                    }
                }
                (false, 16) => {
                    let p = data as *const i16;
                    for i in 0..n {
                        let base = i * self.channels;
                        let l = *p.add(base) as f32 / 32768.0;
                        let r = if self.channels > 1 {
                            *p.add(base + 1) as f32 / 32768.0
                        } else {
                            l
                        };
                        out.push((l, r));
                    }
                }
                (false, 32) => {
                    let p = data as *const i32;
                    for i in 0..n {
                        let base = i * self.channels;
                        let l = *p.add(base) as f32 / 2_147_483_648.0;
                        let r = if self.channels > 1 {
                            *p.add(base + 1) as f32 / 2_147_483_648.0
                        } else {
                            l
                        };
                        out.push((l, r));
                    }
                }
                _ => {
                    // 24-bit 之類的少見格式：當作靜音，至少不會爆音
                    crate::util::trace(&format!(
                        "[audio] {} 位元深度 {} 未支援，靜音處理",
                        self.name, self.bits
                    ));
                    out.resize(n, (0.0, 0.0));
                }
            }
        }
        out
    }

    fn close(&mut self) {
        unsafe {
            let _ = self.client.0.Stop();
        }
    }
}

// ── 取樣率轉換（線性插值） ──────────────────────────────────

struct Resampler {
    from: u32,
    pos: f64,
}

impl Resampler {
    fn new(from: u32) -> Self {
        Self { from, pos: 0.0 }
    }

    fn run(&mut self, input: &[(f32, f32)], out: &mut VecDeque<(f32, f32)>) {
        if input.is_empty() {
            return;
        }
        if self.from == OUT_RATE {
            out.extend(input.iter().copied());
            return;
        }

        let step = self.from as f64 / OUT_RATE as f64;
        let mut pos = self.pos;
        while pos + 1.0 < input.len() as f64 {
            let i = pos as usize;
            let frac = (pos - i as f64) as f32;
            let a = input[i];
            let b = input[i + 1];
            out.push_back((a.0 + (b.0 - a.0) * frac, a.1 + (b.1 - a.1) * frac));
            pos += step;
        }
        // 保留跨封包的相位，避免每包都從頭開始導致節奏抖動
        self.pos = (pos - (input.len() as f64 - 1.0)).max(0.0);
    }

    /// 清掉插值相位（暫停恢復前呼叫，避免接續錯位）
    fn reset(&mut self) {
        self.pos = 0.0;
    }
}

// ── WAV 輸出 ────────────────────────────────────────────────

struct WavWriter {
    file: File,
    data_bytes: u32,
}

impl WavWriter {
    fn create(path: &Path) -> std::io::Result<Self> {
        let mut file = File::create(path)?;
        file.write_all(&wav_header(0))?;
        Ok(Self {
            file,
            data_bytes: 0,
        })
    }

    fn write(&mut self, pcm: &[i16]) -> std::io::Result<()> {
        let mut buf = Vec::with_capacity(pcm.len() * 2);
        for s in pcm {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        self.file.write_all(&buf)?;
        self.data_bytes = self.data_bytes.saturating_add(buf.len() as u32);
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&wav_header(self.data_bytes))?;
        self.file.flush()
    }
}

fn wav_header(data_bytes: u32) -> [u8; 44] {
    let block_align = OUT_CHANNELS * 2; // 16-bit
    let byte_rate = OUT_RATE * block_align as u32;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36u32.saturating_add(data_bytes)).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&WAVE_FORMAT_PCM.to_le_bytes());
    h[22..24].copy_from_slice(&OUT_CHANNELS.to_le_bytes());
    h[24..28].copy_from_slice(&OUT_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    h[32..34].copy_from_slice(&block_align.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_well_formed() {
        let h = wav_header(1000);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(&h[8..12], b"WAVE");
        assert_eq!(&h[36..40], b"data");
        assert_eq!(u32::from_le_bytes([h[4], h[5], h[6], h[7]]), 1036);
        assert_eq!(u32::from_le_bytes([h[40], h[41], h[42], h[43]]), 1000);
        // 48kHz / 16bit / 2ch
        assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), 48_000);
        assert_eq!(u32::from_le_bytes([h[28], h[29], h[30], h[31]]), 192_000);
        assert_eq!(u16::from_le_bytes([h[32], h[33]]), 4);
    }

    #[test]
    fn resampler_halves_sample_count_at_half_rate() {
        let mut r = Resampler::new(24_000);
        let input: Vec<(f32, f32)> = (0..2400).map(|i| (i as f32, i as f32)).collect();
        let mut out = VecDeque::new();
        r.run(&input, &mut out);
        // 24kHz → 48kHz 應該變成兩倍長
        assert!(out.len() > input.len() * 3 / 2, "out={}", out.len());
    }

    #[test]
    fn resampler_is_identity_at_48k() {
        let mut r = Resampler::new(48_000);
        let input = vec![(0.5f32, -0.5f32); 100];
        let mut out = VecDeque::new();
        r.run(&input, &mut out);
        assert_eq!(out.len(), 100);
    }

    /// 真的錄 3 秒系統聲音 + 麥克風，確認 WASAPI 開得起來、WAV 有內容。
    /// `cargo test --lib records_three_seconds_of_audio -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn records_three_seconds_of_audio() {
        std::fs::create_dir_all("../artifacts").ok();
        let path = std::path::PathBuf::from("../artifacts/test_audio.wav");
        let _ = std::fs::remove_file(&path);

        let mut mixer = AudioMixer::start(true, true, &path);
        println!("active = {} notes = {:?}", mixer.active, mixer.notes);
        std::thread::sleep(Duration::from_secs(3));
        mixer.stop();

        if !mixer.active {
            println!("這台機器沒有可用的音訊裝置，略過");
            return;
        }
        let len = std::fs::metadata(&path).expect("沒有輸出 WAV").len();
        println!("wav size = {len} bytes");
        assert!(len > 48_000, "WAV 太小，可能沒收到樣本：{len}");
    }
}
