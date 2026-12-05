(() => {
  const T = window.__TAURI__;
  const invoke = T?.core?.invoke?.bind(T.core);

  const sel = document.getElementById('sel');
  const dim = document.getElementById('dim');
  const sizeEl = document.getElementById('size');
  const tip = document.getElementById('tip');

  const dpr = window.devicePixelRatio || 1;

  let dragging = false;
  let sx = 0;
  let sy = 0;
  let cx = 0;
  let cy = 0;

  function rectNow() {
    const x = Math.min(sx, cx);
    const y = Math.min(sy, cy);
    return {
      x: Math.round(x * dpr),
      y: Math.round(y * dpr),
      w: Math.round(Math.abs(cx - sx) * dpr),
      h: Math.round(Math.abs(cy - sy) * dpr),
      css: { w: Math.abs(cx - sx), h: Math.abs(cy - sy) },
    };
  }

  function paint() {
    const r = rectNow();
    sel.hidden = false;
    sel.style.left = Math.min(sx, cx) + 'px';
    sel.style.top = Math.min(sy, cy) + 'px';
    sel.style.width = r.css.w + 'px';
    sel.style.height = r.css.h + 'px';
    sizeEl.textContent = `${r.w} × ${r.h}`;
  }

  window.addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
    dragging = true;
    sx = e.clientX;
    sy = e.clientY;
    cx = sx;
    cy = sy;
    dim.hidden = true;
    tip.style.opacity = '0.35';
    paint();
  });

  window.addEventListener('mousemove', (e) => {
    if (!dragging) return;
    cx = e.clientX;
    cy = e.clientY;
    paint();
  });

  window.addEventListener('mouseup', async (e) => {
    if (!dragging) return;
    dragging = false;
    cx = e.clientX;
    cy = e.clientY;
    paint();

    const r = rectNow();
    if (r.w < 32 || r.h < 32) {
      restore();
      return;
    }
    try {
      await invoke('apply_region', {
        rect: {
          x: r.x,
          y: r.y,
          w: r.w,
          h: r.h,
          dbg: {
            sx: sx,
            sy: sy,
            cx: cx,
            cy: cy,
            dpr: dpr,
            iw: window.innerWidth,
            ih: window.innerHeight,
            sw: window.screen.width,
            sh: window.screen.height,
          },
        },
      });
    } catch (err) {
      restore();
      tip.textContent = String(err);
      tip.style.opacity = '1';
    }
  });

  window.addEventListener('keydown', async (e) => {
    if (e.key === 'Escape') {
      if (invoke) await invoke('cancel_region');
    }
  });

  function restore() {
    sel.hidden = true;
    dim.hidden = false;
    tip.style.opacity = '1';
  }

  restore();
})();
