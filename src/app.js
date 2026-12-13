/* 螢幕錄影 ➔ AI 網格大圖 — 前端控制層
 * 純 HTML/CSS/JS，透過 window.__TAURI__ 與 Rust 後端溝通。
 */
(() => {
  'use strict';

  // 前端出錯至少留一行在 console，不然 WebView 裡什麼都看不到
  window.addEventListener('error', (e) => {
    console.error('[ui] uncaught', e.message);
  });
  window.addEventListener('unhandledrejection', (e) => {
    console.error('[ui] unhandled rejection', e.reason);
  });

  const T = window.__TAURI__;
  const invoke = T?.core?.invoke?.bind(T.core);

  const $ = (id) => document.getElementById(id);

  const VIDEO_EXT = ['mp4', 'mov', 'mkv', 'avi', 'webm'];

  const DEFAULTS = {
    recFps: 30,
    recResolution: 'native',
    recFormat: 'mp4',
    hotkey: { code: 'F9', ctrl: false, alt: false, shift: false },
    startHotkey: { code: 'F10', ctrl: false, alt: false, shift: false },
    pauseHotkey: { code: 'F8', ctrl: false, alt: false, shift: false },
    recordMode: 'fullscreen',
    audioSystem: false,
    audioMic: false,
    fps: 1,
    grid: '3x4',
    gridFormat: 'jpg',
    smartFilter: true,
    sensitivity: 0.1,
    nativePaste: false,
    exportRawFrames: false,
    autoConvertFile: true,
    autoConvertRecording: true,
    openFolder: true,
    roiEnabled: false,
    roi: [0, 0, 1, 1],
    outputDir: null,
    recordDir: null,
    lastDir: null,
    windowPos: null,
  };

  let config = {
    ...DEFAULTS,
    hotkey: { ...DEFAULTS.hotkey },
    startHotkey: { ...DEFAULTS.startHotkey },
    pauseHotkey: { ...DEFAULTS.pauseHotkey },
  };
  let currentVideo = null;
  let busy = false;
  /** 'stop' | 'start' | null —— 目前正在捕捉哪一顆熱鍵 */
  let captureTarget = null;
  let saveTimer = null;

  // ── 狀態列 ────────────────────────────────────────────────
  function setStatus(text, kind) {
    const el = $('status');
    el.textContent = text;
    el.className = 'status' + (kind ? ' ' + kind : '');
  }

  // 使用者「非強制狀態」下選的圖組格式。勾原生即時會被強制成 PNG，
  // 取消勾選時要靠它還原，不能直接把 png 當成使用者的選擇。
  let lastGridFormat = 'jpg';

  // ── 設定 ↔ UI ─────────────────────────────────────────────
  function applyConfigToUi() {
    $('recFps').value = String(config.recFps);
    $('recRes').value = config.recResolution;
    $('recFormat').value = config.recFormat;
    $('audioSystem').checked = !!config.audioSystem;
    $('audioMic').checked = !!config.audioMic;

    $('fps').value = String(config.fps);
    $('grid').value = config.grid;
    $('gridFormat').value = config.gridFormat;
    $('smartFilter').checked = !!config.smartFilter;
    $('sensitivity').value = String(config.sensitivity);
    $('sensitivity').disabled = !config.smartFilter;

    $('autoConvertFile').checked = !!config.autoConvertFile;
    $('autoConvertRecording').checked = !!config.autoConvertRecording;
    $('openFolder').checked = !!config.openFolder;

    $('roiEnabled').checked = !!config.roiEnabled;
    $('btnPickRoi').disabled = !config.roiEnabled;
    renderRoi(config.roi, config.roiEnabled);

    $('nativePaste').checked = !!config.nativePaste;
    $('exportRawFrames').checked = !!config.exportRawFrames;
    // 只有「沒被強制」時讀到的格式才算使用者的選擇，取消勾選才還原得回來
    if (!config.nativePaste && config.gridFormat) lastGridFormat = config.gridFormat;
    syncNativeUi();

    renderSavePath();
    renderRecSavePath();
    renderHotkey();
  }

  /**
   * 原生畫質兩顆勾勾的連動：
   * - 勾①「原生拼貼」→ 圖組格式鎖 PNG（既然都 1:1 了，再讓 JPEG 咬一次就白做工）
   * - 勾②「匯出單幀」→ 說明 raw_frames 的編號怎麼對應大圖上的 #N
   */
  function syncNativeUi() {
    const native = $('nativePaste').checked;
    const raw = $('exportRawFrames').checked;
    const sel = $('gridFormat');

    if (native) {
      if (sel.value !== 'png') lastGridFormat = sel.value;
      sel.value = 'png';
      sel.disabled = true;
    } else {
      sel.disabled = false;
      if (sel.value === 'png' && lastGridFormat && lastGridFormat !== 'png') {
        sel.value = lastGridFormat;
      }
    }

    const tips = [];
    if (native) {
      tips.push(
        '① 單格維持原始像素 1:1 拼貼，整頁大圖會非常大（4K 三欄約 11584px 寬），輸出強制無損 PNG；原生模式最多保留 120 幀，超過會直接中止並提示。'
      );
    }
    if (raw) {
      tips.push(
        '② 每張保留的幀會另存到輸出資料夾的 raw_frames/（001.png、002.png…），編號跟大圖上的 #1、#2 對應，Agent 可直接讀單張原圖。'
      );
    }

    // 說明收進 (?) 懸浮提示，面板上不再留一長串灰字
    const note = $('nativeNote');
    note.hidden = true;
    note.textContent = tips.join(' ');
    const hint = $('nativeHint');
    if (hint) {
      if (tips.length) hint.dataset.tip = tips.join(' ');
      else hint.removeAttribute('data-tip');
      hint.hidden = tips.length === 0;
    }
  }

  function renderRoi(roi, enabled) {
    const el = $('roiCoord');
    const [x0, y0, x1, y1] = roi.map((v) => v * 100);
    el.textContent = `x ${x0.toFixed(1)}%~${x1.toFixed(1)}%　y ${y0.toFixed(1)}%~${y1.toFixed(1)}%`;
    el.classList.toggle('on', !!enabled);
  }

  function renderSavePath() {
    const el = $('saveText');
    if (config.outputDir) {
      el.textContent = '指定目錄：' + config.outputDir;
      el.classList.add('custom');
      el.title = config.outputDir;
    } else {
      el.textContent = '自動存在原影片旁，並建立子資料夾';
      el.classList.remove('custom');
      el.title = '';
    }
  }

  function renderRecSavePath() {
    const el = $('recSaveText');
    if (!el) return;
    if (config.recordDir) {
      el.textContent = '指定目錄：' + config.recordDir;
      el.classList.add('custom');
      el.title = config.recordDir;
    } else {
      el.textContent = '預設：系統「影片」資料夾';
      el.classList.remove('custom');
      el.title = '';
    }
  }

  function readConfigFromUi() {
    return {
      recFps: Number($('recFps').value),
      recResolution: $('recRes').value,
      recFormat: $('recFormat').value,
      hotkey: config.hotkey,
      startHotkey: config.startHotkey,
      pauseHotkey: config.pauseHotkey,
      recordMode: config.recordMode,
      audioSystem: $('audioSystem').checked,
      audioMic: $('audioMic').checked,
      fps: Number($('fps').value),
      grid: $('grid').value,
      gridFormat: $('gridFormat').value,
      smartFilter: $('smartFilter').checked,
      sensitivity: Number($('sensitivity').value),
      nativePaste: $('nativePaste').checked,
      exportRawFrames: $('exportRawFrames').checked,
      autoConvertFile: $('autoConvertFile').checked,
      autoConvertRecording: $('autoConvertRecording').checked,
      openFolder: $('openFolder').checked,
      roiEnabled: $('roiEnabled').checked,
      roi: config.roi,
      outputDir: config.outputDir,
      recordDir: config.recordDir,
      lastDir: config.lastDir,
      windowPos: config.windowPos,
    };
  }

  // ── 熱鍵顯示 ──────────────────────────────────────────────
  function prettyCode(code) {
    if (!code) return 'F9';
    if (code.startsWith('Key')) return code.slice(3);
    if (code.startsWith('Digit')) return code.slice(5);
    if (code.startsWith('Numpad')) return 'Num' + code.slice(6);
    if (code.startsWith('Arrow')) return code.slice(5);
    return code;
  }

  function hotkeyLabel(h) {
    const parts = [];
    if (h?.ctrl) parts.push('Ctrl');
    if (h?.alt) parts.push('Alt');
    if (h?.shift) parts.push('Shift');
    parts.push(prettyCode(h?.code));
    return parts.join('+');
  }

  function renderHotkey() {
    if (captureTarget) return;
    updateKeycaps();
  }

  function keycapOf(target) {
    if (target === 'start') return $('kbdStart');
    if (target === 'pause') return $('kbdPause');
    return $('kbdStop');
  }

  function stopCapture() {
    captureTarget = null;
    document
      .querySelectorAll('kbd.keycap.capturing')
      .forEach((el) => el.classList.remove('capturing'));
    renderHotkey();
  }

  async function onHotkeyKeydown(e) {
    if (!captureTarget) return;
    e.preventDefault();
    e.stopPropagation();

    if (e.key === 'Escape') {
      stopCapture();
      return;
    }
    const code = e.code;
    if (!code) return;
    if (/^(Control|Shift|Alt|Meta)(Left|Right)$/.test(code)) return;

    const target = captureTarget;
    const def = { code, ctrl: !!e.ctrlKey, alt: !!e.altKey, shift: !!e.shiftKey };
    const cmd =
      target === 'start' ? 'set_start_hotkey' : target === 'pause' ? 'set_pause_hotkey' : 'set_hotkey';
    const field =
      target === 'start' ? 'startHotkey' : target === 'pause' ? 'pauseHotkey' : 'hotkey';
    try {
      if (invoke) {
        // 後端會回傳實際生效的三顆鍵（撞鍵時會自動換候選鍵），照它更新顯示
        const applied = await invoke(cmd, { hotkey: def });
        if (applied?.stop) config.hotkey = applied.stop;
        if (applied?.start) config.startHotkey = applied.start;
        if (applied?.pause?.code) config.pauseHotkey = applied.pause;
      } else {
        config[field] = def;
      }
      stopCapture();
      updateKeycaps();
      const which =
        target === 'start' ? '開始熱鍵' : target === 'pause' ? '暫停熱鍵' : '停止熱鍵';
      setStatus(`${which}改成 ${hotkeyLabel(config[field])}`, 'ok');
    } catch (err) {
      stopCapture();
      setStatus(String(err), 'err');
    }
  }

  function startHotkeyCapture(target) {
    captureTarget = target;
    const cap = keycapOf(target);
    if (!cap) return;
    cap.classList.add('capturing');
    cap.textContent = '按鍵…';
    const hint =
      target === 'start'
        ? '按下想用的開始錄影熱鍵（Esc 取消）'
        : target === 'pause'
          ? '按下想用的暫停熱鍵（Esc 取消）'
          : '按下想用的停止熱鍵（Esc 取消）';
    setStatus(hint);
  }

  async function resetAll() {
    if (!invoke) return;
    if (!window.confirm('要把所有設定還原成預設嗎？（視窗位置會保留）')) return;
    try {
      const fresh = await invoke('reset_config');
      config = {
        ...DEFAULTS,
        ...(fresh || {}),
        hotkey: { ...DEFAULTS.hotkey, ...(fresh?.hotkey || {}) },
        startHotkey: { ...DEFAULTS.startHotkey, ...(fresh?.startHotkey || {}) },
        pauseHotkey: { ...DEFAULTS.pauseHotkey, ...(fresh?.pauseHotkey || {}) },
      };
      applyConfigToUi();
      setStatus('已還原預設設定');
    } catch (e) {
      setStatus('還原失敗：' + e, 'err');
    }
  }

  function scheduleSave() {
    config = readConfigFromUi();
    clearTimeout(saveTimer);
    saveTimer = setTimeout(persist, 180);
  }

  async function persist() {
    if (!invoke) return;
    try {
      await invoke('save_config', { config });
    } catch (e) {
      console.error('save_config failed', e);
    }
  }

  // ── 影片選取 ──────────────────────────────────────────────
  function basename(p) {
    const parts = String(p).split(/[\\/]/);
    return parts[parts.length - 1] || p;
  }

  function fmtBytes(n) {
    if (!n && n !== 0) return '';
    const u = ['B', 'KB', 'MB', 'GB'];
    let i = 0;
    let v = n;
    while (v >= 1024 && i < u.length - 1) {
      v /= 1024;
      i++;
    }
    return `${v.toFixed(v >= 100 || i === 0 ? 0 : 1)} ${u[i]}`;
  }

  /**
   * 載入一支影片。`opts.fromRecording` 決定自動轉換要看哪個開關：
   * - 選檔 / 拖曳 → autoConvertFile
   * - 錄影結束     → autoConvertRecording
   * 兩個都不勾就是純錄影機：只存影片、不切圖。
   */
  // ── 影片預覽（Rust 抽第一幀 + probe 中繼資料）────────────
  /** 每次選檔遞增，避免快速換檔時舊結果蓋掉新的 */
  let previewToken = 0;

  function showThumb(src) {
    const thumb = $('mediaThumb');
    const empty = $('mediaEmpty');
    const img = $('thumbImg');
    if (!thumb || !empty || !img) return;
    if (src) {
      img.src = src;
      thumb.hidden = false;
      empty.hidden = true;
    } else {
      img.removeAttribute('src');
      thumb.hidden = true;
      empty.hidden = false;
    }
  }

  function setBadge(id, text) {
    const el = $(id);
    if (!el) return;
    if (text) {
      el.textContent = text;
      el.hidden = false;
    } else {
      el.hidden = true;
    }
  }

  /**
   * HEVC 影片在 Win10 的 <video> 解不開，所以縮圖一律交給 Rust + ffmpeg：
   * 抽好第一幀存到暫存資料夾，這裡只負責換成 asset:// URL 丟進 <img>。
   */
  async function loadPreview(path, meta) {
    const token = ++previewToken;
    setBadge('fiRes', '');
    setBadge('fiDur', '');
    setBadge('fiSize', '');
    showThumb(null);
    if (!invoke) return;
    try {
      const info = await invoke('get_video_preview_info', { videoPath: path });
      if (token !== previewToken) return;
      const toSrc = T?.core?.convertFileSrc;
      const src = toSrc ? toSrc(info.thumbPath) : info.thumbPath;
      showThumb(src);
      setBadge('fiRes', info.resolutionText);
      setBadge('fiDur', info.durationText);
      setBadge('fiSize', info.fileSizeText);
      if (!meta) {
        $('fiMeta').textContent = info.fileSizeText + ' · ' + info.durationText;
      }
    } catch (e) {
      if (token !== previewToken) return;
      showThumb(null);
      setStatus('縮圖產生失敗：' + e, 'err');
    }
  }

  function onVideoPicked(path, meta, opts = {}) {
    if (!path) return;
    const fromRecording = !!opts.fromRecording;
    currentVideo = path;
    const name = basename(path);
    $('fiName').textContent = name;
    $('fiName').title = path;
    $('fiMeta').textContent = meta || '';
    $('fiMeta').title = meta || '';
    $('fileinfo').hidden = false;
    $('btnConvert').disabled = false;
    $('btnOpen').disabled = false;
    setStatus('已載入 ' + name, 'ok');
    loadPreview(path, meta);

    const auto = fromRecording ? config.autoConvertRecording : config.autoConvertFile;
    if (auto) {
      startConvert();
    } else if (fromRecording) {
      setStatus('影片已存檔，可手動按「開始轉換」', 'ok');
    }
  }

  async function pickVideo() {
    if (!invoke) {
      setStatus('此環境沒有 Tauri 後端（請用 pnpm tauri dev 啟動）', 'err');
      return;
    }
    try {
      const picked = await invoke('pick_video');
      if (!picked) return;
      onVideoPicked(picked.path, picked.meta);
    } catch (e) {
      setStatus('選檔失敗：' + e, 'err');
    }
  }

  // ── 拖放 ──────────────────────────────────────────────────
  function setDragState(on) {
    $('dropzone').classList.toggle('dragover', on);
  }

  async function initDragDrop() {
    const webview = T?.webview?.getCurrentWebview?.();
    if (webview?.onDragDropEvent) {
      await webview.onDragDropEvent(({ payload }) => {
        if (!payload) return;
        if (payload.type === 'over') {
          setDragState(true);
        } else if (payload.type === 'drop') {
          setDragState(false);
          const file = (payload.paths || []).find((p) =>
            VIDEO_EXT.includes(String(p).split('.').pop().toLowerCase())
          );
          if (file) {
            onVideoPicked(file, '');
          } else if ((payload.paths || []).length) {
            setStatus('不支援的檔案格式，請拖 .mp4 / .mov / .mkv / .avi / .webm', 'err');
          }
        } else {
          setDragState(false);
        }
      });
      return;
    }

    // 瀏覽器 fallback（無檔案路徑，僅提示）
    const dz = $('dropzone');
    ['dragenter', 'dragover'].forEach((ev) =>
      dz.addEventListener(ev, (e) => {
        e.preventDefault();
        setDragState(true);
      })
    );
    ['dragleave', 'drop'].forEach((ev) =>
      dz.addEventListener(ev, (e) => {
        e.preventDefault();
        setDragState(false);
      })
    );
  }

  // ── 轉換 ──────────────────────────────────────────────────
  function setBusy(on, text) {
    busy = on;
    $('progress').classList.toggle('busy', on);
    $('btnConvert').disabled = on || !currentVideo;
    $('btnCancel').disabled = !on;
    if (!recState.recording) {
      $('btnRecStart').disabled = on;
      ['btnModeFull', 'btnModeArea', 'btnModeWin'].forEach((id) => {
        const el = $(id);
        if (el) el.disabled = on;
      });
    }
    if (text) setStatus(text, on ? '' : undefined);
    if (!on) $('progressBar').style.width = '0%';
  }

  async function startConvert() {
    if (busy) return;
    if (!currentVideo) {
      setStatus('先拖一支影片進來，或按上面的虛線框選檔', 'err');
      return;
    }
    if (!invoke) {
      setStatus('此環境沒有 Tauri 後端（請用 pnpm tauri dev 啟動）', 'err');
      return;
    }
    setBusy(true, '正在分析影片...');
    try {
      await invoke('start_convert', { videoPath: currentVideo, config });
    } catch (e) {
      setBusy(false);
      setStatus(String(e), 'err');
    }
  }

  async function cancelConvert() {
    if (!invoke) return;
    try {
      await invoke('cancel_convert');
      setBusy(false);
      setStatus('已取消');
    } catch (e) {
      setStatus(String(e), 'err');
    }
  }

  async function openFolder() {
    if (!invoke) return;
    try {
      await invoke('open_output_dir', { videoPath: currentVideo, config });
    } catch (e) {
      setStatus(String(e), 'err');
    }
  }

  // ── 錄影 ──────────────────────────────────────────────────
  async function startRecording(area) {
    if (busy) return;
    if (!invoke) return setStatus('此環境沒有 Tauri 後端', 'err');
    try {
      setStatus(area ? '請拖曳框選要錄製的區域...' : '準備錄製全螢幕...');
      await invoke('start_recording', { area: !!area, config: readConfigFromUi() });
    } catch (e) {
      setStatus('錄影失敗：' + e, 'err');
    }
  }

  // ── 儲存目錄 ──────────────────────────────────────────────
  async function pickDir() {
    if (!invoke) return;
    try {
      const dir = await invoke('pick_output_dir');
      if (dir) {
        config.outputDir = dir;
        renderSavePath();
        await persist();
      }
    } catch (e) {
      setStatus(String(e), 'err');
    }
  }

  async function resetDir() {
    config.outputDir = null;
    renderSavePath();
    await persist();
    setStatus('儲存位置已重設為預設');
  }

  async function pickRecDir() {
    if (!invoke) return;
    try {
      const dir = await invoke('pick_record_dir');
      if (dir) {
        config.recordDir = dir;
        renderRecSavePath();
        await persist();
      }
    } catch (e) {
      setStatus(String(e), 'err');
    }
  }

  async function resetRecDir() {
    config.recordDir = null;
    renderRecSavePath();
    await persist();
    setStatus('錄影存檔位置已重設為預設（系統「影片」資料夾）');
  }

  // ── 視窗錄影 ──────────────────────────────────────────────
  // 不再跳清單：後端會縮小主視窗、開原生遮罩，滑鼠移到哪個視窗就吸附亮紅框，
  // 點一下鎖定錄影（Esc / 右鍵取消）。
  async function pickWindowToRecord() {
    if (busy) return;
    if (!invoke) return setStatus('此環境沒有 Tauri 後端', 'err');
    try {
      setStatus('滑鼠移到要錄的視窗，點一下開始錄影（Esc / 右鍵取消）');
      await invoke('pick_window_to_record');
    } catch (e) {
      setStatus('視窗錄影失敗：' + e, 'err');
    }
  }

  // ── 模式選擇 / 開始 / 暫停 / 停止 ──────────────────────────
  const MODE_LABELS = { fullscreen: '全螢幕', area: '框選區域', window: '視窗' };
  const recState = {
    recording: false,
    paused: false,
    busy: false,
    /** 錄影真正開始的牆鐘時間 */
    startedAt: 0,
    /** 這次暫停開始的牆鐘時間 */
    pausedAt: 0,
    /** 累計暫停毫秒（用來算「真正錄了多久」） */
    pausedTotal: 0,
  };

  function fmtClock(ms) {
    const total = Math.max(0, Math.floor(ms / 1000));
    const m = String(Math.floor(total / 60)).padStart(2, '0');
    const s = String(total % 60).padStart(2, '0');
    return m + ':' + s;
  }

  /** 已錄秒數：錄影中會走，暫停中凍結（都扣掉累計暫停時間） */
  function recordedMs() {
    if (!recState.recording) return 0;
    const now = recState.paused ? recState.pausedAt : Date.now();
    return now - recState.startedAt - recState.pausedTotal;
  }

  /** 右上角狀態：待機 / 錄影中（紅點閃） / 已暫停（琥珀色） */
  function renderCapHint() {
    const el = $('capHint');
    if (!el) return;
    el.classList.toggle('rec-live', recState.recording && !recState.paused);
    el.classList.toggle('rec-paused', recState.recording && recState.paused);
    if (!recState.recording) {
      el.textContent = '硬體加速擷取 · 自動寫入游標';
    } else if (recState.paused) {
      const key = hotkeyLabel(config.pauseHotkey);
      el.textContent = `⏸ 已暫停 ${fmtClock(recordedMs())}（按 ${key} 繼續）`;
    } else {
      el.textContent = `● 錄影中 ${fmtClock(recordedMs())}`;
    }
  }

  function renderRecState() {
    const on = recState.recording;
    const start = $('btnRecStart');
    const pause = $('btnRecPause');
    const stop = $('btnRecStop');
    if (start) {
      start.disabled = on || recState.busy;
      start.classList.toggle('recording', on);
    }
    if (pause) {
      pause.disabled = !on || recState.busy;
      const label = $('pauseLabel');
      if (label) label.textContent = recState.paused ? '繼續' : '暫停';
      else pause.textContent = recState.paused ? '繼續' : '暫停';
      pause.classList.toggle('paused', recState.paused);
    }
    if (stop) stop.disabled = !on || recState.busy;
    ['btnModeFull', 'btnModeArea', 'btnModeWin'].forEach((id) => {
      const el = $(id);
      if (el) el.disabled = on;
    });
    renderCapHint();
  }

  /** 只切換「選定模式」，不會開始錄影。 */
  async function selectMode(mode) {
    if (!MODE_LABELS[mode]) return;
    if (recState.recording) {
      setStatus('錄影中不能換模式，先停止錄影', 'err');
      return;
    }
    config.recordMode = mode;
    renderMode();
    if (invoke) {
      try {
        await invoke('set_record_mode', { mode });
      } catch (e) {
        setStatus(String(e), 'err');
        return;
      }
    }
    setStatus(`模式：${MODE_LABELS[mode]}（按開始或熱鍵啟動）`);
  }

  function renderMode() {
    const mode = MODE_LABELS[config.recordMode] ? config.recordMode : 'fullscreen';
    ['btnModeFull', 'btnModeArea', 'btnModeWin'].forEach((id) => {
      const el = $(id);
      if (el) el.classList.toggle('active', el.dataset.mode === mode);
    });
    const hint = $('recModeHint');
    if (hint) {
      hint.textContent =
        mode === 'area'
          ? '每次開始都會跳框選'
          : mode === 'window'
            ? '開始後滑鼠移到哪個視窗就錄哪個'
            : '錄整個螢幕';
    }
  }

  /** 依選定模式啟動錄影。 */
  async function startByMode() {
    const mode = MODE_LABELS[config.recordMode] ? config.recordMode : 'fullscreen';
    if (mode === 'window') return pickWindowToRecord();
    return startRecording(mode === 'area');
  }

  async function togglePause() {
    if (!invoke || recState.busy) return;
    // 後端要清 WASAPI 緩衝才會回傳，這段期間鎖住按鈕避免連點競態
    recState.busy = true;
    renderRecState();
    try {
      await invoke('toggle_pause');
      // 狀態交由 recording-paused 事件更新（避免兩邊各算一次暫停累計）
    } catch (e) {
      setStatus(String(e), 'err');
    } finally {
      recState.busy = false;
      renderRecState();
    }
  }

  async function stopRecording() {
    if (!invoke || recState.busy) return;
    recState.busy = true;
    renderRecState();
    try {
      await invoke('stop_recording');
    } catch (e) {
      setStatus(String(e), 'err');
    } finally {
      recState.busy = false;
      renderRecState();
    }
  }

  // ── 初始化 ────────────────────────────────────────────────
  function bind() {
    ['recFps', 'recRes', 'recFormat', 'fps', 'grid', 'gridFormat', 'sensitivity'].forEach((id) =>
      $(id).addEventListener('change', scheduleSave)
    );
    ['smartFilter', 'autoConvertFile', 'autoConvertRecording', 'openFolder', 'audioSystem', 'audioMic'].forEach(
      (id) => $(id).addEventListener('change', scheduleSave)
    );

    $('smartFilter').addEventListener('change', (e) => {
      $('sensitivity').disabled = !e.target.checked;
    });

    ['nativePaste', 'exportRawFrames'].forEach((id) =>
      $(id).addEventListener('change', () => {
        syncNativeUi();
        scheduleSave();
      })
    );

    $('roiEnabled').addEventListener('change', async (e) => {
      const on = e.target.checked;
      $('btnPickRoi').disabled = !on;
      renderRoi(config.roi, on);
      scheduleSave();
      if (on && (config.roi[2] - config.roi[0] < 0.01 || config.roi[3] - config.roi[1] < 0.01)) {
        await pickRoi();
      }
    });

    $('dropzone').addEventListener('click', pickVideo);
    $('dropzone').addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        pickVideo();
      }
    });

    $('btnPickRoi').addEventListener('click', pickRoi);
    $('btnConvert').addEventListener('click', startConvert);
    $('btnCancel').addEventListener('click', cancelConvert);
    $('btnOpen').addEventListener('click', openFolder);
    $('btnPickDir').addEventListener('click', pickDir);
    $('btnResetDir').addEventListener('click', resetDir);
    $('btnPickRecDir').addEventListener('click', pickRecDir);
    $('btnResetRecDir').addEventListener('click', resetRecDir);
    ['btnModeFull', 'btnModeArea', 'btnModeWin'].forEach((id) =>
      $(id).addEventListener('click', () => selectMode($(id).dataset.mode))
    );
    $('btnRecStart').addEventListener('click', startByMode);
    $('btnRecPause').addEventListener('click', togglePause);
    $('btnRecStop').addEventListener('click', stopRecording);

    // 熱鍵改鍵：直接點按鈕上的 keycap 徽章（按鈕本身是開始/暫停/停止，要擋掉冒泡）
    [
      ['kbdStart', 'start'],
      ['kbdPause', 'pause'],
      ['kbdStop', 'stop'],
    ].forEach(([id, target]) => {
      const el = $(id);
      if (!el) return;
      el.addEventListener('click', (e) => {
        e.preventDefault();
        e.stopPropagation();
        startHotkeyCapture(target);
      });
    });
    ['audioSystem', 'audioMic'].forEach((id) => {
      const el = $(id);
      if (el) el.addEventListener('change', syncAudioMonitor);
    });
    $('btnResetAll').addEventListener('click', resetAll);
    document.addEventListener('keydown', onHotkeyKeydown, true);

    $('btnConvert').disabled = true;
    $('btnCancel').disabled = true;
    $('btnOpen').disabled = true;
  }

  async function pickRoi() {
    if (!invoke || !currentVideo) {
      setStatus('先選一支影片才能框選範圍', 'err');
      return;
    }
    try {
      await invoke('pick_roi', { videoPath: currentVideo });
      setStatus('正在準備框選畫面…');
    } catch (e) {
      setStatus('框選失敗：' + e, 'err');
    }
  }

  async function loadConfig() {
    if (!invoke) return;
    try {
      const c = await invoke('get_config');
      if (c && typeof c === 'object') {
        config = {
          ...DEFAULTS,
          ...c,
          hotkey: { ...DEFAULTS.hotkey, ...(c.hotkey || {}) },
          startHotkey: { ...DEFAULTS.startHotkey, ...(c.startHotkey || {}) },
          pauseHotkey: { ...DEFAULTS.pauseHotkey, ...(c.pauseHotkey || {}) },
        };
        if (!Array.isArray(config.roi) || config.roi.length !== 4) config.roi = [0, 0, 1, 1];
      }
    } catch (e) {
      console.warn('get_config failed', e);
    }
  }

  async function loadHotkeyState() {
    if (!invoke) return;
    try {
      renderHotkeyState(await invoke('get_hotkey_state'));
    } catch (e) {
      console.warn('get_hotkey_state failed', e);
    }
  }

  // 熱鍵註冊失敗時 RegisterHotKey 只是靜靜回錯誤，前端不講的話
  // 使用者只會覺得「熱鍵壞了」，所以在按鈕旁邊直接顯示實際生效的鍵。
  function renderHotkeyState(st) {
    const el = $('hotkeyState');
    if (!el) return;
    // 註冊成功時不佔版面：實際按鍵已經直接標在按鈕的 keycap 上
    if (!st || st.ok !== false) {
      el.hidden = true;
      return;
    }
    el.hidden = false;
    el.textContent = st.message;
    el.classList.add('bad');
    el.title = '熱鍵沒有正常註冊（可能被其他程式占用，或同時開了兩份本程式）';
  }

  async function listenEvents() {
    if (!T?.event?.listen) return;
    await T.event.listen('hotkey-state', ({ payload }) => {
      renderHotkeyState(payload);
    });
    await T.event.listen('convert-progress', ({ payload }) => {
      if (!payload) return;
      if (typeof payload.percent === 'number') {
        $('progressBar').style.width = Math.max(0, Math.min(100, payload.percent)) + '%';
      }
      if (payload.message) setStatus(payload.message);
    });
    await T.event.listen('convert-done', ({ payload }) => {
      setBusy(false);
      if (payload?.ok) {
        setStatus(payload.message || '轉換完成', 'ok');
        $('progressBar').style.width = '100%';
        if (typeof payload.count === 'number') {
          const el = $('fiMeta');
          if (el) el.textContent = `${payload.count} 張 · 已輸出`;
        }
        $('btnOpen').disabled = false;
      } else {
        setStatus(payload?.message || '轉換失敗', 'err');
      }
    });
    await T.event.listen('recording-state', ({ payload }) => {
      const on = !!payload?.recording;
      if (on && !recState.recording) {
        // 新的錄影開始：計時歸零
        recState.startedAt = Date.now();
        recState.pausedAt = 0;
        recState.pausedTotal = 0;
        recState.paused = false;
      }
      recState.recording = on;
      if (!on) {
        recState.paused = false;
        recState.pausedAt = 0;
      }
      renderRecState();
      $('btnConvert').disabled = recState.recording || !currentVideo;
      if (payload?.message) setStatus(payload.message, recState.recording ? '' : undefined);
      if (payload?.videoPath) onVideoPicked(payload.videoPath, '');
    });

    await T.event.listen('recording-paused', ({ payload }) => {
      const paused = !!payload?.paused;
      if (paused && !recState.paused) {
        recState.pausedAt = Date.now();
      } else if (!paused && recState.paused) {
        // 後端有回精確的累計暫停毫秒就以後端為準
        if (typeof payload?.pausedMs === 'number') {
          recState.pausedTotal = payload.pausedMs;
        } else if (recState.pausedAt) {
          recState.pausedTotal += Date.now() - recState.pausedAt;
        }
        recState.pausedAt = 0;
      }
      recState.paused = paused;
      renderRecState();
      if (payload?.message) {
        setStatus(
          paused
            ? `已暫停（按 ${hotkeyLabel(config.pauseHotkey)} 繼續）`
            : '繼續錄影'
        );
      }
    });

    await T.event.listen('record-mode', ({ payload }) => {
      if (!MODE_LABELS[payload]) return;
      config.recordMode = payload;
      renderMode();
    });

    await T.event.listen('roi-done', ({ payload }) => {
      const r = payload?.roi;
      if (Array.isArray(r) && r.length === 4) {
        config.roi = r;
        config.roiEnabled = true;
        $('roiEnabled').checked = true;
        $('btnPickRoi').disabled = false;
        renderRoi(r, true);
        setStatus('已套用裁切範圍', 'ok');
      }
    });

    // 抽幀或開視窗失敗（後端已改成背景作業，錯誤只能靠事件回報）
    await T.event.listen('roi-error', ({ payload }) => {
      setStatus(payload?.message || '開不了框選視窗', 'err');
    });

    await T.event.listen('roi-ready', () => {
      setStatus('在彈出的視窗裡拖曳框出要保留的範圍');
    });

    await T.event.listen('audio-levels', ({ payload }) => {
      renderMeters(payload);
    });

    await T.event.listen('recording-done', ({ payload }) => {
      recState.recording = false;
      recState.paused = false;
      renderRecState();
      if (payload?.ok && payload.videoPath) {
        onVideoPicked(payload.videoPath, '剛錄好的影片', { fromRecording: true });
      } else {
        setStatus(payload?.message || '錄影失敗', 'err');
        $('btnConvert').disabled = !currentVideo;
      }
    });
  }

  // ── 音量條 ────────────────────────────────────────────────
  function renderMeters(levels) {
    const sys = Math.max(0, Math.min(100, Number(levels?.system) || 0));
    const mic = Math.max(0, Math.min(100, Number(levels?.mic) || 0));
    const sysShade = $('meterSysShade');
    const micShade = $('meterMicShade');
    if (sysShade) sysShade.style.left = sys + '%';
    if (micShade) micShade.style.left = mic + '%';
  }

  /** 沒勾的音軌整條變淡（後端也不會開那一軌） */
  function renderMeterAvailability() {
    const sysOn = !!$('audioSystem')?.checked;
    const micOn = !!$('audioMic')?.checked;
    $('meterSysRow')?.classList.toggle('off', !sysOn);
    $('meterMicRow')?.classList.toggle('off', !micOn);
    if (!sysOn) {
      const s = $('meterSysShade');
      if (s) s.style.left = '100%';
    }
    if (!micOn) {
      const s = $('meterMicShade');
      if (s) s.style.left = '100%';
    }
  }

  /** 勾選變更 → 請後端開/關待機監聽（錄影中後端會自己忽略） */
  function syncAudioMonitor() {
    renderMeterAvailability();
    if (!invoke) return;
    invoke('set_audio_monitor', {
      system: !!$('audioSystem')?.checked,
      mic: !!$('audioMic')?.checked,
    }).catch(() => {});
  }

  // ── 右欄分段切換（錄影 / 網格）───────────────────────────
  const TAB_KEY = 'agentgrid.tab';

  function setTab(which) {
    const rec = which !== 'grid';
    $('tabRec').classList.toggle('active', rec);
    $('tabGrid').classList.toggle('active', !rec);
    $('tabRec').setAttribute('aria-selected', String(rec));
    $('tabGrid').setAttribute('aria-selected', String(!rec));
    $('panelRec').hidden = !rec;
    $('panelGrid').hidden = rec;
    try {
      localStorage.setItem(TAB_KEY, rec ? 'rec' : 'grid');
    } catch (_) {}
  }

  function initTabs() {
    $('tabRec').addEventListener('click', () => setTab('rec'));
    $('tabGrid').addEventListener('click', () => setTab('grid'));
    let saved = 'rec';
    try {
      saved = localStorage.getItem(TAB_KEY) || 'rec';
    } catch (_) {}
    setTab(saved);
  }

  /** 把實際生效的三顆熱鍵寫進按鈕旁的 keycap 徽章 */
  function updateKeycaps() {
    const pairs = [
      ['kbdStart', config.startHotkey],
      ['kbdPause', config.pauseHotkey],
      ['kbdStop', config.hotkey],
    ];
    for (const [id, hk] of pairs) {
      const el = $(id);
      if (el && hk) el.textContent = hotkeyLabel(hk);
    }
  }

  async function boot() {
    bind();
    initTabs();
    await loadConfig();
    applyConfigToUi();
    renderMode();
    renderRecState();
    // 錄影中每半秒刷新右上角計時（暫停時數字會凍結）
    setInterval(() => {
      if (recState.recording) renderCapHint();
    }, 500);
    await initDragDrop();
    await listenEvents();
    await loadHotkeyState();
    updateKeycaps();
    syncAudioMonitor();
    setStatus(invoke ? '等待影片...' : '未連上 Tauri 後端');
  }

  window.addEventListener('DOMContentLoaded', boot);
})();
