(() => {
  const T = window.__TAURI__;
  const invoke = T?.core?.invoke?.bind(T.core);

  const timeEl = document.getElementById('time');
  const hintEl = document.getElementById('hint');
  const stopBtn = document.getElementById('stop');
  const pauseBtn = document.getElementById('pause');

  /** 錄影真正開始的時間（這個視窗是錄影時才開的，所以從 0 起算） */
  const startedAt = Date.now();
  let pausedAt = 0;
  let pausedTotal = 0;
  let paused = false;
  let busy = false;

  function fmt(ms) {
    const total = Math.max(0, Math.floor(ms / 1000));
    const mm = String(Math.floor(total / 60)).padStart(2, '0');
    const ss = String(total % 60).padStart(2, '0');
    return mm + ':' + ss;
  }

  /** 扣除暫停後的實際錄影長度（暫停時凍結） */
  function elapsed() {
    const now = paused ? pausedAt : Date.now();
    return now - startedAt - pausedTotal;
  }

  function tick() {
    timeEl.textContent = fmt(elapsed());
  }
  tick();
  setInterval(tick, 250);

  function renderPaused() {
    document.body.classList.toggle('paused', paused);
    pauseBtn.textContent = paused ? '繼續' : '暫停';
    pauseBtn.disabled = busy;
    stopBtn.disabled = busy;
    if (paused) {
      hintEl.textContent = '⏸ 已暫停';
    }
    tick();
  }

  // 熱鍵顯示：跟設定同步（例如 F9/F10/F8）
  invoke?.('get_hotkey_state')
    .then((st) => {
      if (!paused && st?.stop) hintEl.textContent = st.stop + ' 停止';
    })
    .catch(() => {});

  T?.event?.listen?.('recording-paused', ({ payload }) => {
    const next = !!payload?.paused;
    if (next && !paused) {
      pausedAt = Date.now();
    } else if (!next && paused) {
      pausedTotal = typeof payload?.pausedMs === 'number' ? payload.pausedMs : pausedTotal + (Date.now() - pausedAt);
      pausedAt = 0;
    }
    paused = next;
    renderPaused();
  });

  pauseBtn.addEventListener('click', async () => {
    if (!invoke || busy) return;
    busy = true;
    renderPaused();
    try {
      await invoke('toggle_pause');
    } catch (e) {
      pauseBtn.title = String(e);
    } finally {
      busy = false;
      renderPaused();
    }
  });

  stopBtn.addEventListener('click', async () => {
    if (!invoke || busy) return;
    busy = true;
    stopBtn.disabled = true;
    pauseBtn.disabled = true;
    stopBtn.textContent = '收尾中...';
    try {
      await invoke('stop_recording');
    } catch (e) {
      stopBtn.textContent = '失敗';
      stopBtn.title = String(e);
      busy = false;
      renderPaused();
    }
  });
})();