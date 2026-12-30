/* UV Spectrum Analyzer — Offline Tauri v2 Frontend Controller.
   Zero external libraries, zero CDNs, strict default-src 'self' CSP safe. */
(function () {
  "use strict";

  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const dialog = window.__TAURI__.dialog;

  const APPEARANCE_KEYS = {
    mode: "uv_analyzer_mode",
    theme: "uv_analyzer_theme",
    density: "uv_analyzer_density",
  };

  const STAT_LABELS = [
    ["total_samples", "Total samples", "", "d"],
    ["avg_adc", "Average ADC", "counts", 3],
    ["avg_voltage", "Average voltage", "V", 5],
    ["initial_adc", "Initial ADC (first reading)", "counts", 0],
    ["baseline_adc", "Baseline ADC", "counts", 3],
    ["final_adc", "Final ADC (last reading)", "counts", 0],
    ["min_adc", "Minimum ADC", "counts", 0],
    ["max_adc", "Maximum ADC", "counts", 0],
    ["std_adc", "Standard deviation", "counts", 4],
    ["var_adc", "Variance", "counts²", 4],
    ["delta_adc", "ΔADC (final - baseline)", "counts", 3],
    ["percent_response", "Response", "%", 4],
    ["duration_s", "Recording duration", "s", 3],
    ["avg_interval_s", "Average sampling interval", "s", 4],
    ["max_interval_s", "Maximum sampling interval", "s", 4],
    ["min_interval_s", "Minimum sampling interval", "s", 4],
  ];

  const appState = {
    info: null,
    settings: null,
    serial: { connected: false, busy: false, port: "", baud: 9600, user_disconnected: false },
    recState: "Idle",
    portsSig: "",
    preview: [],
    recPoints: [],
    modeRecorded: false,
    latestSample: null,
    liveDirty: false,
    histRecords: [],
    histSelected: new Set(),
    anDatasets: [],
    anActive: [],
    grItems: [],
    grCache: new Map(),
    grColors: new Map(),
    grFocusedKey: null,
    liveChart: null,
    anChart: null,
    grChart: null,
    fsChart: null,
  };

  function $(id) {
    return document.getElementById(id);
  }

  function el(tag, attrs, text) {
    const node = document.createElement(tag);
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (k === "className") node.className = v;
        else if (v !== null && v !== undefined) node.setAttribute(k, String(v));
      }
    }
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function fmtNum(v, spec) {
    if (v === null || v === undefined || !Number.isFinite(Number(v))) return "n/a";
    const n = Number(v);
    if (spec === "d") return String(Math.round(n));
    if (spec === "g") return String(Number(n.toPrecision(6)));
    return n.toFixed(spec);
  }

  function fmtHms(seconds) {
    const s = Math.max(0, Number(seconds) || 0);
    const whole = Math.floor(s);
    const h = Math.floor(whole / 3600);
    const m = Math.floor((whole % 3600) / 60);
    const sec = whole % 60;
    const tenth = Math.floor((s - whole) * 10);
    return (
      String(h).padStart(2, "0") + ":" +
      String(m).padStart(2, "0") + ":" +
      String(sec).padStart(2, "0") + "." + tenth
    );
  }

  // =========================================================================
  // Appearance (Mode, Chemistry Lab Theme, Density)
  // =========================================================================
  function applyAppearance(mode, theme, density) {
    const root = document.documentElement;
    const safeMode = mode === "dark" ? "dark" : "light";
    const safeTheme = ["quartz", "titration", "benchtop", "cleanroom"].includes(theme) ? theme : "quartz";
    const safeDensity = density === "compact" ? "compact" : "comfortable";

    root.dataset.mode = safeMode;
    root.dataset.theme = safeTheme;
    root.dataset.density = safeDensity;

    try {
      localStorage.setItem(APPEARANCE_KEYS.mode, safeMode);
      localStorage.setItem(APPEARANCE_KEYS.theme, safeTheme);
      localStorage.setItem(APPEARANCE_KEYS.density, safeDensity);
    } catch (_e) { /* ignore storage restrictions */ }

    for (const b of document.querySelectorAll("[data-set-mode]")) {
      b.classList.toggle("active", b.dataset.setMode === safeMode);
    }
    for (const b of document.querySelectorAll("[data-theme-card]")) {
      b.classList.toggle("active", b.dataset.themeCard === safeTheme);
    }
    for (const b of document.querySelectorAll("[data-set-density]")) {
      b.classList.toggle("active", b.dataset.setDensity === safeDensity);
    }

    $("quick-mode-btn").textContent = safeMode === "light" ? "Dark mode" : "Light mode";
    const mLabel = safeMode.charAt(0).toUpperCase() + safeMode.slice(1);
    const tLabel = safeTheme.charAt(0).toUpperCase() + safeTheme.slice(1);
    $("status-theme-readout").textContent = `${mLabel} · ${tLabel} · SQLite WAL`;

    const accent = getComputedStyle(root).getPropertyValue("--accent").trim();
    if (accent.startsWith("#")) $("gr-color-input").value = accent;

    redrawAllVisibleCharts();
  }

  function initAppearance() {
    let mode = "light";
    let theme = "quartz";
    let density = "comfortable";
    try {
      mode = localStorage.getItem(APPEARANCE_KEYS.mode) || mode;
      theme = localStorage.getItem(APPEARANCE_KEYS.theme) || theme;
      density = localStorage.getItem(APPEARANCE_KEYS.density) || density;
    } catch (_e) { /* use defaults */ }
    applyAppearance(mode, theme, density);
  }

  function redrawAllVisibleCharts() {
    if (appState.liveChart) appState.liveChart.draw();
    if (appState.anChart) appState.anChart.draw();
    if (appState.grChart) appState.grChart.draw();
    if (appState.fsChart && !$("fullscreen-backdrop").hidden) appState.fsChart.draw();
  }

  // =========================================================================
  // Notifications & Logging
  // =========================================================================
  function notify(level, message) {
    const dot = $("status-dot");
    dot.className = "dot dot-" + (level === "error" ? "error" : level === "warning" ? "warning" : level === "success" ? "ok" : "info");
    $("status-text").textContent = message;
    $("status-text").title = message;
    appendEventLog(level || "info", message);
  }

  function appendEventLog(level, message) {
    const box = $("exp-log");
    const now = new Date();
    const ts =
      String(now.getHours()).padStart(2, "0") + ":" +
      String(now.getMinutes()).padStart(2, "0") + ":" +
      String(now.getSeconds()).padStart(2, "0");
    const line = el("div", { className: "log-line" });
    line.appendChild(el("span", { className: "log-ts" }, ts + "  "));
    line.appendChild(el("span", { className: "log-" + (level || "info") }, (level || "info").toUpperCase().padEnd(7, " ") + " "));
    line.appendChild(document.createTextNode(message));
    box.appendChild(line);
    while (box.children.length > 500) box.removeChild(box.firstChild);
    box.scrollTop = box.scrollHeight;
  }

  // =========================================================================
  // Modals
  // =========================================================================
  function openModal(title, bodyBuilder, buttons) {
    return new Promise((resolve) => {
      const backdrop = $("modal-backdrop");
      $("modal-title").textContent = title;
      const body = $("modal-body");
      const footer = $("modal-footer");
      body.textContent = "";
      footer.textContent = "";

      const close = (val) => {
        backdrop.hidden = true;
        resolve(val);
      };

      bodyBuilder(body, close);
      for (const b of buttons) {
        const cls = b.kind === "primary" ? "btn btn-primary" : b.kind === "danger" ? "btn btn-danger" : "btn";
        const btn = el("button", { className: cls, type: "button" }, b.label);
        btn.addEventListener("click", () => {
          if (b.onClick) {
            const res = b.onClick();
            if (res === false) return;
            close(res !== undefined ? res : b.value);
          } else {
            close(b.value);
          }
        });
        footer.appendChild(btn);
      }
      backdrop.hidden = false;
    });
  }

  function showAlert(title, message) {
    return openModal(
      title,
      (body) => {
        for (const line of String(message).split("\n")) body.appendChild(el("div", null, line));
      },
      [{ label: "OK", value: true, kind: "primary" }]
    );
  }

  function showConfirm(title, message) {
    return openModal(
      title,
      (body) => {
        for (const line of String(message).split("\n")) body.appendChild(el("div", null, line));
      },
      [
        { label: "Cancel", value: false },
        { label: "Confirm", value: true, kind: "primary" },
      ]
    );
  }

  async function showLabelDialog(title, description, defaultAnalyte, defaultVol) {
    const analytes = await invoke("list_analytes").catch(() => []);
    let analyteInput, volInput;
    return openModal(
      title,
      (body) => {
        body.appendChild(el("div", { className: "muted" }, description));
        const grid = el("div", { className: "grid-2" });
        const f1 = el("div", { className: "field" });
        f1.appendChild(el("label", { className: "field-label" }, "Analyte"));
        analyteInput = el("input", { list: "label-dlg-analytes", value: defaultAnalyte || "" });
        const dl = el("datalist", { id: "label-dlg-analytes" });
        for (const a of analytes) dl.appendChild(el("option", { value: a }));
        f1.appendChild(analyteInput);
        body.appendChild(dl);

        const f2 = el("div", { className: "field" });
        f2.appendChild(el("label", { className: "field-label" }, "Volume (mL)"));
        volInput = el("input", {
          type: "number", min: "0.001", max: "10000", step: "0.001",
          value: defaultVol ? String(defaultVol) : "0.500",
        });
        f2.appendChild(volInput);
        grid.appendChild(f1);
        grid.appendChild(f2);
        body.appendChild(grid);
      },
      [
        { label: "Cancel", value: null },
        {
          label: "Register CSV",
          kind: "primary",
          onClick: () => {
            const a = analyteInput.value.trim().replace(/\s+/g, " ");
            const v = Number(volInput.value);
            if (!a) { analyteInput.focus(); return false; }
            if (!(v > 0)) { volInput.focus(); return false; }
            return { analyte: a, volume_ml: v };
          },
        },
      ]
    );
  }

  async function showPickExperimentsDialog() {
    const records = await invoke("list_experiments", {
      filter: { include_archived: false, sort: "date_desc", search: "" },
    });
    const checked = new Set();
    const res = await openModal(
      "Add experiments from past data",
      (body) => {
        if (!records.length) {
          body.appendChild(el("div", { className: "muted" }, "No experiments recorded yet."));
          return;
        }
        const list = el("div", { className: "check-list" });
        for (const r of records) {
          const item = el("label", { className: "check-item" });
          const cb = el("input", { type: "checkbox" });
          cb.addEventListener("change", () => {
            if (cb.checked) checked.add(r.id); else checked.delete(r.id);
          });
          item.appendChild(cb);
          item.appendChild(el("span", { className: "check-item-label" },
            `${r.analyte} · ${fmtNum(r.volume_ml, "g")} mL · ${r.started_at.replace("T", " ")} [${r.id}]`));
          list.appendChild(item);
        }
        body.appendChild(list);
      },
      [
        { label: "Cancel", value: [] },
        { label: "Add selected", kind: "primary", onClick: () => Array.from(checked) },
      ]
    );
    return res || [];
  }

  // =========================================================================
  // Navigation & Tabs
  // =========================================================================
  function navigate(pageName) {
    for (const btn of document.querySelectorAll(".nav-btn")) {
      btn.classList.toggle("active", btn.getAttribute("data-page") === pageName);
    }
    for (const page of document.querySelectorAll(".page")) {
      page.classList.toggle("active", page.id === "page-" + pageName);
    }
    if (pageName === "history") refreshHistory();
    if (pageName === "graphs") {
      if (!appState.grItems.length) reloadGraphsList();
      else appState.grChart.draw();
    }
    if (pageName === "analysis") appState.anChart.draw();
    if (pageName === "experiment") appState.liveChart.draw();
    if (pageName === "about") refreshAbout();
  }

  function wireTabs() {
    for (const bar of document.querySelectorAll(".tab-bar")) {
      for (const btn of bar.querySelectorAll(".tab-btn")) {
        btn.addEventListener("click", () => {
          const targetId = btn.getAttribute("data-tab");
          for (const sib of bar.querySelectorAll(".tab-btn")) sib.classList.toggle("active", sib === btn);
          const container = bar.parentElement;
          for (const pane of container.querySelectorAll(".tab-pane")) {
            pane.classList.toggle("active", pane.id === targetId);
          }
          if (targetId === "an-graph-tab" && appState.anChart) appState.anChart.draw();
        });
      }
    }
  }

  // =========================================================================
  // Serial / Arduino
  // =========================================================================
  async function pollPorts(force) {
    try {
      const ports = await invoke("list_ports");
      const sig = ports.map((p) => `${p.device}:${p.is_arduino}`).join("|");
      if (sig !== appState.portsSig || force) {
        appState.portsSig = sig;
        const sideSel = $("sidebar-port");
        const cur = sideSel.value;
        sideSel.textContent = "";
        sideSel.appendChild(el("option", { value: "" }, "Auto-detect"));
        const dl = $("set-port-list");
        dl.textContent = "";
        for (const p of ports) {
          sideSel.appendChild(el("option", { value: p.device }, p.label));
          dl.appendChild(el("option", { value: p.device }));
        }
        const want = cur || (appState.settings && appState.settings.com_port) || "";
        sideSel.value = Array.from(sideSel.options).some((o) => o.value === want) ? want : "";
        if (force) notify("info", `${ports.length} serial port(s) found`);
      }

      const st = await invoke("get_serial_status");
      appState.serial = st;
      updateConnectionUI();

      if (
        appState.settings && appState.settings.auto_connect &&
        !st.busy && !st.user_disconnected &&
        appState.recState !== "Recording" && appState.recState !== "Paused"
      ) {
        const wantPort = appState.settings.com_port || (ports.find((p) => p.is_arduino)?.device || "");
        if (wantPort && ports.some((p) => p.device === wantPort)) {
          await invoke("connect_serial", { port: wantPort }).catch(() => {});
        }
      }
    } catch (_err) { /* ignore poll errors */ }
  }

  function updateConnectionUI() {
    const st = appState.serial;
    const dot = $("conn-dot");
    const txt = $("conn-text");
    const btn = $("conn-toggle-btn");

    if (st.connected) {
      dot.className = "dot dot-ok";
      txt.textContent = st.port;
      btn.textContent = "Disconnect";
      btn.className = "btn btn-sm";
    } else if (st.busy) {
      dot.className = "dot dot-warning";
      txt.textContent = "Connecting";
      btn.textContent = "Disconnect";
      btn.className = "btn btn-sm";
    } else {
      dot.className = "dot dot-error";
      txt.textContent = "Offline";
      btn.textContent = "Connect";
      btn.className = "btn btn-primary btn-sm";
      $("m-adc").textContent = "—";
      $("m-volt").textContent = "—";
    }
    const baud = st.baud || (appState.settings ? appState.settings.baud_rate : 9600);
    const adcMax = appState.settings ? appState.settings.adc_max : 1023;
    const vref = appState.settings ? Number(appState.settings.adc_vref).toFixed(3) : "5.000";
    const meta = $("sidebar-baud");
    meta.textContent = "";
    meta.appendChild(el("span", null, `${baud} baud`));
    meta.appendChild(el("span", null, `${adcMax} max`));
    $("m-volt-sub").textContent = `Vref ${vref} V`;
  }

  async function toggleConnection() {
    const st = await invoke("get_serial_status");
    if (st.busy || st.connected) {
      try { await invoke("disconnect_serial"); }
      catch (e) { await showAlert("Recording in progress", String(e)); }
    } else {
      const selected = $("sidebar-port").value || (appState.settings && appState.settings.com_port) || null;
      try { await invoke("connect_serial", { port: selected }); }
      catch (e) { await showAlert("No Arduino detected", String(e)); }
    }
    appState.serial = await invoke("get_serial_status");
    updateConnectionUI();
  }

  // =========================================================================
  // Experiment Page
  // =========================================================================
  function getExpDurationS() {
    return (
      (parseInt($("exp-hours").value, 10) || 0) * 3600 +
      (parseInt($("exp-minutes").value, 10) || 0) * 60 +
      (parseInt($("exp-seconds").value, 10) || 0)
    );
  }

  function updateRateInfo() {
    const hz = Math.max(0.05, Number($("exp-rate").value) || 1);
    const dur = getExpDurationS();
    const n = Math.floor(dur * hz) + 1;
    $("exp-rate-info").textContent = `${n} pts total`;
    $("m-rate").textContent = `${fmtNum(hz, "g")} Hz · samples collected`;
    if (appState.recState === "Idle") $("m-remaining").textContent = fmtHms(dur);
  }

  function reloadExperimentDefaults() {
    if (!appState.settings) return;
    if (appState.recState === "Recording" || appState.recState === "Paused") return;
    const s = appState.settings;
    $("exp-rate").value = Number(s.default_sampling_hz).toFixed(2);
    $("exp-hours").value = s.default_hours;
    $("exp-minutes").value = s.default_minutes;
    $("exp-seconds").value = s.default_seconds;
    updateRateInfo();
  }

  async function refreshAnalytes() {
    const list = await invoke("list_analytes").catch(() => []);
    const dl = $("analyte-datalist");
    dl.textContent = "";
    for (const a of list) dl.appendChild(el("option", { value: a }));
  }

  function syncExpIdDisplay() {
    $("exp-header-id").textContent = $("exp-id").value;
  }

  function updateExperimentControls() {
    const st = appState.recState;
    const active = st === "Recording" || st === "Paused";
    for (const id of [
      "exp-analyte", "exp-add-analyte-btn", "exp-volume", "exp-volume-unit",
      "exp-hours", "exp-minutes", "exp-seconds", "exp-rate", "exp-new-id-btn", "exp-notes",
    ]) {
      $(id).disabled = active;
    }
    $("exp-start-btn").disabled = active;
    $("exp-pause-btn").disabled = st !== "Recording";
    $("exp-resume-btn").disabled = st !== "Paused";
    $("exp-stop-btn").disabled = !active;
    $("exp-clear-btn").disabled = active;

    const mState = $("m-state");
    mState.textContent = st;
    mState.className = "status-pill " + (
      st === "Recording" || st === "Completed" ? "status-ok" :
      st === "Paused" || st === "Stopped" ? "status-warn" : "muted"
    );
  }

  function applyLiveAxisRanges() {
    if (!appState.liveChart) return;
    const autoX = $("live-auto-x").checked;
    const autoY = $("live-auto-y").checked;
    if (autoX && autoY) { appState.liveChart.setManualView(null); return; }
    const view = {};
    if (!autoX) {
      const xmin = Number($("live-x-min").value);
      const xmax = Number($("live-x-max").value);
      if (Number.isFinite(xmin) && Number.isFinite(xmax) && xmin < xmax) {
        view.xmin = xmin; view.xmax = xmax;
      }
    }
    if (!autoY) {
      const ymin = Number($("live-y-min").value);
      const ymax = Number($("live-y-max").value);
      if (Number.isFinite(ymin) && Number.isFinite(ymax) && ymin < ymax) {
        view.ymin = ymin; view.ymax = ymax;
      }
    }
    appState.liveChart.setManualView(Object.keys(view).length ? view : null);
  }

  function redrawLiveChart() {
    if (!appState.liveChart) return;
    const pts = appState.modeRecorded ? appState.recPoints : appState.preview;
    let xs = [], ys = [];
    if (pts.length) {
      if (appState.modeRecorded) {
        xs = pts.map((p) => p.t);
        ys = pts.map((p) => p.adc);
      } else {
        const lastT = pts[pts.length - 1].t;
        xs = pts.map((p) => p.t - lastT);
        ys = pts.map((p) => p.adc);
      }
    }
    const ds = xs.length
      ? [{ name: appState.modeRecorded ? "Recorded" : "Preview", elapsed_s: xs, adc: ys, voltage: [], stats: {}, enabled: true }]
      : [];
    appState.liveChart.setData("ADC vs Time", ds, {
      xlabel: appState.modeRecorded ? "Elapsed time (s)" : "Time before now (s)",
      ylabel: "ADC (counts)",
      grid: true,
      legend: false,
    });
  }

  function fillSummaryTable(rec) {
    const tbody = $("exp-summary-table").querySelector("tbody");
    tbody.textContent = "";
    const st = rec.stats || {};
    const addRow = (p, v, u) => {
      const tr = el("tr");
      tr.appendChild(el("td", null, p));
      tr.appendChild(el("td", { className: "num" }, v));
      tr.appendChild(el("td", { className: "muted" }, u));
      tbody.appendChild(tr);
    };
    addRow("Experiment ID", rec.id, "");
    addRow("Analyte", rec.analyte, "");
    addRow("Volume", fmtNum(rec.volume_ml, "g"), "mL");
    addRow("Sampling rate", fmtNum(rec.sampling_hz, "g"), "Hz");
    addRow("Status", rec.status, "");
    for (const [key, label, unit, spec] of STAT_LABELS) addRow(label, fmtNum(st[key], spec), unit);
    addRow("Baseline method", st.baseline_method || "n/a", "");
    addRow("Raw data file", rec.csv_path, "");
    const notes = st.notes || [];
    $("exp-summary-note").textContent = notes.length ? notes.join(" ") : "Statistics calculated from raw readings";
  }

  async function onStartExperiment() {
    const volMl = (Number($("exp-volume").value) || 0) * Number($("exp-volume-unit").value || 1);
    const cfg = {
      analyte: $("exp-analyte").value.trim().replace(/\s+/g, " "),
      volume_ml: volMl,
      duration_s: getExpDurationS(),
      sampling_hz: Number($("exp-rate").value) || 0,
      notes: $("exp-notes").value.trim(),
      experiment_id: $("exp-id").value,
    };
    try {
      await invoke("start_experiment", { config: cfg });
      appState.recPoints = [];
      appState.modeRecorded = true;
      $("live-plot-mode").textContent = "Recording";
      $("exp-summary-table").querySelector("tbody").textContent = "";
      $("exp-progress-bar").style.width = "0%";
      $("m-samples").textContent = "0";
      appState.liveDirty = true;
      refreshAnalytes();
    } catch (errors) {
      const msg = Array.isArray(errors) ? errors.map((e) => "• " + e).join("\n") : String(errors);
      await showAlert("Cannot start recording", msg);
    }
  }

  async function onStopExperiment() {
    const ok = await showConfirm("Stop recording", "Stop the current run and save all readings collected so far?");
    if (!ok) return;
    try { await invoke("stop_experiment"); }
    catch (e) { await showAlert("Stop failed", String(e)); }
  }

  async function onClearExperiment() {
    const last = await invoke("get_last_experiment");
    if (last) {
      const ok = await showConfirm("Clear session", "Clear the display? The saved experiment remains in Past data.");
      if (!ok) return;
    }
    const cleared = await invoke("clear_experiment");
    if (cleared) {
      appState.recPoints = [];
      appState.modeRecorded = false;
      $("live-plot-mode").textContent = "Live preview";
      $("exp-summary-table").querySelector("tbody").textContent = "";
      $("exp-id").value = await invoke("generate_experiment_id");
      syncExpIdDisplay();
      $("exp-progress-bar").style.width = "0%";
      $("m-elapsed").textContent = "—";
      $("m-samples").textContent = "0";
      updateRateInfo();
      appState.liveDirty = true;
    }
  }

  // =========================================================================
  // Past Data Page
  // =========================================================================
  function currentHistoryFilter() {
    const vminRaw = $("hist-vol-min").value;
    const vmaxRaw = $("hist-vol-max").value;
    return {
      search: $("hist-search").value,
      date_from: $("hist-use-from").checked ? $("hist-date-from").value || null : null,
      date_to: $("hist-use-to").checked ? $("hist-date-to").value || null : null,
      vol_min: vminRaw !== "" && Number(vminRaw) > 0 ? Number(vminRaw) : null,
      vol_max: vmaxRaw !== "" && Number(vmaxRaw) > 0 ? Number(vmaxRaw) : null,
      include_archived: $("hist-show-arch").checked,
      sort: $("hist-sort").value,
    };
  }

  async function refreshHistory(keepSel) {
    const prev = keepSel ? new Set(appState.histSelected) : new Set();
    const recs = await invoke("list_experiments", { filter: currentHistoryFilter() }).catch(() => []);
    appState.histRecords = recs;
    appState.histSelected = new Set(recs.filter((r) => prev.has(r.id)).map((r) => r.id));

    const tbody = $("hist-table").querySelector("tbody");
    tbody.textContent = "";
    for (const r of recs) {
      const st = r.stats || {};
      const tr = el("tr", { "data-id": r.id });
      if (appState.histSelected.has(r.id)) tr.classList.add("selected");
      const status = r.status + (r.archived ? " (archived)" : "");
      const cells = [
        [r.id, "mono"], [r.started_at.slice(0, 10), "mono"], [r.started_at.slice(11, 19), "mono"],
        [r.analyte, ""], [fmtNum(r.volume_ml, "g"), "num"], [fmtNum(r.actual_duration_s, 1), "num"],
        [fmtNum(st.total_samples, "d"), "num"], [fmtNum(st.avg_adc, 2), "num"],
        [fmtNum(st.percent_response, 3), "num"], [status, "muted"],
      ];
      for (const [val, cls] of cells) tr.appendChild(el("td", cls ? { className: cls } : null, val));
      tr.addEventListener("click", (e) => {
        if (e.ctrlKey || e.metaKey) {
          if (appState.histSelected.has(r.id)) appState.histSelected.delete(r.id);
          else appState.histSelected.add(r.id);
        } else {
          appState.histSelected.clear();
          appState.histSelected.add(r.id);
        }
        syncHistorySelectionUI();
      });
      tr.addEventListener("dblclick", () => {
        appState.histSelected.clear();
        appState.histSelected.add(r.id);
        syncHistorySelectionUI();
        sendSelectedToGraphs();
      });
      tbody.appendChild(tr);
    }
    $("hist-count").textContent = `${recs.length} experiment(s)`;
    syncHistorySelectionUI();
  }

  async function syncHistorySelectionUI() {
    for (const tr of $("hist-table").querySelectorAll("tbody tr")) {
      tr.classList.toggle("selected", appState.histSelected.has(tr.getAttribute("data-id")));
    }
    const n = appState.histSelected.size;
    for (const id of [
      "hist-recalc-btn", "hist-compare-btn", "hist-analyse-btn",
      "hist-export-btn", "hist-archive-btn", "hist-delete-btn",
    ]) {
      $(id).disabled = n < 1;
    }
    $("hist-pdf-btn").disabled = n !== 1;

    const pane = $("hist-detail");
    pane.textContent = "";
    if (n !== 1) {
      pane.appendChild(el("p", { className: "muted" },
        n ? `${n} experiments selected.` : "Select an experiment to inspect its metadata and statistics. History works without the Arduino connected."));
      return;
    }
    const r = appState.histRecords.find((x) => x.id === Array.from(appState.histSelected)[0]);
    if (!r) return;
    const exists = await invoke("check_file_exists", { path: r.csv_path }).catch(() => false);
    const st = r.stats || {};
    pane.appendChild(el("h3", null, r.id));

    const metaTbl = el("table", { className: "detail-grid" });
    const ard = Object.entries(r.arduino_config || {}).map(([k, v]) => `${k}: ${v}`).join(", ") || "n/a";
    for (const [k, v] of [
      ["Analyte", r.analyte], ["Volume", `${fmtNum(r.volume_ml, "g")} mL`],
      ["Started", r.started_at], ["Configured duration", `${fmtNum(r.duration_s, "g")} s`],
      ["Sampling rate", `${fmtNum(r.sampling_hz, "g")} Hz`], ["Status", `${r.status} / ${r.source}`],
      ["Arduino", ard], ["CSV file", r.csv_path + (exists ? "" : " (file not found)")],
      ["Notes", r.notes || "—"],
    ]) {
      const tr = el("tr");
      tr.appendChild(el("td", null, k));
      tr.appendChild(el("td", null, v));
      metaTbl.appendChild(tr);
    }
    pane.appendChild(metaTbl);

    pane.appendChild(el("h4", null, "Calculated results"));
    const resTbl = el("table", { className: "detail-grid mono" });
    for (const [key, label, unit, spec] of STAT_LABELS) {
      const tr = el("tr");
      tr.appendChild(el("td", null, label));
      tr.appendChild(el("td", null, `${fmtNum(st[key], spec)} ${unit}`.trim()));
      resTbl.appendChild(tr);
    }
    pane.appendChild(resTbl);
    pane.appendChild(el("p", { className: "muted small" },
      `Baseline: ${st.baseline_method || "n/a"}. ${(st.notes || []).join(" ")}`));
  }

  async function onOpenCsvHistory() {
    const selected = await dialog.open({
      multiple: true,
      title: "Open experiment CSV files",
      defaultPath: appState.info?.experiments_root,
      filters: [{ name: "CSV files", extensions: ["csv"] }],
    });
    if (!selected) return;
    for (const p of Array.isArray(selected) ? selected : [selected]) {
      const inferred = await invoke("infer_csv_metadata", { path: p }).catch(() => ({}));
      const fname = p.split(/[\\/]/).pop();
      const vals = await showLabelDialog(
        "Register CSV",
        `File: ${fname} — referenced in place and never modified.`,
        inferred.analyte || "", inferred.volume_ml || 0.5
      );
      if (!vals) continue;
      try {
        await invoke("import_csv", { path: p, analyte: vals.analyte, volumeMl: vals.volume_ml, notes: "" });
      } catch (e) {
        await showAlert("Cannot open CSV", String(e));
      }
    }
    refreshHistory();
  }

  async function sendSelectedToGraphs() {
    const ids = Array.from(appState.histSelected);
    if (!ids.length) return;
    navigate("graphs");
    await reloadGraphsList();
    const wanted = new Set(ids.map((id) => `db:${id}`));
    for (const it of appState.grItems) it.checked = wanted.has(it.key);
    renderGraphsChecklist();
    redrawGraphsPage();
  }

  async function sendSelectedToAnalysis() {
    const ids = Array.from(appState.histSelected);
    if (!ids.length) return;
    navigate("analysis");
    await loadAnalysisExperiments(ids);
  }

  // =========================================================================
  // Data Analysis Page
  // =========================================================================
  function addAnalysisDataset(ds) {
    if (appState.anDatasets.some((item) => item.ds.path === ds.path)) return;
    appState.anDatasets.push({ ds, checked: true });
  }

  async function loadAnalysisExperiments(ids) {
    for (const id of ids) {
      try { addAnalysisDataset(await invoke("load_dataset_from_experiment", { expId: id })); }
      catch (e) { await showAlert("Cannot load experiment", `${id}: ${e}`); }
    }
    renderAnalysisList();
    await recomputeAnalysis();
  }

  function renderAnalysisList() {
    const box = $("an-dataset-list");
    box.textContent = "";
    for (const entry of appState.anDatasets) {
      const item = el("label", { className: "check-item" + (entry.checked ? " focused" : ""), title: entry.ds.path });
      const cb = el("input", { type: "checkbox" });
      cb.checked = entry.checked;
      cb.addEventListener("change", () => {
        entry.checked = cb.checked;
        renderAnalysisList();
        recomputeAnalysis();
      });
      item.appendChild(cb);
      item.appendChild(el("span", { className: "check-item-label" }, entry.ds.name));
      box.appendChild(item);
    }
  }

  async function recomputeAnalysis() {
    const checked = appState.anDatasets.filter((x) => x.checked).map((x) => x.ds);
    const filter = {
      enabled: $("an-use-filter").checked,
      t_min: Number($("an-tmin").value) > 0 ? Number($("an-tmin").value) : null,
      t_max: Number($("an-tmax").value) > 0 ? Number($("an-tmax").value) : null,
      adc_min: Number($("an-amin").value) > 0 ? Number($("an-amin").value) : null,
      adc_max: Number($("an-amax").value) > 0 ? Number($("an-amax").value) : null,
    };
    const res = await invoke("compute_analysis", { datasets: checked, filter });
    appState.anActive = res.datasets;

    const tbStats = $("an-stats-table").querySelector("tbody");
    tbStats.textContent = "";
    for (const d of res.datasets) {
      const s = d.stats || {};
      const tr = el("tr");
      for (const [v, cls] of [
        [d.name, ""], [d.analyte, ""], [fmtNum(d.volume_ml, "g"), "num"],
        [fmtNum(s.total_samples, "d"), "num"], [fmtNum(s.avg_adc, 2), "num"],
        [fmtNum(s.std_adc, 3), "num"], [fmtNum(s.min_adc, 0), "num"],
        [fmtNum(s.max_adc, 0), "num"], [fmtNum(s.baseline_adc, 2), "num"],
        [fmtNum(s.final_adc, 0), "num"], [fmtNum(s.delta_adc, 2), "num"],
        [fmtNum(s.percent_response, 3), "num"], [fmtNum(s.duration_s, 1), "num"],
      ]) {
        tr.appendChild(el("td", cls ? { className: cls } : null, v));
      }
      tbStats.appendChild(tr);
    }

    const fillGroup = (tableId, rows) => {
      const tb = $(tableId).querySelector("tbody");
      tb.textContent = "";
      for (const g of rows) {
        const tr = el("tr");
        tr.appendChild(el("td", null, g.key));
        tr.appendChild(el("td", { className: "num" }, String(g.experiments)));
        for (const v of [g.mean_avg_adc, g.std_avg_adc, g.mean_response, g.std_response]) {
          tr.appendChild(el("td", { className: "num" }, v === null || v === undefined ? "n/a" : Number(v).toFixed(3)));
        }
        tb.appendChild(tr);
      }
    };
    fillGroup("an-analyte-table", res.by_analyte);
    fillGroup("an-volume-table", res.by_volume);

    appState.anChart.setData($("an-graph-kind").value, res.datasets, {
      grid: appState.settings ? appState.settings.graph_show_grid : true,
      legend: appState.settings ? appState.settings.graph_show_legend : true,
      window: appState.settings ? appState.settings.graph_moving_avg_window : 5,
    });
  }

  // =========================================================================
  // Graphs Page
  // =========================================================================
  async function reloadGraphsList() {
    const prevChecked = new Set(appState.grItems.filter((x) => x.checked).map((x) => x.key));
    const csvItems = appState.grItems.filter((x) => x.key.startsWith("csv:"));
    const recs = await invoke("list_experiments", {
      filter: { include_archived: false, sort: "date_desc", search: "" },
    }).catch(() => []);
    const items = [];
    for (const r of recs) {
      const avg = r.stats && Number.isFinite(r.stats.avg_adc) ? ` (avg ${r.stats.avg_adc.toFixed(1)})` : "";
      const key = `db:${r.id}`;
      items.push({
        key,
        label: `${r.analyte} · ${fmtNum(r.volume_ml, "g")} mL${avg}`,
        checked: prevChecked.has(key),
        tooltip: `${r.id} · ${r.started_at}`,
      });
    }
    for (const c of csvItems) items.push(c);
    appState.grItems = items;
    renderGraphsChecklist();
    await redrawGraphsPage();
  }

  function renderGraphsChecklist() {
    const box = $("gr-dataset-list");
    box.textContent = "";
    for (const it of appState.grItems) {
      const row = el("div", {
        className: "check-item" + (appState.grFocusedKey === it.key ? " focused" : ""),
        title: it.tooltip || it.key,
      });
      const cb = el("input", { type: "checkbox" });
      cb.checked = it.checked;
      cb.addEventListener("click", (e) => e.stopPropagation());
      cb.addEventListener("change", () => {
        it.checked = cb.checked;
        redrawGraphsPage();
      });
      const sw = el("span", { className: "color-swatch" });
      const custom = appState.grColors.get(it.key);
      if (custom) sw.style.backgroundColor = custom;
      row.appendChild(cb);
      row.appendChild(sw);
      row.appendChild(el("span", { className: "check-item-label" }, it.label));
      row.addEventListener("click", () => {
        appState.grFocusedKey = it.key;
        updateColorLabel();
        renderGraphsChecklist();
      });
      row.addEventListener("dblclick", () => {
        it.checked = !it.checked;
        renderGraphsChecklist();
        redrawGraphsPage();
      });
      box.appendChild(row);
    }
  }

  function updateColorLabel() {
    if (!appState.grFocusedKey) {
      $("gr-color-label").textContent = "Series color";
      return;
    }
    const col = appState.grColors.get(appState.grFocusedKey);
    $("gr-color-label").textContent = col ? col : "Auto";
    if (col) $("gr-color-input").value = col;
  }

  async function getGraphDataset(key) {
    if (appState.grCache.has(key)) return appState.grCache.get(key);
    try {
      const ds = key.startsWith("db:")
        ? await invoke("load_dataset_from_experiment", { expId: key.slice(3) })
        : await invoke("load_dataset_from_csv", { path: key.slice(4) });
      appState.grCache.set(key, ds);
      return ds;
    } catch (e) {
      notify("error", `Cannot load ${key}: ${e}`);
      return null;
    }
  }

  async function checkedGraphDatasets() {
    const out = [], colors = [];
    for (const it of appState.grItems) {
      if (!it.checked) continue;
      const ds = await getGraphDataset(it.key);
      if (ds) {
        const c = appState.grColors.get(it.key) || null;
        out.push(Object.assign({}, ds, { _plotColor: c }));
        colors.push(c);
      } else {
        it.checked = false;
      }
    }
    return { datasets: out, colors };
  }

  function currentGraphOpts(colors, themeOverride) {
    return {
      title: $("gr-title").value,
      xlabel: $("gr-xlabel").value,
      ylabel: $("gr-ylabel").value,
      window: parseInt($("gr-window").value, 10) || 5,
      grid: $("gr-grid").checked,
      legend: $("gr-legend").checked,
      theme: themeOverride || document.documentElement.dataset.mode || "light",
      colors: colors || [],
    };
  }

  async function redrawGraphsPage() {
    const { datasets, colors } = await checkedGraphDatasets();
    appState.grChart.setData($("gr-kind").value, datasets, currentGraphOpts(colors));
  }

  async function exportGraph(ext) {
    const { datasets, colors } = await checkedGraphDatasets();
    if (!datasets.length) {
      await showAlert("Export graph", "Select at least one experiment first.");
      return;
    }
    const kind = $("gr-kind").value;
    const baseName = `UV_${kind.split(" (")[0].replace(/\s+/g, "_")}.${ext}`;
    const outPath = await dialog.save({
      title: `Export ${ext.toUpperCase()}`,
      defaultPath: (appState.info?.graphs_dir || "") + "\\" + baseName,
      filters: [{ name: ext.toUpperCase(), extensions: [ext] }],
    });
    if (!outPath) return;
    const theme = appState.settings?.export_light_theme !== false ? "light" : "dark";
    const opts = currentGraphOpts(colors, theme);
    try {
      if (ext === "pdf") {
        await invoke("export_graph_as_pdf", { kind, datasets, opts, outPath });
      } else {
        const dpi = appState.settings?.export_dpi || 300;
        const bytes = await window.EBCNCharts.exportPngBytes(kind, datasets, opts, dpi);
        await invoke("export_graph_as_png", { bytes, outPath, dpi });
      }
    } catch (e) {
      await showAlert("Export failed", String(e));
    }
  }

  // =========================================================================
  // Settings & About
  // =========================================================================
  function loadSettingsIntoForm() {
    const s = appState.settings;
    if (!s) return;
    $("set-port").value = s.com_port || "";
    $("set-baud").value = String(s.baud_rate);
    $("set-timeout").value = s.serial_timeout;
    $("set-auto-connect").checked = s.auto_connect;
    $("set-vref").value = s.adc_vref;
    $("set-adc-max").value = s.adc_max;
    $("set-init-cmd").value = s.init_command || "";
    $("set-rate").value = s.default_sampling_hz;
    $("set-hours").value = s.default_hours;
    $("set-minutes").value = s.default_minutes;
    $("set-seconds").value = s.default_seconds;
    $("set-baseline").value = s.baseline_seconds;
    $("set-graph-kind").value = s.graph_default_kind;
    $("set-grid").checked = s.graph_show_grid;
    $("set-legend").checked = s.graph_show_legend;
    $("set-ma").value = s.graph_moving_avg_window;
    $("set-dpi").value = s.export_dpi;
    $("set-light").checked = s.export_light_theme;
    $("set-root").value = s.storage_root || "";
    $("set-db").value = s.db_path || "";
    $("set-csv").value = s.csv_dir || "";
    $("set-reports").value = s.reports_dir || "";
    $("set-backup").value = s.backup_dir || "";
    $("set-msg").textContent = "";
  }

  async function saveSettingsForm() {
    const next = {
      com_port: $("set-port").value.trim(),
      baud_rate: parseInt($("set-baud").value, 10) || 9600,
      serial_timeout: Number($("set-timeout").value) || 3.0,
      auto_connect: $("set-auto-connect").checked,
      adc_vref: Number($("set-vref").value) || 5.0,
      adc_max: parseInt($("set-adc-max").value, 10) || 1023,
      init_command: $("set-init-cmd").value.trim(),
      default_sampling_hz: Number($("set-rate").value) || 1.0,
      default_hours: parseInt($("set-hours").value, 10) || 0,
      default_minutes: parseInt($("set-minutes").value, 10) || 0,
      default_seconds: parseInt($("set-seconds").value, 10) || 0,
      baseline_seconds: Number($("set-baseline").value) || 0,
      graph_default_kind: $("set-graph-kind").value,
      graph_show_grid: $("set-grid").checked,
      graph_show_legend: $("set-legend").checked,
      graph_moving_avg_window: parseInt($("set-ma").value, 10) || 5,
      export_dpi: parseInt($("set-dpi").value, 10) || 300,
      export_light_theme: $("set-light").checked,
      storage_root: $("set-root").value.trim(),
      db_path: $("set-db").value.trim(),
      csv_dir: $("set-csv").value.trim(),
      reports_dir: $("set-reports").value.trim(),
      backup_dir: $("set-backup").value.trim(),
    };
    try {
      const restartNeeded = await invoke("save_settings", { settings: next });
      appState.settings = await invoke("get_settings");
      appState.info = await invoke("get_app_info");
      reloadExperimentDefaults();
      updateConnectionUI();
      $("gr-grid").checked = appState.settings.graph_show_grid;
      $("gr-legend").checked = appState.settings.graph_show_legend;
      $("gr-window").value = appState.settings.graph_moving_avg_window;
      $("set-msg").textContent = restartNeeded ? "Saved — restart to apply new storage path" : "Saved";
      $("set-msg").className = "small status-ok";
    } catch (e) {
      await showAlert("Settings error", String(e));
    }
  }

  async function refreshAbout() {
    const info = await invoke("get_app_info").catch(() => null);
    if (!info) return;
    appState.info = info;
    $("about-title").textContent = info.name;
    $("about-version").textContent = `Version ${info.version} — Offline Rust + Tauri v2 desktop optical measurement software`;
    $("about-keys").textContent = info.adc_keys.slice().sort().join(", ");
    const tb = $("about-paths-body");
    tb.textContent = "";
    for (const [k, v] of [
      ["Configuration file", info.config_path],
      ["SQLite database", info.db_path],
      ["Storage root", info.storage_root],
      ["Experiments folder", info.experiments_root],
      ["Reports folder", info.reports_dir],
      ["Graphs folder", info.graphs_dir],
      ["Exports folder", info.exports_dir],
      ["Backups folder", info.backup_dir],
      ["Log file", info.log_path],
      ["Recorded experiments", `${info.db_counts.experiments || 0} active, ${info.db_counts.archived || 0} archived`],
    ]) {
      const tr = el("tr");
      tr.appendChild(el("td", null, k));
      tr.appendChild(el("td", null, v));
      tb.appendChild(tr);
    }
  }

  // =========================================================================
  // Event Wiring & Startup
  // =========================================================================
  function wireControls() {
    for (const btn of document.querySelectorAll(".nav-btn")) {
      btn.addEventListener("click", () => navigate(btn.getAttribute("data-page")));
    }
    wireTabs();

    // Appearance controls
    for (const b of document.querySelectorAll("[data-set-mode]")) {
      b.addEventListener("click", () =>
        applyAppearance(b.dataset.setMode, document.documentElement.dataset.theme, document.documentElement.dataset.density)
      );
    }
    for (const b of document.querySelectorAll("[data-theme-card]")) {
      b.addEventListener("click", () =>
        applyAppearance(document.documentElement.dataset.mode, b.dataset.themeCard, document.documentElement.dataset.density)
      );
    }
    for (const b of document.querySelectorAll("[data-set-density]")) {
      b.addEventListener("click", () =>
        applyAppearance(document.documentElement.dataset.mode, document.documentElement.dataset.theme, b.dataset.setDensity)
      );
    }
    $("quick-mode-btn").addEventListener("click", () => {
      const next = document.documentElement.dataset.mode === "light" ? "dark" : "light";
      applyAppearance(next, document.documentElement.dataset.theme, document.documentElement.dataset.density);
    });

    // Sidebar hardware
    $("conn-toggle-btn").addEventListener("click", toggleConnection);
    $("refresh-ports-btn").addEventListener("click", () => pollPorts(true));

    // Experiment
    $("exp-add-analyte-btn").addEventListener("click", async () => {
      const name = $("exp-analyte").value.trim().replace(/\s+/g, " ");
      if (!name) return;
      await invoke("add_analyte", { name });
      await refreshAnalytes();
      $("exp-analyte").value = name;
    });
    $("exp-new-id-btn").addEventListener("click", async () => {
      $("exp-id").value = await invoke("generate_experiment_id");
      syncExpIdDisplay();
    });
    for (const id of ["exp-rate", "exp-hours", "exp-minutes", "exp-seconds"]) {
      $(id).addEventListener("input", updateRateInfo);
    }
    $("exp-start-btn").addEventListener("click", onStartExperiment);
    $("exp-pause-btn").addEventListener("click", () => invoke("pause_experiment"));
    $("exp-resume-btn").addEventListener("click", () => invoke("resume_experiment"));
    $("exp-stop-btn").addEventListener("click", onStopExperiment);
    $("exp-clear-btn").addEventListener("click", onClearExperiment);
    for (const id of ["live-auto-x", "live-auto-y", "live-x-min", "live-x-max", "live-y-min", "live-y-max"]) {
      $(id).addEventListener("input", applyLiveAxisRanges);
      $(id).addEventListener("change", applyLiveAxisRanges);
    }

    // Analysis
    $("an-load-csv-btn").addEventListener("click", async () => {
      const selected = await dialog.open({
        multiple: true, title: "Load experiment CSV files",
        defaultPath: appState.info?.experiments_root,
        filters: [{ name: "CSV files", extensions: ["csv"] }],
      });
      if (!selected) return;
      for (const p of Array.isArray(selected) ? selected : [selected]) {
        try { addAnalysisDataset(await invoke("load_dataset_from_csv", { path: p })); }
        catch (e) { await showAlert("Cannot load CSV", String(e)); }
      }
      renderAnalysisList();
      await recomputeAnalysis();
    });
    $("an-from-db-btn").addEventListener("click", async () => {
      const ids = await showPickExperimentsDialog();
      if (ids.length) await loadAnalysisExperiments(ids);
    });
    $("an-remove-btn").addEventListener("click", () => {
      appState.anDatasets = appState.anDatasets.filter((x) => !x.checked);
      renderAnalysisList();
      recomputeAnalysis();
    });
    $("an-clear-btn").addEventListener("click", () => {
      appState.anDatasets = [];
      renderAnalysisList();
      recomputeAnalysis();
    });
    for (const id of ["an-use-filter", "an-tmin", "an-tmax", "an-amin", "an-amax", "an-graph-kind"]) {
      $(id).addEventListener("change", recomputeAnalysis);
    }
    $("an-export-btn").addEventListener("click", async () => {
      if (!appState.anActive.length) {
        await showAlert("Export", "Load and check at least one dataset first.");
        return;
      }
      const outPath = await dialog.save({
        title: "Export analysis results",
        defaultPath: (appState.info?.exports_dir || "") + "\\UV_analysis.csv",
        filters: [{ name: "CSV", extensions: ["csv"] }],
      });
      if (!outPath) return;
      try { await invoke("export_analysis", { datasets: appState.anActive, outPath }); }
      catch (e) { await showAlert("Export failed", String(e)); }
    });

    // History
    for (const id of [
      "hist-search", "hist-sort", "hist-show-arch", "hist-use-from",
      "hist-date-from", "hist-use-to", "hist-date-to", "hist-vol-min", "hist-vol-max",
    ]) {
      $(id).addEventListener("input", () => refreshHistory(true));
      $(id).addEventListener("change", () => refreshHistory(true));
    }
    $("hist-refresh-btn").addEventListener("click", () => refreshHistory(true));
    $("hist-open-btn").addEventListener("click", onOpenCsvHistory);
    $("hist-recalc-btn").addEventListener("click", async () => {
      try { await invoke("recalculate_experiments", { expIds: Array.from(appState.histSelected) }); }
      catch (e) { await showAlert("Recalculation failed", String(e)); }
      refreshHistory(true);
    });
    $("hist-compare-btn").addEventListener("click", sendSelectedToGraphs);
    $("hist-analyse-btn").addEventListener("click", sendSelectedToAnalysis);
    $("hist-export-btn").addEventListener("click", async () => {
      const ids = Array.from(appState.histSelected);
      const outPath = await dialog.save({
        title: "Export experiment summary",
        defaultPath: (appState.info?.exports_dir || "") + "\\selected_experiments.csv",
        filters: [{ name: "CSV", extensions: ["csv"] }],
      });
      if (!outPath) return;
      try { await invoke("export_summary_csv", { expIds: ids, outPath }); }
      catch (e) { await showAlert("Export failed", String(e)); }
    });
    $("hist-pdf-btn").addEventListener("click", async () => {
      const ids = Array.from(appState.histSelected);
      if (ids.length !== 1) return;
      const outPath = await dialog.save({
        title: "Save PDF report",
        defaultPath: (appState.info?.reports_dir || "") + `\\UV_Report_${ids[0]}.pdf`,
        filters: [{ name: "PDF", extensions: ["pdf"] }],
      });
      if (!outPath) return;
      try {
        const saved = await invoke("export_pdf_report", { expId: ids[0], outPath });
        await invoke("open_local_file", { path: saved }).catch(() => {});
      } catch (e) {
        await showAlert("PDF report failed", String(e));
      }
    });
    $("hist-archive-btn").addEventListener("click", async () => {
      for (const id of appState.histSelected) {
        const rec = appState.histRecords.find((x) => x.id === id);
        if (rec) await invoke("set_experiment_archived", { expId: id, archived: !rec.archived });
      }
      refreshHistory();
    });
    $("hist-delete-btn").addEventListener("click", async () => {
      const ids = Array.from(appState.histSelected);
      if (!ids.length) return;
      const choice = await openModal(
        "Delete experiments",
        (body) => {
          body.appendChild(el("div", null, `Delete ${ids.length} experiment(s) from the database? This cannot be undone.`));
          body.appendChild(el("div", { className: "muted" }, "Choose 'Record only' to keep CSV files on disk."));
        },
        [
          { label: "Cancel", value: null },
          { label: "Record only", value: "db" },
          { label: "Record and CSV", value: "both", kind: "danger" },
        ]
      );
      if (!choice) return;
      await invoke("delete_experiments", { expIds: ids, deleteFiles: choice === "both" });
      refreshHistory();
    });

    // Graphs
    $("gr-add-csv-btn").addEventListener("click", async () => {
      const selected = await dialog.open({
        multiple: true, title: "Add experiment CSV files",
        defaultPath: appState.info?.experiments_root,
        filters: [{ name: "CSV files", extensions: ["csv"] }],
      });
      if (!selected) return;
      for (const p of Array.isArray(selected) ? selected : [selected]) {
        const key = `csv:${p}`;
        if (!appState.grItems.some((x) => x.key === key)) {
          appState.grItems.push({ key, label: `[file] ${p.split(/[\\/]/).pop()}`, checked: true, tooltip: p });
        }
      }
      renderGraphsChecklist();
      redrawGraphsPage();
    });
    $("gr-reload-btn").addEventListener("click", () => { appState.grCache.clear(); reloadGraphsList(); });
    $("gr-clear-btn").addEventListener("click", () => {
      for (const it of appState.grItems) it.checked = false;
      renderGraphsChecklist();
      redrawGraphsPage();
    });
    for (const id of ["gr-kind", "gr-title", "gr-xlabel", "gr-ylabel", "gr-window", "gr-grid", "gr-legend"]) {
      $(id).addEventListener("input", redrawGraphsPage);
      $(id).addEventListener("change", redrawGraphsPage);
    }
    $("gr-color-input").addEventListener("input", () => {
      if (!appState.grFocusedKey) return;
      appState.grColors.set(appState.grFocusedKey, $("gr-color-input").value);
      updateColorLabel();
      renderGraphsChecklist();
      redrawGraphsPage();
    });
    $("gr-color-reset-btn").addEventListener("click", () => {
      if (!appState.grFocusedKey) return;
      appState.grColors.delete(appState.grFocusedKey);
      updateColorLabel();
      renderGraphsChecklist();
      redrawGraphsPage();
    });
    $("gr-export-png-btn").addEventListener("click", () => exportGraph("png"));
    $("gr-export-pdf-btn").addEventListener("click", () => exportGraph("pdf"));
    $("gr-fullscreen-btn").addEventListener("click", async () => {
      const { datasets, colors } = await checkedGraphDatasets();
      $("fullscreen-backdrop").hidden = false;
      appState.fsChart.setData($("gr-kind").value, datasets, currentGraphOpts(colors));
    });
    $("fs-close-btn").addEventListener("click", () => { $("fullscreen-backdrop").hidden = true; });

    // Settings
    $("set-refresh-ports-btn").addEventListener("click", () => pollPorts(true));
    $("set-test-btn").addEventListener("click", async () => {
      const out = $("set-test-out");
      out.textContent = "Testing connection (about 6 s)…";
      out.className = "small muted";
      try {
        const res = await invoke("test_serial_connection", {
          port: $("set-port").value.trim() || "Auto-detect",
          baud: parseInt($("set-baud").value, 10) || 9600,
          vref: Number($("set-vref").value) || 5.0,
          adcMax: parseInt($("set-adc-max").value, 10) || 1023,
        });
        out.textContent = res.message + (res.lines.length ? ` [Sample: ${res.lines.slice(0, 3).join(" | ")}]` : "");
        out.className = "small " + (res.ok ? "status-ok" : "status-err");
      } catch (e) {
        out.textContent = String(e);
        out.className = "small status-err";
      }
    });
    for (const btn of document.querySelectorAll(".browse-btn")) {
      btn.addEventListener("click", async () => {
        const target = $(btn.getAttribute("data-target"));
        const mode = btn.getAttribute("data-mode");
        const picked = mode === "dir"
          ? await dialog.open({ directory: true, defaultPath: target.value || undefined })
          : await dialog.save({ defaultPath: target.value || undefined, filters: [{ name: "SQLite", extensions: ["sqlite", "db"] }] });
        if (picked) target.value = picked;
      });
    }
    $("set-backup-btn").addEventListener("click", async () => {
      try { await invoke("backup_database"); }
      catch (e) { await showAlert("Backup failed", String(e)); }
    });
    $("set-save-btn").addEventListener("click", saveSettingsForm);
    $("set-revert-btn").addEventListener("click", loadSettingsIntoForm);

    // Mouse-wheel increment/decrement on all enabled number inputs
    document.addEventListener("wheel", (e) => {
      const target = e.target;
      if (!(target instanceof HTMLInputElement) || target.type !== "number" || target.disabled || target.readOnly) {
        return;
      }
      e.preventDefault();
      const rawStep = target.getAttribute("step");
      let step = 1;
      if (rawStep && rawStep !== "any") {
        const parsedStep = parseFloat(rawStep);
        if (Number.isFinite(parsedStep) && parsedStep > 0) step = parsedStep;
      }
      const dir = e.deltaY < 0 ? 1 : -1;
      const mult = e.shiftKey ? 10 : 1;
      const delta = step * dir * mult;

      const current = target.value === "" ? 0 : parseFloat(target.value);
      let next = (Number.isFinite(current) ? current : 0) + delta;

      const minAttr = target.getAttribute("min");
      const maxAttr = target.getAttribute("max");
      if (minAttr !== null && minAttr !== "") {
        const minV = parseFloat(minAttr);
        if (Number.isFinite(minV) && next < minV) next = minV;
      }
      if (maxAttr !== null && maxAttr !== "") {
        const maxV = parseFloat(maxAttr);
        if (Number.isFinite(maxV) && next > maxV) next = maxV;
      }

      const decimals = rawStep && rawStep.includes(".") ? rawStep.split(".")[1].length : 0;
      target.value = decimals > 0 ? next.toFixed(decimals) : String(Math.round(next));
      target.dispatchEvent(new Event("input", { bubbles: true }));
      target.dispatchEvent(new Event("change", { bubbles: true }));
    }, { passive: false });
  }

  async function wireBackendEvents() {
    await listen("app://notification", (e) => {
      const p = e.payload || {};
      notify(p.level || "info", p.message || "");
    });
    await listen("serial://connected", (e) => {
      const p = e.payload || {};
      appState.serial.connected = true;
      appState.serial.busy = true;
      appState.serial.port = p.port || appState.serial.port;
      appState.serial.baud = p.baud || appState.serial.baud;
      updateConnectionUI();
    });
    await listen("serial://disconnected", () => {
      appState.serial.connected = false;
      appState.serial.busy = false;
      updateConnectionUI();
    });
    await listen("serial://sample", (e) => {
      const p = e.payload || {};
      appState.latestSample = { adc: p.adc, voltage: p.voltage };
      appState.preview.push({ t: p.t, adc: p.adc });
      if (appState.preview.length > 600) appState.preview.shift();
      appState.liveDirty = true;
    });
    await listen("experiment://reading", (e) => {
      const p = e.payload || {};
      appState.recPoints.push({ t: p.elapsed, adc: p.adc });
      appState.liveDirty = true;
    });
    await listen("experiment://state", (e) => {
      appState.recState = (e.payload && e.payload.state) || "Idle";
      updateExperimentControls();
    });
    await listen("experiment://progress", (e) => {
      const p = e.payload || {};
      $("m-elapsed").textContent = fmtHms(p.elapsed);
      $("m-remaining").textContent = fmtHms(p.remaining);
      $("m-samples").textContent = String(p.samples || 0);
      const total = Math.max(1e-9, (p.elapsed || 0) + (p.remaining || 0));
      $("exp-progress-bar").style.width = `${Math.min(100, (100 * (p.elapsed || 0)) / total)}%`;
    });
    await listen("experiment://saved", async (e) => {
      const rec = e.payload;
      if (!rec) return;
      fillSummaryTable(rec);
      $("exp-id").value = await invoke("generate_experiment_id");
      syncExpIdDisplay();
      await refreshAnalytes();
      if ($("page-history").classList.contains("active")) await refreshHistory();
      const title =
        rec.status === "completed" ? "Experiment completed" :
        rec.status === "stopped" ? "Experiment stopped" : "Experiment interrupted";
      showAlert(title, `${title} — data saved.\n\nID: ${rec.id}\nReadings: ${rec.stats?.total_samples || 0}\nFile: ${rec.csv_path}`);
    });
    await listen("settings://changed", async () => {
      appState.settings = await invoke("get_settings");
      reloadExperimentDefaults();
      updateConnectionUI();
    });
  }

  async function init() {
    window.EBCNIcons.hydrateIcons();
    initAppearance();

    appState.liveChart = new window.EBCNCharts.InteractiveChart($("live-canvas"), null, (view) => {
      if (!view) {
        $("live-auto-x").checked = true;
        $("live-auto-y").checked = true;
        return;
      }
      $("live-auto-x").checked = false;
      $("live-auto-y").checked = false;
      $("live-x-min").value = view.xmin.toFixed(2);
      $("live-x-max").value = view.xmax.toFixed(2);
      $("live-y-min").value = view.ymin.toFixed(2);
      $("live-y-max").value = view.ymax.toFixed(2);
    });
    appState.anChart = new window.EBCNCharts.InteractiveChart($("an-canvas"), $("an-graph-detail"));
    appState.grChart = new window.EBCNCharts.InteractiveChart($("gr-canvas"), $("gr-detail"));
    appState.fsChart = new window.EBCNCharts.InteractiveChart($("fs-canvas"), $("fs-detail"));

    const today = new Date();
    const lastMonth = new Date(today.getFullYear(), today.getMonth() - 1, today.getDate());
    $("hist-date-to").value = today.toISOString().slice(0, 10);
    $("hist-date-from").value = lastMonth.toISOString().slice(0, 10);

    appState.info = await invoke("get_app_info");
    appState.settings = await invoke("get_settings");

    for (const selId of ["an-graph-kind", "gr-kind", "set-graph-kind"]) {
      const sel = $(selId);
      sel.textContent = "";
      for (const k of appState.info.graph_kinds) sel.appendChild(el("option", { value: k }, k));
    }
    $("an-graph-kind").value = "Comparative Response Curves (ΔADC vs Time)";
    $("gr-kind").value = appState.settings.graph_default_kind || "ADC vs Time";
    $("gr-grid").checked = appState.settings.graph_show_grid;
    $("gr-legend").checked = appState.settings.graph_show_legend;
    $("gr-window").value = appState.settings.graph_moving_avg_window;

    $("exp-id").value = await invoke("generate_experiment_id");
    syncExpIdDisplay();
    reloadExperimentDefaults();
    loadSettingsIntoForm();
    await refreshAnalytes();
    await refreshAbout();
    updateExperimentControls();

    wireControls();
    await wireBackendEvents();

    setInterval(() => {
      if (appState.latestSample && appState.serial.connected) {
        $("m-adc").textContent = String(appState.latestSample.adc);
        $("m-volt").textContent = Number(appState.latestSample.voltage).toFixed(4);
      }
      if (appState.liveDirty) {
        appState.liveDirty = false;
        redrawLiveChart();
      }
    }, 100);

    await pollPorts(false);
    setInterval(() => pollPorts(false), 3000);

    const journals = await invoke("list_recoverable_journals").catch(() => []);
    if (journals.length) {
      const recover = await showConfirm(
        "Interrupted experiment found",
        `${journals.length} experiment(s) were interrupted and contain unsaved readings. Recover them now?`
      );
      if (recover) {
        await invoke("recover_journals", { paths: journals.map((j) => j.path) });
        await refreshHistory();
      }
    }

    notify("info", "Ready — manual acquisition and deterministic statistics mode");
  }

  document.addEventListener("DOMContentLoaded", () => {
    init().catch((err) => {
      console.error("Startup error:", err);
      notify("error", "Startup failed: " + err);
    });
  });
})();
