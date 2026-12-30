//! Application settings persisted locally as JSON in `app.path().app_config_dir()`.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::storage::atomic_write_text;

pub const APP_NAME: &str = "UV Spectrum Analyzer";
pub const APP_VERSION: &str = "1.0.0";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // Hardware
    pub com_port: String,
    pub baud_rate: u32,
    pub serial_timeout: f64,
    pub auto_connect: bool,
    pub adc_vref: f64,
    pub adc_max: u32,
    pub init_command: String,
    // Experiment
    pub default_sampling_hz: f64,
    pub default_hours: u32,
    pub default_minutes: u32,
    pub default_seconds: u32,
    pub baseline_seconds: f64,
    // Storage ("" = derive from storage_root)
    pub storage_root: String,
    pub db_path: String,
    pub csv_dir: String,
    pub reports_dir: String,
    pub backup_dir: String,
    // Graphs
    pub graph_default_kind: String,
    pub graph_show_grid: bool,
    pub graph_show_legend: bool,
    pub graph_moving_avg_window: usize,
    pub export_dpi: u32,
    pub export_light_theme: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            com_port: String::new(),
            baud_rate: 9600,
            serial_timeout: 3.0,
            auto_connect: true,
            adc_vref: 5.0,
            adc_max: 1023,
            init_command: String::new(),
            default_sampling_hz: 1.0,
            default_hours: 0,
            default_minutes: 1,
            default_seconds: 0,
            baseline_seconds: 5.0,
            storage_root: String::new(),
            db_path: String::new(),
            csv_dir: String::new(),
            reports_dir: String::new(),
            backup_dir: String::new(),
            graph_default_kind: "ADC vs Time".to_string(),
            graph_show_grid: true,
            graph_show_legend: true,
            graph_moving_avg_window: 5,
            export_dpi: 300,
            export_light_theme: true,
        }
    }
}

pub struct SettingsManager {
    pub path: PathBuf,
    pub default_storage_root: PathBuf,
    pub settings: Settings,
}

impl SettingsManager {
    /// `config_dir` and `default_storage_root` must be resolved via Tauri's `app.path()`.
    pub fn load_or_default(config_dir: &Path, default_storage_root: PathBuf) -> Self {
        let _ = fs::create_dir_all(config_dir);
        let path = config_dir.join("settings.json");
        let mut settings = Settings::default();
        settings.storage_root = default_storage_root.to_string_lossy().to_string();

        if path.exists() {
            match fs::read_to_string(&path) {
                Ok(text) => match serde_json::from_str::<Settings>(&text) {
                    Ok(mut loaded) => {
                        if loaded.storage_root.trim().is_empty() {
                            loaded.storage_root = default_storage_root.to_string_lossy().to_string();
                        }
                        if loaded.baud_rate < 300 {
                            loaded.baud_rate = 9600;
                        }
                        if loaded.adc_max == 0 {
                            loaded.adc_max = 1023;
                        }
                        if loaded.adc_vref <= 0.0 {
                            loaded.adc_vref = 5.0;
                        }
                        if loaded.graph_moving_avg_window == 0 {
                            loaded.graph_moving_avg_window = 5;
                        }
                        settings = loaded;
                    }
                    Err(err) => {
                        log::error!("Could not parse settings.json ({err}); using defaults");
                    }
                },
                Err(err) => {
                    log::error!("Could not read settings.json ({err}); using defaults");
                }
            }
        }

        Self {
            path,
            default_storage_root,
            settings,
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let json = serde_json::to_string_pretty(&self.settings)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        atomic_write_text(&self.path, &json)
            .map_err(|e| format!("Failed to save settings to '{}': {e}", self.path.display()))
    }

    pub fn update(&mut self, mut next: Settings) -> Result<(), String> {
        if next.baud_rate < 300 {
            return Err("Baud rate must be at least 300.".to_string());
        }
        if next.adc_max < 255 || next.adc_max > 65535 {
            return Err("ADC maximum count must be between 255 and 65535.".to_string());
        }
        if !(1.0..=5.5).contains(&next.adc_vref) {
            return Err("ADC reference voltage must be between 1.0 and 5.5 V.".to_string());
        }
        if next.storage_root.trim().is_empty() {
            next.storage_root = self.default_storage_root.to_string_lossy().to_string();
        }
        if next.graph_moving_avg_window == 0 {
            next.graph_moving_avg_window = 1;
        }
        self.settings = next;
        self.save()
    }
}
