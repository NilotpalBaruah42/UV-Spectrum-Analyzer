/* Offline High-DPI HTML5 Canvas plotting engine for UV Spectrum Analyzer.
   Reads active Light/Dark + Chemistry Lab theme CSS tokens automatically. */
(function () {
  "use strict";

  const LIGHT_EXPORT_COLORS = [
    "#1E7487", "#647684", "#1D5E96", "#9E5616", "#1D7053", "#B4383B", "#4A5965", "#7A7062",
  ];

  function readThemePalette(forceTheme) {
    if (forceTheme === "light_export") {
      return {
        fig: "#FFFFFF",
        axes: "#FFFFFF",
        grid: "#CBD5E1",
        text: "#141E26",
        muted: "#64748B",
        spine: "#94A3B8",
        colors: LIGHT_EXPORT_COLORS,
      };
    }
    if (forceTheme === "dark_export") {
      return {
        fig: "#101315",
        axes: "#101315",
        grid: "rgba(230,236,240,0.08)",
        text: "#E6ECF0",
        muted: "#8C9AA6",
        spine: "rgba(230,236,240,0.22)",
        colors: ["#4CB4C7", "#8C9AA6", "#62A4DC", "#D69049", "#52B48F", "#E06B6E", "#A1AAB3", "#D9A04A"],
      };
    }
    const cs = getComputedStyle(document.documentElement);
    const v = (name, fallback) => cs.getPropertyValue(name).trim() || fallback;
    const accent = v("--accent", "#1E7487");
    const s2 = v("--plot-series-2", "#647684");
    return {
      fig: v("--plot-bg", "#FFFFFF"),
      axes: v("--plot-bg", "#FFFFFF"),
      grid: v("--plot-grid", "rgba(20,30,38,0.08)"),
      text: v("--ink", "#141E26"),
      muted: v("--ink-3", "#687884"),
      spine: v("--line", "rgba(20,30,38,0.16)"),
      colors: [accent, s2, "#1D5E96", "#9E5616", "#1D7053", "#B4383B", "#52B48F", "#D9A04A"],
    };
  }

  function movingAverage(values, win) {
    const n = values.length;
    if (n === 0) return [];
    const w = Math.max(1, Math.min(Math.floor(win) || 1, n));
    if (w <= 1) return values.slice();
    const lp = Math.floor(w / 2);
    const out = new Array(n);
    for (let i = 0; i < n; i++) {
      let s = 0;
      for (let j = 0; j < w; j++) {
        const idx = Math.max(0, Math.min(n - 1, i + j - lp));
        s += values[idx];
      }
      out[i] = s / w;
    }
    return out;
  }

  function rollingStd(values, win) {
    const w = Math.max(2, Math.floor(win) || 2);
    const out = new Array(values.length);
    for (let i = 0; i < values.length; i++) {
      const start = Math.max(0, i + 1 - w);
      let n = 0;
      let sum = 0;
      for (let k = start; k <= i; k++) {
        if (Number.isFinite(values[k])) {
          sum += values[k];
          n++;
        }
      }
      if (n < 2) {
        out[i] = NaN;
      } else {
        const mean = sum / n;
        let ss = 0;
        for (let k = start; k <= i; k++) {
          if (Number.isFinite(values[k])) ss += (values[k] - mean) * (values[k] - mean);
        }
        out[i] = Math.sqrt(ss / (n - 1));
      }
    }
    return out;
  }

  function niceRange(minV, maxV) {
    if (!Number.isFinite(minV) || !Number.isFinite(maxV)) return [0, 1];
    if (Math.abs(maxV - minV) < 1e-12) return [minV - 1, maxV + 1];
    const pad = (maxV - minV) * 0.06;
    return [minV - pad, maxV + pad];
  }

  function fmtTick(v) {
    if (Math.abs(v) >= 100 || Math.abs(v - Math.round(v)) < 1e-6) return v.toFixed(0);
    if (Math.abs(v) >= 1) return v.toFixed(2);
    return v.toFixed(3);
  }

  function shortName(name, maxLen) {
    return name.length <= maxLen ? name : name.slice(0, maxLen - 1) + "…";
  }

  function renderGraphToCtx(ctx, width, height, kind, datasets, opts, view) {
    const th = readThemePalette(opts.exportMode);
    ctx.save();
    ctx.fillStyle = th.fig;
    ctx.fillRect(0, 0, width, height);

    const hasTitle = Boolean((opts.title || "").trim());
    const ml = 58;
    const mr = 18;
    const mt = hasTitle ? 30 : 18;
    const mb = kind.includes("Comparison") || kind === "Box Plot" ? 64 : 42;
    const px = ml;
    const py = mt;
    const pw = Math.max(40, width - ml - mr);
    const ph = Math.max(40, height - mt - mb);

    if (hasTitle) {
      ctx.fillStyle = th.text;
      ctx.font = '500 13px "Segoe UI", system-ui, sans-serif';
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(opts.title.trim(), px + pw / 2, 15);
    }

    const active = (datasets || []).filter((d) => d && d.enabled !== false && d.adc && d.adc.length > 0);
    if (active.length === 0) {
      ctx.strokeStyle = th.spine;
      ctx.lineWidth = 1;
      ctx.strokeRect(px, py, pw, ph);
      ctx.fillStyle = th.muted;
      ctx.font = '12.5px "Segoe UI", system-ui, sans-serif';
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText("No readings yet — connect an instrument or select a run", px + pw / 2, py + ph / 2);
      ctx.restore();
      return { series: [], bounds: null, plotRect: { px, py, pw, ph } };
    }

    let xlabel = "Elapsed time (s)";
    let ylabel = "ADC (counts)";
    const plottedSeries = [];
    let bounds = null;

    function drawFrame(xmin, xmax, ymin, ymax, drawXticks) {
      ctx.fillStyle = th.axes;
      ctx.fillRect(px, py, pw, ph);
      const ny = 5;
      ctx.font = '11px Consolas, "Cascadia Mono", monospace';
      ctx.textAlign = "right";
      ctx.textBaseline = "middle";
      for (let i = 0; i <= ny; i++) {
        const f = i / ny;
        const y = py + ph - f * ph;
        const val = ymin + f * (ymax - ymin);
        if (opts.grid !== false) {
          ctx.strokeStyle = th.grid;
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(px, y);
          ctx.lineTo(px + pw, y);
          ctx.stroke();
        }
        ctx.fillStyle = th.muted;
        ctx.fillText(fmtTick(val), px - 8, y);
      }
      if (drawXticks) {
        const nx = 6;
        ctx.textAlign = "center";
        ctx.textBaseline = "top";
        for (let i = 0; i <= nx; i++) {
          const f = i / nx;
          const x = px + f * pw;
          const val = xmin + f * (xmax - xmin);
          if (opts.grid !== false) {
            ctx.strokeStyle = th.grid;
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.moveTo(x, py);
            ctx.lineTo(x, py + ph);
            ctx.stroke();
          }
          ctx.fillStyle = th.muted;
          ctx.fillText(fmtTick(val), x, py + ph + 6);
        }
      }
      ctx.strokeStyle = th.spine;
      ctx.lineWidth = 1;
      ctx.strokeRect(px, py, pw, ph);
    }

    const pickColor = (d, i) => d._plotColor || (opts.colors && opts.colors[i]) || th.colors[i % th.colors.length];

    if (kind === "Average ADC Comparison" || kind === "Percentage Response Comparison") {
      xlabel = "Experiment";
      ylabel = kind === "Average ADC Comparison" ? "Average ADC (counts)" : "Response (%)";
      const vals = active.map((d) => {
        const v = kind === "Average ADC Comparison" ? d.stats?.avg_adc : d.stats?.percent_response;
        return Number.isFinite(v) ? v : null;
      });
      const errs = active.map((d) => (Number.isFinite(d.stats?.std_adc) ? d.stats.std_adc : 0));
      let ymin = 0;
      let ymax = 1;
      for (let i = 0; i < vals.length; i++) {
        if (vals[i] === null) continue;
        ymin = Math.min(ymin, vals[i] - (kind === "Average ADC Comparison" ? errs[i] : 0));
        ymax = Math.max(ymax, vals[i] + (kind === "Average ADC Comparison" ? errs[i] : 0));
      }
      [ymin, ymax] = niceRange(ymin, ymax);
      drawFrame(0, active.length, ymin, ymax, false);
      const yToPx = (y) => py + ph - ((y - ymin) / (ymax - ymin)) * ph;
      const zeroY = yToPx(0);
      const slot = pw / active.length;
      const barW = slot * 0.52;
      for (let i = 0; i < active.length; i++) {
        const v = vals[i] ?? 0;
        const cx = px + (i + 0.5) * slot;
        const y1 = yToPx(v);
        ctx.fillStyle = pickColor(active[i], i);
        ctx.fillRect(cx - barW / 2, Math.min(zeroY, y1), barW, Math.max(1, Math.abs(y1 - zeroY)));
        if (kind === "Average ADC Comparison" && errs[i] > 0) {
          const e0 = yToPx(v - errs[i]);
          const e1 = yToPx(v + errs[i]);
          ctx.strokeStyle = th.text;
          ctx.lineWidth = 1.2;
          ctx.beginPath();
          ctx.moveTo(cx, e0); ctx.lineTo(cx, e1);
          ctx.moveTo(cx - 5, e0); ctx.lineTo(cx + 5, e0);
          ctx.moveTo(cx - 5, e1); ctx.lineTo(cx + 5, e1);
          ctx.stroke();
        } else if (kind === "Percentage Response Comparison") {
          ctx.fillStyle = th.text;
          ctx.font = '11px Consolas, "Cascadia Mono", monospace';
          ctx.textAlign = "center";
          ctx.textBaseline = v >= 0 ? "bottom" : "top";
          ctx.fillText(vals[i] === null ? "n/a" : vals[i].toFixed(2) + "%", cx, y1 + (v >= 0 ? -3 : 3));
        }
        ctx.save();
        ctx.translate(cx, py + ph + 10);
        ctx.rotate(-0.3);
        ctx.fillStyle = th.muted;
        ctx.font = '10.5px "Segoe UI", system-ui, sans-serif';
        ctx.textAlign = "right";
        ctx.fillText(shortName(active[i].name, 22), 0, 0);
        ctx.restore();
      }
      if (kind === "Percentage Response Comparison") {
        ctx.strokeStyle = th.spine;
        ctx.beginPath(); ctx.moveTo(px, zeroY); ctx.lineTo(px + pw, zeroY); ctx.stroke();
      }
    } else if (kind === "Histogram") {
      ylabel = "Samples";
      let minA = Infinity;
      let maxA = -Infinity;
      for (const d of active) {
        for (const a of d.adc) {
          if (a < minA) minA = a;
          if (a > maxA) maxA = a;
        }
      }
      if (Math.abs(maxA - minA) < 1e-9) { minA -= 1; maxA += 1; }
      const bins = 30;
      const step = (maxA - minA) / bins;
      let maxC = 1;
      const hists = active.map((d) => {
        const h = new Array(bins).fill(0);
        for (const a of d.adc) {
          const bi = Math.max(0, Math.min(bins - 1, Math.floor((a - minA) / step)));
          h[bi]++;
          if (h[bi] > maxC) maxC = h[bi];
        }
        return h;
      });
      const [, ymax] = niceRange(0, maxC);
      drawFrame(minA, maxA, 0, ymax, true);
      const bw = pw / bins;
      for (let i = 0; i < active.length; i++) {
        ctx.save();
        ctx.globalAlpha = 0.65;
        ctx.fillStyle = pickColor(active[i], i);
        for (let b = 0; b < bins; b++) {
          const c = hists[i][b];
          if (!c) continue;
          const bh = (c / ymax) * ph;
          ctx.fillRect(px + b * bw, py + ph - bh, bw, bh);
        }
        ctx.restore();
      }
      drawLegend(ctx, active, pickColor, px, py, pw, th, opts);
    } else if (kind === "Box Plot") {
      xlabel = "Experiment";
      let minA = Infinity;
      let maxA = -Infinity;
      for (const d of active) {
        for (const a of d.adc) {
          if (a < minA) minA = a;
          if (a > maxA) maxA = a;
        }
      }
      const [ymin, ymax] = niceRange(minA, maxA);
      drawFrame(0, active.length, ymin, ymax, false);
      const yToPx = (y) => py + ph - ((y - ymin) / (ymax - ymin)) * ph;
      const slot = pw / active.length;
      const boxW = slot * 0.42;
      for (let i = 0; i < active.length; i++) {
        const sorted = active[i].adc.slice().sort((a, b) => a - b);
        const n = sorted.length;
        const q = (p) => {
          const pos = p * (n - 1);
          const lo = Math.floor(pos);
          const hi = Math.ceil(pos);
          return sorted[lo] * (1 - (pos - lo)) + sorted[hi] * (pos - lo);
        };
        const q1 = q(0.25), med = q(0.5), q3 = q(0.75);
        const iqr = q3 - q1;
        const wlo = sorted.find((v) => v >= q1 - 1.5 * iqr) ?? sorted[0];
        let whi = sorted[n - 1];
        for (let k = n - 1; k >= 0; k--) {
          if (sorted[k] <= q3 + 1.5 * iqr) { whi = sorted[k]; break; }
        }
        const cx = px + (i + 0.5) * slot;
        ctx.strokeStyle = th.text; ctx.lineWidth = 1.1;
        ctx.beginPath();
        ctx.moveTo(cx, yToPx(wlo)); ctx.lineTo(cx, yToPx(q1));
        ctx.moveTo(cx, yToPx(q3)); ctx.lineTo(cx, yToPx(whi));
        ctx.moveTo(cx - boxW * 0.25, yToPx(wlo)); ctx.lineTo(cx + boxW * 0.25, yToPx(wlo));
        ctx.moveTo(cx - boxW * 0.25, yToPx(whi)); ctx.lineTo(cx + boxW * 0.25, yToPx(whi));
        ctx.stroke();

        ctx.save();
        ctx.globalAlpha = 0.55;
        ctx.fillStyle = pickColor(active[i], i);
        const yq1 = yToPx(q1), yq3 = yToPx(q3);
        ctx.fillRect(cx - boxW / 2, yq3, boxW, Math.max(1, yq1 - yq3));
        ctx.restore();
        ctx.strokeStyle = th.text;
        ctx.strokeRect(cx - boxW / 2, yq3, boxW, Math.max(1, yq1 - yq3));
        ctx.lineWidth = 2;
        ctx.beginPath(); ctx.moveTo(cx - boxW / 2, yToPx(med)); ctx.lineTo(cx + boxW / 2, yToPx(med)); ctx.stroke();

        ctx.save();
        ctx.translate(cx, py + ph + 10);
        ctx.rotate(-0.3);
        ctx.fillStyle = th.muted;
        ctx.font = '10.5px "Segoe UI", system-ui, sans-serif';
        ctx.textAlign = "right";
        ctx.fillText(shortName(active[i].name, 20), 0, 0);
        ctx.restore();
      }
    } else {
      let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
      for (let i = 0; i < active.length; i++) {
        const d = active[i];
        const x = d.elapsed_s;
        let y;
        let rawY = null;
        if (kind === "Voltage vs Time") {
          ylabel = "Voltage (V)";
          y = d.voltage.map((v) => (Number.isFinite(v) ? v : NaN));
        } else if (kind.startsWith("Comparative")) {
          ylabel = "ΔADC from baseline (counts)";
          const base = Number.isFinite(d.stats?.baseline_adc)
            ? d.stats.baseline_adc
            : d.adc.slice(0, Math.max(1, Math.floor(d.adc.length / 10))).reduce((a, b) => a + b, 0) /
              Math.max(1, Math.floor(d.adc.length / 10));
          y = d.adc.map((a) => a - base);
        } else if (kind === "Moving Average") {
          rawY = d.adc;
          y = movingAverage(d.adc, opts.window || 5);
        } else if (kind === "ADC Variation Over Time") {
          ylabel = `Rolling std. dev. (w=${Math.max(2, opts.window || 5)})`;
          y = rollingStd(d.adc, Math.max(2, opts.window || 5));
        } else {
          y = d.adc;
        }
        plottedSeries.push({ name: d.name, color: pickColor(d, i), x, y, rawY });
        for (let k = 0; k < x.length; k++) {
          if (Number.isFinite(x[k]) && Number.isFinite(y[k])) {
            if (x[k] < minX) minX = x[k];
            if (x[k] > maxX) maxX = x[k];
            if (y[k] < minY) minY = y[k];
            if (y[k] > maxY) maxY = y[k];
          }
        }
      }
      let [xmin, xmax] = niceRange(minX, maxX);
      let [ymin, ymax] = niceRange(minY, maxY);
      if (view) {
        if (Number.isFinite(view.xmin) && Number.isFinite(view.xmax) && view.xmin < view.xmax) {
          xmin = view.xmin; xmax = view.xmax;
        }
        if (Number.isFinite(view.ymin) && Number.isFinite(view.ymax) && view.ymin < view.ymax) {
          ymin = view.ymin; ymax = view.ymax;
        }
      }
      bounds = { xmin, xmax, ymin, ymax };
      drawFrame(xmin, xmax, ymin, ymax, true);

      const xToPx = (x) => px + ((x - xmin) / (xmax - xmin)) * pw;
      const yToPx = (y) => py + ph - ((y - ymin) / (ymax - ymin)) * ph;

      ctx.save();
      ctx.beginPath();
      ctx.rect(px, py, pw, ph);
      ctx.clip();

      // Dashed baseline reference if single ADC series with baseline
      if (active.length === 1 && kind === "ADC vs Time" && Number.isFinite(active[0].stats?.baseline_adc)) {
        const by = yToPx(active[0].stats.baseline_adc);
        ctx.save();
        ctx.setLineDash([4, 4]);
        ctx.strokeStyle = th.muted;
        ctx.lineWidth = 1;
        ctx.beginPath(); ctx.moveTo(px, by); ctx.lineTo(px + pw, by); ctx.stroke();
        ctx.restore();
      }

      for (const s of plottedSeries) {
        if (s.rawY) {
          ctx.save();
          ctx.globalAlpha = 0.28;
          ctx.strokeStyle = s.color;
          ctx.lineWidth = 1;
          ctx.beginPath();
          let started = false;
          for (let k = 0; k < s.x.length; k++) {
            if (!Number.isFinite(s.x[k]) || !Number.isFinite(s.rawY[k])) { started = false; continue; }
            const cx = xToPx(s.x[k]), cy = yToPx(s.rawY[k]);
            if (!started) { ctx.moveTo(cx, cy); started = true; } else ctx.lineTo(cx, cy);
          }
          ctx.stroke();
          ctx.restore();
        }
        if (kind === "Scatter Plot (ADC vs Time)") {
          ctx.fillStyle = s.color;
          for (let k = 0; k < s.x.length; k++) {
            if (!Number.isFinite(s.x[k]) || !Number.isFinite(s.y[k])) continue;
            ctx.beginPath();
            ctx.arc(xToPx(s.x[k]), yToPx(s.y[k]), 2.5, 0, Math.PI * 2);
            ctx.fill();
          }
        } else {
          ctx.strokeStyle = s.color;
          ctx.lineWidth = 1.9;
          ctx.beginPath();
          let started = false;
          for (let k = 0; k < s.x.length; k++) {
            if (!Number.isFinite(s.x[k]) || !Number.isFinite(s.y[k])) { started = false; continue; }
            const cx = xToPx(s.x[k]), cy = yToPx(s.y[k]);
            if (!started) { ctx.moveTo(cx, cy); started = true; } else ctx.lineTo(cx, cy);
          }
          ctx.stroke();
        }
      }
      ctx.restore();

      if (opts.legend !== false) drawLegend(ctx, active, pickColor, px, py, pw, th, opts);
    }

    ctx.fillStyle = th.muted;
    ctx.font = '11.5px "Segoe UI", system-ui, sans-serif';
    ctx.textAlign = "center";
    ctx.textBaseline = "bottom";
    ctx.fillText((opts.xlabel || "").trim() || xlabel, px + pw / 2, height - 4);

    ctx.save();
    ctx.translate(14, py + ph / 2);
    ctx.rotate(-Math.PI / 2);
    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    ctx.fillText((opts.ylabel || "").trim() || ylabel, 0, 0);
    ctx.restore();

    ctx.restore();
    return { series: plottedSeries, bounds, plotRect: { px, py, pw, ph } };
  }

  function drawLegend(ctx, active, pickColor, px, py, pw, th, opts) {
    if (opts.legend === false || active.length === 0) return;
    const shown = active.slice(0, 8);
    ctx.font = '10.5px "Segoe UI", system-ui, sans-serif';
    let maxW = 0;
    for (const d of shown) maxW = Math.max(maxW, ctx.measureText(shortName(d.name, 26)).width);
    const bw = Math.min(pw - 16, maxW + 30);
    const bh = shown.length * 15 + 10;
    const lx = px + pw - bw - 8;
    const ly = py + 8;
    ctx.save();
    ctx.fillStyle = th.axes;
    ctx.globalAlpha = 0.92;
    ctx.fillRect(lx, ly, bw, bh);
    ctx.globalAlpha = 1;
    ctx.strokeStyle = th.spine;
    ctx.lineWidth = 1;
    ctx.strokeRect(lx, ly, bw, bh);
    ctx.textAlign = "left";
    ctx.textBaseline = "middle";
    for (let i = 0; i < shown.length; i++) {
      const y = ly + 12 + i * 15;
      ctx.strokeStyle = pickColor(shown[i], i);
      ctx.lineWidth = 2;
      ctx.beginPath(); ctx.moveTo(lx + 7, y); ctx.lineTo(lx + 20, y); ctx.stroke();
      ctx.fillStyle = th.text;
      ctx.fillText(shortName(shown[i].name, 26), lx + 25, y);
    }
    ctx.restore();
  }

  class InteractiveChart {
    constructor(canvas, detailEl, onViewChange) {
      this.canvas = canvas;
      this.detailEl = detailEl || null;
      this.onViewChange = onViewChange || null;
      this.kind = "ADC vs Time";
      this.datasets = [];
      this.opts = { grid: true, legend: true, window: 5 };
      this.manualView = null;
      this.lastMeta = { series: [], bounds: null, plotRect: null };
      this._dragging = false;
      this._dragStart = null;
      this._moved = false;
      this._bind();
      this.ro = new ResizeObserver(() => this.draw());
      this.ro.observe(canvas.parentElement || canvas);
    }

    setData(kind, datasets, opts) {
      this.kind = kind || "ADC vs Time";
      this.datasets = datasets || [];
      this.opts = Object.assign({ grid: true, legend: true, window: 5 }, opts || {});
      this.draw();
    }

    setManualView(view) {
      this.manualView = view;
      this.draw();
    }

    resetView() {
      this.manualView = null;
      if (this.onViewChange) this.onViewChange(null);
      this.draw();
    }

    draw() {
      const rect = (this.canvas.parentElement || this.canvas).getBoundingClientRect();
      if (rect.width < 10 || rect.height < 10) return;
      const w = Math.floor(rect.width);
      const h = Math.floor(rect.height);
      const dpr = Math.max(1, window.devicePixelRatio || 1);
      if (this.canvas.width !== Math.floor(w * dpr) || this.canvas.height !== Math.floor(h * dpr)) {
        this.canvas.width = Math.floor(w * dpr);
        this.canvas.height = Math.floor(h * dpr);
      }
      const ctx = this.canvas.getContext("2d");
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      this.lastMeta = renderGraphToCtx(ctx, w, h, this.kind, this.datasets, this.opts, this.manualView);
    }

    _bind() {
      this.canvas.addEventListener("wheel", (e) => {
        const meta = this.lastMeta;
        if (!meta.bounds || !meta.plotRect) return;
        e.preventDefault();
        const r = this.canvas.getBoundingClientRect();
        const mx = e.clientX - r.left, my = e.clientY - r.top;
        const { px, py, pw, ph } = meta.plotRect;
        if (mx < px || mx > px + pw || my < py || my > py + ph) return;
        const factor = e.deltaY < 0 ? 0.85 : 1.18;
        const fx = (mx - px) / pw, fy = 1 - (my - py) / ph;
        const b = meta.bounds;
        const rx = b.xmax - b.xmin, ry = b.ymax - b.ymin;
        const nx = rx * factor, ny = ry * factor;
        const view = {
          xmin: b.xmin + (rx - nx) * fx,
          xmax: b.xmin + (rx - nx) * fx + nx,
          ymin: b.ymin + (ry - ny) * fy,
          ymax: b.ymin + (ry - ny) * fy + ny,
        };
        this.manualView = view;
        if (this.onViewChange) this.onViewChange(view);
        this.draw();
      }, { passive: false });

      this.canvas.addEventListener("mousedown", (e) => {
        if (e.button !== 0 || !this.lastMeta.bounds) return;
        this._dragging = true;
        this._moved = false;
        this._dragStart = { x: e.clientX, y: e.clientY, bounds: { ...this.lastMeta.bounds } };
      });

      window.addEventListener("mousemove", (e) => {
        if (!this._dragging || !this._dragStart || !this.lastMeta.plotRect) return;
        const dx = e.clientX - this._dragStart.x, dy = e.clientY - this._dragStart.y;
        if (Math.hypot(dx, dy) > 3) this._moved = true;
        const { pw, ph } = this.lastMeta.plotRect;
        const b = this._dragStart.bounds;
        const shiftX = -(dx / pw) * (b.xmax - b.xmin);
        const shiftY = (dy / ph) * (b.ymax - b.ymin);
        const view = { xmin: b.xmin + shiftX, xmax: b.xmax + shiftX, ymin: b.ymin + shiftY, ymax: b.ymax + shiftY };
        this.manualView = view;
        if (this.onViewChange) this.onViewChange(view);
        this.draw();
      });

      window.addEventListener("mouseup", (e) => {
        if (!this._dragging) return;
        this._dragging = false;
        if (!this._moved && this.detailEl) this._inspect(e);
        this._dragStart = null;
      });

      this.canvas.addEventListener("dblclick", () => this.resetView());
    }

    _inspect(e) {
      const meta = this.lastMeta;
      if (!meta.bounds || !meta.plotRect || !meta.series.length) return;
      const r = this.canvas.getBoundingClientRect();
      const mx = e.clientX - r.left, my = e.clientY - r.top;
      const { px, py, pw, ph } = meta.plotRect;
      const b = meta.bounds;
      let best = null, bestD = 36;
      for (const s of meta.series) {
        for (let i = 0; i < s.x.length; i++) {
          if (!Number.isFinite(s.x[i]) || !Number.isFinite(s.y[i])) continue;
          const sx = px + ((s.x[i] - b.xmin) / (b.xmax - b.xmin)) * pw;
          const sy = py + ph - ((s.y[i] - b.ymin) / (b.ymax - b.ymin)) * ph;
          const d = Math.hypot(sx - mx, sy - my);
          if (d < bestD) { bestD = d; best = { name: s.name, x: s.x[i], y: s.y[i] }; }
        }
      }
      if (best && this.detailEl) {
        this.detailEl.textContent = `${best.name}: x = ${best.x.toFixed(3)}, y = ${best.y.toFixed(4)}`;
      }
    }
  }

  function exportPngBytes(kind, datasets, opts, dpi) {
    const scale = Math.max(1, Math.min(4, (dpi || 300) / 100));
    const width = Math.round(1000 * scale);
    const height = Math.round(600 * scale);
    const off = document.createElement("canvas");
    off.width = width;
    off.height = height;
    const ctx = off.getContext("2d");
    ctx.setTransform(scale, 0, 0, scale, 0, 0);
    const exportOpts = Object.assign({}, opts, {
      exportMode: opts.theme === "dark" ? "dark_export" : "light_export",
    });
    renderGraphToCtx(ctx, 1000, 600, kind, datasets, exportOpts, null);
    return new Promise((resolve, reject) => {
      off.toBlob(async (blob) => {
        if (!blob) return reject(new Error("Could not encode PNG image."));
        const buf = await blob.arrayBuffer();
        resolve(Array.from(new Uint8Array(buf)));
      }, "image/png");
    });
  }

  window.EBCNCharts = { InteractiveChart, exportPngBytes };
})();
