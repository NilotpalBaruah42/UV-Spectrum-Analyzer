//! EBCN MOF Analyzer — Rust + Tauri v2 backend.
//! Zero network dependencies, embedded SQLite (rusqlite bundled), all paths resolved via `app.path()`.

mod analysis;
mod config;
mod database;
mod experiment;
mod exports;
mod hardware;
mod logger;
mod pdf;
mod storage;
mod validators;

use analysis::{
    apply_view_filter, dataset_from_csv, group_datasets, infer_metadata, load_experiment_csv,
    GraphDataset, GroupRow, GRAPH_KINDS,
};
use config::{Settings, SettingsManager, APP_NAME, APP_VERSION};
use database::{DatabaseManager, ExperimentFilter, ExperimentRecord};
use experiment::{
    find_recoverable, import_csv_as_experiment, new_experiment_id, recalculate, recover_journal,
    ExperimentConfig, ExperimentManager, FinishOutcome, ProgressSnapshot,
};
use exports::{export_analysis_csvs, export_records_summary, save_png_bytes};
use hardware::{
    detect_arduino_port, list_serial_ports, test_connection, ConnectionTestResult, PortInfo,
    SerialEvent, SerialManager, SerialStatus, ADC_KEYS, STANDARD_BAUDS,
};
use pdf::{export_graph_pdf, generate_report_pdf, GraphOptions};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use storage::{unique_path, StorageLayout};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

pub struct AppState {
    pub settings_mgr: Mutex<SettingsManager>,
    pub layout: Mutex<StorageLayout>,
    pub db: Arc<DatabaseManager>,
    pub serial: Arc<SerialManager>,
    pub experiments: Arc<ExperimentManager>,
    pub default_storage_root: PathBuf,
    pub log_path: PathBuf,
    pub stop_ticker: Arc<AtomicBool>,
}

impl AppState {
    fn current_layout(&self) -> StorageLayout {
        self.layout.lock().unwrap().clone()
    }

    fn current_settings(&self) -> Settings {
        self.settings_mgr.lock().unwrap().settings.clone()
    }

    fn emit_notify(app: &AppHandle, level: &str, message: &str) {
        match level {
            "error" => log::error!("{message}"),
            "warning" => log::warn!("{message}"),
            _ => log::info!("{message}"),
        }
        let _ = app.emit(
            "app://notification",
            json!({ "level": level, "message": message }),
        );
    }

    fn finish_and_emit(
        &self,
        app: &AppHandle,
        completed: bool,
        status: &str,
    ) -> Result<FinishOutcome, String> {
        let layout = self.current_layout();
        let outcome = {
            let mut session = self.experiments.session.lock().unwrap();
            session.finish(completed, status, &layout, &self.db)?
        };
        let state_str = self.experiments.session.lock().unwrap().state().as_str().to_string();
        let _ = app.emit("experiment://state", json!({ "state": state_str }));
        if let Some(ref rec) = outcome.record {
            let level = if completed { "success" } else { "warning" };
            Self::emit_notify(app, level, &outcome.message);
            let _ = app.emit("experiment://saved", rec);
        } else {
            Self::emit_notify(app, "warning", &outcome.message);
        }
        Ok(outcome)
    }
}

#[derive(Serialize)]
struct AppInfo {
    name: String,
    version: String,
    config_path: String,
    log_path: String,
    db_path: String,
    storage_root: String,
    experiments_root: String,
    reports_dir: String,
    graphs_dir: String,
    exports_dir: String,
    backup_dir: String,
    graph_kinds: Vec<&'static str>,
    standard_bauds: Vec<u32>,
    adc_keys: Vec<&'static str>,
    db_counts: HashMap<String, i64>,
}

#[derive(Serialize)]
struct InferredMeta {
    analyte: Option<String>,
    volume_ml: Option<f64>,
}

#[derive(Deserialize)]
struct ViewFilterParams {
    enabled: bool,
    t_min: Option<f64>,
    t_max: Option<f64>,
    adc_min: Option<f64>,
    adc_max: Option<f64>,
}

#[derive(Serialize)]
struct AnalysisResult {
    datasets: Vec<GraphDataset>,
    by_analyte: Vec<GroupRow>,
    by_volume: Vec<GroupRow>,
}

#[derive(Serialize)]
struct RecoverableItem {
    path: String,
    filename: String,
}

#[derive(Serialize)]
struct RecoverySummary {
    recovered: Vec<ExperimentRecord>,
    errors: Vec<String>,
}

// =========================================================================
// Tauri Commands: App / Settings / Maintenance
// =========================================================================

#[tauri::command]
fn get_app_info(state: State<'_, Arc<AppState>>) -> Result<AppInfo, String> {
    let layout = state.current_layout();
    let cfg_path = state.settings_mgr.lock().unwrap().path.clone();
    let counts = state.db.counts().unwrap_or_default();
    Ok(AppInfo {
        name: APP_NAME.to_string(),
        version: APP_VERSION.to_string(),
        config_path: cfg_path.to_string_lossy().to_string(),
        log_path: state.log_path.to_string_lossy().to_string(),
        db_path: state.db.path.to_string_lossy().to_string(),
        storage_root: layout.root.to_string_lossy().to_string(),
        experiments_root: layout.experiments_root().to_string_lossy().to_string(),
        reports_dir: layout.reports_dir().to_string_lossy().to_string(),
        graphs_dir: layout.graphs_dir().to_string_lossy().to_string(),
        exports_dir: layout.exports_dir().to_string_lossy().to_string(),
        backup_dir: layout.backup_dir().to_string_lossy().to_string(),
        graph_kinds: GRAPH_KINDS.to_vec(),
        standard_bauds: STANDARD_BAUDS.to_vec(),
        adc_keys: ADC_KEYS.to_vec(),
        db_counts: counts,
    })
}

#[tauri::command]
fn get_settings(state: State<'_, Arc<AppState>>) -> Settings {
    state.current_settings()
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    settings: Settings,
) -> Result<bool, String> {
    let prev = state.current_settings();
    let restart_needed = settings.storage_root.trim() != prev.storage_root.trim()
        || settings.db_path.trim() != prev.db_path.trim();

    let next_layout = {
        let mut mgr = state.settings_mgr.lock().unwrap();
        mgr.update(settings)?;
        StorageLayout::from_settings(&mgr.settings, &state.default_storage_root)
    };
    next_layout.ensure()?;
    *state.layout.lock().unwrap() = next_layout;
    let _ = app.emit("settings://changed", json!({ "restart_needed": restart_needed }));
    AppState::emit_notify(&app, "success", "Settings saved.");
    Ok(restart_needed)
}

#[tauri::command]
fn backup_database(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<String, String> {
    let dest = state.current_layout().backup_dir();
    let out = state.db.backup_to(&dest)?;
    let path_str = out.to_string_lossy().to_string();
    AppState::emit_notify(&app, "success", &format!("Database backup written to {path_str}"));
    Ok(path_str)
}

#[tauri::command]
fn open_local_file(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.exists() {
        return Err(format!("File does not exist: {path}"));
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path])
            .spawn()
            .map_err(|e| format!("Could not open file: {e}"))?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .map_err(|e| format!("Could not open file: {e}"))?;
    }
    Ok(())
}

// =========================================================================
// Tauri Commands: Hardware / Serial
// =========================================================================

#[tauri::command]
fn list_ports() -> Vec<PortInfo> {
    list_serial_ports()
}

#[tauri::command]
fn get_serial_status(state: State<'_, Arc<AppState>>) -> SerialStatus {
    state.serial.status()
}

#[tauri::command]
fn connect_serial(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    port: Option<String>,
) -> Result<String, String> {
    let s = state.current_settings();
    let target = port
        .filter(|p| !p.trim().is_empty())
        .or_else(|| {
            if s.com_port.trim().is_empty() {
                None
            } else {
                Some(s.com_port.clone())
            }
        })
        .or_else(detect_arduino_port)
        .ok_or_else(|| "No Arduino serial port was detected. Connect the USB cable and click Refresh Ports.".to_string())?;

    let app_cb = app.clone();
    let state_cb = state.inner().clone();
    state.serial.connect_port(
        target.clone(),
        s.baud_rate,
        s.serial_timeout,
        s.adc_vref,
        s.adc_max,
        s.init_command.clone(),
        move |ev| match ev {
            SerialEvent::Opened { port, baud } => {
                let _ = app_cb.emit(
                    "serial://connected",
                    json!({ "port": port, "baud": baud }),
                );
                AppState::emit_notify(
                    &app_cb,
                    "success",
                    &format!("Arduino connected on {port} @ {baud} baud."),
                );
            }
            SerialEvent::Failed { msg } => {
                let _ = app_cb.emit("serial://error", json!({ "message": msg }));
                let _ = app_cb.emit("serial://disconnected", json!({ "message": msg }));
                AppState::emit_notify(&app_cb, "error", &msg);
            }
            SerialEvent::Lost { msg } => {
                let _ = app_cb.emit("serial://disconnected", json!({ "message": msg }));
                AppState::emit_notify(&app_cb, "warning", &format!("Arduino disconnected: {msg}"));
                let is_active = state_cb.experiments.session.lock().unwrap().is_active();
                if is_active {
                    AppState::emit_notify(
                        &app_cb,
                        "error",
                        "Arduino connection lost during recording - saving the data collected so far.",
                    );
                    let _ = state_cb.finish_and_emit(&app_cb, false, "interrupted");
                }
            }
            SerialEvent::NoData { silent } => {
                let _ = app_cb.emit("serial://no-data", json!({ "silent": silent }));
                if silent {
                    let timeout = state_cb.current_settings().serial_timeout;
                    AppState::emit_notify(
                        &app_cb,
                        "warning",
                        &format!("No data received from the Arduino for {timeout} s."),
                    );
                } else {
                    AppState::emit_notify(&app_cb, "info", "Arduino data stream resumed.");
                }
            }
            SerialEvent::RawLine { text } => {
                let _ = app_cb.emit("serial://raw-line", json!({ "text": text }));
            }
            SerialEvent::Sample(sample) => {
                let _ = app_cb.emit(
                    "serial://sample",
                    json!({
                        "t": sample.t_s,
                        "adc": sample.adc,
                        "voltage": sample.voltage,
                    }),
                );
                let (recorded, expired) = {
                    let mut sess = state_cb.experiments.session.lock().unwrap();
                    sess.on_sample(sample.wall, sample.adc, sample.voltage)
                };
                if let Some(r) = recorded {
                    let _ = app_cb.emit(
                        "experiment://reading",
                        json!({
                            "elapsed": r.elapsed,
                            "adc": r.adc,
                            "voltage": r.voltage,
                        }),
                    );
                }
                if expired {
                    let _ = state_cb.finish_and_emit(&app_cb, true, "completed");
                }
            }
        },
    );
    state.serial.set_user_disconnected(false);
    Ok(target)
}

#[tauri::command]
fn disconnect_serial(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    if state.experiments.session.lock().unwrap().is_active() {
        return Err("Stop the recording before disconnecting.".to_string());
    }
    if state.serial.disconnect() {
        let msg = "Disconnected by user";
        let _ = app.emit("serial://disconnected", json!({ "message": msg }));
        AppState::emit_notify(&app, "warning", &format!("Arduino disconnected: {msg}"));
    }
    Ok(())
}

#[tauri::command]
async fn test_serial_connection(
    state: State<'_, Arc<AppState>>,
    port: String,
    baud: u32,
    vref: f64,
    adc_max: u32,
) -> Result<ConnectionTestResult, String> {
    let st = state.serial.status();
    if st.connected || st.busy {
        return Err(
            "The Arduino is currently connected to the application, which already proves the link works. Disconnect first to run a stand-alone test."
                .to_string(),
        );
    }
    let target = if port.trim().is_empty() || port == "Auto-detect" {
        detect_arduino_port().ok_or_else(|| "No serial port found.".to_string())?
    } else {
        port
    };
    let res = tauri::async_runtime::spawn_blocking(move || {
        test_connection(&target, baud, vref, adc_max, 4.0, 2.0)
    })
    .await
    .map_err(|e| format!("Connection test failed: {e}"))?;
    Ok(res)
}

// =========================================================================
// Tauri Commands: Experiments / Acquisition / Recovery
// =========================================================================

#[tauri::command]
fn generate_experiment_id() -> String {
    new_experiment_id(None)
}

#[tauri::command]
fn start_experiment(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    config: ExperimentConfig,
) -> Result<(), Vec<String>> {
    let s = state.current_settings();
    let ser_status = state.serial.status();
    let layout = state.current_layout();
    let summary = format!(
        "Recording started: {} {} mL, {} s @ {} Hz ({}).",
        config.analyte.trim(),
        config.volume_ml,
        config.duration_s,
        config.sampling_hz,
        config.experiment_id
    );
    {
        let mut sess = state.experiments.session.lock().unwrap();
        sess.start(
            config,
            ser_status.connected,
            ser_status.config,
            s.baseline_seconds,
            &layout,
            &state.db,
        )?;
    }
    let _ = app.emit("experiment://state", json!({ "state": "Recording" }));
    AppState::emit_notify(&app, "info", &summary);
    Ok(())
}

#[tauri::command]
fn pause_experiment(app: AppHandle, state: State<'_, Arc<AppState>>) -> bool {
    let ok = state.experiments.session.lock().unwrap().pause();
    if ok {
        let _ = app.emit("experiment://state", json!({ "state": "Paused" }));
        AppState::emit_notify(
            &app,
            "info",
            "Recording paused (elapsed time is stopped; the UV LED stays on).",
        );
    }
    ok
}

#[tauri::command]
fn resume_experiment(app: AppHandle, state: State<'_, Arc<AppState>>) -> bool {
    let ok = state.experiments.session.lock().unwrap().resume();
    if ok {
        let _ = app.emit("experiment://state", json!({ "state": "Recording" }));
        AppState::emit_notify(&app, "info", "Recording resumed.");
    }
    ok
}

#[tauri::command]
fn stop_experiment(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<FinishOutcome, String> {
    let active = state.experiments.session.lock().unwrap().is_active();
    if !active {
        return Ok(FinishOutcome {
            record: None,
            status: "Idle".to_string(),
            samples: 0,
            message: "No active recording.".to_string(),
        });
    }
    state.finish_and_emit(&app, false, "stopped")
}

#[tauri::command]
fn clear_experiment(app: AppHandle, state: State<'_, Arc<AppState>>) -> bool {
    let ok = state.experiments.session.lock().unwrap().clear();
    if ok {
        let _ = app.emit("experiment://state", json!({ "state": "Idle" }));
        let _ = app.emit("experiment://cleared", json!({}));
    }
    ok
}

#[tauri::command]
fn get_experiment_progress(state: State<'_, Arc<AppState>>) -> ProgressSnapshot {
    state.experiments.session.lock().unwrap().progress()
}

#[tauri::command]
fn get_last_experiment(state: State<'_, Arc<AppState>>) -> Option<ExperimentRecord> {
    state.experiments.session.lock().unwrap().last_record.clone()
}

#[tauri::command]
fn list_recoverable_journals(state: State<'_, Arc<AppState>>) -> Vec<RecoverableItem> {
    find_recoverable(&state.current_layout())
        .into_iter()
        .map(|p| RecoverableItem {
            filename: p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("journal")
                .to_string(),
            path: p.to_string_lossy().to_string(),
        })
        .collect()
}

#[tauri::command]
fn recover_journals(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> RecoverySummary {
    let layout = state.current_layout();
    let mut recovered = Vec::new();
    let mut errors = Vec::new();
    for p in paths {
        let pb = PathBuf::from(&p);
        match recover_journal(&pb, &state.db, &layout) {
            Ok(Some(rec)) => {
                AppState::emit_notify(
                    &app,
                    "warning",
                    &format!("Recovered interrupted experiment {}.", rec.id),
                );
                recovered.push(rec);
            }
            Ok(None) => {}
            Err(e) => {
                AppState::emit_notify(&app, "error", &format!("Recovery failed: {e}"));
                errors.push(e);
            }
        }
    }
    RecoverySummary { recovered, errors }
}

// =========================================================================
// Tauri Commands: Database / History / Analytes
// =========================================================================

#[tauri::command]
fn list_experiments(
    state: State<'_, Arc<AppState>>,
    filter: ExperimentFilter,
) -> Result<Vec<ExperimentRecord>, String> {
    state.db.list_experiments(&filter)
}

#[tauri::command]
fn get_experiment(
    state: State<'_, Arc<AppState>>,
    exp_id: String,
) -> Result<Option<ExperimentRecord>, String> {
    state.db.get_experiment(&exp_id)
}

#[tauri::command]
fn set_experiment_archived(
    state: State<'_, Arc<AppState>>,
    exp_id: String,
    archived: bool,
) -> Result<(), String> {
    state.db.set_experiment_archived(&exp_id, archived)
}

#[tauri::command]
fn delete_experiments(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    exp_ids: Vec<String>,
    delete_files: bool,
) -> Result<usize, String> {
    let mut count = 0usize;
    for id in &exp_ids {
        if delete_files {
            if let Ok(Some(rec)) = state.db.get_experiment(id) {
                let csv_p = PathBuf::from(&rec.csv_path);
                let _ = fs::remove_file(&csv_p);
                let _ = fs::remove_file(csv_p.with_extension("json"));
            }
        }
        state.db.delete_experiment(id)?;
        count += 1;
    }
    AppState::emit_notify(&app, "info", &format!("Deleted {count} experiment(s)."));
    Ok(count)
}

#[tauri::command]
fn recalculate_experiments(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    exp_ids: Vec<String>,
) -> Result<usize, String> {
    let baseline = state.current_settings().baseline_seconds;
    let mut count = 0usize;
    let mut last_err = None;
    for id in &exp_ids {
        match recalculate(&state.db, id, baseline) {
            Ok(_) => count += 1,
            Err(e) => last_err = Some(format!("{id}: {e}")),
        }
    }
    if count > 0 {
        AppState::emit_notify(
            &app,
            "success",
            &format!("Statistics recalculated for {count} experiment(s) from raw CSV data."),
        );
    }
    if let Some(err) = last_err {
        return Err(err);
    }
    Ok(count)
}

#[tauri::command]
fn infer_csv_metadata(path: String) -> InferredMeta {
    let (a, v) = infer_metadata(Path::new(&path));
    InferredMeta {
        analyte: a,
        volume_ml: v,
    }
}

#[tauri::command]
fn import_csv(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    path: String,
    analyte: String,
    volume_ml: f64,
    notes: Option<String>,
) -> Result<ExperimentRecord, String> {
    let baseline = state.current_settings().baseline_seconds;
    let rec = import_csv_as_experiment(
        &state.db,
        Path::new(&path),
        &analyte,
        volume_ml,
        baseline,
        notes.as_deref().unwrap_or(""),
    )?;
    AppState::emit_notify(
        &app,
        "success",
        &format!(
            "Imported {} as {}.",
            Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&path),
            rec.id
        ),
    );
    Ok(rec)
}

#[tauri::command]
fn list_analytes(state: State<'_, Arc<AppState>>) -> Result<Vec<String>, String> {
    state.db.list_analytes()
}

#[tauri::command]
fn add_analyte(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    name: String,
) -> Result<bool, String> {
    let cleaned = validators::clean_analyte(&name);
    if cleaned.is_empty() {
        return Ok(false);
    }
    let added = state.db.add_analyte(&cleaned)?;
    if added {
        AppState::emit_notify(&app, "info", &format!("Analyte '{cleaned}' added to the list."));
    }
    Ok(added)
}

#[tauri::command]
fn check_file_exists(path: String) -> bool {
    Path::new(&path).exists()
}

// =========================================================================
// Tauri Commands: Datasets / Analysis / Graphs / Exports
// =========================================================================

#[tauri::command]
fn load_dataset_from_csv(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<GraphDataset, String> {
    let baseline = state.current_settings().baseline_seconds;
    dataset_from_csv(Path::new(&path), Some(&state.db), baseline)
}

#[tauri::command]
fn load_dataset_from_experiment(
    state: State<'_, Arc<AppState>>,
    exp_id: String,
) -> Result<GraphDataset, String> {
    let rec = state
        .db
        .get_experiment(&exp_id)?
        .ok_or_else(|| format!("Experiment {exp_id} not found."))?;
    let baseline = state.current_settings().baseline_seconds;
    dataset_from_csv(Path::new(&rec.csv_path), Some(&state.db), baseline)
}

#[tauri::command]
fn compute_analysis(
    state: State<'_, Arc<AppState>>,
    datasets: Vec<GraphDataset>,
    filter: ViewFilterParams,
) -> AnalysisResult {
    let baseline = state.current_settings().baseline_seconds;
    let processed: Vec<GraphDataset> = if filter.enabled {
        datasets
            .into_iter()
            .filter_map(|d| {
                apply_view_filter(
                    &d,
                    filter.t_min,
                    filter.t_max,
                    filter.adc_min,
                    filter.adc_max,
                    baseline,
                )
            })
            .collect()
    } else {
        datasets
    };
    let by_analyte = group_datasets(&processed, false);
    let by_volume = group_datasets(&processed, true);
    AnalysisResult {
        datasets: processed,
        by_analyte,
        by_volume,
    }
}

#[tauri::command]
fn export_summary_csv(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    exp_ids: Vec<String>,
    out_path: String,
) -> Result<String, String> {
    let mut recs = Vec::new();
    for id in &exp_ids {
        if let Some(r) = state.db.get_experiment(id)? {
            recs.push(r);
        }
    }
    let out = export_records_summary(&recs, Path::new(&out_path))?;
    let p_str = out.to_string_lossy().to_string();
    AppState::emit_notify(
        &app,
        "success",
        &format!("Exported {} experiment(s) to {p_str}", recs.len()),
    );
    Ok(p_str)
}

#[tauri::command]
fn export_analysis(
    app: AppHandle,
    datasets: Vec<GraphDataset>,
    out_path: String,
) -> Result<String, String> {
    if datasets.is_empty() {
        return Err("Nothing to export - load and check at least one dataset.".to_string());
    }
    let (main_p, _, _) = export_analysis_csvs(&datasets, Path::new(&out_path))?;
    let p_str = main_p.to_string_lossy().to_string();
    AppState::emit_notify(
        &app,
        "success",
        &format!("Analysis exported to {p_str} (+ _by_analyte / _by_volume files)."),
    );
    Ok(p_str)
}

#[tauri::command]
fn export_pdf_report(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    exp_id: String,
    out_path: String,
) -> Result<String, String> {
    let rec = state
        .db
        .get_experiment(&exp_id)?
        .ok_or_else(|| format!("Experiment {exp_id} not found."))?;
    let ts = load_experiment_csv(Path::new(&rec.csv_path))?;
    let target = unique_path(Path::new(&out_path));
    generate_report_pdf(&rec, &ts, &target, APP_NAME, APP_VERSION)?;
    let p_str = target.to_string_lossy().to_string();
    AppState::emit_notify(&app, "success", &format!("PDF report saved: {p_str}"));
    Ok(p_str)
}

#[tauri::command]
fn export_graph_as_pdf(
    app: AppHandle,
    kind: String,
    datasets: Vec<GraphDataset>,
    opts: GraphOptions,
    out_path: String,
) -> Result<String, String> {
    if datasets.is_empty() {
        return Err("Select at least one experiment first.".to_string());
    }
    let target = unique_path(Path::new(&out_path));
    export_graph_pdf(&kind, &datasets, &opts, &target)?;
    let p_str = target.to_string_lossy().to_string();
    AppState::emit_notify(&app, "success", &format!("Graph exported: {p_str}"));
    Ok(p_str)
}

#[tauri::command]
fn export_graph_as_png(
    app: AppHandle,
    bytes: Vec<u8>,
    out_path: String,
    dpi: u32,
) -> Result<String, String> {
    let target = save_png_bytes(Path::new(&out_path), &bytes)?;
    let p_str = target.to_string_lossy().to_string();
    AppState::emit_notify(
        &app,
        "success",
        &format!("Graph exported: {p_str} ({dpi} dpi)"),
    );
    Ok(p_str)
}

// =========================================================================
// Application entry point
// =========================================================================

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // Resolve ALL directories using Tauri's `app.path()` API (never hardcoded!).
            let config_dir = app
                .path()
                .app_config_dir()
                .map_err(|e| format!("Cannot resolve app_config_dir: {e}"))?;
            let log_dir = app
                .path()
                .app_log_dir()
                .map_err(|e| format!("Cannot resolve app_log_dir: {e}"))?;
            let fallback_data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("Cannot resolve app_data_dir: {e}"))?;
            let default_docs_base = app
                .path()
                .document_dir()
                .unwrap_or_else(|_| fallback_data_dir.clone());
            let default_storage_root = default_docs_base.join("UV_Spectrum_Analyzer");

            let log_path = logger::init_logging(&log_dir);
            log::info!("Starting {APP_NAME} v{APP_VERSION}");

            let settings_mgr = SettingsManager::load_or_default(&config_dir, default_storage_root.clone());
            let layout = StorageLayout::from_settings(&settings_mgr.settings, &default_storage_root);
            layout.ensure().map_err(|e| e)?;

            let db_path = layout.database_path();
            let db = Arc::new(DatabaseManager::open(&db_path).map_err(|e| e)?);
            let serial = Arc::new(SerialManager::new());
            let experiments = Arc::new(ExperimentManager::new());
            let stop_ticker = Arc::new(AtomicBool::new(false));

            let state = Arc::new(AppState {
                settings_mgr: Mutex::new(settings_mgr),
                layout: Mutex::new(layout),
                db,
                serial,
                experiments,
                default_storage_root,
                log_path,
                stop_ticker: stop_ticker.clone(),
            });

            // 200ms progress / expiry ticker thread (mirrors QTimer in ExperimentManager)
            let app_tick = app.handle().clone();
            let state_tick = state.clone();
            thread::spawn(move || {
                while !stop_ticker.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(200));
                    let (active, snap, expired) = {
                        let sess = state_tick.experiments.session.lock().unwrap();
                        (sess.is_active(), sess.progress(), sess.is_expired())
                    };
                    if active {
                        let _ = app_tick.emit("experiment://progress", &snap);
                        if expired {
                            let _ = state_tick.finish_and_emit(&app_tick, true, "completed");
                        }
                    }
                }
            });

            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            get_settings,
            save_settings,
            backup_database,
            open_local_file,
            list_ports,
            get_serial_status,
            connect_serial,
            disconnect_serial,
            test_serial_connection,
            generate_experiment_id,
            start_experiment,
            pause_experiment,
            resume_experiment,
            stop_experiment,
            clear_experiment,
            get_experiment_progress,
            get_last_experiment,
            list_recoverable_journals,
            recover_journals,
            list_experiments,
            get_experiment,
            set_experiment_archived,
            delete_experiments,
            recalculate_experiments,
            infer_csv_metadata,
            import_csv,
            list_analytes,
            add_analyte,
            check_file_exists,
            load_dataset_from_csv,
            load_dataset_from_experiment,
            compute_analysis,
            export_summary_csv,
            export_analysis,
            export_pdf_report,
            export_graph_as_pdf,
            export_graph_as_png,
        ])
        .build(tauri::generate_context!())
        .expect("error while building UV Spectrum Analyzer");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<Arc<AppState>>() {
                state.stop_ticker.store(true, Ordering::Relaxed);
                let active = state.experiments.session.lock().unwrap().is_active();
                if active {
                    let _ = state.finish_and_emit(app_handle, false, "interrupted");
                }
                state.serial.shutdown();
            }
        }
    });
}
