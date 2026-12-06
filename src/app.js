/* 螢幕錄影 ➔ AI 網格大圖 — 前端控制層
 * 純 HTML/CSS/JS，透過 window.__TAURI__ 與 Rust 後端溝通。
 */
(() => {
  'use strict';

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

    const note = $('nativeNote');
    note.hidden = tips.length === 0;
    note.textContent = tips.join(' ');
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
    $('hotkeyBtn').textContent = hotkeyLabel(config.hotkey);
    const startBtn = $('startHotkeyBtn');
    if (startBtn) startBtn.textContent = hotkeyLabel(config.startHotkey);
  }

  function stopCapture() {
    captureTarget = null;
    $('hotkeyBtn').classList.remove('capturing');
    const startBtn = $('startHotkeyBtn');
    if (startBtn) startBtn.classList.remove('capturing');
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
    try {
      if (invoke) {
        // 後端會回傳實際生效的兩顆鍵（撞鍵時會自動換候選鍵），照它更新顯示
        const applied = await invoke(target === 'start' ? 'set_start_hotkey' : 'set_hotkey', {
          hotkey: def,
        });
        if (applied?.stop) config.hotkey = applied.stop;
        if (applied?.start) config.startHotkey = applied.start;
      } else {
        config[target === 'start' ? 'startHotkey' : 'hotkey'] = def;
      }
      stopCapture();
      const which = target === 'start' ? '開始熱鍵' : '停止熱鍵';
      setStatus(`${which}改成 ${hotkeyLabel(target === 'start' ? config.startHotkey : config.hotkey)}`, 'ok');
    } catch (err) {
      stopCapture();
      setStatus(String(err), 'err');
    }
  }

  function startHotkeyCapture(target) {
    captureTarget = target;
    const btn = target === 'start' ? $('startHotkeyBtn') : $('hotkeyBtn');
    if (!btn) return;
    btn.classList.add('capturing');
    btn.textContent = '按下鍵...';
    setStatus(target === 'start' ? '按下想用的開始錄影熱鍵（Esc 取消）' : '按下想用的停止熱鍵（Esc 取消）');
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
  function onVideoPicked(path, meta, opts = {}) {
    if (!path) return;
    const fromRecording = !!opts.fromRecording;
    currentVideo = path;
    const name = basename(path);
    $('fiName').textContent = name;
    $('fiMeta').textContent = meta || '';
    $('fileinfo').hidden = false;
    $('dropzone').classList.add('done');
    $('dropzone').querySelector('.dz-main').textContent = '已載入：' + name;
    $('dropzone').querySelector('.dz-hint').textContent = '點一下可重新選檔，或直接把新檔案拖進來';
    $('btnConvert').disabled = false;
    $('btnOpen').disabled = false;
    setStatus('已載入 ' + name, 'ok');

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
    $('btnRecFull').disabled = on;
    $('btnRecArea').disabled = on;
    $('btnRecWin').disabled = on;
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
    $('btnRecFull').addEventListener('click', () => startRecording(false));
    $('btnRecArea').addEventListener('click', () => startRecording(true));
    $('btnRecWin').addEventListener('click', pickWindowToRecord);

    $('hotkeyBtn').addEventListener('click', () => startHotkeyCapture('stop'));
    $('startHotkeyBtn').addEventListener('click', () => startHotkeyCapture('start'));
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
        };
        if (!Array.isArray(config.roi) || config.roi.length !== 4) config.roi = [0, 0, 1, 1];
      }
    } catch (e) {
      console.warn('get_config failed', e);
    }
  }

  async function listenEvents() {
    if (!T?.event?.listen) return;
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
      $('btnRecFull').classList.toggle('recording', on);
      $('btnRecFull').disabled = on;
      $('btnRecArea').disabled = on;
      $('btnConvert').disabled = on || !currentVideo;
      if (payload?.message) setStatus(payload.message, on ? '' : undefined);
      if (payload?.videoPath) onVideoPicked(payload.videoPath, '');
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

    await T.event.listen('recording-done', ({ payload }) => {
      $('btnRecFull').disabled = false;
      $('btnRecArea').disabled = false;
      $('btnRecFull').classList.remove('recording');
      if (payload?.ok && payload.videoPath) {
        onVideoPicked(payload.videoPath, '剛錄好的影片', { fromRecording: true });
      } else {
        setStatus(payload?.message || '錄影失敗', 'err');
        $('btnConvert').disabled = !currentVideo;
      }
    });
  }

  async function boot() {
    bind();
    await loadConfig();
    applyConfigToUi();
    await initDragDrop();
    await listenEvents();
    setStatus(invoke ? '等待影片...' : '未連上 Tauri 後端');
  }

  window.addEventListener('DOMContentLoaded', boot);
})();
