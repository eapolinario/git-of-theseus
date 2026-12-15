//! End-to-end parity and edge-case tests for `got-wasm`'s pure-Rust
//! `InMemoryPackBackend` (`gix-pack` + `gix-blame` + `gix-mailmap`).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use got_core::backend::NoopProgress;
use got_core::{analyze_in_memory, AnalyzeOptions};
use got_wasm::{analyze_pack_bytes, PackAnalysisRequest};
use tempfile::tempdir;

fn git_as(repo: &Path, name: &str, email: &str, date: &str, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .status()
        .expect("git binary must be available");
    assert!(status.success(), "git {args:?} failed");
}

fn rev_parse(repo: &Path, rev: &str) -> String {
    let out = Command::new("git")
        .args(["rev-parse", rev])
        .current_dir(repo)
        .output()
        .expect("git rev-parse");
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn pack_repo_revs(repo: &Path, revs_stdin: &str) -> Vec<u8> {
    let mut child = Command::new("git")
        .args(["pack-objects", "--stdout", "--revs"])
        .current_dir(repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("git pack-objects");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(revs_stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git pack-objects failed");
    out.stdout
}

#[test]
fn pack_backend_matches_git2_byte_for_byte_across_all_seven_outputs() {
    let dir = tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();

    git_as(
        &repo,
        "Alice",
        "alice@old.org",
        "2020-01-05T00:00:00Z",
        &["init", "-q", "-b", "main"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@old.org",
        "2020-01-05T00:00:00Z",
        &["config", "commit.gpgsign", "false"],
    );

    // Commit 1 (2020): Rust + Python + binary .png asset (excluded by default PathFilter)
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {
    a + b
}
",
    )
    .unwrap();
    fs::write(
        repo.join("script.py"),
        "def greet():
    return 'hello'
",
    )
    .unwrap();
    fs::write(
        repo.join("logo.png"),
        [
            0x89, b'P', b'N', b'G', b'\n', 0x00, 0x00, b'I', b'H', b'D', b'R',
        ],
    )
    .unwrap();
    git_as(
        &repo,
        "Alice",
        "alice@old.org",
        "2020-02-01T12:00:00Z",
        &["add", "-A"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@old.org",
        "2020-02-01T12:00:00Z",
        &["commit", "-q", "-m", "initial"],
    );

    // Commit 2 (2021): Bob modifies src/lib.rs and adds a TypeScript file
    fs::create_dir_all(repo.join("web")).unwrap();
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

pub fn mul(a: i32, b: i32) -> i32 {
    a * b
}
",
    )
    .unwrap();
    fs::write(
        repo.join("web/app.ts"),
        "export const version = 1;
",
    )
    .unwrap();
    git_as(
        &repo,
        "Bob",
        "bob@corp.io",
        "2021-06-15T12:00:00Z",
        &["add", "-A"],
    );
    git_as(
        &repo,
        "Bob",
        "bob@corp.io",
        "2021-06-15T12:00:00Z",
        &["commit", "-q", "-m", "add mul and web"],
    );

    // Commit 3 (2022): Delete script.py, add .mailmap remapping Alice -> Alice Smith <alice@new.org>
    fs::remove_file(repo.join("script.py")).unwrap();
    fs::write(
        repo.join(".mailmap"),
        "Alice Smith <alice@new.org> Alice <alice@old.org>
",
    )
    .unwrap();
    git_as(
        &repo,
        "Alice",
        "alice@old.org",
        "2022-03-10T12:00:00Z",
        &["add", "-A"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@old.org",
        "2022-03-10T12:00:00Z",
        &["commit", "-q", "-m", "mailmap and cleanup"],
    );

    let head_oid = rev_parse(&repo, "HEAD");
    let pack_bytes = pack_repo_revs(&repo, &format!("{head_oid}\n"));

    let native_result = analyze_in_memory(&AnalyzeOptions {
        repo_dir: repo.clone(),
        branch: "main".to_string(),
        quiet: true,
        procs: 2,
        ..Default::default()
    })
    .unwrap();
    let expected = native_result.to_output_json();

    let mut branches = BTreeMap::new();
    branches.insert("main".to_string(), head_oid.clone());
    let wasm_resp = analyze_pack_bytes(
        pack_bytes,
        &PackAnalysisRequest {
            head_oid,
            default_branch: Some("main".to_string()),
            branches,
            branch: "main".to_string(),
            cohort_format: "%Y".to_string(),
            interval_secs: got_core::DEFAULT_INTERVAL_SECS,
            only: Vec::new(),
            ignore: Vec::new(),
            all_filetypes: false,
            ignore_whitespace: false,
        },
        &mut NoopProgress,
    )
    .unwrap();

    assert_eq!(wasm_resp.cohorts, expected.cohorts, "cohorts mismatch");
    assert_eq!(wasm_resp.exts, expected.exts, "exts mismatch");
    assert_eq!(
        wasm_resp.languages, expected.languages,
        "languages mismatch"
    );
    assert_eq!(wasm_resp.authors, expected.authors, "authors mismatch");
    assert_eq!(wasm_resp.dirs, expected.dirs, "dirs mismatch");
    assert_eq!(wasm_resp.domains, expected.domains, "domains mismatch");
    assert_eq!(wasm_resp.survival, expected.survival, "survival mismatch");
    assert_eq!(wasm_resp.meta.skipped_binary_files, 0);
    assert_eq!(wasm_resp.meta.skipped_missing_blobs, 0);
    assert!(wasm_resp.meta.warnings.is_empty());
}

#[test]
fn all_filetypes_skips_modified_binary_blobs_without_counting_binary_lines() {
    let dir = tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();

    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["init", "-q", "-b", "main"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["config", "commit.gpgsign", "false"],
    );

    fs::write(
        repo.join("notes.md"),
        "line one
line two
",
    )
    .unwrap();
    fs::write(repo.join("asset.bin"), [0x89, b'P', b'\n', 0x00, b'A']).unwrap();
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["add", "-A"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["commit", "-q", "-m", "c1"],
    );

    // Growing the number of 0x0A bytes inside a NUL-containing binary blob
    // across commits would trip gix-blame's line-count invariant if binary
    // blobs were not skipped up front.
    fs::write(
        repo.join("asset.bin"),
        [
            0x89, b'P', b'\n', 0x00, b'B', b'\n', b'C', b'\n', b'D', b'\n',
        ],
    )
    .unwrap();
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-02-01T00:00:00Z",
        &["add", "-A"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-02-01T00:00:00Z",
        &["commit", "-q", "-m", "c2"],
    );

    let head_oid = rev_parse(&repo, "HEAD");
    let pack_bytes = pack_repo_revs(&repo, &format!("{head_oid}\n"));

    let resp = analyze_pack_bytes(
        pack_bytes,
        &PackAnalysisRequest {
            head_oid,
            default_branch: Some("main".to_string()),
            branches: BTreeMap::new(),
            branch: String::new(),
            cohort_format: "%Y".to_string(),
            interval_secs: got_core::DEFAULT_INTERVAL_SECS,
            only: Vec::new(),
            ignore: Vec::new(),
            all_filetypes: true,
            ignore_whitespace: false,
        },
        &mut NoopProgress,
    )
    .unwrap();

    // Only the 2 lines in notes.md are counted across both sampled commits;
    // both revisions of asset.bin are skipped as binary.
    assert_eq!(resp.cohorts.y, vec![vec![2, 2]]);
    assert_eq!(resp.meta.skipped_binary_files, 2);
}

#[test]
fn partial_clone_filtered_pack_skips_missing_oversized_blobs_gracefully() {
    let dir = tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();

    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["init", "-q", "-b", "main"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["config", "commit.gpgsign", "false"],
    );

    fs::write(
        repo.join("small.rs"),
        "pub fn small() -> usize { 42 }
",
    )
    .unwrap();
    fs::write(
        repo.join("huge.rs"),
        "// oversized
"
        .repeat(5000),
    )
    .unwrap();
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["add", "-A"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["commit", "-q", "-m", "small and huge"],
    );

    let head_oid = rev_parse(&repo, "HEAD");
    // Simulate `filter blob:limit=1024` omitting `huge.rs` from the packfile
    let rev_list = Command::new("git")
        .args([
            "rev-list",
            "--objects",
            "--filter=blob:limit=1024",
            &head_oid,
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(rev_list.status.success());

    let mut pack_cmd = Command::new("git")
        .args(["pack-objects", "--stdout"])
        .current_dir(&repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    pack_cmd
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&rev_list.stdout)
        .unwrap();
    let pack_out = pack_cmd.wait_with_output().unwrap();
    assert!(pack_out.status.success());

    let resp = analyze_pack_bytes(
        pack_out.stdout,
        &PackAnalysisRequest {
            head_oid,
            default_branch: Some("main".to_string()),
            branches: BTreeMap::new(),
            branch: String::new(),
            cohort_format: "%Y".to_string(),
            interval_secs: got_core::DEFAULT_INTERVAL_SECS,
            only: Vec::new(),
            ignore: Vec::new(),
            all_filetypes: false,
            ignore_whitespace: false,
        },
        &mut NoopProgress,
    )
    .unwrap();

    // small.rs (1 line) is analyzed; huge.rs is skipped with a warning
    assert_eq!(resp.cohorts.y, vec![vec![1]]);
    assert_eq!(resp.meta.skipped_missing_blobs, 1);
    assert_eq!(resp.meta.warnings.len(), 1);
}

#[test]
fn missing_branch_falls_back_to_default_with_warning() {
    let dir = tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();

    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["init", "-q", "-b", "main"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["config", "commit.gpgsign", "false"],
    );
    fs::write(
        repo.join("lib.rs"),
        "pub fn ok() {}
",
    )
    .unwrap();
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["add", "-A"],
    );
    git_as(
        &repo,
        "Alice",
        "alice@example.com",
        "2023-01-01T00:00:00Z",
        &["commit", "-q", "-m", "init"],
    );

    let head_oid = rev_parse(&repo, "HEAD");
    let pack_bytes = pack_repo_revs(&repo, &format!("{head_oid}\n"));

    let resp = analyze_pack_bytes(
        pack_bytes,
        &PackAnalysisRequest {
            head_oid,
            default_branch: Some("main".to_string()),
            branches: BTreeMap::new(),
            branch: "does-not-exist".to_string(),
            cohort_format: "%Y".to_string(),
            interval_secs: got_core::DEFAULT_INTERVAL_SECS,
            only: Vec::new(),
            ignore: Vec::new(),
            all_filetypes: false,
            ignore_whitespace: false,
        },
        &mut NoopProgress,
    )
    .unwrap();

    assert_eq!(
        resp.meta.warnings,
        vec![
            "Requested branch: 'does-not-exist' does not exist. Falling back to default branch 'main'"
        ]
    );
}
