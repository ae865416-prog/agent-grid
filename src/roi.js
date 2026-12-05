(() => {
  const T = window.__TAURI__;
  const invoke = T?.core?.invoke?.bind(T.core);
  const convertFileSrc = T?.core?.convertFileSrc?.bind(T.core);

  const frame = document.getElementById('frame');
  const stage = document.getElementById('stage');
  const sel = document.getElementById('sel');
  const mask = document.getElementById('mask');
  const sizeEl = document.getElementById('size');
  const coordEl = document.getElementById('coord');
  const empty = document.getElementById('empty');

  // 目前選取範圍（0~1 相對座標）
  let roi = [0, 0, 1, 1];
  // 上一次「有效」的框：拖太小（誤觸 / 收不到 mousemove）時回復這個值，而不是彈回全畫面
  let lastValid = [0, 0, 1, 1];
  let dragging = false;
  let sx = 0;
  let sy = 0;

  function clamp01(v) {
    return Math.max(0, Math.min(1, v));
  }

  /** 圖片在 stage 裡實際被繪製的矩形（object-fit: contain 會留黑邊） */
  function drawRect() {
    const r = frame.getBoundingClientRect();
    const nw = frame.naturalWidth || 1;
    const nh = frame.naturalHeight || 1;
    const scale = Math.min(r.width / nw, r.height / nh);
    const w = nw * scale;
    const h = nh * scale;
    return { left: r.left + (r.width - w) / 2, top: r.top + (r.height - h) / 2, w, h };
  }

  function toRelative(clientX, clientY) {
    const d = drawRect();
    return {
      x: clamp01((clientX - d.left) / d.w),
      y: clamp01((clientY - d.top) / d.h),
    };
  }

  function setRoi(next) {
    roi = next.map(clamp01);
    paint();
  }

  function paint() {
    const d = drawRect();
    // #sel 是 position:absolute，定位父層是 .stage；
    // drawRect() 給的是 viewport 座標，必須先扣掉 stage 的位置，
    // 否則會整整偏掉 header 高度＋stage padding（紅框拖不動的元凶之一）。
    const s = stage.getBoundingClientRect();
    const ox = d.left - s.left;
    const oy = d.top - s.top;

    const [x0, y0, x1, y1] = roi;
    const l = ox + x0 * d.w;
    const t = oy + y0 * d.h;
    const r = ox + x1 * d.w;
    const b = oy + y1 * d.h;

    sel.hidden = false;
    sel.style.left = l + 'px';
    sel.style.top = t + 'px';
    sel.style.width = Math.max(0, r - l) + 'px';
    sel.style.height = Math.max(0, b - t) + 'px';

    // 壓暗遮罩改用 clip-path 挖洞：框再小也不會把整個畫面塗黑
    if (mask) {
      mask.style.setProperty('--l', l + 'px');
      mask.style.setProperty('--t', t + 'px');
      mask.style.setProperty('--r', r + 'px');
      mask.style.setProperty('--b', b + 'px');
    }

    const pct = (v) => (v * 100).toFixed(1);
    coordEl.textContent = `x ${pct(x0)}%~${pct(x1)}%　y ${pct(y0)}%~${pct(y1)}%`;

    const nw = frame.naturalWidth || 1;
    const nh = frame.naturalHeight || 1;
    sizeEl.textContent = `${Math.round((x1 - x0) * nw)} × ${Math.round((y1 - y0) * nh)} px`;
  }

  stage.addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const p = toRelative(e.clientX, e.clientY);
    dragging = true;
    sx = p.x;
    sy = p.y;
    roi = [p.x, p.y, p.x, p.y];
    paint();
  });

  window.addEventListener('mousemove', (e) => {
    if (!dragging) return;
    const p = toRelative(e.clientX, e.clientY);
    roi = [Math.min(sx, p.x), Math.min(sy, p.y), Math.max(sx, p.x), Math.max(sy, p.y)];
    paint();
  });

  function endDrag() {
    if (!dragging) return;
    dragging = false;
    // 門檻降到 0.005：手抖一下也不會被當成誤觸整個彈回全畫面
    if (roi[2] - roi[0] < 0.005 || roi[3] - roi[1] < 0.005) {
      roi = lastValid.slice();
    } else {
      lastValid = roi.slice();
    }
    paint();
  }

  window.addEventListener('mouseup', endDrag);
  // 滑到視窗外放開、或視窗失焦，也要正常收尾，不然會卡在 dragging
  window.addEventListener('blur', endDrag);

  document.getElementById('btnReset').addEventListener('click', () => {
    lastValid = [0, 0, 1, 1];
    setRoi([0, 0, 1, 1]);
  });

  document.getElementById('btnCancel').addEventListener('click', async () => {
    if (invoke) await invoke('cancel_roi');
  });

  document.getElementById('btnOk').addEventListener('click', async () => {
    if (!invoke) return;
    try {
      await invoke('apply_roi', { roi });
    } catch (e) {
      coordEl.textContent = String(e);
    }
  });

  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && invoke) invoke('cancel_roi');
    if (e.key === 'Enter' && invoke) invoke('apply_roi', { roi }).catch(() => {});
  });

  async function boot() {
    if (!invoke) {
      empty.hidden = false;
      return;
    }
    // 給自動化測試用的鉤子（不影響正常操作）
    window.__testApply = () => invoke('apply_roi', { roi });
    // 視窗已經開著時又換了一支影片：後端會 eval 這支叫前端重抓上下文
    window.__reloadRoi = () => loadCtx();

    await loadCtx();
    window.addEventListener('resize', paint);
  }

  /** 向後端要第一幀與目前的 ROI，載入圖片並重畫 */
  async function loadCtx() {
    const ctx = await invoke('get_roi_context');
    if (!ctx?.framePath) {
      empty.hidden = false;
      return false;
    }
    empty.hidden = true;
    if (Array.isArray(ctx.roi) && ctx.roi.length === 4) {
      roi = ctx.roi.map(clamp01);
      lastValid = roi.slice();
    }

    frame.style.opacity = '0';
    frame.onload = () => {
      frame.style.opacity = '1';
      paint();
    };
    frame.onerror = () => {
      empty.hidden = false;
    };
    frame.src = convertFileSrc ? convertFileSrc(ctx.framePath) : ctx.framePath;
    return true;
  }

  boot();
})();
