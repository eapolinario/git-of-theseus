//! Core analysis library for git-of-theseus, a Rust port of the original
//! Python implementation in `git_of_theseus/analyze.py`.
//!
//! High-level entry points:
//! - [`analyze::analyze`] runs the full analysis and writes JSON output
//!   files compatible with the `git-of-theseus-stack-plot`,
//!   `git-of-theseus-line-plot`, and `git-of-theseus-survival-plot` CLIs
//!   (requires the default `git2-backend` feature).
//! - [`analyze::analyze_in_memory`] returns the analysis result without
//!   writing any files (requires `git2-backend`).
//! - [`analyze::analyze_with_backend`] runs the analysis over any
//!   [`backend::GitBackend`] implementation (works on `wasm32-unknown-unknown`
//!   with `default-features = false`).

pub mod analyze;
pub mod backend;
pub mod cohort;
pub mod filetypes;
pub mod languages;
#[cfg(feature = "git2-backend")]
pub mod libgit2_opts;
pub mod output;
pub mod path_filter;

#[cfg(feature = "git2-backend")]
pub use analyze::{analyze, analyze_in_memory, analyze_many};
pub use analyze::{
    analyze_with_backend, analyze_with_backend_and_warning, merge_results, write_outputs,
    AnalyzeOptions, AnalyzeResult, SurvivalSeries, TimingStats, DEFAULT_INTERVAL_SECS,
};
#[cfg(feature = "git2-backend")]
pub use libgit2_opts::set_strict_hash_verification;
