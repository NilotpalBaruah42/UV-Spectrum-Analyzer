//! Input validation and filename sanitization helpers.

use regex::Regex;
use std::sync::OnceLock;

#[allow(dead_code)]
pub fn parse_float(
    text: &str,
    name: &str,
    min_value: Option<f64>,
    max_value: Option<f64>,
) -> Result<f64, String> {
    let cleaned = text.trim().replace(',', ".");
    let value: f64 = cleaned
        .parse()
        .map_err(|_| format!("{name} must be a number."))?;
    if !value.is_finite() {
        return Err(format!("{name} must be a finite number."));
    }
    if let Some(min_v) = min_value {
        if value < min_v {
            return Err(format!("{name} must be at least {min_v}."));
        }
    }
    if let Some(max_v) = max_value {
        if value > max_v {
            return Err(format!("{name} must be at most {max_v}."));
        }
    }
    Ok(value)
}

/// Make a string safe for use inside a file name (letters, digits, `-` and `_`).
pub fn sanitize_name(name: &str, max_len: usize) -> String {
    static WS_RE: OnceLock<Regex> = OnceLock::new();
    static BAD_RE: OnceLock<Regex> = OnceLock::new();
    let ws = WS_RE.get_or_init(|| Regex::new(r"\s+").unwrap());
    let bad = BAD_RE.get_or_init(|| Regex::new(r"[^A-Za-z0-9_-]+").unwrap());

    let no_ws = ws.replace_all(name.trim(), "");
    let cleaned = bad.replace_all(&no_ws, "");
    let s = if cleaned.is_empty() {
        "Unknown"
    } else {
        cleaned.as_ref()
    };
    s.chars().take(max_len).collect()
}

pub fn clean_analyte(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_name() {
        assert_eq!(sanitize_name("Cumene Hydroperoxide", 40), "CumeneHydroperoxide");
        assert_eq!(sanitize_name("  !@#  ", 40), "Unknown");
        assert_eq!(sanitize_name("A/B:C*1", 40), "ABC1");
        assert_eq!(sanitize_name("long_name_12345", 5), "long_");
    }

    #[test]
    fn test_clean_analyte() {
        assert_eq!(clean_analyte("  Cumene   Hydroperoxide \t "), "Cumene Hydroperoxide");
    }
}
