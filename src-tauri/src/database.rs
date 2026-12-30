//! Embedded SQLite storage (rusqlite, bundled) for experiments, analytes, references, models, and predictions.

use chrono::Local;
use rusqlite::backup::Backup;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS experiments (
    id TEXT PRIMARY KEY,
    analyte TEXT NOT NULL,
    volume_ml REAL NOT NULL,
    duration_s REAL,
    actual_duration_s REAL,
    sampling_hz REAL,
    started_at TEXT,
    csv_path TEXT,
    status TEXT,
    notes TEXT,
    arduino_config TEXT,
    stats TEXT,
    features TEXT,
    prediction TEXT,
    model_version TEXT,
    archived INTEGER DEFAULT 0,
    source TEXT,
    created_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_exp_analyte ON experiments(analyte);
CREATE INDEX IF NOT EXISTS idx_exp_started ON experiments(started_at);
CREATE TABLE IF NOT EXISTS analytes (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    created_at TEXT
);
CREATE TABLE IF NOT EXISTS reference_data (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    analyte TEXT NOT NULL,
    features TEXT NOT NULL,
    source_experiment_id TEXT,
    source_path TEXT,
    volume_ml REAL,
    verified INTEGER DEFAULT 1,
    note TEXT,
    archived INTEGER DEFAULT 0,
    added_at TEXT
);
CREATE TABLE IF NOT EXISTS models (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    version TEXT UNIQUE,
    provider TEXT,
    algorithm TEXT,
    params TEXT,
    metrics TEXT,
    labels TEXT,
    n_samples INTEGER,
    path TEXT,
    active INTEGER DEFAULT 0,
    created_at TEXT
);
CREATE TABLE IF NOT EXISTS predictions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    experiment_id TEXT,
    provider TEXT,
    model_name TEXT,
    model_version TEXT,
    status TEXT,
    predicted TEXT,
    confidence REAL,
    result TEXT,
    created_at TEXT
);
";

fn now_iso() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn load_json_value(text: Option<String>, default: Value) -> Value {
    match text {
        Some(s) if !s.is_empty() => serde_json::from_str(&s).unwrap_or(default),
        _ => default,
    }
}

fn load_json_opt(text: Option<String>) -> Option<Value> {
    match text {
        Some(s) if !s.is_empty() && s != "null" => serde_json::from_str(&s).ok(),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExperimentRecord {
    pub id: String,
    pub analyte: String,
    pub volume_ml: f64,
    #[serde(default)]
    pub duration_s: f64,
    #[serde(default)]
    pub actual_duration_s: f64,
    #[serde(default = "default_hz")]
    pub sampling_hz: f64,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub csv_path: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "empty_obj")]
    pub arduino_config: Value,
    #[serde(default = "empty_obj")]
    pub stats: Value,
    #[serde(default = "empty_obj")]
    pub features: Value,
    #[serde(default)]
    pub prediction: Option<Value>,
    #[serde(default)]
    pub model_version: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub created_at: String,
}

fn default_hz() -> f64 {
    1.0
}
fn default_status() -> String {
    "completed".to_string()
}
fn default_source() -> String {
    "recorded".to_string()
}
fn empty_obj() -> Value {
    Value::Object(serde_json::Map::new())
}

impl ExperimentRecord {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            analyte: row.get("analyte")?,
            volume_ml: row.get("volume_ml")?,
            duration_s: row.get::<_, Option<f64>>("duration_s")?.unwrap_or(0.0),
            actual_duration_s: row
                .get::<_, Option<f64>>("actual_duration_s")?
                .unwrap_or(0.0),
            sampling_hz: row.get::<_, Option<f64>>("sampling_hz")?.unwrap_or(1.0),
            started_at: row.get::<_, Option<String>>("started_at")?.unwrap_or_default(),
            csv_path: row.get::<_, Option<String>>("csv_path")?.unwrap_or_default(),
            status: row
                .get::<_, Option<String>>("status")?
                .unwrap_or_else(default_status),
            notes: row.get::<_, Option<String>>("notes")?.unwrap_or_default(),
            arduino_config: load_json_value(row.get("arduino_config")?, empty_obj()),
            stats: load_json_value(row.get("stats")?, empty_obj()),
            features: load_json_value(row.get("features")?, empty_obj()),
            prediction: load_json_opt(row.get("prediction")?),
            model_version: row
                .get::<_, Option<String>>("model_version")?
                .unwrap_or_default(),
            archived: row.get::<_, Option<i64>>("archived")?.unwrap_or(0) != 0,
            source: row
                .get::<_, Option<String>>("source")?
                .unwrap_or_else(default_source),
            created_at: row.get::<_, Option<String>>("created_at")?.unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExperimentFilter {
    #[serde(default)]
    pub search: String,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub vol_min: Option<f64>,
    pub vol_max: Option<f64>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default = "default_sort")]
    pub sort: String,
}

fn default_sort() -> String {
    "date_desc".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceRecord {
    pub id: i64,
    pub analyte: String,
    pub features: Value,
    pub source_experiment_id: String,
    pub source_path: String,
    pub volume_ml: Option<f64>,
    pub verified: bool,
    pub note: String,
    pub archived: bool,
    pub added_at: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelVersion {
    pub id: i64,
    pub version: String,
    pub provider: String,
    pub algorithm: String,
    pub params: Value,
    pub metrics: Value,
    pub labels: Value,
    pub n_samples: i64,
    pub path: String,
    pub active: bool,
    pub created_at: String,
}

pub struct DatabaseManager {
    pub path: PathBuf,
    conn: Mutex<Connection>,
}

impl DatabaseManager {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Cannot create database folder '{}': {e}", parent.display()))?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("Cannot open SQLite database '{}': {e}", path.display()))?;
        Self::configure_and_init(&conn)?;
        Ok(Self {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
        })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        Self::configure_and_init(&conn)?;
        Ok(Self {
            path: PathBuf::from(":memory:"),
            conn: Mutex::new(conn),
        })
    }

    fn configure_and_init(conn: &Connection) -> Result<(), String> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(|e| e.to_string())?;
        let _ = conn.execute_batch("PRAGMA journal_mode = WAL;");
        conn.execute_batch(SCHEMA)
            .map_err(|e| format!("Failed to initialize SQLite schema: {e}"))?;
        Ok(())
    }

    // ---------------- experiments ----------------
    pub fn add_experiment(&self, mut rec: ExperimentRecord) -> Result<(), String> {
        if rec.created_at.is_empty() {
            rec.created_at = now_iso();
        }
        let arduino_json = serde_json::to_string(&rec.arduino_config).unwrap_or_else(|_| "{}".into());
        let stats_json = serde_json::to_string(&rec.stats).unwrap_or_else(|_| "{}".into());
        let features_json = serde_json::to_string(&rec.features).unwrap_or_else(|_| "{}".into());
        let pred_json: Option<String> = rec
            .prediction
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());

        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO experiments (
                id, analyte, volume_ml, duration_s, actual_duration_s, sampling_hz,
                started_at, csv_path, status, notes, arduino_config, stats, features,
                prediction, model_version, archived, source, created_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
            params![
                rec.id,
                rec.analyte,
                rec.volume_ml,
                rec.duration_s,
                rec.actual_duration_s,
                rec.sampling_hz,
                rec.started_at,
                rec.csv_path,
                rec.status,
                rec.notes,
                arduino_json,
                stats_json,
                features_json,
                pred_json,
                rec.model_version,
                rec.archived as i64,
                rec.source,
                rec.created_at,
            ],
        )
        .map_err(|e| format!("Failed to insert experiment: {e}"))?;
        tx.execute(
            "INSERT OR IGNORE INTO analytes(name, created_at) VALUES (?1, ?2)",
            params![rec.analyte, now_iso()],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn update_experiment_stats_features(
        &self,
        exp_id: &str,
        stats: &Value,
        features: &Value,
    ) -> Result<(), String> {
        let stats_json = serde_json::to_string(stats).unwrap_or_else(|_| "{}".into());
        let feats_json = serde_json::to_string(features).unwrap_or_else(|_| "{}".into());
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE experiments SET stats = ?1, features = ?2 WHERE id = ?3",
            params![stats_json, feats_json, exp_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn update_experiment_notes(&self, exp_id: &str, notes: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE experiments SET notes = ?1 WHERE id = ?2",
            params![notes, exp_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_experiment(&self, exp_id: &str) -> Result<Option<ExperimentRecord>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT * FROM experiments WHERE id = ?1",
            params![exp_id],
            ExperimentRecord::from_row,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn find_by_csv(&self, csv_path: &str) -> Result<Option<ExperimentRecord>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT * FROM experiments WHERE csv_path = ?1",
            params![csv_path],
            ExperimentRecord::from_row,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn list_experiments(&self, filter: &ExperimentFilter) -> Result<Vec<ExperimentRecord>, String> {
        let mut sql = String::from("SELECT * FROM experiments WHERE 1=1");
        let mut p: Vec<SqlValue> = Vec::new();

        let search = filter.search.trim();
        if !search.is_empty() {
            let pat = format!("%{search}%");
            sql.push_str(" AND (analyte LIKE ? OR id LIKE ? OR notes LIKE ?)");
            p.push(SqlValue::Text(pat.clone()));
            p.push(SqlValue::Text(pat.clone()));
            p.push(SqlValue::Text(pat));
        }
        if let Some(ref df) = filter.date_from {
            if !df.trim().is_empty() {
                sql.push_str(" AND substr(started_at,1,10) >= ?");
                p.push(SqlValue::Text(df.trim().to_string()));
            }
        }
        if let Some(ref dt) = filter.date_to {
            if !dt.trim().is_empty() {
                sql.push_str(" AND substr(started_at,1,10) <= ?");
                p.push(SqlValue::Text(dt.trim().to_string()));
            }
        }
        if let Some(vmin) = filter.vol_min {
            sql.push_str(" AND volume_ml >= ?");
            p.push(SqlValue::Real(vmin));
        }
        if let Some(vmax) = filter.vol_max {
            sql.push_str(" AND volume_ml <= ?");
            p.push(SqlValue::Real(vmax));
        }
        if !filter.include_archived {
            sql.push_str(" AND archived = 0");
        }

        match filter.sort.as_str() {
            "date_asc" => sql.push_str(" ORDER BY started_at ASC"),
            "analyte" => sql.push_str(" ORDER BY analyte COLLATE NOCASE, started_at DESC"),
            _ => sql.push_str(" ORDER BY started_at DESC"),
        }

        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params_from_iter(p.iter()), ExperimentRecord::from_row)
            .map_err(|e| e.to_string())?;
        let mut recs: Vec<ExperimentRecord> = Vec::new();
        for r in rows {
            recs.push(r.map_err(|e| e.to_string())?);
        }

        if filter.sort == "avg_adc_desc" || filter.sort == "avg_adc_asc" {
            let desc = filter.sort == "avg_adc_desc";
            recs.sort_by(|a, b| {
                let va = a
                    .stats
                    .get("avg_adc")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(f64::NEG_INFINITY);
                let vb = b
                    .stats
                    .get("avg_adc")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(f64::NEG_INFINITY);
                if desc {
                    vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    va.partial_cmp(&vb).unwrap_or(std::cmp::Ordering::Equal)
                }
            });
        }

        Ok(recs)
    }

    pub fn delete_experiment(&self, exp_id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM predictions WHERE experiment_id = ?1",
            params![exp_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM experiments WHERE id = ?1", params![exp_id])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn set_experiment_archived(&self, exp_id: &str, flag: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE experiments SET archived = ?1 WHERE id = ?2",
            params![flag as i64, exp_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ---------------- analytes ----------------
    pub fn add_analyte(&self, name: &str) -> Result<bool, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO analytes(name, created_at) VALUES (?1, ?2)",
                params![trimmed, now_iso()],
            )
            .map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    pub fn list_analytes(&self) -> Result<Vec<String>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT name FROM analytes ORDER BY name COLLATE NOCASE")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn analyte_in_use(&self, name: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let count: i64 = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM experiments WHERE analyte = ?1 COLLATE NOCASE) +
                        (SELECT COUNT(*) FROM reference_data WHERE analyte = ?1 COLLATE NOCASE)",
                params![name],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(count > 0)
    }

    pub fn remove_analyte(&self, name: &str) -> Result<bool, String> {
        if self.analyte_in_use(name)? {
            return Ok(false);
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM analytes WHERE name = ?1", params![name])
            .map_err(|e| e.to_string())?;
        Ok(true)
    }

    // ---------------- reference data ----------------
    #[allow(dead_code)]
    pub fn add_reference(
        &self,
        analyte: &str,
        features: &Value,
        source_experiment_id: &str,
        source_path: &str,
        volume_ml: Option<f64>,
        verified: bool,
        note: &str,
    ) -> Result<i64, String> {
        let a = analyte.trim();
        let fjson = serde_json::to_string(features).unwrap_or_else(|_| "{}".into());
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO analytes(name, created_at) VALUES (?1, ?2)",
            params![a, now_iso()],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO reference_data (
                analyte, features, source_experiment_id, source_path, volume_ml,
                verified, note, archived, added_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,0,?8)",
            params![
                a,
                fjson,
                source_experiment_id,
                source_path,
                volume_ml,
                verified as i64,
                note,
                now_iso()
            ],
        )
        .map_err(|e| e.to_string())?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(|e| e.to_string())?;
        Ok(id)
    }

    #[allow(dead_code)]
    pub fn list_references(&self, include_archived: bool) -> Result<Vec<ReferenceRecord>, String> {
        let sql = if include_archived {
            "SELECT * FROM reference_data ORDER BY id"
        } else {
            "SELECT * FROM reference_data WHERE archived = 0 ORDER BY id"
        };
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ReferenceRecord {
                    id: r.get("id")?,
                    analyte: r.get("analyte")?,
                    features: load_json_value(r.get("features")?, empty_obj()),
                    source_experiment_id: r
                        .get::<_, Option<String>>("source_experiment_id")?
                        .unwrap_or_default(),
                    source_path: r.get::<_, Option<String>>("source_path")?.unwrap_or_default(),
                    volume_ml: r.get("volume_ml")?,
                    verified: r.get::<_, i64>("verified")? != 0,
                    note: r.get::<_, Option<String>>("note")?.unwrap_or_default(),
                    archived: r.get::<_, i64>("archived")? != 0,
                    added_at: r.get::<_, Option<String>>("added_at")?.unwrap_or_default(),
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    // ---------------- maintenance ----------------
    pub fn backup_to(&self, dest_dir: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(dest_dir)
            .map_err(|e| format!("Cannot create backup folder '{}': {e}", dest_dir.display()))?;
        let filename = format!(
            "ebcn_backup_{}.sqlite",
            Local::now().format("%Y-%m-%d_%H-%M-%S")
        );
        let target = dest_dir.join(filename);
        let src = self.conn.lock().map_err(|e| e.to_string())?;
        let mut dst = Connection::open(&target)
            .map_err(|e| format!("Cannot create backup file '{}': {e}", target.display()))?;
        {
            let backup = Backup::new(&src, &mut dst)
                .map_err(|e| format!("SQLite backup init failed: {e}"))?;
            backup
                .run_to_completion(50, Duration::from_millis(5), None)
                .map_err(|e| format!("SQLite backup failed: {e}"))?;
        }
        Ok(target)
    }

    pub fn counts(&self) -> Result<HashMap<String, i64>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let exps: i64 = conn
            .query_row("SELECT COUNT(*) FROM experiments WHERE archived = 0", [], |r| r.get(0))
            .unwrap_or(0);
        let arch: i64 = conn
            .query_row("SELECT COUNT(*) FROM experiments WHERE archived = 1", [], |r| r.get(0))
            .unwrap_or(0);
        let analytes: i64 = conn
            .query_row("SELECT COUNT(*) FROM analytes", [], |r| r.get(0))
            .unwrap_or(0);
        let mut m = HashMap::new();
        m.insert("experiments".to_string(), exps);
        m.insert("archived".to_string(), arch);
        m.insert("analytes".to_string(), analytes);
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_rec(i: i32, analyte: &str, vol: f64, avg: f64) -> ExperimentRecord {
        ExperimentRecord {
            id: format!("E{i}"),
            analyte: analyte.to_string(),
            volume_ml: vol,
            duration_s: 10.0,
            actual_duration_s: 10.0,
            sampling_hz: 1.0,
            started_at: format!("2026-01-0{i}T10:00:00"),
            csv_path: format!("/tmp/{i}.csv"),
            status: "completed".to_string(),
            notes: String::new(),
            arduino_config: empty_obj(),
            stats: json!({ "avg_adc": avg }),
            features: empty_obj(),
            prediction: None,
            model_version: String::new(),
            archived: false,
            source: "recorded".to_string(),
            created_at: String::new(),
        }
    }

    #[test]
    fn test_crud_filter_sort_and_backup() {
        let db = DatabaseManager::open_in_memory().unwrap();
        db.add_experiment(sample_rec(1, "Cumene Hydroperoxide", 0.5, 300.0)).unwrap();
        db.add_experiment(sample_rec(2, "Hydroxane", 1.0, 100.0)).unwrap();
        db.add_experiment(sample_rec(3, "Hydroxane", 2.0, 200.0)).unwrap();

        assert_eq!(db.list_experiments(&ExperimentFilter::default()).unwrap().len(), 3);

        let f_search = ExperimentFilter {
            search: "hydrox".into(),
            ..Default::default()
        };
        let ids: Vec<String> = db.list_experiments(&f_search).unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, vec!["E3", "E2"]);

        let f_vol = ExperimentFilter {
            vol_min: Some(0.9),
            vol_max: Some(1.5),
            ..Default::default()
        };
        assert_eq!(db.list_experiments(&f_vol).unwrap()[0].id, "E2");

        let f_sort = ExperimentFilter {
            sort: "avg_adc_asc".into(),
            ..Default::default()
        };
        let sids: Vec<String> = db.list_experiments(&f_sort).unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(sids, vec!["E2", "E3", "E1"]);

        assert_eq!(db.find_by_csv("/tmp/2.csv").unwrap().unwrap().id, "E2");

        db.set_experiment_archived("E1", true).unwrap();
        assert_eq!(db.list_experiments(&ExperimentFilter::default()).unwrap().len(), 2);
        let f_arch = ExperimentFilter {
            include_archived: true,
            ..Default::default()
        };
        assert_eq!(db.list_experiments(&f_arch).unwrap().len(), 3);

        db.delete_experiment("E2").unwrap();
        assert!(db.get_experiment("E2").unwrap().is_none());
        assert!(db.list_analytes().unwrap().contains(&"Hydroxane".to_string()));

        let bk_dir = std::env::temp_dir().join(format!("ebcn_bk_{}", uuid::Uuid::new_v4()));
        let bk = db.backup_to(&bk_dir).unwrap();
        assert!(bk.exists());
        let _ = fs::remove_dir_all(&bk_dir);
    }
}
