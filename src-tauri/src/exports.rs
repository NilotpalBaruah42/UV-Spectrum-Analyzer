//! CSV experiment writer, metadata sidecar JSON, summary exports, and PNG/PDF graph export helpers.

use chrono::{DateTime, Local};
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::analysis::{group_datasets, GraphDataset, CSV_COLUMNS};
use crate::database::ExperimentRecord;
use crate::experiment::Reading;
use crate::storage::{atomic_write_bytes, atomic_write_text, unique_path};
use crate::validators::sanitize_name;

pub fn build_filename(analyte: &str, volume_ml: f64, when: &DateTime<Local>) -> String {
    format!(
        "EBCN_{}_{:.2}mL_{}.csv",
        sanitize_name(analyte, 40),
        volume_ml,
        when.format("%Y-%m-%d_%H-%M-%S")
    )
}

pub fn write_experiment_csv(
    directory: &Path,
    analyte: &str,
    volume_ml: f64,
    started: &DateTime<Local>,
    readings: &[Reading],
) -> Result<PathBuf, String> {
    let path = unique_path(&directory.join(build_filename(analyte, volume_ml, started)));
    let mut wtr = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    wtr.write_record(CSV_COLUMNS).map_err(|e| e.to_string())?;
    for r in readings {
        wtr.write_record([
            r.wall_csv_ts.as_str(),
            r.wall_date.as_str(),
            r.wall_time.as_str(),
            &format!("{:.3}", r.elapsed),
            &r.adc.to_string(),
            &format!("{:.5}", r.voltage),
        ])
        .map_err(|e| e.to_string())?;
    }
    let bytes = wtr.into_inner().map_err(|e| e.to_string())?;
    atomic_write_bytes(&path, &bytes)
        .map_err(|e| format!("Failed to write CSV '{}': {e}", path.display()))?;
    Ok(path)
}

pub fn write_metadata_json(csv_path: &Path, metadata: &Value) -> Result<PathBuf, String> {
    let path = csv_path.with_extension("json");
    let text = serde_json::to_string_pretty(metadata).map_err(|e| e.to_string())?;
    atomic_write_text(&path, &text)
        .map_err(|e| format!("Failed to write metadata JSON '{}': {e}", path.display()))?;
    Ok(path)
}

fn opt_num(v: Option<&Value>) -> String {
    match v {
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn export_records_summary(records: &[ExperimentRecord], path: &Path) -> Result<PathBuf, String> {
    let mut wtr = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    wtr.write_record([
        "Experiment ID",
        "Date",
        "Time",
        "Analyte",
        "Volume (mL)",
        "Duration (s)",
        "Sampling (Hz)",
        "Samples",
        "Average ADC",
        "Average Voltage (V)",
        "Baseline ADC",
        "Final ADC",
        "Min ADC",
        "Max ADC",
        "Std ADC",
        "Delta ADC",
        "Response (%)",
        "CSV file",
        "Notes",
    ])
    .map_err(|e| e.to_string())?;

    for r in records {
        let s = &r.stats;
        let date = r.started_at.get(..10).unwrap_or("");
        let time = r.started_at.get(11..19).unwrap_or("");
        let notes = r.notes.replace('\n', " ");
        wtr.write_record([
            r.id.as_str(),
            date,
            time,
            r.analyte.as_str(),
            &r.volume_ml.to_string(),
            &r.actual_duration_s.to_string(),
            &r.sampling_hz.to_string(),
            &opt_num(s.get("total_samples")),
            &opt_num(s.get("avg_adc")),
            &opt_num(s.get("avg_voltage")),
            &opt_num(s.get("baseline_adc")),
            &opt_num(s.get("final_adc")),
            &opt_num(s.get("min_adc")),
            &opt_num(s.get("max_adc")),
            &opt_num(s.get("std_adc")),
            &opt_num(s.get("delta_adc")),
            &opt_num(s.get("percent_response")),
            r.csv_path.as_str(),
            notes.as_str(),
        ])
        .map_err(|e| e.to_string())?;
    }
    let bytes = wtr.into_inner().map_err(|e| e.to_string())?;
    atomic_write_bytes(path, &bytes).map_err(|e| format!("Failed to export summary CSV: {e}"))?;
    Ok(path.to_path_buf())
}

pub fn export_analysis_csvs(datasets: &[GraphDataset], base_path: &Path) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let mut wtr = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    wtr.write_record([
        "Dataset",
        "Analyte",
        "Volume (mL)",
        "Samples",
        "Avg ADC",
        "Std ADC",
        "Min ADC",
        "Max ADC",
        "Baseline ADC",
        "Final ADC",
        "Delta ADC",
        "Response (%)",
        "Duration (s)",
    ])
    .map_err(|e| e.to_string())?;

    for d in datasets {
        let s = &d.stats;
        wtr.write_record([
            d.name.as_str(),
            d.analyte.as_str(),
            &d.volume_ml.map(|v| v.to_string()).unwrap_or_default(),
            &opt_num(s.get("total_samples")),
            &opt_num(s.get("avg_adc")),
            &opt_num(s.get("std_adc")),
            &opt_num(s.get("min_adc")),
            &opt_num(s.get("max_adc")),
            &opt_num(s.get("baseline_adc")),
            &opt_num(s.get("final_adc")),
            &opt_num(s.get("delta_adc")),
            &opt_num(s.get("percent_response")),
            &opt_num(s.get("duration_s")),
        ])
        .map_err(|e| e.to_string())?;
    }
    let main_bytes = wtr.into_inner().map_err(|e| e.to_string())?;
    atomic_write_bytes(base_path, &main_bytes).map_err(|e| e.to_string())?;

    let stem = base_path.file_stem().and_then(|s| s.to_str()).unwrap_or("analysis");
    let analyte_path = base_path.with_file_name(format!("{stem}_by_analyte.csv"));
    let volume_path = base_path.with_file_name(format!("{stem}_by_volume.csv"));

    write_group_csv(&analyte_path, "Analyte", &group_datasets(datasets, false))?;
    write_group_csv(&volume_path, "Volume (mL)", &group_datasets(datasets, true))?;

    Ok((base_path.to_path_buf(), analyte_path, volume_path))
}

fn write_group_csv(path: &Path, key_label: &str, rows: &[crate::analysis::GroupRow]) -> Result<(), String> {
    let mut wtr = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    wtr.write_record([
        key_label,
        "Experiments",
        "Mean of avg ADC",
        "Std of avg ADC",
        "Mean response (%)",
        "Std of response (%)",
    ])
    .map_err(|e| e.to_string())?;
    for r in rows {
        wtr.write_record([
            r.key.as_str(),
            &r.experiments.to_string(),
            &r.mean_avg_adc.map(|v| v.to_string()).unwrap_or_default(),
            &r.std_avg_adc.map(|v| v.to_string()).unwrap_or_default(),
            &r.mean_response.map(|v| v.to_string()).unwrap_or_default(),
            &r.std_response.map(|v| v.to_string()).unwrap_or_default(),
        ])
        .map_err(|e| e.to_string())?;
    }
    let bytes = wtr.into_inner().map_err(|e| e.to_string())?;
    atomic_write_bytes(path, &bytes).map_err(|e| e.to_string())
}

pub fn save_png_bytes(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let target = unique_path(path);
    atomic_write_bytes(&target, bytes).map_err(|e| format!("Failed to save PNG '{}': {e}", target.display()))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn test_filename_format() {
        let dt = Local.with_ymd_and_hms(2026, 12, 25, 18, 30, 45).unwrap();
        assert_eq!(
            build_filename("Cumene Hydroperoxide", 0.5, &dt),
            "EBCN_CumeneHydroperoxide_0.50mL_2026-12-25_18-30-45.csv"
        );
    }
}
