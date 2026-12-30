//! Storage directory layout and atomic/non-overwriting file helpers.

use chrono::{DateTime, Local};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::config::Settings;

/// Resolves all storage locations from the current settings.
/// Default layout under storage_root:
///   Experiments/YYYY/MM, Reports, Graphs, Models, Database, Database/Backups, Database/Recovery, Exports
#[derive(Debug, Clone)]
pub struct StorageLayout {
    pub root: PathBuf,
    pub db_path_override: String,
    pub csv_dir_override: String,
    pub reports_dir_override: String,
    pub backup_dir_override: String,
}

impl StorageLayout {
    pub fn from_settings(settings: &Settings, fallback_root: &Path) -> Self {
        let root = if settings.storage_root.trim().is_empty() {
            fallback_root.to_path_buf()
        } else {
            PathBuf::from(settings.storage_root.trim())
        };
        Self {
            root,
            db_path_override: settings.db_path.trim().to_string(),
            csv_dir_override: settings.csv_dir.trim().to_string(),
            reports_dir_override: settings.reports_dir.trim().to_string(),
            backup_dir_override: settings.backup_dir.trim().to_string(),
        }
    }

    fn sub(&self, ov: &str, default_rel: &str) -> PathBuf {
        if ov.is_empty() {
            self.root.join(default_rel)
        } else {
            PathBuf::from(ov)
        }
    }

    pub fn experiments_root(&self) -> PathBuf {
        self.sub(&self.csv_dir_override, "Experiments")
    }

    pub fn experiments_dir(&self, when: &DateTime<Local>) -> PathBuf {
        self.experiments_root()
            .join(when.format("%Y").to_string())
            .join(when.format("%m").to_string())
    }

    pub fn reports_dir(&self) -> PathBuf {
        self.sub(&self.reports_dir_override, "Reports")
    }

    pub fn graphs_dir(&self) -> PathBuf {
        self.root.join("Graphs")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("Models")
    }

    pub fn exports_dir(&self) -> PathBuf {
        self.root.join("Exports")
    }

    pub fn database_path(&self) -> PathBuf {
        if self.db_path_override.is_empty() {
            self.root.join("Database").join("uv_spectrum_analyzer.sqlite")
        } else {
            PathBuf::from(&self.db_path_override)
        }
    }

    pub fn database_dir(&self) -> PathBuf {
        self.database_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.root.join("Database"))
    }

    pub fn backup_dir(&self) -> PathBuf {
        if self.backup_dir_override.is_empty() {
            self.root.join("Database").join("Backups")
        } else {
            PathBuf::from(&self.backup_dir_override)
        }
    }

    pub fn recovery_dir(&self) -> PathBuf {
        self.database_dir().join("Recovery")
    }

    pub fn ensure(&self) -> Result<(), String> {
        let now = Local::now();
        let dirs = [
            self.experiments_dir(&now),
            self.reports_dir(),
            self.graphs_dir(),
            self.models_dir(),
            self.exports_dir(),
            self.database_dir(),
            self.backup_dir(),
            self.recovery_dir(),
        ];
        for d in &dirs {
            fs::create_dir_all(d)
                .map_err(|e| format!("Cannot create storage folder '{}': {e}", d.display()))?;
        }
        Ok(())
    }
}

/// Return a path that does not exist yet (never overwrite): name_1.ext, name_2.ext ...
pub fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));

    let mut i: usize = 1;
    loop {
        let candidate = parent.join(format!("{stem}_{i}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        i += 1;
    }
}

/// Write bytes via a temporary file + sync_all + rename so a crash never leaves a half-written file.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(
        "{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("out")
    );
    let tmp = path.with_file_name(tmp_name);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        let _ = f.sync_all();
    }
    // On Windows fs::rename replaces existing files in modern std, fallback remove+rename if needed.
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            if path.exists() {
                let _ = fs::remove_file(path);
            }
            fs::rename(&tmp, path)
        }
    }
}

pub fn atomic_write_text(path: &Path, text: &str) -> io::Result<()> {
    atomic_write_bytes(path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unique_path_no_overwrite() {
        let dir = std::env::temp_dir().join(format!("ebcn_uniq_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("sample.csv");
        assert_eq!(unique_path(&p), p);
        fs::write(&p, "a").unwrap();
        let p1 = unique_path(&p);
        assert_eq!(p1, dir.join("sample_1.csv"));
        fs::write(&p1, "b").unwrap();
        assert_eq!(unique_path(&p), dir.join("sample_2.csv"));
        let _ = fs::remove_dir_all(&dir);
    }
}
