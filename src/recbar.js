(() => {
  const T = window.__TAURI__;
  const invoke = T?.core?.invoke?.bind(T.core);
  const listen = T?.event?.listen?.bind(T.event);

  const timeEl = document.getElementById('time');
  const pauseBtn = document.getElementById('pause');
  const stopBtn = document.getElementById('stop');

  /** 這個視窗是錄影時才開的，所以從 0 起算 */
  const startedAt = Date.now();
  let pausedAt = 0;
  let pausedTotal = 0;
  let paused = false;
  let busy = false;

  function fmt(ms) {
    const total = Math.max(0, Math.floor(ms / 1000));
    const mm = String(Math.floor(total / 60)).padStart(2, '0');
    const ss = String(total % 60).padStart(2, '0');
    return `${mm}:${ss}`;
  }

  function elapsedMs() {
    const now = paused ? pausedAt : Date.now();
    return Math.max(0, now - startedAt - pausedTotal);
  }

  // 熱鍵可以在設定頁改，實際按鍵問後端要（預設 F8 開始 / F9 暫停 / F10 停止）
  let pauseKey = 'F9';
  let stopKey = 'F10';

  function render() {
    document.body.dataset.state = paused ? 'paused' : 'rec';
    timeEl.textContent = fmt(elapsedMs());
    pauseBtn.textContent = paused ? '\u25B6' : '\u23F8';
    pauseBtn.title = paused ? `${pauseKey} 繼續` : `${pauseKey} 暫停`;
    stopBtn.title = `${stopKey} 停止並轉圖`;
  }

  render();
  setInterval(render, 250);

  invoke?.('get_hotkey_state')
    .then((state) => {
      if (state?.pause) pauseKey = state.pause;
      if (state?.stop) stopKey = state.stop;
      render();
    })
    .catch(() => {});

  // 熱鍵也能暫停／繼續，所以一律以後端事件為準
  listen?.('recording-paused', (e) => {
    const next = !!e?.payload?.paused;
    if (next === paused) return;
    if (next) {
      pausedAt = Date.now();
    } else {
      pausedTotal += Date.now() - pausedAt;
    }
    paused = next;
    render();
  });

  // 滑鼠一靠近就叫後端把膠囊展開（收合由後端巡檢決定）
  const expand = () => invoke?.('set_recbar_mode', { expanded: true }).catch(() => {});
  document.addEventListener('mouseenter', expand);
  document.addEventListener('mousemove', () => {
    if (window.innerWidth <= 120) expand();
  });

  pauseBtn.addEventListener('click', async () => {
    if (!invoke || busy) return;
    busy = true;
    try {
      const nowPaused = await invoke('toggle_pause');
      if (nowPaused !== paused) {
        if (nowPaused) pausedAt = Date.now();
        else pausedTotal += Date.now() - pausedAt;
        paused = !!nowPaused;
      }
      render();
    } catch (e) {
      pauseBtn.title = String(e);
    } finally {
      busy = false;
    }
  });

  stopBtn.addEventListener('click', async () => {
    if (!invoke || busy) return;
    busy = true;
    stopBtn.disabled = true;
    pauseBtn.disabled = true;
    stopBtn.textContent = '\u2026';
    try {
      await invoke('stop_recording');
    } catch (e) {
      stopBtn.textContent = '\u23F9';
      stopBtn.title = String(e);
      busy = false;
      render();
    }
  });
})();
