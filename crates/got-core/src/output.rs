//! JSON output formatting and writers matching the schema produced by
//! `git_of_theseus/analyze.py`. The plot commands and web UI consume these
//! shapes verbatim:
//!
//! Curve files (`cohorts.json`, `exts.json`, `languages.json`, `authors.json`,
//! `dirs.json`, `domains.json`):
//!     `{"y": [[int, ...], ...], "ts": ["YYYY-MM-DDTHH:MM:SS", ...], "labels": [str, ...]}`
//!
//! Survival file (`survival.json`):
//!     `{"<commit-sha>": [[unix_ts, surviving_lines], ...], ...}`

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::analyze::{AnalyzeResult, SurvivalSeries};

/// Serialized representation of a single curve JSON file (`cohorts.json`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurveJson {
    pub y: Vec<Vec<u64>>,
    pub ts: Vec<String>,
    pub labels: Vec<String>,
}

/// Complete set of serialized JSON outputs produced by `analyze` in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyzeOutputJson {
    pub cohorts: CurveJson,
    pub exts: CurveJson,
    pub languages: CurveJson,
    pub authors: CurveJson,
    pub dirs: CurveJson,
    pub domains: CurveJson,
    pub survival: BTreeMap<String, SurvivalSeries>,
}

/// Formats a curve map into its JSON structure without touching the filesystem.
pub fn format_curve_json(
    series: &BTreeMap<String, Vec<u64>>,
    timestamps: &[DateTime<Utc>],
    label_format: impl Fn(&str) -> String,
) -> CurveJson {
    let labels: Vec<String> = series.keys().map(|k| label_format(k)).collect();
    let y: Vec<Vec<u64>> = series.values().cloned().collect();
    // Python emits naive ISO timestamps via datetime.utcfromtimestamp(...).isoformat(),
    // which has no timezone suffix. chrono's NaiveDateTime::format("%Y-%m-%dT%H:%M:%S")
    // reproduces that exactly.
    let ts: Vec<String> = timestamps
        .iter()
        .map(|t| t.naive_utc().format("%Y-%m-%dT%H:%M:%S").to_string())
        .collect();

    CurveJson { y, ts, labels }
}

/// Formats an [`AnalyzeResult`] into the complete JSON payload structure.
pub fn format_analyze_output(result: &AnalyzeResult) -> AnalyzeOutputJson {
    AnalyzeOutputJson {
        cohorts: format_curve_json(&result.cohorts, &result.timestamps, |c| {
            format!("Code added in {c}")
        }),
        exts: format_curve_json(&result.exts, &result.timestamps, str::to_string),
        languages: format_curve_json(&result.languages, &result.timestamps, str::to_string),
        authors: format_curve_json(&result.authors, &result.timestamps, str::to_string),
        dirs: format_curve_json(&result.dirs, &result.timestamps, str::to_string),
        domains: format_curve_json(&result.domains, &result.timestamps, str::to_string),
        survival: result.survival.clone(),
    }
}

/// Writes a curve JSON file (e.g. `cohorts.json`).
///
/// `series` is a map from the curve label to its y-axis time series. The
/// labels are emitted in their natural `BTreeMap` order, matching Python's
/// `sorted(...)` behaviour.
pub fn write_curve_json<P: AsRef<Path>>(
    path: P,
    series: &BTreeMap<String, Vec<u64>>,
    timestamps: &[DateTime<Utc>],
    label_format: impl Fn(&str) -> String,
) -> Result<()> {
    let payload = format_curve_json(series, timestamps, label_format);
    write_json(path, &payload)
}

/// Writes the `survival.json` file.
pub fn write_survival_json<P: AsRef<Path>>(
    path: P,
    survival: &BTreeMap<String, SurvivalSeries>,
) -> Result<()> {
    write_json(path, survival)
}

fn write_json<P: AsRef<Path>, T: Serialize>(path: P, value: &T) -> Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating output directory {}", parent.display()))?;
    }
    let bytes = serde_json::to_vec(value)?;
    fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}
