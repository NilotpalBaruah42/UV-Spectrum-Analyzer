//! Deterministic signal processing, statistics, feature extraction, and CSV loading.
//! Definitions match the original Python `analysis/` modules:
//!   baseline ADC  = mean ADC of the first `baseline_seconds` of the recording
//!                   (if span < 3 * baseline_seconds: mean of the first 10% of samples)
//!   initial ADC   = first reading
//!   final ADC     = last reading
//!   delta ADC     = final ADC - baseline ADC
//!   response (%)  = delta ADC / baseline ADC * 100 (undefined if baseline == 0)
//!   std / variance are SAMPLE statistics (ddof = 1).

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use crate::database::DatabaseManager;

pub const CSV_COLUMNS: [&str; 6] = [
    "Timestamp",
    "Date",
    "Time",
    "Elapsed Time (s)",
    "ADC",
    "Voltage (V)",
];

pub const GRAPH_KINDS: [&str; 10] = [
    "ADC vs Time",
    "Voltage vs Time",
    "Average ADC Comparison",
    "Comparative Response Curves (ΔADC vs Time)",
    "Percentage Response Comparison",
    "Moving Average",
    "Histogram",
    "Box Plot",
    "Scatter Plot (ADC vs Time)",
    "ADC Variation Over Time",
];

pub struct StatDef {
    pub key: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub decimals: Option<usize>, // None = integer
}

pub const STAT_LABELS: [StatDef; 16] = [
    StatDef { key: "total_samples", label: "Total samples", unit: "", decimals: None },
    StatDef { key: "avg_adc", label: "Average ADC", unit: "counts", decimals: Some(3) },
    StatDef { key: "avg_voltage", label: "Average voltage", unit: "V", decimals: Some(5) },
    StatDef { key: "initial_adc", label: "Initial ADC (first reading)", unit: "counts", decimals: Some(0) },
    StatDef { key: "baseline_adc", label: "Baseline ADC", unit: "counts", decimals: Some(3) },
    StatDef { key: "final_adc", label: "Final ADC (last reading)", unit: "counts", decimals: Some(0) },
    StatDef { key: "min_adc", label: "Minimum ADC", unit: "counts", decimals: Some(0) },
    StatDef { key: "max_adc", label: "Maximum ADC", unit: "counts", decimals: Some(0) },
    StatDef { key: "std_adc", label: "Standard deviation", unit: "counts", decimals: Some(4) },
    StatDef { key: "var_adc", label: "Variance", unit: "counts²", decimals: Some(4) },
    StatDef { key: "delta_adc", label: "ΔADC (final - baseline)", unit: "counts", decimals: Some(3) },
    StatDef { key: "percent_response", label: "Response", unit: "%", decimals: Some(4) },
    StatDef { key: "duration_s", label: "Recording duration", unit: "s", decimals: Some(3) },
    StatDef { key: "avg_interval_s", label: "Average sampling interval", unit: "s", decimals: Some(4) },
    StatDef { key: "max_interval_s", label: "Maximum sampling interval", unit: "s", decimals: Some(4) },
    StatDef { key: "min_interval_s", label: "Minimum sampling interval", unit: "s", decimals: Some(4) },
];

#[cfg(test)]
pub const FEATURE_NAMES: [&str; 16] = [
    "avg_adc",
    "avg_voltage",
    "initial_adc",
    "final_adc",
    "adc_variation",
    "percent_response",
    "max_adc",
    "min_adc",
    "std_adc",
    "rise_time_s",
    "slope_adc_per_s",
    "auc_adc_s",
    "resp_25",
    "resp_50",
    "resp_75",
    "resp_100",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeSeriesData {
    pub elapsed_s: Vec<f64>,
    pub adc: Vec<f64>,
    pub voltage: Vec<f64>, // NaN entries serialized as null in JSON when needed
    #[serde(default)]
    pub timestamps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphDataset {
    pub name: String,
    pub analyte: String,
    pub volume_ml: Option<f64>,
    pub stats: Value,
    pub exp_id: String,
    pub path: String,
    pub enabled: bool,
    pub elapsed_s: Vec<f64>,
    pub adc: Vec<f64>,
    pub voltage: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupRow {
    pub key: String,
    pub experiments: usize,
    pub mean_avg_adc: Option<f64>,
    pub std_avg_adc: Option<f64>,
    pub mean_response: Option<f64>,
    pub std_response: Option<f64>,
}

fn finite_opt(x: f64) -> Option<f64> {
    if x.is_finite() {
        Some(x)
    } else {
        None
    }
}

pub fn format_stat(def: &StatDef, stats: &Value) -> (String, String, String) {
    let v = stats.get(def.key);
    let val_str = match v {
        None | Some(Value::Null) => "n/a".to_string(),
        Some(val) => match def.decimals {
            None => {
                if let Some(i) = val.as_i64() {
                    format!("{i}")
                } else if let Some(f) = val.as_f64() {
                    format!("{:.0}", f)
                } else {
                    val.to_string()
                }
            }
            Some(d) => {
                if let Some(f) = val.as_f64() {
                    format!("{f:.d$}")
                } else {
                    val.to_string()
                }
            }
        },
    };
    (def.label.to_string(), val_str, def.unit.to_string())
}

pub fn clean_arrays(
    elapsed: &[f64],
    adc: &[f64],
    voltage: Option<&[f64]>,
) -> (Vec<f64>, Vec<f64>, Vec<f64>, usize) {
    let len = elapsed.len().min(adc.len());
    let mut ce = Vec::with_capacity(len);
    let mut ca = Vec::with_capacity(len);
    let mut cv = Vec::with_capacity(len);
    let mut invalid = 0usize;
    for i in 0..len {
        let e = elapsed[i];
        let a = adc[i];
        let v = voltage.and_then(|arr| arr.get(i).copied()).unwrap_or(f64::NAN);
        if e.is_finite() && a.is_finite() {
            ce.push(e);
            ca.push(a);
            cv.push(v);
        } else {
            invalid += 1;
        }
    }
    (ce, ca, cv, invalid)
}

pub fn baseline_window(elapsed: &[f64], baseline_seconds: f64) -> usize {
    let n = elapsed.len();
    if n == 0 {
        return 0;
    }
    let t0 = elapsed[0];
    let span = elapsed[n - 1] - t0;
    if baseline_seconds > 0.0 && span >= 3.0 * baseline_seconds {
        let count = elapsed.iter().filter(|&&t| (t - t0) <= baseline_seconds).count();
        count.max(1)
    } else {
        ((0.1 * n as f64).ceil() as usize).max(1)
    }
}

pub fn compute_baseline(elapsed: &[f64], adc: &[f64], baseline_seconds: f64) -> (f64, usize, String) {
    if adc.is_empty() || elapsed.is_empty() {
        return (f64::NAN, 0, "no data".to_string());
    }
    let k = baseline_window(elapsed, baseline_seconds).min(adc.len());
    let span = elapsed[elapsed.len() - 1] - elapsed[0];
    let method = if baseline_seconds > 0.0 && span >= 3.0 * baseline_seconds {
        format!("mean of first {} s ({k} samples)", format_compact(baseline_seconds))
    } else {
        format!("mean of first 10 % of samples ({k} samples)")
    };
    let mean = adc[..k].iter().sum::<f64>() / k as f64;
    (mean, k, method)
}

fn format_compact(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{:.0}", v)
    } else {
        format!("{v}")
    }
}

fn sample_mean_var_std(vals: &[f64]) -> (f64, Option<f64>, Option<f64>) {
    let n = vals.len();
    if n == 0 {
        return (f64::NAN, None, None);
    }
    let mean = vals.iter().sum::<f64>() / n as f64;
    if n <= 1 {
        return (mean, None, None);
    }
    let var = vals.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (n - 1) as f64;
    (mean, Some(var), Some(var.sqrt()))
}

pub fn compute_statistics(
    elapsed: &[f64],
    adc: &[f64],
    voltage: Option<&[f64]>,
    baseline_seconds: f64,
) -> Value {
    let (el, ad, vt, invalid) = clean_arrays(elapsed, adc, voltage);
    let n = ad.len();
    let mut notes: Vec<String> = Vec::new();
    let mut map = Map::new();
    map.insert("total_samples".into(), json!(n));
    map.insert("invalid_samples".into(), json!(invalid));

    if n == 0 {
        notes.push("No valid readings.".to_string());
        map.insert("notes".into(), json!(notes));
        return Value::Object(map);
    }

    let (base, k, method) = compute_baseline(&el, &ad, baseline_seconds);
    let final_adc = ad[n - 1];
    let delta = final_adc - base;
    let (avg_adc, var_opt, std_opt) = sample_mean_var_std(&ad);
    let finite_v: Vec<f64> = vt.iter().copied().filter(|x| x.is_finite()).collect();
    let avg_v = if finite_v.is_empty() {
        None
    } else {
        finite_opt(finite_v.iter().sum::<f64>() / finite_v.len() as f64)
    };
    let min_adc = ad.iter().copied().fold(f64::INFINITY, f64::min);
    let max_adc = ad.iter().copied().fold(f64::NEG_INFINITY, f64::max);

    map.insert("avg_adc".into(), json!(finite_opt(avg_adc)));
    map.insert("avg_voltage".into(), json!(avg_v));
    map.insert("initial_adc".into(), json!(finite_opt(ad[0])));
    map.insert("baseline_adc".into(), json!(finite_opt(base)));
    map.insert("baseline_method".into(), json!(method));
    map.insert("baseline_samples".into(), json!(k));
    map.insert("final_adc".into(), json!(finite_opt(final_adc)));
    map.insert("min_adc".into(), json!(finite_opt(min_adc)));
    map.insert("max_adc".into(), json!(finite_opt(max_adc)));
    map.insert("std_adc".into(), json!(std_opt.and_then(finite_opt)));
    map.insert("var_adc".into(), json!(var_opt.and_then(finite_opt)));
    map.insert("delta_adc".into(), json!(finite_opt(delta)));
    map.insert("duration_s".into(), json!(finite_opt(el[n - 1] - el[0])));

    if base == 0.0 {
        map.insert("percent_response".into(), Value::Null);
        notes.push("Baseline ADC is zero: percentage response is undefined.".to_string());
    } else {
        map.insert("percent_response".into(), json!(finite_opt(delta / base * 100.0)));
    }

    if n > 1 {
        let mut sum_d = 0.0;
        let mut min_d = f64::INFINITY;
        let mut max_d = f64::NEG_INFINITY;
        for w in el.windows(2) {
            let d = w[1] - w[0];
            sum_d += d;
            if d < min_d {
                min_d = d;
            }
            if d > max_d {
                max_d = d;
            }
        }
        map.insert("avg_interval_s".into(), json!(finite_opt(sum_d / (n - 1) as f64)));
        map.insert("max_interval_s".into(), json!(finite_opt(max_d)));
        map.insert("min_interval_s".into(), json!(finite_opt(min_d)));
    } else {
        map.insert("avg_interval_s".into(), Value::Null);
        map.insert("max_interval_s".into(), Value::Null);
        map.insert("min_interval_s".into(), Value::Null);
        notes.push("Only one reading: interval statistics unavailable.".to_string());
    }

    if invalid > 0 {
        notes.push(format!(
            "{invalid} invalid reading(s) were excluded from the statistics."
        ));
    }
    if n < 3 {
        notes.push("Very few samples: statistics are not reliable.".to_string());
    }

    map.insert("notes".into(), json!(notes));
    Value::Object(map)
}

fn trapz(y: &[f64], x: &[f64]) -> f64 {
    if x.len() < 2 || y.len() < 2 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 1..x.len().min(y.len()) {
        sum += (y[i] + y[i - 1]) * 0.5 * (x[i] - x[i - 1]);
    }
    sum
}

fn linear_slope(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len().min(y.len());
    if n < 2 {
        return 0.0;
    }
    let xm = x[..n].iter().sum::<f64>() / n as f64;
    let ym = y[..n].iter().sum::<f64>() / n as f64;
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..n {
        let dx = x[i] - xm;
        num += dx * (y[i] - ym);
        den += dx * dx;
    }
    if den.abs() < 1e-18 {
        0.0
    } else {
        num / den
    }
}

pub fn extract_features(
    elapsed: &[f64],
    adc: &[f64],
    voltage: Option<&[f64]>,
    baseline_seconds: f64,
) -> Result<Value, String> {
    let (el, ad, vt, _) = clean_arrays(elapsed, adc, voltage);
    let n = ad.len();
    if n < 3 {
        return Err("At least 3 valid readings are required to extract features.".to_string());
    }
    let t0 = el[0];
    let t: Vec<f64> = el.iter().map(|x| x - t0).collect();
    let total = t[n - 1];
    let k = baseline_window(&el, baseline_seconds).min(n);
    let base = ad[..k].iter().sum::<f64>() / k as f64;
    let final_m = ad[n - k..].iter().sum::<f64>() / k as f64;
    let delta = final_m - base;
    let pct = if base != 0.0 {
        finite_opt(delta / base * 100.0)
    } else {
        None
    };

    let slope = if total > 0.0 {
        linear_slope(&t, &ad)
    } else {
        0.0
    };

    // Population std of baseline window matches np.std(adc[:k]) (ddof=0)
    let noise = if k > 1 {
        let v = ad[..k].iter().map(|x| (x - base) * (x - base)).sum::<f64>() / k as f64;
        v.sqrt()
    } else {
        0.0
    };

    let mut rise: Option<f64> = None;
    if delta.abs() >= (2.0 * noise).max(1.0) {
        let frac: Vec<f64> = ad.iter().map(|x| (x - base) / delta).collect();
        let i10 = frac.iter().position(|&f| f >= 0.1);
        let i90 = frac.iter().position(|&f| f >= 0.9);
        if let (Some(a), Some(b)) = (i10, i90) {
            if t[b] >= t[a] {
                rise = finite_opt(t[b] - t[a]);
            }
        }
    }

    let resp_at = |p: f64| -> f64 {
        if total <= 0.0 {
            return 0.0;
        }
        let matching: Vec<f64> = if p >= 100.0 {
            t.iter()
                .zip(ad.iter())
                .filter(|(&ti, _)| ti >= 0.9 * total)
                .map(|(_, &ai)| ai)
                .collect()
        } else {
            let c = p / 100.0 * total;
            t.iter()
                .zip(ad.iter())
                .filter(|(&ti, _)| (ti - c).abs() <= 0.05 * total)
                .map(|(_, &ai)| ai)
                .collect()
        };
        if !matching.is_empty() {
            matching.iter().sum::<f64>() / matching.len() as f64 - base
        } else {
            let target = p / 100.0 * total;
            let (idx, _) = t
                .iter()
                .enumerate()
                .min_by(|a, b| (a.1 - target).abs().partial_cmp(&(b.1 - target).abs()).unwrap())
                .unwrap_or((0, &0.0));
            ad[idx] - base
        }
    };

    let (avg_adc, _, std_opt) = sample_mean_var_std(&ad);
    let finite_v: Vec<f64> = vt.iter().copied().filter(|x| x.is_finite()).collect();
    let avg_v = if finite_v.is_empty() {
        None
    } else {
        finite_opt(finite_v.iter().sum::<f64>() / finite_v.len() as f64)
    };
    let max_adc = ad.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_adc = ad.iter().copied().fold(f64::INFINITY, f64::min);
    let shifted: Vec<f64> = ad.iter().map(|x| x - base).collect();

    Ok(json!({
        "avg_adc": finite_opt(avg_adc),
        "avg_voltage": avg_v,
        "initial_adc": finite_opt(base),
        "final_adc": finite_opt(final_m),
        "adc_variation": finite_opt(max_adc - min_adc),
        "percent_response": pct,
        "max_adc": finite_opt(max_adc),
        "min_adc": finite_opt(min_adc),
        "std_adc": std_opt.and_then(finite_opt),
        "rise_time_s": rise,
        "slope_adc_per_s": finite_opt(slope),
        "auc_adc_s": finite_opt(trapz(&shifted, &t)),
        "resp_25": finite_opt(resp_at(25.0)),
        "resp_50": finite_opt(resp_at(50.0)),
        "resp_75": finite_opt(resp_at(75.0)),
        "resp_100": finite_opt(resp_at(100.0)),
    }))
}

pub fn moving_average(values: &[f64], window: usize) -> Vec<f64> {
    if values.is_empty() {
        return Vec::new();
    }
    let w = window.max(1).min(values.len());
    if w <= 1 {
        return values.to_vec();
    }
    let left_pad = w / 2;
    let mut out = Vec::with_capacity(values.len());
    for i in 0..values.len() {
        let mut sum = 0.0;
        for j in 0..w {
            let idx = (i + j).saturating_sub(left_pad).min(values.len() - 1);
            sum += values[idx];
        }
        out.push(sum / w as f64);
    }
    out
}

pub fn rolling_std(values: &[f64], window: usize) -> Vec<f64> {
    let w = window.max(2);
    let mut out = Vec::with_capacity(values.len());
    for i in 0..values.len() {
        let start = (i + 1).saturating_sub(w);
        let slice = &values[start..=i];
        let finite: Vec<f64> = slice.iter().copied().filter(|x| x.is_finite()).collect();
        if finite.len() < 2 {
            out.push(f64::NAN);
        } else {
            let (_, _, s) = sample_mean_var_std(&finite);
            out.push(s.unwrap_or(f64::NAN));
        }
    }
    out
}

fn find_col(headers: &[String], keys: &[&str]) -> Option<usize> {
    for (i, h) in headers.iter().enumerate() {
        let low = h.to_lowercase();
        if keys.iter().all(|k| low.contains(k)) {
            return Some(i);
        }
    }
    None
}

fn detect_delimiter(sample_line: &str) -> u8 {
    let commas = sample_line.matches(',').count();
    let semis = sample_line.matches(';').count();
    let tabs = sample_line.matches('\t').count();
    if tabs > commas && tabs >= semis {
        b'\t'
    } else if semis > commas {
        b';'
    } else {
        b','
    }
}

pub fn load_experiment_csv(path: &Path) -> Result<TimeSeriesData, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Cannot read '{}': {e}", path.display()))?;
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(&content);
    let non_comment: String = stripped
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let first_line = non_comment.lines().next().unwrap_or("");
    if first_line.is_empty() {
        return Err(format!(
            "'{}' contains no valid readings.",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    let delim = detect_delimiter(first_line);

    let mut rdr = csv::ReaderBuilder::new()
        .delimiter(delim)
        .flexible(true)
        .from_reader(non_comment.as_bytes());
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| format!("Cannot parse CSV header: {e}"))?
        .iter()
        .map(|s| s.trim().to_string())
        .collect();

    let c_adc = find_col(&headers, &["adc"]).ok_or_else(|| {
        format!(
            "'{}': no ADC column found (columns: {}).",
            path.file_name().unwrap_or_default().to_string_lossy(),
            headers.join(", ")
        )
    })?;
    let c_el = find_col(&headers, &["elapsed"]).or_else(|| find_col(&headers, &["time", "(s)"]));
    let c_v = find_col(&headers, &["volt"]);
    let c_ts = find_col(&headers, &["timestamp"]);

    if c_el.is_none() && c_ts.is_none() {
        return Err(format!(
            "'{}': no elapsed-time or timestamp column found.",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }

    let mut elapsed_s = Vec::new();
    let mut adc = Vec::new();
    let mut voltage = Vec::new();
    let mut timestamps = Vec::new();
    let mut first_ts: Option<chrono::NaiveDateTime> = None;

    for rec_res in rdr.records() {
        let rec = match rec_res {
            Ok(r) => r,
            Err(_) => continue,
        };
        let adc_val: f64 = match rec.get(c_adc).and_then(|s| s.trim().parse().ok()) {
            Some(v) => v,
            None => continue,
        };
        if !adc_val.is_finite() {
            continue;
        }
        let ts_str = c_ts
            .and_then(|i| rec.get(i))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let el_val: f64 = if let Some(ci) = c_el {
            match rec.get(ci).and_then(|s| s.trim().parse().ok()) {
                Some(v) => v,
                None => continue,
            }
        } else {
            let parsed = parse_naive_ts(&ts_str);
            match parsed {
                Some(dt) => {
                    let t0 = *first_ts.get_or_insert(dt);
                    (dt - t0).num_milliseconds() as f64 / 1000.0
                }
                None => continue,
            }
        };
        if !el_val.is_finite() {
            continue;
        }
        let v_val: f64 = c_v
            .and_then(|i| rec.get(i))
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(f64::NAN);

        elapsed_s.push(el_val);
        adc.push(adc_val);
        voltage.push(v_val);
        if !ts_str.is_empty() {
            timestamps.push(ts_str);
        }
    }

    if adc.is_empty() {
        return Err(format!(
            "'{}' contains no valid readings.",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }

    Ok(TimeSeriesData {
        elapsed_s,
        adc,
        voltage,
        timestamps,
    })
}

pub fn parse_naive_ts(s: &str) -> Option<chrono::NaiveDateTime> {
    let trimmed = s.trim();
    for fmt in &[
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(dt);
        }
    }
    None
}

pub fn infer_metadata(path: &Path) -> (Option<String>, Option<f64>) {
    let side = path.with_extension("json");
    if side.exists() {
        if let Ok(text) = fs::read_to_string(&side) {
            if let Ok(meta) = serde_json::from_str::<Value>(&text) {
                let a = meta.get("analyte").and_then(|v| v.as_str()).map(String::from);
                let v = meta.get("volume_ml").and_then(|v| v.as_f64());
                if a.is_some() || v.is_some() {
                    return (a, v);
                }
            }
        }
    }
    static NAME_RE: OnceLock<Regex> = OnceLock::new();
    let re = NAME_RE.get_or_init(|| {
        Regex::new(r"(?i)^EBCN_(?P<analyte>.+?)_(?P<vol>\d+(?:\.\d+)?)mL_\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2}")
            .unwrap()
    });
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if let Some(caps) = re.captures(fname) {
        let a = caps.name("analyte").map(|m| m.as_str().to_string());
        let v = caps.name("vol").and_then(|m| m.as_str().parse::<f64>().ok());
        return (a, v);
    }
    (None, None)
}

pub fn dataset_from_csv(
    path: &Path,
    db: Option<&DatabaseManager>,
    baseline_seconds: f64,
) -> Result<GraphDataset, String> {
    let ts = load_experiment_csv(path)?;
    let path_str = path.to_string_lossy().to_string();
    let mut exp_id = String::new();
    let mut analyte_opt: Option<String> = None;
    let mut vol_opt: Option<f64> = None;

    if let Some(d) = db {
        if let Ok(Some(rec)) = d.find_by_csv(&path_str) {
            exp_id = rec.id;
            analyte_opt = Some(rec.analyte);
            vol_opt = Some(rec.volume_ml);
        }
    }
    if analyte_opt.is_none() {
        let (a, v) = infer_metadata(path);
        analyte_opt = a;
        if vol_opt.is_none() {
            vol_opt = v;
        }
    }
    let analyte = analyte_opt.unwrap_or_else(|| "Unknown".to_string());
    let stats = compute_statistics(&ts.elapsed_s, &ts.adc, Some(&ts.voltage), baseline_seconds);
    let vol_str = vol_opt
        .map(|v| format!(" {} mL", format_compact(v)))
        .unwrap_or_default();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let short_stem = if stem.len() > 19 {
        &stem[stem.len() - 19..]
    } else {
        stem
    };
    let name = if !exp_id.is_empty() {
        format!("{analyte}{vol_str} [{exp_id}]")
    } else {
        format!("{analyte}{vol_str} ({short_stem})")
    };

    let voltage = ts.voltage.into_iter().map(finite_opt).collect();
    Ok(GraphDataset {
        name,
        analyte,
        volume_ml: vol_opt,
        stats,
        exp_id,
        path: path_str,
        enabled: true,
        elapsed_s: ts.elapsed_s,
        adc: ts.adc,
        voltage,
    })
}

pub fn apply_view_filter(
    ds: &GraphDataset,
    t_min: Option<f64>,
    t_max: Option<f64>,
    adc_min: Option<f64>,
    adc_max: Option<f64>,
    baseline_seconds: f64,
) -> Option<GraphDataset> {
    let mut el = Vec::new();
    let mut ad = Vec::new();
    let mut vt = Vec::new();
    let mut vt_raw = Vec::new();
    for i in 0..ds.elapsed_s.len().min(ds.adc.len()) {
        let t = ds.elapsed_s[i];
        let a = ds.adc[i];
        if let Some(v) = t_min {
            if t < v {
                continue;
            }
        }
        if let Some(v) = t_max {
            if t > v {
                continue;
            }
        }
        if let Some(v) = adc_min {
            if a < v {
                continue;
            }
        }
        if let Some(v) = adc_max {
            if a > v {
                continue;
            }
        }
        el.push(t);
        ad.push(a);
        let vo = ds.voltage.get(i).copied().flatten();
        vt.push(vo);
        vt_raw.push(vo.unwrap_or(f64::NAN));
    }
    if ad.is_empty() {
        return None;
    }
    let stats = compute_statistics(&el, &ad, Some(&vt_raw), baseline_seconds);
    Some(GraphDataset {
        name: ds.name.clone(),
        analyte: ds.analyte.clone(),
        volume_ml: ds.volume_ml,
        stats,
        exp_id: ds.exp_id.clone(),
        path: ds.path.clone(),
        enabled: ds.enabled,
        elapsed_s: el,
        adc: ad,
        voltage: vt,
    })
}

pub fn group_datasets(datasets: &[GraphDataset], by_volume: bool) -> Vec<GroupRow> {
    let mut groups: BTreeMap<String, (Vec<f64>, Vec<f64>, usize)> = BTreeMap::new();
    for ds in datasets {
        let key = if by_volume {
            match ds.volume_ml {
                Some(v) => format_compact(v),
                None => continue,
            }
        } else {
            ds.analyte.clone()
        };
        let entry = groups.entry(key).or_insert_with(|| (Vec::new(), Vec::new(), 0));
        entry.2 += 1;
        if let Some(avg) = ds.stats.get("avg_adc").and_then(|v| v.as_f64()) {
            if avg.is_finite() {
                entry.0.push(avg);
            }
        }
        if let Some(resp) = ds.stats.get("percent_response").and_then(|v| v.as_f64()) {
            if resp.is_finite() {
                entry.1.push(resp);
            }
        }
    }
    let mut rows: Vec<GroupRow> = groups
        .into_iter()
        .map(|(key, (avgs, resps, count))| {
            let (ma, _, sa) = if avgs.is_empty() {
                (f64::NAN, None, None)
            } else {
                sample_mean_var_std(&avgs)
            };
            let (mr, _, sr) = if resps.is_empty() {
                (f64::NAN, None, None)
            } else {
                sample_mean_var_std(&resps)
            };
            GroupRow {
                key,
                experiments: count,
                mean_avg_adc: finite_opt(ma),
                std_avg_adc: sa.and_then(finite_opt),
                mean_response: finite_opt(mr),
                std_response: sr.and_then(finite_opt),
            }
        })
        .collect();
    if by_volume {
        rows.sort_by(|a, b| {
            let va = a.key.parse::<f64>().unwrap_or(0.0);
            let vb = b.key.parse::<f64>().unwrap_or(0.0);
            va.partial_cmp(&vb).unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_statistics_known_values() {
        let t: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let mut adc = vec![500.0; 100];
        for v in adc[90..].iter_mut() {
            *v = 550.0;
        }
        let v: Vec<f64> = adc.iter().map(|a| a / 1023.0 * 5.0).collect();
        let s = compute_statistics(&t, &adc, Some(&v), 5.0);
        assert_eq!(s["total_samples"].as_u64().unwrap(), 100);
        assert!((s["baseline_adc"].as_f64().unwrap() - 500.0).abs() < 1e-6);
        assert_eq!(s["final_adc"].as_f64().unwrap(), 550.0);
        assert!((s["delta_adc"].as_f64().unwrap() - 50.0).abs() < 1e-6);
        assert!((s["percent_response"].as_f64().unwrap() - 10.0).abs() < 1e-6);
        assert!((s["avg_adc"].as_f64().unwrap() - 505.0).abs() < 1e-6);
        assert!((s["avg_interval_s"].as_f64().unwrap() - 1.0).abs() < 1e-6);
        assert!((s["duration_s"].as_f64().unwrap() - 99.0).abs() < 1e-6);
    }

    #[test]
    fn test_zero_baseline_and_invalid() {
        let s = compute_statistics(&[0.0, 1.0, 2.0, 3.0], &[0.0, 0.0, 5.0, f64::NAN], None, 5.0);
        assert_eq!(s["total_samples"].as_u64().unwrap(), 3);
        assert_eq!(s["invalid_samples"].as_u64().unwrap(), 1);
        assert!(s["percent_response"].is_null());
        let empty = compute_statistics(&[], &[], None, 5.0);
        assert_eq!(empty["total_samples"].as_u64().unwrap(), 0);
    }

    #[test]
    fn test_baseline_short_recording_10_percent() {
        let t: Vec<f64> = (0..12).map(|i| i as f64).collect();
        let adc: Vec<f64> = (0..12).map(|i| i as f64 + 100.0).collect();
        let (base, k, _) = compute_baseline(&t, &adc, 5.0);
        assert_eq!(k, 2);
        assert!((base - 100.5).abs() < 1e-6);
    }

    #[test]
    fn test_features() {
        let t: Vec<f64> = (0..121).map(|i| i as f64 * 0.5).collect();
        let adc: Vec<f64> = t.iter().map(|&ti| 400.0 + 100.0 * (1.0 - (-ti / 10.0).exp())).collect();
        let v: Vec<f64> = adc.iter().map(|a| a / 1023.0 * 5.0).collect();
        let f = extract_features(&t, &adc, Some(&v), 5.0).unwrap();
        let obj = f.as_object().unwrap();
        for name in FEATURE_NAMES {
            assert!(obj.contains_key(name), "missing feature {name}");
        }
        assert!(f["final_adc"].as_f64().unwrap() > f["initial_adc"].as_f64().unwrap());
        assert!(f["slope_adc_per_s"].as_f64().unwrap() > 0.0);
        assert!(f["auc_adc_s"].as_f64().unwrap() > 0.0);
        assert!(f["rise_time_s"].as_f64().unwrap() > 0.0);
        assert!(extract_features(&[0.0, 1.0], &[1.0, 2.0], None, 5.0).is_err());
    }

    #[test]
    fn test_moving_average_and_rolling_std() {
        let ma = moving_average(&[1.0, 2.0, 3.0, 4.0, 5.0], 3);
        assert_eq!(ma.len(), 5);
        assert!((ma[2] - 3.0).abs() < 1e-9);
        let rs = rolling_std(&[10.0, 10.0, 12.0, 12.0], 3);
        assert!(rs[0].is_nan());
        assert!((rs[1] - 0.0).abs() < 1e-9);
        assert!(rs[2] > 0.0);
    }
}
