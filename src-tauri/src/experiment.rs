//! Experiment configuration, recording state machine, recovery journal, and CSV importer.

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use crate::analysis::{compute_statistics, extract_features, load_experiment_csv, parse_naive_ts};
use crate::config::APP_VERSION;
use crate::database::{DatabaseManager, ExperimentRecord};
use crate::exports::{write_experiment_csv, write_metadata_json};
use crate::storage::StorageLayout;

pub const MAX_DURATION_S: f64 = 99.0 * 3600.0;
pub const MIN_RATE_HZ: f64 = 0.05;
pub const MAX_RATE_HZ: f64 = 100.0;

pub fn new_experiment_id(now: Option<DateTime<Local>>) -> String {
    let dt = now.unwrap_or_else(Local::now);
    let u = uuid::Uuid::new_v4();
    let b = u.as_bytes();
    format!(
        "EXP-{}-{:02X}{:02X}",
        dt.format("%Y%m%d-%H%M%S"),
        b[0],
        b[1]
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExperimentConfig {
    pub analyte: String,
    pub volume_ml: f64,
    pub duration_s: f64,
    pub sampling_hz: f64,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "default_exp_id")]
    pub experiment_id: String,
    #[serde(default = "default_baseline")]
    pub baseline_seconds: f64,
    #[serde(default)]
    pub arduino_config: Value,
}

fn default_exp_id() -> String {
    new_experiment_id(None)
}
fn default_baseline() -> f64 {
    5.0
}

impl ExperimentConfig {
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if self.analyte.trim().is_empty() {
            errors.push("Analyte name is required.".to_string());
        }
        if !(self.volume_ml > 0.0) {
            errors.push("Analyte volume must be greater than 0 mL.".to_string());
        }
        if self.volume_ml > 10000.0 {
            errors.push("Analyte volume is unrealistically large.".to_string());
        }
        if self.duration_s < 1.0 {
            errors.push("Recording duration must be at least 1 second.".to_string());
        }
        if self.duration_s > MAX_DURATION_S {
            errors.push("Recording duration must not exceed 99 hours.".to_string());
        }
        if !(MIN_RATE_HZ..=MAX_RATE_HZ).contains(&self.sampling_hz) {
            errors.push(format!(
                "Sampling rate must be between {MIN_RATE_HZ} and {MAX_RATE_HZ} Hz."
            ));
        }
        if self.duration_s * self.sampling_hz > 5_000_000.0 {
            errors.push("Duration x sampling rate would exceed 5 million samples.".to_string());
        }
        errors
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecorderState {
    Idle,
    Recording,
    Paused,
    Completed,
    Stopped,
}

impl RecorderState {
    pub fn as_str(&self) -> &'static str {
        match self {
            RecorderState::Idle => "Idle",
            RecorderState::Recording => "Recording",
            RecorderState::Paused => "Paused",
            RecorderState::Completed => "Completed",
            RecorderState::Stopped => "Stopped",
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, RecorderState::Recording | RecorderState::Paused)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reading {
    pub wall_iso: String,
    pub wall_csv_ts: String,
    pub wall_date: String,
    pub wall_time: String,
    pub elapsed: f64,
    pub adc: i32,
    pub voltage: f64,
}

impl Reading {
    pub fn from_wall(wall: DateTime<Local>, elapsed: f64, adc: i32, voltage: f64) -> Self {
        Self {
            wall_iso: wall.format("%Y-%m-%dT%H:%M:%S%.6f").to_string(),
            wall_csv_ts: wall.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            wall_date: wall.format("%Y-%m-%d").to_string(),
            wall_time: wall.format("%H:%M:%S").to_string(),
            elapsed,
            adc,
            voltage,
        }
    }
}

pub struct Recorder {
    pub duration_s: f64,
    pub interval: f64,
    pub readings: Vec<Reading>,
    pub state: RecorderState,
    pub start_wall: Option<DateTime<Local>>,
    t0: f64,
    paused_total: f64,
    pause_started: f64,
    resume_t: f64,
    next_due: f64,
    pub journal_path: Option<PathBuf>,
    journal_meta: Value,
    jf: Option<File>,
    last_sync: Instant,
}

impl Recorder {
    pub fn new(
        duration_s: f64,
        sampling_hz: f64,
        journal_path: Option<PathBuf>,
        journal_meta: Value,
    ) -> Self {
        Self {
            duration_s,
            interval: 1.0 / sampling_hz,
            readings: Vec::new(),
            state: RecorderState::Idle,
            start_wall: None,
            t0: 0.0,
            paused_total: 0.0,
            pause_started: 0.0,
            resume_t: 0.0,
            next_due: 0.0,
            journal_path,
            journal_meta,
            jf: None,
            last_sync: Instant::now(),
        }
    }

    pub fn start(&mut self, t_mono: f64, wall: Option<DateTime<Local>>) -> Result<(), String> {
        if self.state != RecorderState::Idle {
            return Err("Recorder already started.".to_string());
        }
        self.t0 = t_mono;
        self.resume_t = t_mono;
        let w = wall.unwrap_or_else(Local::now);
        self.start_wall = Some(w);
        self.state = RecorderState::Recording;

        if let Some(ref jp) = self.journal_path {
            if let Some(parent) = jp.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Cannot create recovery folder: {e}"))?;
            }
            let mut f = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(jp)
                .map_err(|e| format!("Cannot create recovery journal: {e}"))?;
            let mut meta = self.journal_meta.clone();
            if let Some(obj) = meta.as_object_mut() {
                obj.insert("started_at".to_string(), json!(w.format("%Y-%m-%dT%H:%M:%S").to_string()));
            }
            writeln!(f, "# {}", serde_json::to_string(&meta).unwrap_or_else(|_| "{}".into()))
                .map_err(|e| e.to_string())?;
            writeln!(f, "wall_iso,elapsed_s,adc,voltage").map_err(|e| e.to_string())?;
            f.flush().map_err(|e| e.to_string())?;
            self.jf = Some(f);
        }
        Ok(())
    }

    pub fn pause(&mut self, t_mono: f64) -> bool {
        if self.state != RecorderState::Recording {
            return false;
        }
        self.pause_started = t_mono;
        self.state = RecorderState::Paused;
        true
    }

    pub fn resume(&mut self, t_mono: f64) -> bool {
        if self.state != RecorderState::Paused {
            return false;
        }
        self.paused_total += t_mono - self.pause_started;
        self.resume_t = t_mono;
        self.state = RecorderState::Recording;
        true
    }

    pub fn elapsed(&self, t_mono: f64) -> f64 {
        let r = if self.state == RecorderState::Paused {
            self.pause_started
        } else {
            t_mono
        };
        (r - self.t0 - self.paused_total).max(0.0)
    }

    pub fn is_expired(&self, t_mono: f64) -> bool {
        self.state == RecorderState::Recording && self.elapsed(t_mono) >= self.duration_s
    }

    pub fn feed(&mut self, t_mono: f64, wall: DateTime<Local>, adc: i32, voltage: f64) -> Option<Reading> {
        if self.state != RecorderState::Recording {
            return None;
        }
        if t_mono < self.resume_t {
            return None;
        }
        let el = self.elapsed(t_mono);
        if el > self.duration_s + 1e-9 {
            return None;
        }
        if el + 1e-9 < self.next_due {
            return None;
        }
        let r = Reading::from_wall(wall, el, adc, voltage);
        self.write_journal(&r);
        self.readings.push(r.clone());
        self.next_due += self.interval;
        if self.next_due <= el {
            self.next_due = el + self.interval;
        }
        Some(r)
    }

    pub fn finish(&mut self, completed: bool) {
        self.state = if completed {
            RecorderState::Completed
        } else {
            RecorderState::Stopped
        };
        self.close_journal();
    }

    fn write_journal(&mut self, r: &Reading) {
        if let Some(ref mut f) = self.jf {
            let _ = writeln!(f, "{},{:.6},{},{:.6}", r.wall_iso, r.elapsed, r.adc, r.voltage);
            let _ = f.flush();
            if self.last_sync.elapsed().as_secs_f64() > 2.0 {
                self.last_sync = Instant::now();
                let _ = f.sync_all();
            }
        }
    }

    pub fn close_journal(&mut self) {
        if let Some(mut f) = self.jf.take() {
            let _ = f.flush();
            let _ = f.sync_all();
        }
    }

    pub fn discard_journal(&mut self) {
        self.close_journal();
        if let Some(ref jp) = self.journal_path {
            if jp.exists() {
                let _ = fs::remove_file(jp);
            }
        }
    }
}

pub fn read_journal(path: &Path) -> Result<(Value, Vec<Reading>), String> {
    let f = File::open(path).map_err(|e| format!("Cannot open journal '{}': {e}", path.display()))?;
    let reader = BufReader::new(f);
    let mut meta = json!({});
    let mut readings = Vec::new();
    for line_res in reader.lines() {
        let line = match line_res {
            Ok(l) => l.trim().to_string(),
            Err(_) => continue,
        };
        if line.starts_with('#') {
            if let Ok(v) = serde_json::from_str::<Value>(line[1..].trim()) {
                meta = v;
            }
            continue;
        }
        if line.is_empty() || line.starts_with("wall_iso") {
            continue;
        }
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() != 4 {
            continue;
        }
        let dt_opt = parse_naive_ts(parts[0]).and_then(|ndt| Local.from_local_datetime(&ndt).single());
        let elapsed_opt = parts[1].parse::<f64>().ok();
        let adc_opt = parts[2].parse::<i32>().ok();
        let volt_opt = parts[3].parse::<f64>().ok();
        if let (Some(dt), Some(el), Some(adc), Some(volt)) = (dt_opt, elapsed_opt, adc_opt, volt_opt) {
            readings.push(Reading::from_wall(dt, el, adc, volt));
        }
    }
    Ok((meta, readings))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub state: String,
    pub elapsed: f64,
    pub remaining: f64,
    pub samples: usize,
    pub experiment_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinishOutcome {
    pub record: Option<ExperimentRecord>,
    pub status: String,
    pub samples: usize,
    pub message: String,
}

pub struct ExperimentSession {
    origin: Instant,
    recorder: Option<Recorder>,
    config: Option<ExperimentConfig>,
    state: RecorderState,
    pub last_record: Option<ExperimentRecord>,
}

impl ExperimentSession {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            recorder: None,
            config: None,
            state: RecorderState::Idle,
            last_record: None,
        }
    }

    fn now_mono(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    pub fn is_active(&self) -> bool {
        self.state.is_active()
    }

    pub fn state(&self) -> RecorderState {
        self.state
    }

    pub fn progress(&self) -> ProgressSnapshot {
        let (elapsed, remaining, samples) = if let Some(ref rec) = self.recorder {
            let el = if self.state.is_active() {
                rec.elapsed(self.now_mono())
            } else {
                rec.readings.last().map(|r| r.elapsed).unwrap_or(0.0).min(rec.duration_s)
            };
            let rem = if self.state == RecorderState::Completed {
                0.0
            } else {
                (rec.duration_s - el).max(0.0)
            };
            (el, rem, rec.readings.len())
        } else {
            (0.0, 0.0, 0)
        };
        ProgressSnapshot {
            state: self.state.as_str().to_string(),
            elapsed,
            remaining,
            samples,
            experiment_id: self.config.as_ref().map(|c| c.experiment_id.clone()).unwrap_or_default(),
        }
    }

    pub fn start(
        &mut self,
        mut config: ExperimentConfig,
        serial_connected: bool,
        arduino_cfg: Value,
        baseline_seconds: f64,
        layout: &StorageLayout,
        db: &DatabaseManager,
    ) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if self.is_active() {
            return Err(vec!["An experiment is already in progress.".to_string()]);
        }
        errors.extend(config.validate());
        if !serial_connected {
            errors.push("The Arduino is not connected.".to_string());
        }
        if let Ok(Some(_)) = db.get_experiment(&config.experiment_id) {
            errors.push("This experiment ID already exists. Generate a new ID.".to_string());
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if let Err(e) = layout.ensure() {
            return Err(vec![e]);
        }
        config.analyte = config.analyte.split_whitespace().collect::<Vec<_>>().join(" ");
        config.baseline_seconds = baseline_seconds;
        config.arduino_config = arduino_cfg;

        let meta = json!({
            "experiment_id": config.experiment_id,
            "analyte": config.analyte,
            "volume_ml": config.volume_ml,
            "duration_s": config.duration_s,
            "sampling_hz": config.sampling_hz,
            "notes": config.notes,
            "arduino_config": config.arduino_config,
            "baseline_seconds": config.baseline_seconds,
        });
        let journal = layout.recovery_dir().join(format!("{}.partial.csv", config.experiment_id));
        let mut rec = Recorder::new(config.duration_s, config.sampling_hz, Some(journal), meta);
        let t0 = self.now_mono();
        rec.start(t0, None).map_err(|e| vec![e])?;
        let _ = db.add_analyte(&config.analyte);
        self.recorder = Some(rec);
        self.config = Some(config);
        self.last_record = None;
        self.state = RecorderState::Recording;
        Ok(())
    }

    pub fn pause(&mut self) -> bool {
        let t = self.now_mono();
        if let Some(ref mut rec) = self.recorder {
            if rec.pause(t) {
                self.state = RecorderState::Paused;
                return true;
            }
        }
        false
    }

    pub fn resume(&mut self) -> bool {
        let t = self.now_mono();
        if let Some(ref mut rec) = self.recorder {
            if rec.resume(t) {
                self.state = RecorderState::Recording;
                return true;
            }
        }
        false
    }

    pub fn clear(&mut self) -> bool {
        if self.is_active() {
            return false;
        }
        self.recorder = None;
        self.config = None;
        self.last_record = None;
        self.state = RecorderState::Idle;
        true
    }

    /// Feed a sample. Returns `(recorded_reading, should_complete)`.
    pub fn on_sample(&mut self, wall: DateTime<Local>, adc: i32, voltage: f64) -> (Option<Reading>, bool) {
        let t = self.now_mono();
        if let Some(ref mut rec) = self.recorder {
            if rec.state != RecorderState::Recording {
                return (None, false);
            }
            let r = rec.feed(t, wall, adc, voltage);
            let expired = rec.is_expired(t);
            return (r, expired);
        }
        (None, false)
    }

    pub fn is_expired(&self) -> bool {
        self.recorder
            .as_ref()
            .map(|r| r.is_expired(self.now_mono()))
            .unwrap_or(false)
    }

    pub fn finish(
        &mut self,
        completed: bool,
        status: &str,
        layout: &StorageLayout,
        db: &DatabaseManager,
    ) -> Result<FinishOutcome, String> {
        let Some(mut rec) = self.recorder.take() else {
            return Ok(FinishOutcome {
                record: None,
                status: status.to_string(),
                samples: 0,
                message: "No active recording.".to_string(),
            });
        };
        rec.finish(completed);
        let readings = std::mem::take(&mut rec.readings);
        if readings.is_empty() {
            rec.discard_journal();
            self.state = RecorderState::Stopped;
            return Ok(FinishOutcome {
                record: None,
                status: status.to_string(),
                samples: 0,
                message: "Recording ended without any readings - nothing was saved.".to_string(),
            });
        }
        let cfg = self
            .config
            .clone()
            .ok_or_else(|| "Missing experiment configuration.".to_string())?;
        let started = rec.start_wall.unwrap_or_else(Local::now);
        let journal_path = rec.journal_path.clone();

        match save_experiment(
            db,
            layout,
            &cfg.experiment_id,
            &cfg.analyte,
            cfg.volume_ml,
            cfg.duration_s,
            cfg.sampling_hz,
            &cfg.notes,
            &cfg.arduino_config,
            cfg.baseline_seconds,
            started,
            &readings,
            status,
            journal_path.as_deref(),
        ) {
            Ok(record) => {
                self.state = if completed {
                    RecorderState::Completed
                } else {
                    RecorderState::Stopped
                };
                self.last_record = Some(record.clone());
                let label = match status {
                    "completed" => "Recording completed",
                    "stopped" => "Recording stopped",
                    _ => "Recording interrupted",
                };
                let msg = format!("{label}. {} readings saved to {}", readings.len(), record.csv_path);
                Ok(FinishOutcome {
                    record: Some(record),
                    status: status.to_string(),
                    samples: readings.len(),
                    message: msg,
                })
            }
            Err(err) => {
                self.state = RecorderState::Stopped;
                Err(format!(
                    "Saving the experiment failed: {err}. The recovery journal was kept in {}.",
                    layout.recovery_dir().display()
                ))
            }
        }
    }
}

pub struct ExperimentManager {
    pub session: Mutex<ExperimentSession>,
}

impl ExperimentManager {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(ExperimentSession::new()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn save_experiment(
    db: &DatabaseManager,
    layout: &StorageLayout,
    exp_id: &str,
    analyte: &str,
    volume_ml: f64,
    duration_s: f64,
    sampling_hz: f64,
    notes: &str,
    arduino_cfg: &Value,
    baseline_s: f64,
    started: DateTime<Local>,
    readings: &[Reading],
    status: &str,
    journal: Option<&Path>,
) -> Result<ExperimentRecord, String> {
    let el: Vec<f64> = readings.iter().map(|r| r.elapsed).collect();
    let ad: Vec<f64> = readings.iter().map(|r| r.adc as f64).collect();
    let vt: Vec<f64> = readings.iter().map(|r| r.voltage).collect();

    let stats = compute_statistics(&el, &ad, Some(&vt), baseline_s);
    let feats = extract_features(&el, &ad, Some(&vt), baseline_s).unwrap_or_else(|_| json!({}));

    let exp_dir = layout.experiments_dir(&started);
    let csv_path = write_experiment_csv(&exp_dir, analyte, volume_ml, &started, readings)?;

    let actual_dur = if readings.len() >= 2 {
        readings.last().unwrap().elapsed - readings[0].elapsed
    } else {
        0.0
    };

    let record = ExperimentRecord {
        id: exp_id.to_string(),
        analyte: analyte.to_string(),
        volume_ml,
        duration_s,
        actual_duration_s: actual_dur,
        sampling_hz,
        started_at: started.format("%Y-%m-%dT%H:%M:%S").to_string(),
        csv_path: csv_path.to_string_lossy().to_string(),
        status: status.to_string(),
        notes: notes.to_string(),
        arduino_config: arduino_cfg.clone(),
        stats,
        features: feats,
        prediction: None,
        model_version: String::new(),
        archived: false,
        source: "recorded".to_string(),
        created_at: String::new(),
    };

    db.add_experiment(record.clone())?;

    let sidecar_meta = json!({
        "experiment_id": record.id,
        "analyte": record.analyte,
        "volume_ml": record.volume_ml,
        "configured_duration_s": record.duration_s,
        "recorded_duration_s": record.actual_duration_s,
        "sampling_hz": record.sampling_hz,
        "started_at": record.started_at,
        "status": record.status,
        "arduino_config": record.arduino_config,
        "statistics": record.stats,
        "notes": record.notes,
        "app_version": APP_VERSION,
        "csv_file": csv_path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
    });
    if let Err(e) = write_metadata_json(&csv_path, &sidecar_meta) {
        log::warn!("Could not write metadata sidecar: {e}");
    }

    if let Some(jp) = journal {
        if jp.exists() {
            let _ = fs::remove_file(jp);
        }
    }

    Ok(record)
}

pub fn find_recoverable(layout: &StorageLayout) -> Vec<PathBuf> {
    let dir = layout.recovery_dir();
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.file_name()
                .and_then(|s| s.to_str())
                .map(|n| n.ends_with(".partial.csv"))
                .unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

pub fn recover_journal(
    journal: &Path,
    db: &DatabaseManager,
    layout: &StorageLayout,
) -> Result<Option<ExperimentRecord>, String> {
    let (meta, readings) = read_journal(journal)?;
    let exp_id = meta
        .get("experiment_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if readings.is_empty() || exp_id.is_empty() {
        let _ = fs::rename(journal, journal.with_extension("unusable"));
        return Ok(None);
    }
    if db.get_experiment(&exp_id)?.is_some() {
        let _ = fs::rename(journal, journal.with_extension("duplicate"));
        return Ok(None);
    }
    let started: DateTime<Local> = parse_naive_ts(&readings[0].wall_iso)
        .and_then(|ndt| Local.from_local_datetime(&ndt).single())
        .unwrap_or_else(Local::now);
    let analyte = meta.get("analyte").and_then(|v| v.as_str()).unwrap_or("Unknown");
    let vol = meta.get("volume_ml").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let dur = meta.get("duration_s").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let hz = meta.get("sampling_hz").and_then(|v| v.as_f64()).unwrap_or(1.0);
    let notes_raw = meta.get("notes").and_then(|v| v.as_str()).unwrap_or("");
    let notes = format!("{notes_raw}\n[Recovered after an interrupted session]").trim().to_string();
    let ard_cfg = meta.get("arduino_config").cloned().unwrap_or_else(|| json!({}));
    let base_s = meta.get("baseline_seconds").and_then(|v| v.as_f64()).unwrap_or(5.0);

    let rec = save_experiment(
        db,
        layout,
        &exp_id,
        analyte,
        vol,
        dur,
        hz,
        &notes,
        &ard_cfg,
        base_s,
        started,
        &readings,
        "interrupted",
        Some(journal),
    )?;
    Ok(Some(rec))
}

pub fn analyse_csv(path: &Path, baseline_seconds: f64) -> Result<(Value, Value), String> {
    let ts = load_experiment_csv(path)?;
    let mut stats = compute_statistics(&ts.elapsed_s, &ts.adc, Some(&ts.voltage), baseline_seconds);
    let feats = match extract_features(&ts.elapsed_s, &ts.adc, Some(&ts.voltage), baseline_seconds) {
        Ok(f) => f,
        Err(e) => {
            if let Some(notes) = stats.get_mut("notes").and_then(|v| v.as_array_mut()) {
                notes.push(json!(format!("Features not extracted: {e}")));
            }
            json!({})
        }
    };
    Ok((stats, feats))
}

pub fn import_csv_as_experiment(
    db: &DatabaseManager,
    path: &Path,
    analyte: &str,
    volume_ml: f64,
    baseline_seconds: f64,
    notes: &str,
) -> Result<ExperimentRecord, String> {
    let path_str = path.to_string_lossy().to_string();
    if db.find_by_csv(&path_str)?.is_some() {
        return Err(format!(
            "'{}' is already registered in the database.",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    let ts = load_experiment_csv(path)?;
    let (stats, feats) = analyse_csv(path, baseline_seconds)?;

    let started: DateTime<Local> = ts
        .timestamps
        .first()
        .and_then(|s| parse_naive_ts(s))
        .and_then(|ndt: NaiveDateTime| Local.from_local_datetime(&ndt).single())
        .or_else(|| {
            fs::metadata(path)
                .ok()
                .and_then(|m| m.modified().ok())
                .map(DateTime::<Local>::from)
        })
        .unwrap_or_else(Local::now);

    let dur = if ts.elapsed_s.len() >= 2 {
        ts.elapsed_s.last().unwrap() - ts.elapsed_s[0]
    } else {
        0.0
    };
    let rate = if dur > 0.0 {
        (((ts.elapsed_s.len() - 1) as f64 / dur) * 10000.0).round() / 10000.0
    } else {
        0.0
    };
    let rec = ExperimentRecord {
        id: new_experiment_id(Some(started)),
        analyte: analyte.trim().to_string(),
        volume_ml,
        duration_s: dur,
        actual_duration_s: dur,
        sampling_hz: rate,
        started_at: started.format("%Y-%m-%dT%H:%M:%S").to_string(),
        csv_path: path_str,
        status: "imported".to_string(),
        notes: notes.to_string(),
        arduino_config: json!({}),
        stats,
        features: feats,
        prediction: None,
        model_version: String::new(),
        archived: false,
        source: "imported".to_string(),
        created_at: String::new(),
    };
    db.add_experiment(rec.clone())?;
    Ok(rec)
}

pub fn recalculate(
    db: &DatabaseManager,
    exp_id: &str,
    baseline_seconds: f64,
) -> Result<ExperimentRecord, String> {
    let rec = db
        .get_experiment(exp_id)?
        .ok_or_else(|| format!("Experiment {exp_id} not found."))?;
    let (stats, feats) = analyse_csv(Path::new(&rec.csv_path), baseline_seconds)?;
    db.update_experiment_stats_features(&rec.id, &stats, &feats)?;
    db.get_experiment(&rec.id)?
        .ok_or_else(|| format!("Experiment {exp_id} vanished after update."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sampling_grid_and_duration() {
        let mut rec = Recorder::new(10.0, 1.0, None, json!({}));
        rec.start(100.0, None).unwrap();
        for i in 0..1300 {
            rec.feed(100.0 + i as f64 * 0.01, Local::now(), 100, 100.0 / 1023.0 * 5.0);
        }
        assert!((10..=11).contains(&rec.readings.len()));
        assert_eq!(rec.readings[0].elapsed, 0.0);
        assert!(rec.readings.iter().all(|r| r.elapsed <= 10.0 + 1e-6));
        for w in rec.readings.windows(2) {
            let g = w[1].elapsed - w[0].elapsed;
            assert!((0.99..=1.02).contains(&g), "gap={g}");
        }
    }

    #[test]
    fn test_pause_excludes_time_and_samples() {
        let mut rec = Recorder::new(100.0, 10.0, None, json!({}));
        rec.start(0.0, None).unwrap();
        for i in 0..20 {
            rec.feed(i as f64 * 0.1, Local::now(), 100, 0.5);
        }
        let n = rec.readings.len();
        assert!(rec.pause(2.0));
        assert!(rec.feed(3.0, Local::now(), 100, 0.5).is_none());
        assert!(rec.resume(12.0));
        assert!(rec.feed(11.5, Local::now(), 100, 0.5).is_none());
        let r = rec.feed(12.2, Local::now(), 100, 0.5).unwrap();
        assert!(r.elapsed >= 2.0 && r.elapsed < 2.5);
        assert_eq!(rec.readings.len(), n + 1);
    }

    #[test]
    fn test_journal_recovery_ignores_truncated_tail() {
        let dir = std::env::temp_dir().join(format!("ebcn_jrn_{}", uuid::Uuid::new_v4()));
        let jp = dir.join("j.partial.csv");
        let mut rec = Recorder::new(60.0, 5.0, Some(jp.clone()), json!({"experiment_id": "EXP-1", "analyte": "X"}));
        rec.start(0.0, None).unwrap();
        for i in 0..30 {
            rec.feed(i as f64 * 0.2, Local::now(), 200 + i, 1.0);
        }
        let expected = rec.readings.len();
        let last_adc = rec.readings.last().unwrap().adc;
        rec.close_journal();
        let mut f = OpenOptions::new().append(true).open(&jp).unwrap();
        write!(f, "2026-01-01T00:00:00,1.0").unwrap();
        drop(f);

        let (meta, readings) = read_journal(&jp).unwrap();
        assert_eq!(meta["experiment_id"].as_str().unwrap(), "EXP-1");
        assert_eq!(readings.len(), expected);
        assert_eq!(readings.last().unwrap().adc, last_adc);
        let _ = fs::remove_dir_all(&dir);
    }
}
