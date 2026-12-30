//! Rotating local file logger resolved under `app.path().app_log_dir()`.

use chrono::Local;
use log::{Level, LevelFilter, Log, Metadata, Record};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_BYTES: u64 = 2_000_000;
const BACKUP_COUNT: usize = 5;

struct RotatingFileLogger {
    path: PathBuf,
    file: Mutex<Option<File>>,
}

impl RotatingFileLogger {
    fn rotate_if_needed(&self, file_opt: &mut Option<File>) {
        let size = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if size < MAX_BYTES {
            return;
        }
        *file_opt = None;
        for i in (1..=BACKUP_COUNT).rev() {
            let src = if i == 1 {
                self.path.clone()
            } else {
                self.path.with_extension(format!("log.{}", i - 1))
            };
            let dst = self.path.with_extension(format!("log.{i}"));
            if src.exists() {
                let _ = fs::rename(&src, &dst);
            }
        }
        *file_opt = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .ok();
    }
}

impl Log for RotatingFileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Info
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let line = format!(
            "{ts} {:<7} {}: {}\n",
            record.level(),
            record.target(),
            record.args()
        );
        if let Ok(mut guard) = self.file.lock() {
            self.rotate_if_needed(&mut guard);
            if guard.is_none() {
                *guard = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                    .ok();
            }
            if let Some(f) = guard.as_mut() {
                let _ = f.write_all(line.as_bytes());
                let _ = f.flush();
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut guard) = self.file.lock() {
            if let Some(f) = guard.as_mut() {
                let _ = f.flush();
            }
        }
    }
}

pub fn init_logging(log_dir: &Path) -> PathBuf {
    let _ = fs::create_dir_all(log_dir);
    let log_path = log_dir.join("uv_spectrum_analyzer.log");
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    let logger = RotatingFileLogger {
        path: log_path.clone(),
        file: Mutex::new(file),
    };
    let _ = log::set_boxed_logger(Box::new(logger));
    log::set_max_level(LevelFilter::Info);
    log_path
}
