//! Dependency-free vector PDF 1.4 generator for scientific reports and graph exports.
//! Uses built-in Helvetica & Helvetica-Bold Type1 fonts and clean vector plotting primitives.

use chrono::Local;
use serde::Deserialize;
use std::fmt::Write as FmtWrite;
use std::path::Path;

use crate::analysis::{format_stat, moving_average, rolling_std, GraphDataset, TimeSeriesData, STAT_LABELS};
use crate::database::ExperimentRecord;
use crate::storage::atomic_write_bytes;

#[derive(Debug, Clone, Deserialize)]
pub struct GraphOptions {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub xlabel: String,
    #[serde(default)]
    pub ylabel: String,
    #[serde(default = "default_win")]
    pub window: usize,
    #[serde(default = "default_true")]
    pub grid: bool,
    #[serde(default = "default_true")]
    pub legend: bool,
    #[serde(default = "default_light")]
    pub theme: String,
    #[serde(default)]
    pub colors: Vec<Option<String>>,
}

fn default_win() -> usize { 5 }
fn default_true() -> bool { true }
fn default_light() -> String { "light".to_string() }

struct PdfBuilder {
    pages: Vec<String>,
}

fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mapped = match ch {
            'Δ' => "d",
            'µ' | 'μ' => "u",
            '²' => "2",
            '±' => "+/-",
            '—' | '–' | '−' => "-",
            '…' => "...",
            '×' => "x",
            '°' => " deg",
            c if c.is_ascii() => {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '(' => out.push_str("\\("),
                    ')' => out.push_str("\\)"),
                    '\r' | '\n' => out.push(' '),
                    _ => out.push(c),
                }
                continue;
            }
            _ => "?",
        };
        out.push_str(mapped);
    }
    out
}

fn hex_to_rgb(hex: &str) -> (f64, f64, f64) {
    let h = hex.trim().trim_start_matches('#');
    if h.len() == 6 {
        let r = u8::from_str_radix(&h[0..2], 16).unwrap_or(0) as f64 / 255.0;
        let g = u8::from_str_radix(&h[2..4], 16).unwrap_or(0) as f64 / 255.0;
        let b = u8::from_str_radix(&h[4..6], 16).unwrap_or(0) as f64 / 255.0;
        (r, g, b)
    } else {
        (0.06, 0.09, 0.16)
    }
}

fn light_palette(i: usize) -> &'static str {
    const COLS: [&str; 8] = [
        "#0E7490", "#6D28D9", "#15803D", "#B45309", "#B91C1C", "#BE185D", "#1D4ED8", "#4D7C0F",
    ];
    COLS[i % COLS.len()]
}

fn dark_palette(i: usize) -> &'static str {
    const COLS: [&str; 8] = [
        "#E8E4DA", "#BDBDBD", "#8E8E8E", "#FFFFFF", "#686868", "#D0CCC2", "#A5A5A5", "#777777",
    ];
    COLS[i % COLS.len()]
}

impl PdfBuilder {
    fn build(&self, page_w: f64, page_h: f64, title: &str, author: &str) -> Vec<u8> {
        let mut objects: Vec<String> = Vec::new();
        // 1: Catalog, 2: Pages, 3: Helvetica, 4: Helvetica-Bold, 5: Info
        let page_count = self.pages.len();
        let first_page_id = 6;
        let mut kids = Vec::new();
        for i in 0..page_count {
            kids.push(format!("{} 0 R", first_page_id + i * 2));
        }

        objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        objects.push(format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            page_count
        ));
        objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string());
        objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_string());
        objects.push(format!(
            "<< /Title ({}) /Author ({}) /Creator (UV Spectrum Analyzer) >>",
            pdf_escape(title),
            pdf_escape(author)
        ));

        for (i, content) in self.pages.iter().enumerate() {
            let content_id = first_page_id + i * 2 + 1;
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {content_id} 0 R >>"
            ));
            objects.push(format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                content.len(),
                content
            ));
        }

        let mut buf = Vec::<u8>::new();
        buf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
        let mut offsets = vec![0usize];
        for (idx, obj) in objects.iter().enumerate() {
            offsets.push(buf.len());
            let _ = write!(buf_str_wrap(&mut buf), "{} 0 obj\n{}\nendobj\n", idx + 1, obj);
        }
        let xref_pos = buf.len();
        let _ = writeln!(buf_str_wrap(&mut buf), "xref");
        let _ = writeln!(buf_str_wrap(&mut buf), "0 {}", objects.len() + 1);
        let _ = writeln!(buf_str_wrap(&mut buf), "0000000000 65535 f ");
        for off in offsets.iter().skip(1) {
            let _ = writeln!(buf_str_wrap(&mut buf), "{off:010} 00000 n ");
        }
        let _ = write!(
            buf_str_wrap(&mut buf),
            "trailer\n<< /Size {} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{}\n%%EOF\n",
            objects.len() + 1,
            xref_pos
        );
        buf
    }
}

struct ByteFmt<'a>(&'a mut Vec<u8>);
fn buf_str_wrap(b: &mut Vec<u8>) -> ByteFmt<'_> { ByteFmt(b) }
impl<'a> FmtWrite for ByteFmt<'a> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

fn draw_text(s: &mut String, font: &str, size: f64, x: f64, y: f64, rgb: (f64, f64, f64), text: &str) {
    let _ = writeln!(
        s,
        "q {:.3} {:.3} {:.3} rg BT /{font} {size:.2} Tf 1 0 0 1 {x:.2} {y:.2} Tm ({}) Tj ET Q",
        rgb.0,
        rgb.1,
        rgb.2,
        pdf_escape(text)
    );
}

fn draw_rect(s: &mut String, x: f64, y: f64, w: f64, h: f64, fill: Option<(f64, f64, f64)>, stroke: Option<(f64, f64, f64)>, lw: f64) {
    let _ = write!(s, "q ");
    if let Some((r, g, b)) = fill {
        let _ = write!(s, "{r:.3} {g:.3} {b:.3} rg ");
    }
    if let Some((r, g, b)) = stroke {
        let _ = write!(s, "{r:.3} {g:.3} {b:.3} RG {lw:.2} w ");
    }
    let op = match (fill.is_some(), stroke.is_some()) {
        (true, true) => "B",
        (true, false) => "f",
        (false, true) => "S",
        _ => "n",
    };
    let _ = writeln!(s, "{x:.2} {y:.2} {w:.2} {h:.2} re {op} Q");
}

fn draw_line(s: &mut String, x1: f64, y1: f64, x2: f64, y2: f64, rgb: (f64, f64, f64), lw: f64) {
    let _ = writeln!(
        s,
        "q {:.3} {:.3} {:.3} RG {lw:.2} w {x1:.2} {y1:.2} m {x2:.2} {y2:.2} l S Q",
        rgb.0, rgb.1, rgb.2
    );
}

fn nice_range(mut min_v: f64, mut max_v: f64) -> (f64, f64) {
    if !min_v.is_finite() || !max_v.is_finite() {
        return (0.0, 1.0);
    }
    if (max_v - min_v).abs() < 1e-12 {
        min_v -= 1.0;
        max_v += 1.0;
    } else {
        let pad = (max_v - min_v) * 0.06;
        min_v -= pad;
        max_v += pad;
    }
    (min_v, max_v)
}

fn fmt_tick(v: f64) -> String {
    if v.abs() >= 100.0 || (v - v.round()).abs() < 1e-6 {
        format!("{v:.0}")
    } else if v.abs() >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.3}")
    }
}

fn draw_chart_on_stream(
    s: &mut String,
    kind: &str,
    datasets: &[GraphDataset],
    opts: &GraphOptions,
    bx: f64,
    by: f64,
    bw: f64,
    bh: f64,
) {
    let is_light = opts.theme != "dark";
    let bg = if is_light { (1.0, 1.0, 1.0) } else { (0.0, 0.0, 0.0) };
    let grid_c = if is_light { hex_to_rgb("#CBD5E1") } else { hex_to_rgb("#292929") };
    let text_c = if is_light { hex_to_rgb("#0F172A") } else { hex_to_rgb("#E8E4DA") };
    let spine_c = if is_light { hex_to_rgb("#64748B") } else { hex_to_rgb("#555555") };

    draw_rect(s, bx, by, bw, bh, Some(bg), None, 0.0);

    let ml = 54.0;
    let mr = 16.0;
    let mt = 26.0;
    let mb = if kind.contains("Comparison") || kind == "Box Plot" { 52.0 } else { 36.0 };
    let px = bx + ml;
    let py = by + mb;
    let pw = (bw - ml - mr).max(40.0);
    let ph = (bh - mt - mb).max(40.0);

    let title = if opts.title.trim().is_empty() { kind } else { opts.title.trim() };
    draw_text(s, "F2", 10.5, px + 4.0, by + bh - 16.0, text_c, title);

    let active: Vec<(usize, &GraphDataset)> = datasets
        .iter()
        .enumerate()
        .filter(|(_, d)| d.enabled && !d.adc.is_empty())
        .collect();

    if active.is_empty() {
        draw_rect(s, px, py, pw, ph, Some(bg), Some(spine_c), 0.7);
        draw_text(s, "F1", 9.0, px + pw * 0.4, py + ph * 0.5, text_c, "No experiment selected");
        return;
    }

    let color_of = |idx: usize| -> (f64, f64, f64) {
        if let Some(Some(ref hex)) = opts.colors.get(idx) {
            if !hex.trim().is_empty() {
                return hex_to_rgb(hex);
            }
        }
        let hex = if is_light { light_palette(idx) } else { dark_palette(idx) };
        hex_to_rgb(hex)
    };

    let mut default_xlabel = "Elapsed time (s)";
    let mut default_ylabel = "ADC (counts)";

    if kind == "Average ADC Comparison" || kind == "Percentage Response Comparison" {
        default_xlabel = "Experiment";
        default_ylabel = if kind == "Average ADC Comparison" {
            "Average ADC (counts)"
        } else {
            "Response (%)"
        };
        let vals: Vec<f64> = active
            .iter()
            .map(|(_, d)| {
                let key = if kind == "Average ADC Comparison" { "avg_adc" } else { "percent_response" };
                d.stats.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0)
            })
            .collect();
        let errs: Vec<f64> = active
            .iter()
            .map(|(_, d)| d.stats.get("std_adc").and_then(|v| v.as_f64()).unwrap_or(0.0))
            .collect();
        let mut ymin = vals.iter().copied().fold(0.0_f64, f64::min);
        let mut ymax = vals.iter().copied().fold(0.0_f64, f64::max);
        if kind == "Average ADC Comparison" {
            for (v, e) in vals.iter().zip(errs.iter()) {
                ymin = ymin.min(v - e);
                ymax = ymax.max(v + e);
            }
        }
        let (ymin, ymax) = nice_range(ymin.min(0.0), ymax);
        draw_axes_grid(s, px, py, pw, ph, 0.0, active.len() as f64, ymin, ymax, opts.grid, false, grid_c, spine_c, text_c);
        let y_to_pt = |y: f64| py + (y - ymin) / (ymax - ymin) * ph;
        let zero_y = y_to_pt(0.0);
        let slot = pw / active.len() as f64;
        let bar_w = slot * 0.56;
        for (k, (orig_i, d)) in active.iter().enumerate() {
            let v = vals[k];
            let cx = px + (k as f64 + 0.5) * slot;
            let x0 = cx - bar_w * 0.5;
            let y1 = y_to_pt(v);
            let rect_y = zero_y.min(y1);
            let rect_h = (y1 - zero_y).abs().max(0.5);
            draw_rect(s, x0, rect_y, bar_w, rect_h, Some(color_of(*orig_i)), None, 0.0);
            if kind == "Average ADC Comparison" && errs[k] > 0.0 {
                let ye0 = y_to_pt(v - errs[k]);
                let ye1 = y_to_pt(v + errs[k]);
                draw_line(s, cx, ye0, cx, ye1, text_c, 0.8);
                draw_line(s, cx - 4.0, ye0, cx + 4.0, ye0, text_c, 0.8);
                draw_line(s, cx - 4.0, ye1, cx + 4.0, ye1, text_c, 0.8);
            } else if kind == "Percentage Response Comparison" {
                draw_text(s, "F1", 7.0, x0, y1 + 3.0, text_c, &format!("{v:.2}%"));
            }
            let short_name: String = d.name.chars().take(16).collect();
            draw_text(s, "F1", 6.5, x0, py - 12.0, text_c, &short_name);
        }
    } else if kind == "Histogram" {
        default_ylabel = "Number of samples";
        let min_a = active.iter().flat_map(|(_, d)| d.adc.iter().copied()).fold(f64::INFINITY, f64::min);
        let max_a = active.iter().flat_map(|(_, d)| d.adc.iter().copied()).fold(f64::NEG_INFINITY, f64::max);
        let (xmin, xmax) = if (max_a - min_a).abs() < 1e-9 { (min_a - 1.0, max_a + 1.0) } else { (min_a, max_a) };
        let bins = 24usize;
        let step = (xmax - xmin) / bins as f64;
        let mut hists = Vec::new();
        let mut max_c = 1.0_f64;
        for (_, d) in &active {
            let mut h = vec![0usize; bins];
            for &v in &d.adc {
                let bi = (((v - xmin) / step).floor() as isize).clamp(0, bins as isize - 1) as usize;
                h[bi] += 1;
            }
            for &c in &h {
                max_c = max_c.max(c as f64);
            }
            hists.push(h);
        }
        let (_, ymax) = nice_range(0.0, max_c);
        draw_axes_grid(s, px, py, pw, ph, xmin, xmax, 0.0, ymax, opts.grid, true, grid_c, spine_c, text_c);
        let bw_slot = pw / bins as f64;
        for (k, (orig_i, _)) in active.iter().enumerate() {
            let col = color_of(*orig_i);
            for (bi, &cnt) in hists[k].iter().enumerate() {
                if cnt == 0 { continue; }
                let x0 = px + bi as f64 * bw_slot;
                let bh_px = cnt as f64 / ymax * ph;
                draw_rect(s, x0, py, bw_slot, bh_px, Some(col), Some(bg), 0.3);
            }
        }
    } else if kind == "Box Plot" {
        default_xlabel = "Experiment";
        let min_a = active.iter().flat_map(|(_, d)| d.adc.iter().copied()).fold(f64::INFINITY, f64::min);
        let max_a = active.iter().flat_map(|(_, d)| d.adc.iter().copied()).fold(f64::NEG_INFINITY, f64::max);
        let (ymin, ymax) = nice_range(min_a, max_a);
        draw_axes_grid(s, px, py, pw, ph, 0.0, active.len() as f64, ymin, ymax, opts.grid, false, grid_c, spine_c, text_c);
        let y_to_pt = |y: f64| py + (y - ymin) / (ymax - ymin) * ph;
        let slot = pw / active.len() as f64;
        let box_w = slot * 0.45;
        for (k, (orig_i, d)) in active.iter().enumerate() {
            let mut vals = d.adc.clone();
            vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let n = vals.len();
            let q = |p: f64| -> f64 {
                let pos = p * (n.saturating_sub(1)) as f64;
                let lo = pos.floor() as usize;
                let hi = pos.ceil() as usize;
                let frac = pos - lo as f64;
                vals[lo] * (1.0 - frac) + vals[hi] * frac
            };
            let q1 = q(0.25);
            let med = q(0.5);
            let q3 = q(0.75);
            let iqr = q3 - q1;
            let wlo = vals.iter().copied().find(|&v| v >= q1 - 1.5 * iqr).unwrap_or(vals[0]);
            let whi = vals.iter().copied().rev().find(|&v| v <= q3 + 1.5 * iqr).unwrap_or(vals[n - 1]);
            let cx = px + (k as f64 + 0.5) * slot;
            draw_line(s, cx, y_to_pt(wlo), cx, y_to_pt(q1), text_c, 0.8);
            draw_line(s, cx, y_to_pt(q3), cx, y_to_pt(whi), text_c, 0.8);
            draw_line(s, cx - box_w * 0.25, y_to_pt(wlo), cx + box_w * 0.25, y_to_pt(wlo), text_c, 0.8);
            draw_line(s, cx - box_w * 0.25, y_to_pt(whi), cx + box_w * 0.25, y_to_pt(whi), text_c, 0.8);
            let yq1 = y_to_pt(q1);
            let yq3 = y_to_pt(q3);
            draw_rect(s, cx - box_w * 0.5, yq1, box_w, (yq3 - yq1).max(1.0), Some(color_of(*orig_i)), Some(text_c), 0.7);
            draw_line(s, cx - box_w * 0.5, y_to_pt(med), cx + box_w * 0.5, y_to_pt(med), text_c, 1.3);
            let short_name: String = d.name.chars().take(16).collect();
            draw_text(s, "F1", 6.5, cx - box_w * 0.5, py - 12.0, text_c, &short_name);
        }
    } else {
        // Line / scatter time-series charts
        let mut series: Vec<(usize, String, Vec<f64>, Vec<f64>)> = Vec::new();
        for (orig_i, d) in &active {
            let t = d.elapsed_s.clone();
            let y: Vec<f64> = if kind == "Voltage vs Time" {
                default_ylabel = "Voltage (V)";
                d.voltage.iter().map(|v| v.unwrap_or(f64::NAN)).collect()
            } else if kind.starts_with("Comparative") {
                default_ylabel = "dADC from baseline (counts)";
                let base = d.stats.get("baseline_adc").and_then(|v| v.as_f64()).unwrap_or_else(|| {
                    let k = (d.adc.len() / 10).max(1);
                    d.adc[..k].iter().sum::<f64>() / k as f64
                });
                d.adc.iter().map(|a| a - base).collect()
            } else if kind == "Moving Average" {
                moving_average(&d.adc, opts.window.max(1))
            } else if kind == "ADC Variation Over Time" {
                default_ylabel = "Rolling std. dev. (counts)";
                rolling_std(&d.adc, opts.window.max(2))
            } else {
                d.adc.clone()
            };
            series.push((*orig_i, d.name.clone(), t, y));
        }

        let mut xmin = f64::INFINITY;
        let mut xmax = f64::NEG_INFINITY;
        let mut ymin = f64::INFINITY;
        let mut ymax = f64::NEG_INFINITY;
        for (_, _, xs, ys) in &series {
            for (&x, &y) in xs.iter().zip(ys.iter()) {
                if x.is_finite() && y.is_finite() {
                    xmin = xmin.min(x);
                    xmax = xmax.max(x);
                    ymin = ymin.min(y);
                    ymax = ymax.max(y);
                }
            }
        }
        let (xmin, xmax) = nice_range(xmin, xmax);
        let (ymin, ymax) = nice_range(ymin, ymax);
        draw_axes_grid(s, px, py, pw, ph, xmin, xmax, ymin, ymax, opts.grid, true, grid_c, spine_c, text_c);
        let x_to_pt = |x: f64| px + (x - xmin) / (xmax - xmin) * pw;
        let y_to_pt = |y: f64| py + (y - ymin) / (ymax - ymin) * ph;

        for (orig_i, _, xs, ys) in &series {
            let col = color_of(*orig_i);
            let pts: Vec<(f64, f64)> = xs
                .iter()
                .zip(ys.iter())
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .map(|(&x, &y)| (x_to_pt(x), y_to_pt(y)))
                .collect();
            if pts.is_empty() { continue; }
            if kind == "Scatter Plot (ADC vs Time)" {
                for &(x, y) in &pts {
                    draw_rect(s, x - 1.2, y - 1.2, 2.4, 2.4, Some(col), None, 0.0);
                }
            } else {
                let _ = write!(s, "q {:.3} {:.3} {:.3} RG 1.15 w ", col.0, col.1, col.2);
                let _ = write!(s, "{:.2} {:.2} m ", pts[0].0, pts[0].1);
                for &(x, y) in pts.iter().skip(1) {
                    let _ = write!(s, "{x:.2} {y:.2} l ");
                }
                let _ = writeln!(s, "S Q");
            }
        }

        if opts.legend && !series.is_empty() {
            let mut ly = py + ph - 12.0;
            for (orig_i, name, _, _) in series.iter().take(6) {
                let col = color_of(*orig_i);
                let short: String = name.chars().take(28).collect();
                draw_line(s, px + pw - 140.0, ly + 2.5, px + pw - 128.0, ly + 2.5, col, 1.5);
                draw_text(s, "F1", 6.5, px + pw - 124.0, ly, text_c, &short);
                ly -= 9.5;
            }
        }
    }

    let xlab = if opts.xlabel.trim().is_empty() { default_xlabel } else { opts.xlabel.trim() };
    let ylab = if opts.ylabel.trim().is_empty() { default_ylabel } else { opts.ylabel.trim() };
    draw_text(s, "F1", 8.0, px + pw * 0.42, by + 8.0, text_c, xlab);
    let _ = writeln!(
        s,
        "q {:.3} {:.3} {:.3} rg BT /F1 8.00 Tf 0 1 -1 0 {:.2} {:.2} Tm ({}) Tj ET Q",
        text_c.0,
        text_c.1,
        text_c.2,
        bx + 12.0,
        py + ph * 0.35,
        pdf_escape(ylab)
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_axes_grid(
    s: &mut String,
    px: f64,
    py: f64,
    pw: f64,
    ph: f64,
    xmin: f64,
    xmax: f64,
    ymin: f64,
    ymax: f64,
    grid: bool,
    x_ticks: bool,
    grid_c: (f64, f64, f64),
    spine_c: (f64, f64, f64),
    text_c: (f64, f64, f64),
) {
    let ny = 5;
    for i in 0..=ny {
        let frac = i as f64 / ny as f64;
        let y = py + frac * ph;
        let val = ymin + frac * (ymax - ymin);
        if grid {
            draw_line(s, px, y, px + pw, y, grid_c, 0.45);
        }
        draw_text(s, "F1", 7.0, px - 36.0, y - 2.5, text_c, &fmt_tick(val));
    }
    if x_ticks {
        let nx = 6;
        for i in 0..=nx {
            let frac = i as f64 / nx as f64;
            let x = px + frac * pw;
            let val = xmin + frac * (xmax - xmin);
            if grid {
                draw_line(s, x, py, x, py + ph, grid_c, 0.45);
            }
            draw_text(s, "F1", 7.0, x - 10.0, py - 11.0, text_c, &fmt_tick(val));
        }
    }
    draw_rect(s, px, py, pw, ph, None, Some(spine_c), 0.75);
}

pub fn export_graph_pdf(
    kind: &str,
    datasets: &[GraphDataset],
    opts: &GraphOptions,
    out_path: &Path,
) -> Result<(), String> {
    let w = 841.89; // A4 landscape
    let h = 595.28;
    let mut stream = String::new();
    let is_light = opts.theme != "dark";
    let bg = if is_light { (1.0, 1.0, 1.0) } else { (0.0, 0.0, 0.0) };
    draw_rect(&mut stream, 0.0, 0.0, w, h, Some(bg), None, 0.0);
    draw_chart_on_stream(&mut stream, kind, datasets, opts, 24.0, 24.0, w - 48.0, h - 48.0);
    let builder = PdfBuilder { pages: vec![stream] };
    let bytes = builder.build(w, h, kind, "UV Spectrum Analyzer");
    atomic_write_bytes(out_path, &bytes).map_err(|e| format!("Failed to write PDF: {e}"))
}

pub fn generate_report_pdf(
    record: &ExperimentRecord,
    ts: &TimeSeriesData,
    out_path: &Path,
    app_name: &str,
    app_version: &str,
) -> Result<(), String> {
    let w = 595.28; // A4 portrait
    let h = 841.89;
    let margin = 48.0;
    let cw = w - 2.0 * margin;
    let navy = hex_to_rgb("#0F172A");
    let grid = hex_to_rgb("#94A3B8");
    let head = hex_to_rgb("#E2E8F0");
    let muted = hex_to_rgb("#475569");
    let text_c = (0.08, 0.08, 0.10);

    let add_footer = |s: &mut String, page_num: usize| {
        draw_text(
            s,
            "F1",
            7.5,
            margin,
            26.0,
            muted,
            &format!("{app_name} v{app_version} - Experiment {}", record.id),
        );
        draw_text(s, "F1", 7.5, w - margin - 34.0, 26.0, muted, &format!("Page {page_num}"));
    };

    // --- Page 1: Header + Metadata + Statistics ---
    let mut p1 = String::new();
    let mut y = h - 48.0;
    draw_text(&mut p1, "F2", 17.0, margin, y, navy, app_name);
    y -= 16.0;
    draw_text(&mut p1, "F1", 9.5, margin, y, text_c, "UV optical measurement - experiment report");
    y -= 12.0;
    draw_text(
        &mut p1,
        "F1",
        8.0,
        margin,
        y,
        muted,
        &format!("Generated {}", Local::now().format("%Y-%m-%d %H:%M:%S")),
    );
    y -= 24.0;

    draw_text(&mut p1, "F2", 11.5, margin, y, navy, "1. Experiment");
    y -= 8.0;
    let csv_name = Path::new(&record.csv_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("-");
    let date_s = record.started_at.get(..10).unwrap_or("");
    let time_s = record.started_at.get(11..19).unwrap_or("");
    let dur = if record.actual_duration_s > 0.0 {
        record.actual_duration_s
    } else {
        record.stats.get("duration_s").and_then(|v| v.as_f64()).unwrap_or(0.0)
    };
    let meta_rows = [
        ("Experiment ID", record.id.clone()),
        ("Date", date_s.to_string()),
        ("Time", time_s.to_string()),
        ("Analyte", record.analyte.clone()),
        ("Analyte volume", format!("{} mL", record.volume_ml)),
        ("Configured duration", format!("{} s", record.duration_s)),
        ("Recorded duration", format!("{dur:.2} s")),
        ("Sampling rate", format!("{} Hz", record.sampling_hz)),
        ("Status", record.status.clone()),
        ("Raw data file", csv_name.to_string()),
    ];
    let row_h = 16.0;
    let col1 = 135.0;
    let col2 = cw - col1;
    for (k, v) in &meta_rows {
        y -= row_h;
        draw_rect(&mut p1, margin, y, col1, row_h, Some(head), Some(grid), 0.45);
        draw_rect(&mut p1, margin + col1, y, col2, row_h, None, Some(grid), 0.45);
        draw_text(&mut p1, "F2", 8.2, margin + 5.0, y + 4.8, text_c, k);
        draw_text(&mut p1, "F1", 8.2, margin + col1 + 5.0, y + 4.8, text_c, v);
    }

    y -= 24.0;
    draw_text(&mut p1, "F2", 11.5, margin, y, navy, "2. Calculated statistics");
    y -= 8.0;
    let sc1 = 225.0;
    let sc2 = 135.0;
    let sc3 = cw - sc1 - sc2;
    y -= row_h;
    draw_rect(&mut p1, margin, y, cw, row_h, Some(head), Some(grid), 0.45);
    draw_text(&mut p1, "F2", 8.3, margin + 5.0, y + 4.8, text_c, "Parameter");
    draw_text(&mut p1, "F2", 8.3, margin + sc1 + 5.0, y + 4.8, text_c, "Value");
    draw_text(&mut p1, "F2", 8.3, margin + sc1 + sc2 + 5.0, y + 4.8, text_c, "Unit");
    for def in &STAT_LABELS {
        let (label, val, unit) = format_stat(def, &record.stats);
        y -= row_h;
        draw_rect(&mut p1, margin, y, sc1, row_h, None, Some(grid), 0.4);
        draw_rect(&mut p1, margin + sc1, y, sc2, row_h, None, Some(grid), 0.4);
        draw_rect(&mut p1, margin + sc1 + sc2, y, sc3, row_h, None, Some(grid), 0.4);
        draw_text(&mut p1, "F1", 8.2, margin + 5.0, y + 4.8, text_c, &label);
        draw_text(&mut p1, "F1", 8.2, margin + sc1 + 5.0, y + 4.8, text_c, &val);
        draw_text(&mut p1, "F1", 8.2, margin + sc1 + sc2 + 5.0, y + 4.8, text_c, &unit);
    }

    y -= 14.0;
    let base_method = record
        .stats
        .get("baseline_method")
        .and_then(|v| v.as_str())
        .unwrap_or("n/a");
    draw_text(
        &mut p1,
        "F1",
        7.8,
        margin,
        y,
        muted,
        &format!("Baseline: {base_method}. Std. deviation & variance are sample statistics (n-1)."),
    );
    y -= 11.0;
    draw_text(
        &mut p1,
        "F1",
        7.8,
        margin,
        y,
        muted,
        "Response (%) = (final ADC - baseline ADC) / baseline ADC x 100.",
    );
    if let Some(notes_arr) = record.stats.get("notes").and_then(|v| v.as_array()) {
        for n in notes_arr.iter().take(4) {
            if let Some(ns) = n.as_str() {
                y -= 11.0;
                draw_text(&mut p1, "F1", 7.8, margin, y, muted, &format!("Note: {ns}"));
            }
        }
    }
    add_footer(&mut p1, 1);

    // --- Page 2: Graphs + Notes ---
    let mut p2 = String::new();
    let mut y2 = h - 48.0;
    draw_text(&mut p2, "F2", 11.5, margin, y2, navy, "3. Graphs");
    y2 -= 12.0;

    let ds = GraphDataset {
        name: format!("{} {} mL", record.analyte, record.volume_ml),
        analyte: record.analyte.clone(),
        volume_ml: Some(record.volume_ml),
        stats: record.stats.clone(),
        exp_id: record.id.clone(),
        path: record.csv_path.clone(),
        enabled: true,
        elapsed_s: ts.elapsed_s.clone(),
        adc: ts.adc.clone(),
        voltage: ts.voltage.iter().map(|v| if v.is_finite() { Some(*v) } else { None }).collect(),
    };
    let opts = GraphOptions {
        title: String::new(),
        xlabel: String::new(),
        ylabel: String::new(),
        window: 5,
        grid: true,
        legend: false,
        theme: "light".to_string(),
        colors: Vec::new(),
    };
    let chart_h = 198.0;
    let kinds: Vec<&str> = if ts.adc.len() >= 10 {
        vec!["ADC vs Time", "Voltage vs Time", "Moving Average"]
    } else {
        vec!["ADC vs Time", "Voltage vs Time"]
    };
    for kind in kinds {
        y2 -= chart_h;
        draw_chart_on_stream(&mut p2, kind, std::slice::from_ref(&ds), &opts, margin, y2, cw, chart_h);
        y2 -= 14.0;
    }

    y2 -= 8.0;
    draw_text(&mut p2, "F2", 11.5, margin, y2, navy, "4. Experimental notes");
    y2 -= 14.0;
    let notes_text = if record.notes.trim().is_empty() {
        "None.".to_string()
    } else {
        record.notes.clone()
    };
    for line in notes_text.lines().take(6) {
        draw_text(&mut p2, "F1", 8.8, margin, y2, text_c, line);
        y2 -= 12.0;
    }
    add_footer(&mut p2, 2);

    let builder = PdfBuilder {
        pages: vec![p1, p2],
    };
    let bytes = builder.build(w, h, &format!("Experiment report {}", record.id), app_name);
    atomic_write_bytes(out_path, &bytes).map_err(|e| format!("Failed to write PDF report: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::compute_statistics;
    use serde_json::json;

    #[test]
    fn test_pdf_generation_for_report_and_all_graphs() {
        let dir = std::env::temp_dir().join(format!("ebcn_pdf_{}", uuid::Uuid::new_v4()));
        let t: Vec<f64> = (0..61).map(|i| i as f64).collect();
        let adc: Vec<f64> = t.iter().map(|&x| 500.0 + 25.0 * (1.0 - (-x / 15.0).exp())).collect();
        let v: Vec<f64> = adc.iter().map(|a| a / 1023.0 * 5.0).collect();
        let stats = compute_statistics(&t, &adc, Some(&v), 5.0);
        let ts = TimeSeriesData { elapsed_s: t.clone(), adc: adc.clone(), voltage: v.clone(), timestamps: vec![] };
        let rec = ExperimentRecord {
            id: "EXP-TEST".into(),
            analyte: "TestAnalyte".into(),
            volume_ml: 0.5,
            duration_s: 60.0,
            actual_duration_s: 60.0,
            sampling_hz: 1.0,
            started_at: "2026-01-01T10:00:00".into(),
            csv_path: "x.csv".into(),
            status: "completed".into(),
            notes: "Sample note".into(),
            arduino_config: json!({}),
            stats: stats.clone(),
            features: json!({}),
            prediction: None,
            model_version: String::new(),
            archived: false,
            source: "recorded".into(),
            created_at: String::new(),
        };
        let rep = dir.join("report.pdf");
        generate_report_pdf(&rec, &ts, &rep, "UV Spectrum Analyzer", "1.0.0").unwrap();
        let bytes = std::fs::read(&rep).unwrap();
        assert_eq!(&bytes[..4], b"%PDF");

        let ds = GraphDataset {
            name: "A 0.5 mL".into(),
            analyte: "A".into(),
            volume_ml: Some(0.5),
            stats,
            exp_id: "EXP-TEST".into(),
            path: "x.csv".into(),
            enabled: true,
            elapsed_s: t,
            adc,
            voltage: v.into_iter().map(Some).collect(),
        };
        let opts = GraphOptions {
            title: String::new(),
            xlabel: String::new(),
            ylabel: String::new(),
            window: 5,
            grid: true,
            legend: true,
            theme: "light".into(),
            colors: vec![],
        };
        for kind in crate::analysis::GRAPH_KINDS {
            let p = dir.join(format!("{}.pdf", crate::validators::sanitize_name(kind, 24)));
            export_graph_pdf(kind, std::slice::from_ref(&ds), &opts, &p).unwrap();
            let gb = std::fs::read(&p).unwrap();
            assert_eq!(&gb[..4], b"%PDF");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
