//! Repository backend abstraction and progress reporting hooks for `got-core`.
//!
//! Separating Git access behind [`GitBackend`] lets native CLI builds keep
//! their parallel `libgit2` (`git2`) implementation while WebAssembly builds
//! (`got-wasm`) plug in a pure-Rust, in-memory packfile backend (`gitoxide`)
//! with no C or filesystem dependencies.

use std::fmt;
use std::str::FromStr;

use anyhow::{anyhow, bail, Result};

use crate::analyze::TimingStats;
use crate::path_filter::PathFilter;

/// A 20-byte SHA-1 Git object identifier, independent of any specific Git
/// library (`git2::Oid` or `gix_hash::ObjectId`).
#[derive(Copy, Clone, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct GitOid([u8; 20]);

impl GitOid {
    /// Constructs a [`GitOid`] from raw 20-byte SHA-1 bytes.
    pub const fn from_bytes(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    /// Constructs a [`GitOid`] from a 20-byte slice.
    pub fn from_slice(slice: &[u8]) -> Result<Self> {
        let bytes: [u8; 20] = slice.try_into().map_err(|_| {
            anyhow!(
                "invalid SHA-1 byte length: expected 20, got {}",
                slice.len()
            )
        })?;
        Ok(Self(bytes))
    }

    /// Parses a 40-character hexadecimal SHA-1 string.
    pub fn from_hex(hex: &str) -> Result<Self> {
        if hex.len() != 40 {
            bail!(
                "invalid SHA-1 hex length: expected 40 chars, got {}",
                hex.len()
            );
        }
        let mut out = [0u8; 20];
        let raw = hex.as_bytes();
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = hex_nibble(raw[2 * i])
                .ok_or_else(|| anyhow!("invalid hex character in OID: {hex:?}"))?;
            let lo = hex_nibble(raw[2 * i + 1])
                .ok_or_else(|| anyhow!("invalid hex character in OID: {hex:?}"))?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(out))
    }

    /// Returns the underlying 20-byte SHA-1 array.
    pub const fn as_bytes(&self) -> &[u8; 20] {
        &self.0
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

impl FromStr for GitOid {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::from_hex(s)
    }
}

impl fmt::Display for GitOid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut buf = [0u8; 40];
        for (i, &byte) in self.0.iter().enumerate() {
            buf[2 * i] = HEX[(byte >> 4) as usize];
            buf[2 * i + 1] = HEX[(byte & 0x0f) as usize];
        }
        f.write_str(std::str::from_utf8(&buf).expect("ascii hex"))
    }
}

impl fmt::Debug for GitOid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GitOid({self})")
    }
}

/// Outcome of resolving the requested branch (with optional fallback to `HEAD`).
#[derive(Clone, Debug)]
pub struct ResolvedRef {
    pub commit_oid: GitOid,
    /// Present when the requested branch did not exist and resolution fell back
    /// to the repository's default branch or `HEAD` commit.
    pub fallback_warning: Option<String>,
}

/// Commit metadata yielded during the reachable-commit walk.
#[derive(Clone, Debug)]
pub struct CommitMeta {
    pub oid: GitOid,
    /// Committer Unix timestamp in seconds (matching `git2::Commit::time().seconds()`).
    pub timestamp_secs: i64,
    /// Author name after `.mailmap` resolution.
    pub author_name: String,
    /// Author email after `.mailmap` resolution.
    pub author_email: String,
}

/// A blob entry in a commit tree that passed path filtering.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobEntry {
    /// Forward-slash, repository-relative path.
    pub path: String,
    pub blob_oid: GitOid,
}

/// Contiguous range of lines attributed to a single source commit by `blame`.
#[derive(Clone, Debug)]
pub struct BlameHunk {
    pub lines: u64,
    pub orig_commit_oid: GitOid,
    /// Author name of `orig_commit_oid` after `.mailmap` resolution.
    pub author_name: String,
    /// Author email of `orig_commit_oid` after `.mailmap` resolution.
    pub author_email: String,
}

/// Analysis stage reported to [`ProgressReporter`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ProgressPhase {
    ListingCommits,
    BacktrackingBranch,
    DiscoveringEntries,
    AnalyzingBlame,
}

impl ProgressPhase {
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::ListingCommits => "Listing all commits",
            Self::BacktrackingBranch => "Backtracking the master branch",
            Self::DiscoveringEntries => "Discovering entries",
            Self::AnalyzingBlame => "Analyzing commits (blame)",
        }
    }
}

/// Receives structured progress updates during [`crate::analyze_with_backend`].
pub trait ProgressReporter {
    fn start_phase(&mut self, phase: ProgressPhase, total: Option<u64>);
    fn inc(&mut self, delta: u64);
    fn finish_phase(&mut self);
}

/// Silent [`ProgressReporter`] implementation.
#[derive(Default)]
pub struct NoopProgress;

impl ProgressReporter for NoopProgress {
    fn start_phase(&mut self, _phase: ProgressPhase, _total: Option<u64>) {}
    fn inc(&mut self, _delta: u64) {}
    fn finish_phase(&mut self) {}
}

/// Callback-backed [`ProgressReporter`] useful for Web Workers / UIs.
pub struct CallbackProgress<F> {
    phase: ProgressPhase,
    completed: u64,
    total: Option<u64>,
    callback: F,
}

impl<F> CallbackProgress<F>
where
    F: FnMut(ProgressPhase, u64, Option<u64>),
{
    pub fn new(callback: F) -> Self {
        Self {
            phase: ProgressPhase::ListingCommits,
            completed: 0,
            total: None,
            callback,
        }
    }
}

impl<F> ProgressReporter for CallbackProgress<F>
where
    F: FnMut(ProgressPhase, u64, Option<u64>),
{
    fn start_phase(&mut self, phase: ProgressPhase, total: Option<u64>) {
        self.phase = phase;
        self.completed = 0;
        self.total = total;
        (self.callback)(self.phase, 0, self.total);
    }

    fn inc(&mut self, delta: u64) {
        self.completed += delta;
        (self.callback)(self.phase, self.completed, self.total);
    }

    fn finish_phase(&mut self) {
        (self.callback)(self.phase, self.completed, self.total);
    }
}

/// Pluggable Git access layer consumed by [`crate::analyze_with_backend`].
pub trait GitBackend {
    /// Resolves `refs/heads/{branch}` or falls back to `HEAD`.
    fn resolve_branch(&self, branch: &str) -> Result<ResolvedRef>;

    /// Visits every commit reachable from `head`, resolving author identities
    /// through the repository's `.mailmap`.
    fn walk_reachable_commits(
        &self,
        head: GitOid,
        quiet: bool,
        on_commit: &mut dyn FnMut(CommitMeta) -> Result<()>,
    ) -> Result<()>;

    /// Walks the first-parent chain starting at `head` (most recent first),
    /// returning `(commit_oid, committer_timestamp_secs)` pairs.
    fn first_parent_chain(&self, head: GitOid) -> Result<Vec<(GitOid, i64)>>;

    /// Collects all blob entries matching `filter` for each sampled commit,
    /// preserving the order of `sampled`.
    fn discover_commit_blobs(
        &self,
        sampled: &[(GitOid, i64)],
        filter: &PathFilter,
        on_commit_done: &mut dyn FnMut(),
    ) -> Result<Vec<Vec<BlobEntry>>>;

    /// Runs `blame` for a batch of `(plan_idx, commit_oid, entry)` tasks and
    /// returns `(plan_idx, path, hunks)` for each blamed file.
    fn blame_files(
        &self,
        tasks: &[(usize, GitOid, &BlobEntry)],
        ignore_whitespace: bool,
        quiet: bool,
        timing: &TimingStats,
        measure_time: bool,
        on_file_done: &mut dyn FnMut(u64),
    ) -> Result<Vec<(usize, String, Vec<BlameHunk>)>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_oid_hex_roundtrip() {
        let hex = "ebd40bdc6d608482c0b14fb2a289e34b67e366db";
        let oid = GitOid::from_hex(hex).unwrap();
        assert_eq!(oid.to_string(), hex);
        assert_eq!(GitOid::from_slice(oid.as_bytes()).unwrap(), oid);
        assert!(GitOid::from_hex("short").is_err());
        assert!(GitOid::from_hex("zzzz0bdc6d608482c0b14fb2a289e34b67e366db").is_err());
    }
}
