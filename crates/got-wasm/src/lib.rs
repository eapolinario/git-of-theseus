//! WebAssembly entry points and pure-Rust in-memory Git `.pack` backend for
//! `git-of-theseus`.
//!
//! `got-wasm` implements [`got_core::backend::GitBackend`] directly on top of
//! an in-memory Git v2 packfile buffer using `gitoxide` (`gix-pack`,
//! `gix-object`, `gix-blame`, and `gix-mailmap`). This avoids any C
//! dependencies (`libgit2`), virtual filesystems, or per-object JS↔WASM calls.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use anyhow::{anyhow, bail, Context, Result};
use gix_hash::{oid, Kind as HashKind, ObjectId};
use gix_object::bstr::BStr;
use gix_object::{Find, FindExt};
use gix_pack::data::decode::entry::ResolvedBase;
use got_core::analyze::{
    analyze_with_backend_and_warning, AnalyzeOptions, SurvivalSeries, TimingStats,
    DEFAULT_INTERVAL_SECS,
};
use got_core::backend::{
    BlameHunk, BlobEntry, CallbackProgress, CommitMeta, GitBackend, GitOid, NoopProgress,
    ProgressPhase, ProgressReporter, ResolvedRef,
};
use got_core::output::CurveJson;
use got_core::path_filter::PathFilter;
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use web_time::Instant;

/// Number of initial bytes inspected for NUL (`0x00`) to classify a blob as
/// binary, matching Git / `xdiff`'s `FIRST_FEW_BYTES` heuristic.
const BINARY_CHECK_BYTES: usize = 8000;

/// Default LRU byte budget for decoded delta chains inside `gix-pack`.
const PACK_LRU_CACHE_BYTES: usize = 32 * 1024 * 1024;

fn default_cohort_format() -> String {
    "%Y".to_string()
}

const fn default_interval_secs() -> i64 {
    DEFAULT_INTERVAL_SECS
}

/// Parameters accepted by [`analyze_pack_bytes`] and the JS `analyzePack`
/// wrapper.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackAnalysisRequest {
    /// 40-char hex SHA-1 of the fallback `HEAD` commit included in the pack.
    pub head_oid: String,
    /// Optional default branch short name (e.g. `"main"` from `HEAD` symref)
    /// used when formatting branch-fallback warnings.
    #[serde(default)]
    pub default_branch: Option<String>,
    /// Optional map of branch short names (`"main"`, `"master"`, ...) to
    /// 40-char hex commit OIDs discovered via `ls-refs`.
    #[serde(default)]
    pub branches: BTreeMap<String, String>,
    /// Requested branch short name. When empty (`""`), `head_oid` is analyzed
    /// directly without emitting a fallback warning.
    #[serde(default)]
    pub branch: String,
    #[serde(default = "default_cohort_format")]
    pub cohort_format: String,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: i64,
    #[serde(default)]
    pub only: Vec<String>,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub all_filetypes: bool,
    #[serde(default)]
    pub ignore_whitespace: bool,
}

/// Summary metadata returned alongside the analysis curves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackAnalysisMeta {
    pub resolved_commit: String,
    pub indexed_objects: usize,
    pub sampled_commits: usize,
    pub files_blamed: u64,
    pub skipped_binary_files: u64,
    pub skipped_missing_blobs: u64,
    pub warnings: Vec<String>,
}

/// Complete response returned by [`analyze_pack_bytes`] and `analyzePack`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackAnalysisResponse {
    pub cohorts: CurveJson,
    pub exts: CurveJson,
    pub languages: CurveJson,
    pub authors: CurveJson,
    pub dirs: CurveJson,
    pub domains: CurveJson,
    pub survival: BTreeMap<String, SurvivalSeries>,
    pub meta: PackAnalysisMeta,
}

/// In-memory Git object database backed by a single Git v2 `.pack` byte buffer.
pub struct InMemoryPackOdb {
    pack: gix_pack::data::File<Vec<u8>>,
    offsets: HashMap<ObjectId, u64>,
    state: RefCell<(gix_zlib::Inflate, gix_pack::cache::lru::MemoryCappedHashmap)>,
}

impl InMemoryPackOdb {
    /// Indexes all objects in a raw `.pack` buffer in memory without touching
    /// the filesystem.
    pub fn from_pack_bytes(pack_bytes: Vec<u8>) -> Result<Self> {
        let pack = gix_pack::data::File::from_data(pack_bytes, PathBuf::new(), HashKind::Sha1)
            .map_err(|e| anyhow!("invalid git packfile: {e}"))?;
        let num_objects = pack.num_objects();
        let mut offsets: HashMap<ObjectId, u64> = HashMap::with_capacity(num_objects as usize);
        let mut inflate = gix_zlib::Inflate::default();
        let mut cache = gix_pack::cache::lru::MemoryCappedHashmap::new(PACK_LRU_CACHE_BYTES);
        let mut decomp_buf = Vec::new();
        let mut delta_buf = Vec::new();

        let mut cursor: u64 = 12; // 12-byte PACK header ("PACK" + version + count)
        let mut pending_ref_deltas: Vec<u64> = Vec::new();

        for _ in 0..num_objects {
            let entry_offset = cursor;
            let entry = pack
                .entry(entry_offset)
                .map_err(|e| anyhow!("corrupt pack entry at offset {entry_offset}: {e}"))?;
            let size = usize::try_from(entry.decompressed_size)
                .context("pack entry decompressed size exceeds wasm32 address space")?;
            decomp_buf.resize(size, 0);
            let consumed = pack
                .decompress_entry(&entry, &mut inflate, &mut decomp_buf)
                .map_err(|e| anyhow!("decompressing pack entry at offset {entry_offset}: {e}"))?;
            cursor = entry.data_offset + consumed as u64;

            if let Some(kind) = entry.header.as_kind() {
                // Non-delta entry: compute its SHA-1 directly from `decomp_buf`
                // without decompressing a second time.
                let obj_id = gix_object::compute_hash(HashKind::Sha1, kind, &decomp_buf)
                    .map_err(|e| anyhow!("computing object hash: {e}"))?;
                offsets.insert(obj_id, entry_offset);
                continue;
            }

            let resolve = |id: &oid, _out: &mut Vec<u8>| {
                offsets
                    .get(id)
                    .map(|&off| pack.entry(off).map(ResolvedBase::InPack))
                    .transpose()
            };
            match pack.decode_entry(entry, &mut delta_buf, &mut inflate, &resolve, &mut cache) {
                Ok(outcome) => {
                    let obj_id = gix_object::compute_hash(HashKind::Sha1, outcome.kind, &delta_buf)
                        .map_err(|e| anyhow!("computing delta object hash: {e}"))?;
                    offsets.insert(obj_id, entry_offset);
                }
                Err(_) => {
                    pending_ref_deltas.push(entry_offset);
                }
            }
        }

        // Resolve any REF_DELTA entries whose base object appeared later in the pack.
        let mut progressed = true;
        while !pending_ref_deltas.is_empty() && progressed {
            progressed = false;
            let mut still_pending = Vec::new();
            for entry_offset in pending_ref_deltas {
                let entry = pack
                    .entry(entry_offset)
                    .map_err(|e| anyhow!("reading deferred delta entry: {e}"))?;
                let resolve = |id: &oid, _out: &mut Vec<u8>| {
                    offsets
                        .get(id)
                        .map(|&off| pack.entry(off).map(ResolvedBase::InPack))
                        .transpose()
                };
                match pack.decode_entry(entry, &mut delta_buf, &mut inflate, &resolve, &mut cache) {
                    Ok(outcome) => {
                        let obj_id =
                            gix_object::compute_hash(HashKind::Sha1, outcome.kind, &delta_buf)
                                .map_err(|e| anyhow!("computing deferred delta hash: {e}"))?;
                        offsets.insert(obj_id, entry_offset);
                        progressed = true;
                    }
                    Err(_) => still_pending.push(entry_offset),
                }
            }
            pending_ref_deltas = still_pending;
        }

        if !pending_ref_deltas.is_empty() {
            bail!(
                "packfile has {} unresolved REF_DELTA entries (thin pack without base objects)",
                pending_ref_deltas.len()
            );
        }

        Ok(Self {
            pack,
            offsets,
            state: RefCell::new((inflate, cache)),
        })
    }

    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }
}

impl gix_object::Find for InMemoryPackOdb {
    fn try_find<'a>(
        &self,
        id: &oid,
        buffer: &'a mut Vec<u8>,
    ) -> gix_error::Result<Option<gix_object::Data<'a>>> {
        let Some(&offset) = self.offsets.get(id) else {
            return Ok(None);
        };
        let entry = self.pack.entry(offset)?;
        let (ref mut inflate, ref mut cache) = *self.state.borrow_mut();
        let resolve = |base_id: &oid, _out: &mut Vec<u8>| {
            self.offsets
                .get(base_id)
                .map(|&off| self.pack.entry(off).map(ResolvedBase::InPack))
                .transpose()
        };
        let outcome = self
            .pack
            .decode_entry(entry, buffer, inflate, &resolve, cache)?;
        Ok(Some(gix_object::Data {
            kind: outcome.kind,
            object_hash: HashKind::Sha1,
            data: buffer.as_slice(),
        }))
    }
}

impl gix_object::FindHeader for InMemoryPackOdb {
    fn try_header(&self, id: &oid) -> gix_error::Result<Option<gix_object::Header>> {
        let Some(&offset) = self.offsets.get(id) else {
            return Ok(None);
        };
        let entry = self.pack.entry(offset)?;
        let (ref mut inflate, _) = *self.state.borrow_mut();
        let resolve = |base_id: &oid| {
            self.offsets
                .get(base_id)
                .map(|&off| {
                    self.pack
                        .entry(off)
                        .map(gix_pack::data::decode::header::ResolvedBase::InPack)
                })
                .transpose()
        };
        let outcome = self.pack.decode_header(entry, inflate, &resolve)?;
        Ok(Some(gix_object::Header {
            kind: outcome.kind,
            size: outcome.object_size,
        }))
    }
}

fn to_git_oid(id: ObjectId) -> GitOid {
    GitOid::from_slice(id.as_bytes()).expect("SHA-1 ObjectId is 20 bytes")
}

fn to_gix_oid(id: GitOid) -> ObjectId {
    ObjectId::from_bytes_or_panic(id.as_bytes())
}

#[derive(Default)]
struct BackendCounters {
    skipped_binary_files: u64,
    skipped_missing_blobs: u64,
}

/// `GitBackend` implementation backed by [`InMemoryPackOdb`] + `gix-blame`.
pub struct InMemoryPackBackend {
    odb: InMemoryPackOdb,
    head_oid: GitOid,
    default_branch: Option<String>,
    branches: HashMap<String, GitOid>,
    mailmap: RefCell<Option<gix_mailmap::Snapshot>>,
    author_cache: RefCell<HashMap<ObjectId, (String, String)>>,
    diff_platform: RefCell<gix_diff::blob::Platform>,
    counters: RefCell<BackendCounters>,
}

impl InMemoryPackBackend {
    pub fn new(
        odb: InMemoryPackOdb,
        head_oid: GitOid,
        default_branch: Option<String>,
        branches: HashMap<String, GitOid>,
    ) -> Self {
        let attr_state = gix_worktree::stack::state::Attributes::new(
            Default::default(),
            None,
            gix_worktree::stack::state::attributes::Source::IdMapping,
            Default::default(),
        );
        let attr_stack = gix_worktree::Stack::new(
            PathBuf::new(),
            gix_worktree::stack::State::AttributesStack(attr_state),
            gix_glob::pattern::Case::Sensitive,
            Vec::new(),
            Vec::new(),
        );
        let filter = gix_diff::blob::Pipeline::new(
            Default::default(),
            gix_filter::Pipeline::new(Default::default(), HashKind::Sha1, Default::default()),
            Vec::new(),
            Default::default(),
        );
        let platform = gix_diff::blob::Platform::new(
            Default::default(),
            filter,
            gix_diff::blob::pipeline::Mode::ToGit,
            attr_stack,
        );

        Self {
            odb,
            head_oid,
            default_branch,
            branches,
            mailmap: RefCell::new(None),
            author_cache: RefCell::new(HashMap::new()),
            diff_platform: RefCell::new(platform),
            counters: RefCell::new(BackendCounters::default()),
        }
    }

    fn load_mailmap_for(&self, commit_oid: ObjectId) -> Result<gix_mailmap::Snapshot> {
        let tree_id = {
            let mut commit_buf = Vec::new();
            let commit = self
                .odb
                .find_commit(&commit_oid, &mut commit_buf)
                .map_err(|e| anyhow!("finding commit {commit_oid} for mailmap: {e}"))?;
            commit.tree()
        };

        let mailmap_oid = {
            let mut tree_buf = Vec::new();
            let tree = self
                .odb
                .find_tree(&tree_id, &mut tree_buf)
                .map_err(|e| anyhow!("finding root tree {tree_id}: {e}"))?;
            tree.entries
                .iter()
                .find(|e| e.mode.is_blob() && e.filename == BStr::new(b".mailmap"))
                .map(|e| e.oid.to_owned())
        };

        if let Some(blob_oid) = mailmap_oid {
            let mut blob_buf = Vec::new();
            if let Some(data) = self
                .odb
                .try_find(&blob_oid, &mut blob_buf)
                .map_err(|e| anyhow!("reading .mailmap blob: {e}"))?
            {
                return Ok(gix_mailmap::Snapshot::from_bytes(data.data));
            }
        }
        Ok(gix_mailmap::Snapshot::default())
    }

    fn ensure_mailmap(&self, head: ObjectId) -> Result<()> {
        if self.mailmap.borrow().is_none() {
            let snapshot = self.load_mailmap_for(head)?;
            *self.mailmap.borrow_mut() = Some(snapshot);
        }
        Ok(())
    }

    fn resolve_author(&self, sig: gix_actor::SignatureRef<'_>) -> (String, String) {
        let borrow = self.mailmap.borrow();
        let (name_bstr, email_bstr) = match borrow.as_ref().and_then(|m| m.try_resolve_ref(sig)) {
            Some(resolved) => (
                resolved.name.unwrap_or(sig.name),
                resolved.email.unwrap_or(sig.email),
            ),
            None => (sig.name, sig.email),
        };
        (
            String::from_utf8_lossy(name_bstr.as_ref()).into_owned(),
            String::from_utf8_lossy(email_bstr.as_ref()).into_owned(),
        )
    }

    fn author_for_commit(&self, commit_id: ObjectId) -> Result<(String, String)> {
        if let Some(cached) = self.author_cache.borrow().get(&commit_id).cloned() {
            return Ok(cached);
        }
        let mut buf = Vec::new();
        let commit = self
            .odb
            .find_commit(&commit_id, &mut buf)
            .map_err(|e| anyhow!("decoding commit {commit_id}: {e}"))?;
        let sig = commit
            .author()
            .map_err(|e| anyhow!("parsing author on commit {commit_id}: {e}"))?;
        let pair = self.resolve_author(sig);
        self.author_cache
            .borrow_mut()
            .insert(commit_id, pair.clone());
        Ok(pair)
    }

    fn walk_tree_recursive(
        &self,
        tree_id: ObjectId,
        prefix: &str,
        filter: &PathFilter,
        out: &mut Vec<BlobEntry>,
    ) -> Result<()> {
        let mut buf = Vec::new();
        let tree = self
            .odb
            .find_tree(&tree_id, &mut buf)
            .map_err(|e| anyhow!("decoding tree {tree_id}: {e}"))?;

        let mut raw_entries: Vec<(gix_object::tree::EntryMode, String, ObjectId)> =
            Vec::with_capacity(tree.entries.len());
        for entry in &tree.entries {
            let Ok(name) = std::str::from_utf8(entry.filename.as_ref()) else {
                continue; // skip non-UTF-8 filenames, matching git2 backend
            };
            raw_entries.push((entry.mode, name.to_string(), entry.oid.to_owned()));
        }
        drop(buf);

        for (mode, name, entry_oid) in raw_entries {
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if mode.is_tree() {
                self.walk_tree_recursive(entry_oid, &path, filter, out)?;
            } else if mode.is_blob() && filter.allows(&path) {
                out.push(BlobEntry {
                    path,
                    blob_oid: to_git_oid(entry_oid),
                });
            }
        }
        Ok(())
    }
}

impl GitBackend for InMemoryPackBackend {
    fn resolve_branch(&self, branch: &str) -> Result<ResolvedRef> {
        let trimmed = branch.trim();
        if trimmed.is_empty() {
            return Ok(ResolvedRef {
                commit_oid: self.head_oid,
                fallback_warning: None,
            });
        }
        if let Some(&oid) = self.branches.get(trimmed) {
            return Ok(ResolvedRef {
                commit_oid: oid,
                fallback_warning: None,
            });
        }
        if self.default_branch.as_deref() == Some(trimmed) {
            return Ok(ResolvedRef {
                commit_oid: self.head_oid,
                fallback_warning: None,
            });
        }
        let warning = if let Some(default_branch) = &self.default_branch {
            format!(
                "Requested branch: '{trimmed}' does not exist. Falling back to default branch '{default_branch}'"
            )
        } else {
            format!(
                "Requested branch: '{trimmed}' does not exist. Falling back to HEAD commit '{}'",
                self.head_oid
            )
        };
        Ok(ResolvedRef {
            commit_oid: self.head_oid,
            fallback_warning: Some(warning),
        })
    }

    fn walk_reachable_commits(
        &self,
        head: GitOid,
        _quiet: bool,
        on_commit: &mut dyn FnMut(CommitMeta) -> Result<()>,
    ) -> Result<()> {
        let head_id = to_gix_oid(head);
        self.ensure_mailmap(head_id)?;

        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        queue.push_back(head_id);
        visited.insert(head_id);

        let mut buf = Vec::new();
        while let Some(commit_id) = queue.pop_front() {
            let commit = self
                .odb
                .find_commit(&commit_id, &mut buf)
                .map_err(|e| anyhow!("reading commit {commit_id}: {e}"))?;
            let timestamp_secs = commit
                .committer()
                .map_err(|e| anyhow!("parsing committer on {commit_id}: {e}"))?
                .seconds();
            let author_sig = commit
                .author()
                .map_err(|e| anyhow!("parsing author on {commit_id}: {e}"))?;
            let (author_name, author_email) = self.resolve_author(author_sig);
            let parents: Vec<ObjectId> = commit.parents().collect();

            self.author_cache
                .borrow_mut()
                .insert(commit_id, (author_name.clone(), author_email.clone()));

            on_commit(CommitMeta {
                oid: to_git_oid(commit_id),
                timestamp_secs,
                author_name,
                author_email,
            })?;

            for parent in parents {
                if visited.insert(parent) {
                    queue.push_back(parent);
                }
            }
        }
        Ok(())
    }

    fn first_parent_chain(&self, head: GitOid) -> Result<Vec<(GitOid, i64)>> {
        let mut out = Vec::new();
        let mut cur = to_gix_oid(head);
        let mut buf = Vec::new();
        loop {
            let commit = self
                .odb
                .find_commit(&cur, &mut buf)
                .map_err(|e| anyhow!("reading commit {cur}: {e}"))?;
            let ts = commit
                .committer()
                .map_err(|e| anyhow!("parsing committer on {cur}: {e}"))?
                .seconds();
            let first_parent = commit.parents().next();
            out.push((to_git_oid(cur), ts));
            match first_parent {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        Ok(out)
    }

    fn discover_commit_blobs(
        &self,
        sampled: &[(GitOid, i64)],
        filter: &PathFilter,
        on_commit_done: &mut dyn FnMut(),
    ) -> Result<Vec<Vec<BlobEntry>>> {
        let mut commit_buf = Vec::new();
        let mut out = Vec::with_capacity(sampled.len());
        for &(commit_oid, _) in sampled {
            let gix_oid = to_gix_oid(commit_oid);
            let commit = self
                .odb
                .find_commit(&gix_oid, &mut commit_buf)
                .map_err(|e| anyhow!("reading commit {commit_oid}: {e}"))?;
            let tree_id = commit.tree();
            let mut entries = Vec::new();
            self.walk_tree_recursive(tree_id, "", filter, &mut entries)?;
            on_commit_done();
            out.push(entries);
        }
        Ok(out)
    }

    fn blame_files(
        &self,
        tasks: &[(usize, GitOid, &BlobEntry)],
        ignore_whitespace: bool,
        _quiet: bool,
        timing: &TimingStats,
        measure_time: bool,
        on_file_done: &mut dyn FnMut(u64),
    ) -> Result<Vec<(usize, String, Vec<BlameHunk>)>> {
        if ignore_whitespace {
            bail!("--ignore-whitespace is not supported by the WebAssembly (gix-blame) backend");
        }

        let mut blob_buf = Vec::new();
        let mut out = Vec::with_capacity(tasks.len());

        for &(plan_idx, commit_oid, entry) in tasks {
            let blob_id = to_gix_oid(entry.blob_oid);
            let commit_id = to_gix_oid(commit_oid);

            // Check whether the target blob is present (partial clones with
            // `filter blob:limit=...` omit oversized blobs) and skip binary
            // blobs (NUL byte within the first 8,000 bytes) before handing
            // them to `gix-blame`.
            match self
                .odb
                .try_find(&blob_id, &mut blob_buf)
                .map_err(|e| anyhow!("reading blob {} ({}): {e}", entry.blob_oid, entry.path))?
            {
                None => {
                    self.counters.borrow_mut().skipped_missing_blobs += 1;
                    on_file_done(1);
                    out.push((plan_idx, entry.path.clone(), Vec::new()));
                    continue;
                }
                Some(data) => {
                    let check_len = data.data.len().min(BINARY_CHECK_BYTES);
                    if data.data[..check_len].contains(&0) {
                        self.counters.borrow_mut().skipped_binary_files += 1;
                        on_file_done(1);
                        out.push((plan_idx, entry.path.clone(), Vec::new()));
                        continue;
                    }
                }
            }

            let blame_start = measure_time.then(Instant::now);
            let blame_res = {
                let mut platform = self.diff_platform.borrow_mut();
                let res = gix_blame::file(
                    &self.odb,
                    gix_blame::Start::Commit(commit_id),
                    None,
                    &mut platform,
                    BStr::new(entry.path.as_bytes()),
                    gix_blame::Options::default(),
                );
                // Release decoded diff buffers retained by `Platform::set_resource`
                // across both successful and failed blame calls so memory stays
                // bounded by `PACK_LRU_CACHE_BYTES`.
                platform.clear_resource_cache();
                res
            };
            if let Some(start) = blame_start {
                timing
                    .blame_time_us
                    .fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
            }

            let outcome = match blame_res {
                Ok(o) => o,
                Err(err) => {
                    // If an ancestor version of this file was omitted by a
                    // `filter blob:limit=...` partial clone, `gix-blame`
                    // reports a missing blob; skip gracefully instead of
                    // aborting the entire repository analysis.
                    let msg = err.to_string();
                    if msg.contains("could not be found") || msg.contains("Could not find") {
                        self.counters.borrow_mut().skipped_missing_blobs += 1;
                        on_file_done(1);
                        out.push((plan_idx, entry.path.clone(), Vec::new()));
                        continue;
                    }
                    return Err(anyhow!(
                        "blaming {} at commit {}: {err}",
                        entry.path,
                        commit_oid
                    ));
                }
            };

            let mut hunks = Vec::with_capacity(outcome.entries.len());
            for blame_entry in outcome.entries {
                let (author_name, author_email) = self.author_for_commit(blame_entry.commit_id)?;
                hunks.push(BlameHunk {
                    lines: u64::from(blame_entry.len.get()),
                    orig_commit_oid: to_git_oid(blame_entry.commit_id),
                    author_name,
                    author_email,
                });
            }

            on_file_done(1);
            out.push((plan_idx, entry.path.clone(), hunks));
        }

        Ok(out)
    }
}

/// Pure-Rust entry point for analyzing a raw Git `.pack` byte buffer.
pub fn analyze_pack_bytes<P: ProgressReporter>(
    pack_bytes: Vec<u8>,
    request: &PackAnalysisRequest,
    progress: &mut P,
) -> Result<PackAnalysisResponse> {
    let head_oid = GitOid::from_hex(request.head_oid.trim())
        .with_context(|| format!("invalid head_oid {:?}", request.head_oid))?;

    let mut branches = HashMap::with_capacity(request.branches.len());
    for (name, hex) in &request.branches {
        let oid = GitOid::from_hex(hex.trim())
            .with_context(|| format!("invalid OID for branch {name:?}: {hex:?}"))?;
        branches.insert(name.clone(), oid);
    }

    let odb = InMemoryPackOdb::from_pack_bytes(pack_bytes)?;
    let indexed_objects = odb.len();
    let backend = InMemoryPackBackend::new(odb, head_oid, request.default_branch.clone(), branches);

    let resolved_preview = backend.resolve_branch(&request.branch)?;
    let timing = TimingStats::default();
    let options = AnalyzeOptions {
        repo_dir: PathBuf::new(),
        branch: request.branch.clone(),
        cohort_format: request.cohort_format.clone(),
        interval_secs: request.interval_secs,
        only: request.only.clone(),
        ignore: request.ignore.clone(),
        all_filetypes: request.all_filetypes,
        ignore_whitespace: request.ignore_whitespace,
        procs: 1,
        quiet: true,
        outdir: PathBuf::new(),
        merge: false,
        measure_time: true,
        timing: timing.clone(),
    };

    let (result, fallback_warning) =
        analyze_with_backend_and_warning(&backend, &options, progress)?;
    let formatted = result.to_output_json();
    let counters = backend.counters.borrow();
    let files_blamed = timing.files_blamed.load(Ordering::Relaxed);

    let mut warnings = Vec::new();
    if let Some(w) = fallback_warning {
        warnings.push(w);
    }
    if counters.skipped_missing_blobs > 0 {
        warnings.push(format!(
            "Skipped {} file revision(s) whose blobs exceeded the partial-clone size filter.",
            counters.skipped_missing_blobs
        ));
    }

    Ok(PackAnalysisResponse {
        cohorts: formatted.cohorts,
        exts: formatted.exts,
        languages: formatted.languages,
        authors: formatted.authors,
        dirs: formatted.dirs,
        domains: formatted.domains,
        survival: formatted.survival,
        meta: PackAnalysisMeta {
            resolved_commit: resolved_preview.commit_oid.to_string(),
            indexed_objects,
            sampled_commits: result.timestamps.len(),
            files_blamed,
            skipped_binary_files: counters.skipped_binary_files,
            skipped_missing_blobs: counters.skipped_missing_blobs,
            warnings,
        },
    })
}

fn phase_slug(phase: ProgressPhase) -> &'static str {
    match phase {
        ProgressPhase::ListingCommits => "listing_commits",
        ProgressPhase::BacktrackingBranch => "sampling_commits",
        ProgressPhase::DiscoveringEntries => "discovering_entries",
        ProgressPhase::AnalyzingBlame => "blaming",
    }
}

/// JavaScript-facing WASM entry point: analyzes a Git `.pack` `Uint8Array`
/// according to a JSON-serialized [`PackAnalysisRequest`], optionally invoking
/// `on_progress({ phase, message, completed, total })`, and returns a plain JS
/// object matching [`PackAnalysisResponse`].
#[wasm_bindgen(js_name = analyzePack)]
pub fn analyze_pack_js(
    pack_bytes: Vec<u8>,
    request_json: &str,
    on_progress: Option<js_sys::Function>,
) -> std::result::Result<JsValue, JsError> {
    let request: PackAnalysisRequest = serde_json::from_str(request_json)
        .map_err(|e| JsError::new(&format!("invalid analysis request JSON: {e}")))?;

    if let Some(cb) = &on_progress {
        emit_js_progress(
            cb,
            "indexing_pack",
            "Indexing packfile objects in memory",
            0,
            None,
        );
    }

    let response = if let Some(cb) = on_progress {
        let mut last_phase: Option<ProgressPhase> = None;
        let mut reporter = CallbackProgress::new(|phase, completed, total| {
            let phase_changed = last_phase != Some(phase);
            last_phase = Some(phase);
            let is_done = total.is_some_and(|t| completed >= t);
            let stride = match phase {
                ProgressPhase::ListingCommits | ProgressPhase::BacktrackingBranch => 64,
                ProgressPhase::DiscoveringEntries => 4,
                ProgressPhase::AnalyzingBlame => 2,
            };
            if phase_changed || is_done || completed % stride == 0 {
                emit_js_progress(
                    &cb,
                    phase_slug(phase),
                    phase.default_message(),
                    completed,
                    total,
                );
            }
        });
        analyze_pack_bytes(pack_bytes, &request, &mut reporter)
    } else {
        analyze_pack_bytes(pack_bytes, &request, &mut NoopProgress)
    }
    .map_err(|e| JsError::new(&format!("{e:#}")))?;

    let json_str = serde_json::to_string(&response)
        .map_err(|e| JsError::new(&format!("serializing response JSON: {e}")))?;
    js_sys::JSON::parse(&json_str)
        .map_err(|e| JsError::new(&format!("parsing response JSON in JS: {e:?}")))
}

fn emit_js_progress(
    cb: &js_sys::Function,
    phase: &str,
    message: &str,
    completed: u64,
    total: Option<u64>,
) {
    let payload = serde_json::json!({
        "phase": phase,
        "message": message,
        "completed": completed,
        "total": total,
    });
    if let Ok(parsed) = js_sys::JSON::parse(&payload.to_string()) {
        let _ = cb.call1(&JsValue::NULL, &parsed);
    }
}
