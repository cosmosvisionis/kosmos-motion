//! What was spent, in a file the operator can read. The window is the last 30
//! days, not a calendar month: no calendar arithmetic, and a budget that never
//! resets mid-run.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::Error;

/// How far back the cap counts.
pub const WINDOW_SECS: u64 = 30 * 24 * 60 * 60;
/// The per-window cap in US dollars, overridable by the operator.
pub const DEFAULT_BUDGET_USD: f64 = 10.0;

pub struct Ledger {
    path: Option<PathBuf>,
}

impl Ledger {
    /// `KOSMOS_AI_LEDGER` names the file. Without it nothing is written: the
    /// result still reports the cost, and the caller keeps the accounting.
    pub fn from_env() -> Ledger {
        Ledger { path: std::env::var_os("KOSMOS_AI_LEDGER").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()) }
    }

    pub fn at(path: impl Into<PathBuf>) -> Ledger {
        Ledger { path: Some(path.into()) }
    }

    pub fn nowhere() -> Ledger {
        Ledger { path: None }
    }

    /// `KOSMOS_AI_BUDGET_USD`, refused when it is not a positive number.
    pub fn budget() -> f64 {
        std::env::var("KOSMOS_AI_BUDGET_USD")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| *v > 0.0 && v.is_finite())
            .unwrap_or(DEFAULT_BUDGET_USD)
    }

    /// Everything spent inside the window.
    pub fn total_usd(&self) -> f64 {
        let Some(path) = &self.path else { return 0.0 };
        let now = now();
        read_entries(path).iter().filter(|e| now.saturating_sub(e.at) <= WINDOW_SECS).map(|e| e.usd).sum()
    }

    /// Appends one call and returns the window's new total. A file that can't
    /// be written is an error: silently not accounting for money is worse than
    /// failing after the call.
    pub fn record(&self, usd: f64) -> Result<f64, Error> {
        let Some(path) = &self.path else { return Ok(0.0) };
        let now = now();
        let mut entries = read_entries(path);
        entries.retain(|e| now.saturating_sub(e.at) <= WINDOW_SECS);
        entries.push(Entry { at: now, usd });
        write_entries(path, &entries)?;
        Ok(entries.iter().map(|e| e.usd).sum())
    }
}

#[derive(Clone, Copy)]
struct Entry {
    at: u64,
    usd: f64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn read_entries(path: &Path) -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(value) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
    value
        .get("spent")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|e| Some(Entry { at: e.get("at")?.as_u64()?, usd: e.get("usd")?.as_f64()? }))
                .collect()
        })
        .unwrap_or_default()
}

fn write_entries(path: &Path, entries: &[Entry]) -> Result<(), Error> {
    let spent: Vec<Value> = entries.iter().map(|e| json!({"at": e.at, "usd": e.usd})).collect();
    let text = serde_json::to_vec_pretty(&json!({"spent": spent})).map_err(|e| Error::BadResponse(e.to_string()))?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent).map_err(|e| Error::BadResponse(format!("the ledger folder could not be made: {e}")))?;
    }
    // A half-written ledger would misreport the budget, so the new file is
    // complete before it replaces the old one.
    let temp = path.with_extension("tmp");
    let mut file = std::fs::File::create(&temp).map_err(|e| Error::BadResponse(format!("the ledger could not be written: {e}")))?;
    file.write_all(&text).map_err(|e| Error::BadResponse(format!("the ledger could not be written: {e}")))?;
    drop(file);
    std::fs::rename(&temp, path).map_err(|e| Error::BadResponse(format!("the ledger could not be replaced: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_added_to_the_window_total() {
        let dir = std::env::temp_dir().join(format!("anicraft-ai-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ledger = Ledger::at(dir.join("spend.json"));
        assert_eq!(ledger.total_usd(), 0.0);
        assert!((ledger.record(0.03).expect("records") - 0.03).abs() < 1e-9);
        assert!((ledger.record(0.06).expect("records") - 0.09).abs() < 1e-9);
        assert!((ledger.total_usd() - 0.09).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entries_older_than_the_window_are_dropped() {
        let dir = std::env::temp_dir().join(format!("anicraft-ai-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("spend.json");
        let old = now().saturating_sub(WINDOW_SECS + 60);
        std::fs::write(&path, format!(r#"{{"spent":[{{"at":{old},"usd":5.0}}]}}"#)).expect("write");
        let ledger = Ledger::at(&path);
        assert_eq!(ledger.total_usd(), 0.0);
        assert!((ledger.record(0.03).expect("records") - 0.03).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_path_means_no_file_and_no_spend_reported() {
        let ledger = Ledger::nowhere();
        assert_eq!(ledger.total_usd(), 0.0);
        assert_eq!(ledger.record(1.0).ok(), Some(0.0));
    }
}