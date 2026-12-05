(() => {
  const T = window.__TAURI__;
  const invoke = T?.core?.invoke?.bind(T.core);
  const started = Date.now();

  const timeEl = document.getElementById('time');
  const stopBtn = document.getElementById('stop');

  function tick() {
    const total = Math.floor((Date.now() - started) / 1000);
    const mm = String(Math.floor(total / 60)).padStart(2, '0');
    const ss = String(total % 60).padStart(2, '0');
    timeEl.textContent = `${mm}:${ss}`;
  }
  tick();
  setInterval(tick, 250);

  stopBtn.addEventListener('click', async () => {
    if (!invoke) return;
    stopBtn.disabled = true;
    stopBtn.textContent = '收尾中...';
    try {
      await invoke('stop_recording');
    } catch (e) {
      stopBtn.textContent = '失敗';
      stopBtn.title = String(e);
    }
  });
})();
