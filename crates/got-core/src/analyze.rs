//! Core analysis: walks a git repository's history along one branch, samples
//! commits at fixed time intervals, runs `git blame` on each sampled
//! revision (with a fast-diff optimisation that skips unchanged blobs) and
//! aggregates surviving line counts by cohort / extension / language /
//! author / dir / domain / commit SHA.
//!
//! This is a port of `git_of_theseus/analyze.py` to Rust. The output JSON
//! files match the Python schema byte-for-byte so the plot commands and web
//! frontend can consume them unchanged.
//!
//! Author identities are normalized through the repository's `.mailmap`
//! (mirroring `get_mailmap_author_name_email` in the Python implementation).

#[cfg(feature = "git2-backend")]
use std::collections::HashSet;
use std::collections::{BTreeMap, BTreeSet, HashMap};
#[cfg(feature = "git2-backend")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, TimeZone, Utc};
use web_time::Instant;

#[cfg(feature = "git2-backend")]
use git2::{BlameOptions, Mailmap, Oid, Repository, Signature, Sort};
#[cfg(feature = "git2-backend")]
use indicatif::{ProgressBar, ProgressStyle};
#[cfg(feature = "git2-backend")]
use rayon::prelude::*;

use crate::backend::{BlameHunk, BlobEntry, GitBackend, GitOid, ProgressPhase, ProgressReporter};
#[cfg(feature = "git2-backend")]
use crate::backend::{CommitMeta, ResolvedRef};
use crate::cohort::format_cohort;
use crate::languages::language_for_path;
use crate::output::{
    format_analyze_output, write_curve_json, write_survival_json, AnalyzeOutputJson,
};
use crate::path_filter::{extension, top_dir, PathFilter};

/// Default interval between sampled commits (one week, in seconds), matching
/// the Python CLI default.
pub const DEFAULT_INTERVAL_SECS: i64 = 7 * 24 * 60 * 60;

/// Survival series for a single commit: `[[unix_ts, surviving_lines], ...]`.
pub type SurvivalSeries = Vec<(i64, u64)>;

/// Timing statistics for performance measurement.
#[derive(Debug, Clone, Default)]
pub struct TimingStats {
    pub blame_time_us: Arc<AtomicU64>,
    pub post_blame_time_us: Arc<AtomicU64>,
    pub fastdiff_time_us: Arc<AtomicU64>,
    pub tree_discovery_time_us: Arc<AtomicU64>,
    pub commit_walk_time_us: Arc<AtomicU64>,
    pub files_blamed: Arc<AtomicU64>,
}

/// User-facing parameters for `analyze`. Mirrors the keyword arguments of
/// `git_of_theseus.analyze.analyze`.
#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    pub repo_dir: PathBuf,
    pub branch: String,
    pub cohort_format: String,
    pub interval_secs: i64,
    pub only: Vec<String>,
    pub ignore: Vec<String>,
    pub all_filetypes: bool,
    pub ignore_whitespace: bool,
    pub procs: usize,
    pub quiet: bool,
    pub outdir: PathBuf,
    /// When analyzing multiple repositories, combine them into a single set
    /// of output files instead of one subdirectory per repository. Ignored
    /// when only one repository is given. See [`merge_results`].
    pub merge: bool,
    /// Enable detailed timing measurements.
    pub measure_time: bool,
    /// Timing statistics (only populated if measure_time is true).
    pub timing: TimingStats,
}

impl Default for AnalyzeOptions {
    fn default() -> Self {
        Self {
            repo_dir: PathBuf::from("."),
            branch: "master".to_string(),
            cohort_format: "%Y".to_string(),
            interval_secs: DEFAULT_INTERVAL_SECS,
            only: Vec::new(),
            ignore: Vec::new(),
            all_filetypes: false,
            ignore_whitespace: false,
            procs: num_cpus_default(),
            quiet: false,
            outdir: PathBuf::from("."),
            merge: false,
            measure_time: false,
            timing: TimingStats::default(),
        }
    }
}

fn num_cpus_default() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// Categories used when keying curves. Mirrors the `(category, key)` tuples
/// in the Python implementation.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
enum Category {
    Cohort,
    Ext,
    Language,
    Author,
    Dir,
    Domain,
    Sha,
}

#[derive(Clone, Eq, PartialEq, Hash, Debug)]
struct Key(Category, String);

/// Per-(path) histogram returned by blaming a single file: maps each curve
/// key it contributes to onto the number of lines it contributes.
type FileHistogram = HashMap<Key, u64>;

/// In-memory result of `analyze`, primarily useful for testing and WASM
/// consumers. The CLI path additionally writes JSON files via `write_outputs`.
#[derive(Debug)]
pub struct AnalyzeResult {
    pub timestamps: Vec<DateTime<Utc>>,
    pub cohorts: BTreeMap<String, Vec<u64>>,
    pub exts: BTreeMap<String, Vec<u64>>,
    pub languages: BTreeMap<String, Vec<u64>>,
    pub authors: BTreeMap<String, Vec<u64>>,
    pub dirs: BTreeMap<String, Vec<u64>>,
    pub domains: BTreeMap<String, Vec<u64>>,
    pub survival: BTreeMap<String, SurvivalSeries>,
}

impl AnalyzeResult {
    /// Converts this analysis result into its serialized JSON output structure
    /// without touching the filesystem.
    pub fn to_output_json(&self) -> AnalyzeOutputJson {
        format_analyze_output(self)
    }
}

/// Runs the full analysis and writes the standard set of JSON output files
/// to `options.outdir`. Returns the in-memory result for callers that want
/// to inspect it (tests, library consumers).
#[cfg(feature = "git2-backend")]
pub fn analyze(options: &AnalyzeOptions) -> Result<AnalyzeResult> {
    let result = analyze_in_memory(options)?;
    write_outputs(options, &result)?;
    Ok(result)
}

/// Analyzes one or more repositories, mirroring the multi-repo dispatch in
/// `git_of_theseus.analyze.analyze`.
#[cfg(feature = "git2-backend")]
pub fn analyze_many(repo_dirs: &[PathBuf], options: &AnalyzeOptions) -> Result<Vec<AnalyzeResult>> {
    anyhow::ensure!(!repo_dirs.is_empty(), "at least one repository is required");

    if repo_dirs.len() == 1 {
        let mut opts = options.clone();
        opts.repo_dir = repo_dirs[0].clone();
        return Ok(vec![analyze(&opts)?]);
    }

    // Built once and shared across every repository below, instead of each
    // repository spawning (and tearing down) its own worker threads.
    let mode = build_execution_mode(options.procs)?;

    if options.merge {
        let mut results = Vec::with_capacity(repo_dirs.len());
        for repo_dir in repo_dirs {
            let mut opts = options.clone();
            opts.repo_dir = repo_dir.clone();
            results.push(analyze_in_memory_with_mode(&opts, &mode)?);
        }
        let merged = merge_results(&results)?;
        write_outputs(options, &merged)?;
        return Ok(vec![merged]);
    }

    std::fs::create_dir_all(&options.outdir)
        .with_context(|| format!("creating outdir {}", options.outdir.display()))?;

    let mut used_names: HashSet<String> = HashSet::new();
    let mut results = Vec::with_capacity(repo_dirs.len());
    for repo_dir in repo_dirs {
        let name = unique_repo_output_name(repo_dir, &mut used_names);
        let mut opts = options.clone();
        opts.repo_dir = repo_dir.clone();
        opts.outdir = options.outdir.join(name);
        let result = analyze_in_memory_with_mode(&opts, &mode)?;
        write_outputs(&opts, &result)?;
        results.push(result);
    }
    Ok(results)
}

/// Picks a unique subdirectory name for a repository's output, based on
/// its (canonicalized, where possible) directory name. Mirrors the
/// collision handling in the Python `analyze()` dispatcher.
#[cfg(feature = "git2-backend")]
fn unique_repo_output_name(repo_dir: &Path, used: &mut HashSet<String>) -> String {
    let base = repo_dir
        .canonicalize()
        .unwrap_or_else(|_| repo_dir.to_path_buf())
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("repository")
        .to_string();

    let mut name = base.clone();
    let mut suffix = 2;
    while used.contains(&name) {
        name = format!("{base}-{suffix}");
        suffix += 1;
    }
    used.insert(name.clone());
    name
}

/// Merges multiple repositories' analysis results into a single combined
/// result, used by [`analyze_many`] when [`AnalyzeOptions::merge`] is set.
pub fn merge_results(results: &[AnalyzeResult]) -> Result<AnalyzeResult> {
    anyhow::ensure!(
        !results.is_empty(),
        "at least one result is required to merge"
    );

    let mut ts_set: BTreeSet<DateTime<Utc>> = BTreeSet::new();
    for r in results {
        ts_set.extend(r.timestamps.iter().copied());
    }
    let timestamps: Vec<DateTime<Utc>> = ts_set.into_iter().collect();

    let cohorts = merge_curve_maps(results, |r| &r.cohorts, &timestamps);
    let exts = merge_curve_maps(results, |r| &r.exts, &timestamps);
    let languages = merge_curve_maps(results, |r| &r.languages, &timestamps);
    let authors = merge_curve_maps(results, |r| &r.authors, &timestamps);
    let dirs = merge_curve_maps(results, |r| &r.dirs, &timestamps);
    let domains = merge_curve_maps(results, |r| &r.domains, &timestamps);

    let mut survival: BTreeMap<String, SurvivalSeries> = BTreeMap::new();
    for r in results {
        for (sha, series) in &r.survival {
            survival
                .entry(sha.clone())
                .or_default()
                .extend(series.iter().copied());
        }
    }
    for series in survival.values_mut() {
        series.sort_by_key(|&(ts, _)| ts);
    }

    Ok(AnalyzeResult {
        timestamps,
        cohorts,
        exts,
        languages,
        authors,
        dirs,
        domains,
        survival,
    })
}

/// Resamples each result's per-label series (selected by `select`) onto
/// `merged_ts` -- carrying the last known value forward, starting at 0
/// before that repository's first sample -- and sums label-by-label across
/// all results.
fn merge_curve_maps(
    results: &[AnalyzeResult],
    select: impl Fn(&AnalyzeResult) -> &BTreeMap<String, Vec<u64>>,
    merged_ts: &[DateTime<Utc>],
) -> BTreeMap<String, Vec<u64>> {
    let mut out: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for r in results {
        let positions: HashMap<DateTime<Utc>, usize> = r
            .timestamps
            .iter()
            .enumerate()
            .map(|(i, t)| (*t, i))
            .collect();
        for (label, row) in select(r) {
            let entry = out
                .entry(label.clone())
                .or_insert_with(|| vec![0u64; merged_ts.len()]);
            let mut current = 0u64;
            for (i, t) in merged_ts.iter().enumerate() {
                if let Some(&idx) = positions.get(t) {
                    current = row[idx];
                }
                entry[i] += current;
            }
        }
    }
    out
}

/// Runs the analysis using `git2` without writing output files to disk.
#[cfg(feature = "git2-backend")]
pub fn analyze_in_memory(options: &AnalyzeOptions) -> Result<AnalyzeResult> {
    let mode = build_execution_mode(options.procs)?;
    analyze_in_memory_with_mode(options, &mode)
}

#[cfg(feature = "git2-backend")]
fn analyze_in_memory_with_mode(
    options: &AnalyzeOptions,
    mode: &ExecutionMode,
) -> Result<AnalyzeResult> {
    let mut progress = IndicatifProgress::new(options.quiet);
    let backend = Git2Backend {
        repo_dir: &options.repo_dir,
        mode,
        progress_bar: progress.shared_bar_slot(),
    };
    let (result, warning) = analyze_with_backend_and_warning(&backend, options, &mut progress)?;
    if let Some(msg) = warning {
        eprintln!("{msg}");
    }
    Ok(result)
}

/// Runs the full analysis against an arbitrary [`GitBackend`] and reports
/// progress through `progress`, without touching the filesystem.
pub fn analyze_with_backend<B, P>(
    backend: &B,
    options: &AnalyzeOptions,
    progress: &mut P,
) -> Result<AnalyzeResult>
where
    B: GitBackend + ?Sized,
    P: ProgressReporter + ?Sized,
{
    let (result, _warning) = analyze_with_backend_and_warning(backend, options, progress)?;
    Ok(result)
}

/// Like [`analyze_with_backend`], also returning any branch-fallback warning
/// message emitted during ref resolution so callers (CLI stderr or web UI) can
/// surface it appropriately.
pub fn analyze_with_backend_and_warning<B, P>(
    backend: &B,
    options: &AnalyzeOptions,
    progress: &mut P,
) -> Result<(AnalyzeResult, Option<String>)>
where
    B: GitBackend + ?Sized,
    P: ProgressReporter + ?Sized,
{
    let resolved = backend.resolve_branch(&options.branch)?;
    let branch_oid = resolved.commit_oid;
    let filter = PathFilter::new(&options.only, &options.ignore, options.all_filetypes)?;

    // Step 1: walk every reachable commit on the branch, build cohort map
    // and the up-front `curve_key_tuples` for cohort / author / domain.
    progress.start_phase(ProgressPhase::ListingCommits, None);
    let commit_walk_start = options.measure_time.then(Instant::now);

    let mut commit2cohort: HashMap<GitOid, String> = HashMap::new();
    let mut cohort_set: BTreeSet<String> = BTreeSet::new();
    let mut author_set: BTreeSet<String> = BTreeSet::new();
    let mut domain_set: BTreeSet<String> = BTreeSet::new();

    backend.walk_reachable_commits(branch_oid, options.quiet, &mut |meta| {
        let committed_at = Utc
            .timestamp_opt(meta.timestamp_secs, 0)
            .single()
            .ok_or_else(|| anyhow!("invalid timestamp on commit {}", meta.oid))?;
        let cohort = format_cohort(committed_at, &options.cohort_format)?;
        commit2cohort.insert(meta.oid, cohort.clone());
        cohort_set.insert(cohort);
        author_set.insert(meta.author_name);
        domain_set.insert(extract_domain(&meta.author_email));
        progress.inc(1);
        Ok(())
    })?;
    progress.finish_phase();

    if let Some(start) = commit_walk_start {
        let elapsed_us = start.elapsed().as_micros() as u64;
        options
            .timing
            .commit_walk_time_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
    }

    // Step 2: backtrack along first-parent of HEAD (the Python code uses
    // `repo.head.commit.parents[0]`), sampling at `interval_secs`.
    progress.start_phase(ProgressPhase::BacktrackingBranch, None);
    let backtrack_start = options.measure_time.then(Instant::now);

    let first_parent = backend.first_parent_chain(branch_oid)?;
    let mut sampled: Vec<(GitOid, i64)> = Vec::new();
    let mut last_date: Option<i64> = None;
    for (oid, date) in first_parent {
        if last_date.map_or(true, |last| date < last - options.interval_secs) {
            sampled.push((oid, date));
            last_date = Some(date);
        }
        progress.inc(1);
    }
    progress.finish_phase();

    if let Some(start) = backtrack_start {
        let elapsed_us = start.elapsed().as_micros() as u64;
        options
            .timing
            .commit_walk_time_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
    }
    sampled.reverse(); // chronological ascending

    // Step 3: for each sampled commit, walk the tree and collect blob
    // entries that pass the path filter. Cache the entries; also build
    // `ext_set` / `lang_set` / `dir_set` for the curve keys.
    let mut ext_set: BTreeSet<String> = BTreeSet::new();
    let mut lang_set: BTreeSet<String> = BTreeSet::new();
    let mut dir_set: BTreeSet<String> = BTreeSet::new();

    progress.start_phase(
        ProgressPhase::DiscoveringEntries,
        Some(sampled.len() as u64),
    );
    let discovery_start = options.measure_time.then(Instant::now);
    let mut entries_per_commit =
        backend.discover_commit_blobs(&sampled, &filter, &mut || progress.inc(1))?;
    if let Some(start) = discovery_start {
        let elapsed_us = start.elapsed().as_micros() as u64;
        options
            .timing
            .tree_discovery_time_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
    }
    for entries in &entries_per_commit {
        for entry in entries {
            ext_set.insert(extension(&entry.path));
            lang_set.insert(language_for_path(&entry.path).to_string());
            dir_set.insert(top_dir(&entry.path));
        }
    }
    progress.finish_phase();

    // Step 4: walk sampled commits chronologically, performing fast-diff
    // and blame to update per-commit cumulative state.
    let timestamps: Vec<DateTime<Utc>> = sampled
        .iter()
        .map(|(_, ts)| Utc.timestamp_opt(*ts, 0).single().expect("valid ts"))
        .collect();

    let mut cur_y: HashMap<Key, u64> = HashMap::new();
    let mut last_file_y: HashMap<String, FileHistogram> = HashMap::new();
    let mut commit_history: BTreeMap<String, SurvivalSeries> = BTreeMap::new();

    let cohort_keys: Vec<Key> = cohort_set
        .iter()
        .map(|c| Key(Category::Cohort, c.clone()))
        .collect();
    let ext_keys: Vec<Key> = ext_set
        .iter()
        .map(|e| Key(Category::Ext, e.clone()))
        .collect();
    let lang_keys: Vec<Key> = lang_set
        .iter()
        .map(|l| Key(Category::Language, l.clone()))
        .collect();
    let author_keys: Vec<Key> = author_set
        .iter()
        .map(|a| Key(Category::Author, a.clone()))
        .collect();
    let dir_keys: Vec<Key> = dir_set
        .iter()
        .map(|d| Key(Category::Dir, d.clone()))
        .collect();
    let domain_keys: Vec<Key> = domain_set
        .iter()
        .map(|d| Key(Category::Domain, d.clone()))
        .collect();

    let mut curves: HashMap<Key, Vec<u64>> = HashMap::new();
    for k in cohort_keys
        .iter()
        .chain(ext_keys.iter())
        .chain(lang_keys.iter())
        .chain(author_keys.iter())
        .chain(dir_keys.iter())
        .chain(domain_keys.iter())
    {
        curves.insert(k.clone(), Vec::with_capacity(sampled.len()));
    }

    let total_entries: u64 = entries_per_commit.iter().map(|e| e.len() as u64).sum();
    progress.start_phase(ProgressPhase::AnalyzingBlame, Some(total_entries));

    let fastdiff_start = options.measure_time.then(Instant::now);
    let commit_plans = plan_commits(&sampled, &mut entries_per_commit, &mut |n| progress.inc(n));
    if let Some(start) = fastdiff_start {
        options
            .timing
            .fastdiff_time_us
            .fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    // A window lets files from adjacent commits use idle workers. Results are
    // still applied one complete commit at a time in sampled order because the
    // cumulative histogram depends on chronological state.
    let window_size = options.procs.max(1);
    for window in commit_plans.chunks(window_size) {
        let tasks: Vec<(usize, GitOid, &BlobEntry)> = window
            .iter()
            .enumerate()
            .flat_map(|(plan_idx, plan)| {
                plan.to_blame
                    .iter()
                    .map(move |entry| (plan_idx, plan.commit_oid, entry))
            })
            .collect();

        let raw_blames = if tasks.is_empty() {
            Vec::new()
        } else {
            backend.blame_files(
                &tasks,
                options.ignore_whitespace,
                options.quiet,
                &options.timing,
                options.measure_time,
                &mut |n| progress.inc(n),
            )?
        };

        let mut blame_results: Vec<Vec<(String, FileHistogram)>> =
            (0..window.len()).map(|_| Vec::new()).collect();
        for (plan_idx, path, hunks) in raw_blames {
            let hist = hunks_to_histogram(
                &path,
                hunks,
                &commit2cohort,
                &options.timing,
                options.measure_time,
            );
            blame_results[plan_idx].push((path, hist));
        }

        for (plan, results) in window.iter().zip(blame_results) {
            let agg_start = options.measure_time.then(Instant::now);
            for path in &plan.paths_to_remove {
                if let Some(previous) = last_file_y.remove(path) {
                    subtract_histogram(&mut cur_y, previous);
                }
            }
            for (path, hist) in results {
                for (key, count) in &hist {
                    *cur_y.entry(key.clone()).or_insert(0) += *count;
                }
                last_file_y.insert(path, hist);
            }
            if let Some(start) = agg_start {
                options
                    .timing
                    .post_blame_time_us
                    .fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
            }

            for (key, series) in curves.iter_mut() {
                series.push(*cur_y.get(key).unwrap_or(&0));
            }
            for (key, count) in cur_y.iter() {
                if let Key(Category::Sha, sha) = key {
                    if *count > 0 {
                        commit_history
                            .entry(sha.clone())
                            .or_default()
                            .push((plan.commit_ts, *count));
                    }
                }
            }
        }
    }
    progress.finish_phase();

    // Convert curves to BTreeMap<String, Vec<u64>> grouped by category, with
    // alphabetically sorted labels (matches Python `sorted(...)`).
    let mut cohorts: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut exts: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut languages: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut authors: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut dirs: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut domains: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for (Key(category, label), series) in curves.into_iter() {
        let target = match category {
            Category::Cohort => &mut cohorts,
            Category::Ext => &mut exts,
            Category::Language => &mut languages,
            Category::Author => &mut authors,
            Category::Dir => &mut dirs,
            Category::Domain => &mut domains,
            Category::Sha => continue, // sha is survival-only
        };
        target.insert(label, series);
    }

    Ok((
        AnalyzeResult {
            timestamps,
            cohorts,
            exts,
            languages,
            authors,
            dirs,
            domains,
            survival: commit_history,
        },
        resolved.fallback_warning,
    ))
}

fn hunks_to_histogram(
    path: &str,
    hunks: Vec<BlameHunk>,
    commit2cohort: &HashMap<GitOid, String>,
    timing: &TimingStats,
    measure_time: bool,
) -> FileHistogram {
    let post_blame_start = measure_time.then(Instant::now);

    let mut h: FileHistogram = HashMap::new();
    let mut file_lines: u64 = 0;
    for hunk in hunks {
        if hunk.lines == 0 {
            continue;
        }
        file_lines += hunk.lines;

        let cohort = commit2cohort
            .get(&hunk.orig_commit_oid)
            .cloned()
            .unwrap_or_else(|| "MISSING".to_string());
        let domain = extract_domain(&hunk.author_email);

        let keys = [
            Key(Category::Cohort, cohort),
            Key(Category::Author, hunk.author_name),
            Key(Category::Domain, domain),
        ];
        for key in keys {
            *h.entry(key).or_insert(0) += hunk.lines;
        }
        if commit2cohort.contains_key(&hunk.orig_commit_oid) {
            *h.entry(Key(Category::Sha, hunk.orig_commit_oid.to_string()))
                .or_insert(0) += hunk.lines;
        }
    }
    if file_lines > 0 {
        let ext = extension(path);
        let lang = language_for_path(path).to_string();
        let dir = top_dir(path);
        h.insert(Key(Category::Ext, ext), file_lines);
        h.insert(Key(Category::Language, lang), file_lines);
        h.insert(Key(Category::Dir, dir), file_lines);
    }
    if let Some(start) = post_blame_start {
        let elapsed_us = start.elapsed().as_micros() as u64;
        timing
            .post_blame_time_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
    }
    if measure_time {
        timing.files_blamed.fetch_add(1, Ordering::Relaxed);
    }
    h
}

/// Writes `cohorts.json`, `exts.json`, `languages.json`, `authors.json`,
/// `dirs.json`, `domains.json` and `survival.json` to `options.outdir`.
pub fn write_outputs(options: &AnalyzeOptions, result: &AnalyzeResult) -> Result<()> {
    std::fs::create_dir_all(&options.outdir)
        .with_context(|| format!("creating outdir {}", options.outdir.display()))?;
    write_curve_json(
        options.outdir.join("cohorts.json"),
        &result.cohorts,
        &result.timestamps,
        |c| format!("Code added in {c}"),
    )?;
    write_curve_json(
        options.outdir.join("exts.json"),
        &result.exts,
        &result.timestamps,
        |s| s.to_string(),
    )?;
    write_curve_json(
        options.outdir.join("languages.json"),
        &result.languages,
        &result.timestamps,
        |s| s.to_string(),
    )?;
    write_curve_json(
        options.outdir.join("authors.json"),
        &result.authors,
        &result.timestamps,
        |s| s.to_string(),
    )?;
    write_curve_json(
        options.outdir.join("dirs.json"),
        &result.dirs,
        &result.timestamps,
        |s| s.to_string(),
    )?;
    write_curve_json(
        options.outdir.join("domains.json"),
        &result.domains,
        &result.timestamps,
        |s| s.to_string(),
    )?;
    write_survival_json(options.outdir.join("survival.json"), &result.survival)?;
    Ok(())
}

#[derive(Debug)]
struct CommitPlan {
    commit_oid: GitOid,
    commit_ts: i64,
    paths_to_remove: Vec<String>,
    to_blame: Vec<BlobEntry>,
}

fn plan_commits(
    sampled: &[(GitOid, i64)],
    entries_per_commit: &mut [Vec<BlobEntry>],
    on_unchanged: &mut dyn FnMut(u64),
) -> Vec<CommitPlan> {
    let mut last_file_hash: HashMap<String, GitOid> = HashMap::new();
    let mut plans = Vec::with_capacity(sampled.len());

    for (commit_idx, (commit_oid, commit_ts)) in sampled.iter().enumerate() {
        let entries = std::mem::take(&mut entries_per_commit[commit_idx]);
        let mut cur_file_hash = HashMap::with_capacity(entries.len());
        let mut paths_to_remove = Vec::new();
        let mut to_blame = Vec::new();
        let mut unchanged_count = 0u64;

        for entry in entries {
            cur_file_hash.insert(entry.path.clone(), entry.blob_oid);
            match last_file_hash.remove(&entry.path) {
                Some(previous_oid) if previous_oid == entry.blob_oid => {
                    unchanged_count += 1;
                }
                Some(_) => {
                    paths_to_remove.push(entry.path.clone());
                    to_blame.push(entry);
                }
                None => to_blame.push(entry),
            }
        }
        if unchanged_count > 0 {
            on_unchanged(unchanged_count);
        }
        paths_to_remove.extend(last_file_hash.drain().map(|(path, _)| path));
        last_file_hash = cur_file_hash;
        plans.push(CommitPlan {
            commit_oid: *commit_oid,
            commit_ts: *commit_ts,
            paths_to_remove,
            to_blame,
        });
    }

    plans
}

fn subtract_histogram(cur_y: &mut HashMap<Key, u64>, histogram: FileHistogram) {
    for (key, count) in histogram {
        if let Some(value) = cur_y.get_mut(&key) {
            *value = value.saturating_sub(count);
        }
    }
}

fn extract_domain(email: &str) -> String {
    match email.rfind('@') {
        Some(idx) => email[idx + 1..].to_string(),
        None => email.to_string(),
    }
}

// ============================================================================
// Native `git2` + `rayon` + `indicatif` backend
// ============================================================================

#[cfg(feature = "git2-backend")]
enum ExecutionMode {
    /// Direct single-threaded execution (avoids spawning OS threads when
    /// `procs <= 1` or on platforms without `std::thread::spawn`).
    Serial,
    Parallel(rayon::ThreadPool),
}

#[cfg(feature = "git2-backend")]
fn build_execution_mode(procs: usize) -> Result<ExecutionMode> {
    // Must run before any worker thread that touches libgit2 is spawned,
    // since it mutates process-global libgit2 state.
    crate::libgit2_opts::configure_blob_object_cache();

    if procs <= 1 {
        return Ok(ExecutionMode::Serial);
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(procs)
        .build()
        .map_err(|e| anyhow!("building thread pool: {e}"))?;
    Ok(ExecutionMode::Parallel(pool))
}

#[cfg(feature = "git2-backend")]
struct IndicatifProgress {
    quiet: bool,
    bar: Arc<std::sync::Mutex<Option<ProgressBar>>>,
}

#[cfg(feature = "git2-backend")]
impl IndicatifProgress {
    fn new(quiet: bool) -> Self {
        Self {
            quiet,
            bar: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    fn shared_bar_slot(&self) -> Arc<std::sync::Mutex<Option<ProgressBar>>> {
        Arc::clone(&self.bar)
    }

    fn current_bar(&self) -> Option<ProgressBar> {
        self.bar.lock().ok().and_then(|g| g.clone())
    }
}

#[cfg(feature = "git2-backend")]
impl ProgressReporter for IndicatifProgress {
    fn start_phase(&mut self, phase: ProgressPhase, total: Option<u64>) {
        let bar = make_bar(self.quiet, phase.default_message(), total);
        if let Ok(mut guard) = self.bar.lock() {
            *guard = Some(bar);
        }
    }

    fn inc(&mut self, delta: u64) {
        if let Some(bar) = self.current_bar() {
            bar.inc(delta);
        }
    }

    fn finish_phase(&mut self) {
        if let Ok(mut guard) = self.bar.lock() {
            if let Some(bar) = guard.take() {
                bar.finish_and_clear();
            }
        }
    }
}

#[cfg(feature = "git2-backend")]
struct Git2Backend<'a> {
    repo_dir: &'a Path,
    mode: &'a ExecutionMode,
    progress_bar: Arc<std::sync::Mutex<Option<ProgressBar>>>,
}

#[cfg(feature = "git2-backend")]
impl Git2Backend<'_> {
    fn active_bar(&self) -> Option<ProgressBar> {
        self.progress_bar.lock().ok().and_then(|g| g.clone())
    }
}

#[cfg(feature = "git2-backend")]
fn to_git_oid(oid: Oid) -> GitOid {
    GitOid::from_slice(oid.as_bytes()).expect("git2 SHA-1 OID is 20 bytes")
}

#[cfg(feature = "git2-backend")]
fn from_git_oid(oid: GitOid) -> Oid {
    Oid::from_bytes(oid.as_bytes()).expect("GitOid is 20 bytes")
}

#[cfg(feature = "git2-backend")]
impl GitBackend for Git2Backend<'_> {
    fn resolve_branch(&self, branch: &str) -> Result<ResolvedRef> {
        let repo = Repository::open(self.repo_dir)
            .with_context(|| format!("opening repository {}", self.repo_dir.display()))?;
        resolve_branch_git2(&repo, branch)
    }

    fn walk_reachable_commits(
        &self,
        head: GitOid,
        quiet: bool,
        on_commit: &mut dyn FnMut(CommitMeta) -> Result<()>,
    ) -> Result<()> {
        let repo = Repository::open(self.repo_dir)
            .with_context(|| format!("opening repository {}", self.repo_dir.display()))?;
        let mailmap = repo.mailmap().context("loading repository mailmap")?;
        let mut walk = repo.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        walk.push(from_git_oid(head))?;
        for oid in walk {
            let oid = oid?;
            let commit = repo.find_commit(oid)?;
            let (author_name, author_email) =
                mailmap_author_name_email(&mailmap, &commit.author(), quiet);
            on_commit(CommitMeta {
                oid: to_git_oid(oid),
                timestamp_secs: commit.time().seconds(),
                author_name,
                author_email,
            })?;
        }
        Ok(())
    }

    fn first_parent_chain(&self, head: GitOid) -> Result<Vec<(GitOid, i64)>> {
        let repo = Repository::open(self.repo_dir)
            .with_context(|| format!("opening repository {}", self.repo_dir.display()))?;
        let mut out = Vec::new();
        let mut current = repo.find_commit(from_git_oid(head))?;
        loop {
            out.push((to_git_oid(current.id()), current.time().seconds()));
            if current.parent_count() == 0 {
                break;
            }
            current = current.parent(0)?;
        }
        Ok(out)
    }

    fn discover_commit_blobs(
        &self,
        sampled: &[(GitOid, i64)],
        filter: &PathFilter,
        on_commit_done: &mut dyn FnMut(),
    ) -> Result<Vec<Vec<BlobEntry>>> {
        match self.mode {
            ExecutionMode::Serial => {
                let repo = Repository::open(self.repo_dir).context("opening repo")?;
                let mut out = Vec::with_capacity(sampled.len());
                for (oid, _) in sampled {
                    let commit = repo.find_commit(from_git_oid(*oid))?;
                    let tree = commit.tree()?;
                    let entries = collect_blob_entries(&repo, &tree, filter)?;
                    on_commit_done();
                    out.push(entries);
                }
                Ok(out)
            }
            ExecutionMode::Parallel(pool) => {
                let bar = self.active_bar();
                discover_entries_parallel(pool, self.repo_dir, sampled, filter, bar.as_ref())
            }
        }
    }

    fn blame_files(
        &self,
        tasks: &[(usize, GitOid, &BlobEntry)],
        ignore_whitespace: bool,
        quiet: bool,
        timing: &TimingStats,
        measure_time: bool,
        on_file_done: &mut dyn FnMut(u64),
    ) -> Result<Vec<(usize, String, Vec<BlameHunk>)>> {
        match self.mode {
            ExecutionMode::Serial => {
                let repo = Repository::open(self.repo_dir).context("opening repo")?;
                let mailmap = repo.mailmap().context("loading mailmap")?;
                let mut out = Vec::with_capacity(tasks.len());
                for (plan_idx, commit_oid, entry) in tasks {
                    let mut opts = BlameOptions::new();
                    opts.newest_commit(from_git_oid(*commit_oid));
                    if ignore_whitespace {
                        opts.ignore_whitespace(true);
                    }
                    let hunks = blame_one_git2(
                        &repo,
                        &mailmap,
                        entry,
                        &mut opts,
                        timing,
                        measure_time,
                        quiet,
                    )
                    .with_context(|| format!("blaming {} at commit {}", entry.path, commit_oid))?;
                    on_file_done(1);
                    out.push((*plan_idx, entry.path.clone(), hunks));
                }
                Ok(out)
            }
            ExecutionMode::Parallel(pool) => {
                let bar = self.active_bar();
                let results: Vec<Result<(usize, String, Vec<BlameHunk>)>> = pool.install(|| {
                    tasks
                        .par_iter()
                        .map_init(
                            || -> Result<(Repository, Mailmap)> {
                                let repo = Repository::open(self.repo_dir)
                                    .context("opening repo on worker")?;
                                let mailmap =
                                    repo.mailmap().context("loading mailmap on worker")?;
                                Ok((repo, mailmap))
                            },
                            |init_result, (plan_idx, commit_oid, entry)| {
                                let (repo, mailmap) = init_result.as_ref().map_err(|e| {
                                    anyhow!("{e:#}").context(format!(
                                        "blaming {} at commit {}",
                                        entry.path, commit_oid
                                    ))
                                })?;
                                let mut opts = BlameOptions::new();
                                opts.newest_commit(from_git_oid(*commit_oid));
                                if ignore_whitespace {
                                    opts.ignore_whitespace(true);
                                }
                                let hunks = blame_one_git2(
                                    repo,
                                    mailmap,
                                    entry,
                                    &mut opts,
                                    timing,
                                    measure_time,
                                    quiet,
                                )
                                .with_context(|| {
                                    format!("blaming {} at commit {}", entry.path, commit_oid)
                                })?;
                                if let Some(b) = &bar {
                                    b.inc(1);
                                }
                                Ok((*plan_idx, entry.path.clone(), hunks))
                            },
                        )
                        .collect()
                });

                let mut out = Vec::with_capacity(results.len());
                for r in results {
                    out.push(r?);
                }
                Ok(out)
            }
        }
    }
}

#[cfg(feature = "git2-backend")]
fn collect_blob_entries(
    _repo: &Repository,
    tree: &git2::Tree<'_>,
    filter: &PathFilter,
) -> Result<Vec<BlobEntry>> {
    let mut out = Vec::new();
    tree.walk(git2::TreeWalkMode::PreOrder, |dir, entry| {
        if entry.kind() != Some(git2::ObjectType::Blob) {
            return git2::TreeWalkResult::Ok;
        }
        let name = match entry.name() {
            Some(n) => n,
            None => return git2::TreeWalkResult::Ok, // skip non-utf8 names
        };
        let path = if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}{name}")
        };
        if filter.allows(&path) {
            out.push(BlobEntry {
                path,
                blob_oid: to_git_oid(entry.id()),
            });
        }
        git2::TreeWalkResult::Ok
    })?;
    Ok(out)
}

#[cfg(feature = "git2-backend")]
fn discover_entries_parallel(
    pool: &rayon::ThreadPool,
    repo_dir: &Path,
    sampled: &[(GitOid, i64)],
    filter: &PathFilter,
    progress: Option<&ProgressBar>,
) -> Result<Vec<Vec<BlobEntry>>> {
    let results: Vec<Result<Vec<BlobEntry>>> = pool.install(|| {
        sampled
            .par_iter()
            .map_init(
                || Repository::open(repo_dir).context("opening repo on worker"),
                |repo_result, (oid, _)| -> Result<Vec<BlobEntry>> {
                    let repo = repo_result.as_ref().map_err(|e| anyhow!("{e}"))?;
                    let commit = repo.find_commit(from_git_oid(*oid))?;
                    let tree = commit.tree()?;
                    let entries = collect_blob_entries(repo, &tree, filter)?;
                    if let Some(b) = progress {
                        b.inc(1);
                    }
                    Ok(entries)
                },
            )
            .collect()
    });
    let mut out = Vec::with_capacity(results.len());
    for r in results {
        out.push(r?);
    }
    Ok(out)
}

#[cfg(feature = "git2-backend")]
fn blame_one_git2(
    repo: &Repository,
    mailmap: &Mailmap,
    entry: &BlobEntry,
    opts: &mut BlameOptions,
    timing: &TimingStats,
    measure_time: bool,
    quiet: bool,
) -> Result<Vec<BlameHunk>> {
    let blame_start = measure_time.then(Instant::now);
    let blame = repo.blame_file(Path::new(&entry.path), Some(opts))?;
    if let Some(start) = blame_start {
        let elapsed_us = start.elapsed().as_micros() as u64;
        timing
            .blame_time_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
    }

    let post_start = measure_time.then(Instant::now);
    let mut hunks = Vec::with_capacity(blame.len());
    for hunk in blame.iter() {
        let lines = hunk.lines_in_hunk() as u64;
        if lines == 0 {
            continue;
        }
        let orig_oid = to_git_oid(hunk.orig_commit_id());
        let signature = hunk.orig_signature();
        let (author_name, author_email) = mailmap_author_name_email(mailmap, &signature, quiet);
        hunks.push(BlameHunk {
            lines,
            orig_commit_oid: orig_oid,
            author_name,
            author_email,
        });
    }
    if let Some(start) = post_start {
        let elapsed_us = start.elapsed().as_micros() as u64;
        timing
            .post_blame_time_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
    }
    Ok(hunks)
}

/// Resolves `sig` against `mailmap`, mirroring the Python
/// `get_mailmap_author_name_email` helper: the name and email are rewritten
/// according to the repository's `.mailmap` (falling back to the original
/// identity if resolution fails or fields are missing).
#[cfg(feature = "git2-backend")]
fn mailmap_author_name_email(
    mailmap: &Mailmap,
    sig: &Signature<'_>,
    quiet: bool,
) -> (String, String) {
    match mailmap.resolve_signature(sig) {
        Ok(resolved) => mailmap_identity_or_original(sig, resolved.name(), resolved.email()),
        Err(e) => {
            if !quiet {
                eprintln!(
                    "warning: mailmap resolution failed for '{} <{}>': {e}; using unmapped identity",
                    sig.name().unwrap_or(""),
                    sig.email().unwrap_or("")
                );
            }
            mailmap_identity_or_original(sig, None, None)
        }
    }
}

#[cfg(feature = "git2-backend")]
fn mailmap_identity_or_original(
    sig: &Signature<'_>,
    resolved_name: Option<&str>,
    resolved_email: Option<&str>,
) -> (String, String) {
    (
        resolved_name
            .unwrap_or_else(|| sig.name().unwrap_or(""))
            .to_string(),
        resolved_email
            .unwrap_or_else(|| sig.email().unwrap_or(""))
            .to_string(),
    )
}

#[cfg(feature = "git2-backend")]
fn resolve_branch_git2(repo: &Repository, branch: &str) -> Result<ResolvedRef> {
    if let Ok(reference) = repo.find_reference(&format!("refs/heads/{branch}")) {
        let reference = reference
            .resolve()
            .with_context(|| format!("resolving branch '{branch}'"))?;
        if let Some(oid) = reference.target() {
            return Ok(ResolvedRef {
                commit_oid: to_git_oid(oid),
                fallback_warning: None,
            });
        }
    }
    let head = repo.head().context("resolving HEAD")?;
    let head_oid = match head.target() {
        Some(oid) => oid,
        None => head
            .resolve()
            .context("resolving HEAD target")?
            .target()
            .ok_or_else(|| anyhow!("HEAD target is not a direct reference"))?,
    };
    let head_branch = head
        .symbolic_target()
        .or_else(|| head.name())
        .and_then(|name| name.strip_prefix("refs/heads/"))
        .map(str::to_string);
    let warning = if let Some(default_branch) = head_branch {
        format!(
            "Requested branch: '{branch}' does not exist. Falling back to default branch '{default_branch}'"
        )
    } else {
        format!(
            "Requested branch: '{branch}' does not exist. Falling back to HEAD commit '{head_oid}'"
        )
    };
    Ok(ResolvedRef {
        commit_oid: to_git_oid(head_oid),
        fallback_warning: Some(warning),
    })
}

#[cfg(feature = "git2-backend")]
fn make_bar(quiet: bool, msg: &str, total: Option<u64>) -> ProgressBar {
    if quiet {
        return ProgressBar::hidden();
    }
    let bar = match total {
        Some(t) => ProgressBar::new(t),
        None => ProgressBar::new_spinner(),
    };
    let style = match total {
        Some(_) => ProgressStyle::with_template(
            "{msg:<55} [{bar:30}] {pos}/{len} ({elapsed_precise} / ETA {eta_precise})",
        ),
        None => ProgressStyle::with_template("{msg:<55} {pos} ({elapsed_precise})"),
    };
    if let Ok(s) = style {
        bar.set_style(s);
    }
    bar.set_message(msg.to_string());
    bar
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_domain_handles_emails() {
        assert_eq!(extract_domain("alice@example.com"), "example.com");
        assert_eq!(extract_domain("noemail"), "noemail");
        assert_eq!(extract_domain(""), "");
    }

    #[cfg(feature = "git2-backend")]
    #[test]
    fn mailmap_fallback_preserves_original_fields_independently() {
        let sig = Signature::now("Alice", "alice@example.com").unwrap();

        assert_eq!(
            mailmap_identity_or_original(&sig, None, Some("alice@new.example.com")),
            ("Alice".to_string(), "alice@new.example.com".to_string())
        );
        assert_eq!(
            mailmap_identity_or_original(&sig, Some("Alice Wonderland"), None),
            (
                "Alice Wonderland".to_string(),
                "alice@example.com".to_string()
            )
        );
        assert_eq!(
            mailmap_identity_or_original(&sig, None, None),
            ("Alice".to_string(), "alice@example.com".to_string())
        );
    }

    #[test]
    fn merge_results_sums_curves_and_orders_survival_by_time() {
        let t0 = Utc.timestamp_opt(1_000, 0).unwrap();
        let t1 = Utc.timestamp_opt(2_000, 0).unwrap();
        let t2 = Utc.timestamp_opt(3_000, 0).unwrap();

        let mut cohorts_a = BTreeMap::new();
        cohorts_a.insert("2020".to_string(), vec![1u64, 1u64]);
        let mut cohorts_b = BTreeMap::new();
        cohorts_b.insert("2020".to_string(), vec![5u64]);
        cohorts_b.insert("2021".to_string(), vec![2u64]);

        let mut langs_a = BTreeMap::new();
        langs_a.insert("Rust".to_string(), vec![1u64, 1u64]);
        let mut langs_b = BTreeMap::new();
        langs_b.insert("Rust".to_string(), vec![5u64]);
        langs_b.insert("Python".to_string(), vec![2u64]);

        let a = AnalyzeResult {
            timestamps: vec![t0, t1],
            cohorts: cohorts_a,
            exts: BTreeMap::new(),
            languages: langs_a,
            authors: BTreeMap::new(),
            dirs: BTreeMap::new(),
            domains: BTreeMap::new(),
            survival: BTreeMap::from([("deadbeef".to_string(), vec![(3000, 5), (1000, 9)])]),
        };
        let b = AnalyzeResult {
            timestamps: vec![t2],
            cohorts: cohorts_b,
            exts: BTreeMap::new(),
            languages: langs_b,
            authors: BTreeMap::new(),
            dirs: BTreeMap::new(),
            domains: BTreeMap::new(),
            survival: BTreeMap::from([("deadbeef".to_string(), vec![(2000, 7)])]),
        };

        let merged = merge_results(&[a, b]).unwrap();

        assert_eq!(merged.timestamps, vec![t0, t1, t2]);
        assert_eq!(merged.cohorts.get("2020"), Some(&vec![1, 1, 1 + 5]));
        assert_eq!(merged.cohorts.get("2021"), Some(&vec![0, 0, 2]));
        assert_eq!(merged.languages.get("Rust"), Some(&vec![1, 1, 1 + 5]));
        assert_eq!(merged.languages.get("Python"), Some(&vec![0, 0, 2]));

        assert_eq!(
            merged.survival.get("deadbeef"),
            Some(&vec![(1000, 9), (2000, 7), (3000, 5)])
        );
    }

    #[cfg(feature = "git2-backend")]
    #[test]
    fn discover_entries_matches_sequential_across_multiple_workers() {
        use std::process::Command;
        use tempfile::tempdir;

        let dir = tempdir().unwrap();
        let repo_path = dir.path();

        let run = |args: &[&str], date: &str| {
            let status = Command::new("git")
                .args(args)
                .current_dir(repo_path)
                .env("GIT_AUTHOR_NAME", "Alice")
                .env("GIT_AUTHOR_EMAIL", "alice@example.com")
                .env("GIT_COMMITTER_NAME", "Alice")
                .env("GIT_COMMITTER_EMAIL", "alice@example.com")
                .env("GIT_AUTHOR_DATE", date)
                .env("GIT_COMMITTER_DATE", date)
                .status()
                .expect("git available");
            assert!(status.success(), "git {args:?} failed");
        };
        let head_oid = || -> GitOid {
            let output = Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(repo_path)
                .output()
                .expect("git available");
            assert!(output.status.success());
            GitOid::from_hex(String::from_utf8(output.stdout).unwrap().trim()).unwrap()
        };

        run(&["init", "-q", "-b", "main"], "2024-01-01T00:00:00Z");
        run(
            &["config", "commit.gpgsign", "false"],
            "2024-01-01T00:00:00Z",
        );

        const N_COMMITS: usize = 5;
        const N_FILES: usize = 4;
        let mut sampled: Vec<(GitOid, i64)> = Vec::new();
        for i in 0..N_COMMITS {
            for f in 0..N_FILES {
                std::fs::write(
                    repo_path.join(format!("file{f}.txt")),
                    format!("commit {i} touches file {f}\nline two\n"),
                )
                .unwrap();
            }
            let date = format!("2024-01-{:02}T00:00:00Z", i + 1);
            run(&["add", "-A"], &date);
            run(&["commit", "-q", "-m", &format!("commit {i}")], &date);
            sampled.push((head_oid(), i as i64));
        }

        let repo = Repository::open(repo_path).unwrap();
        let filter = PathFilter::new(&[], &[], true).unwrap();

        let sequential: Vec<Vec<(String, GitOid)>> = sampled
            .iter()
            .map(|(oid, _)| {
                let commit = repo.find_commit(from_git_oid(*oid)).unwrap();
                let tree = commit.tree().unwrap();
                collect_blob_entries(&repo, &tree, &filter)
                    .unwrap()
                    .into_iter()
                    .map(|e| (e.path, e.blob_oid))
                    .collect()
            })
            .collect();

        let ExecutionMode::Parallel(pool) = build_execution_mode(4).unwrap() else {
            panic!("expected parallel mode");
        };
        let parallel: Vec<Vec<(String, GitOid)>> =
            discover_entries_parallel(&pool, repo_path, &sampled, &filter, None)
                .unwrap()
                .into_iter()
                .map(|entries| entries.into_iter().map(|e| (e.path, e.blob_oid)).collect())
                .collect();

        assert_eq!(parallel, sequential);
    }
}
