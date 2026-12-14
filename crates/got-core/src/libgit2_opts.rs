//! Process-global `libgit2` performance tuning options.
//!
//! `libgit2` exposes several process-wide settings (object-cache sizing,
//! strict SHA-1 verification on object reads) that are not safe to mutate
//! concurrently with active `libgit2` operations on worker threads. Helpers
//! in this module centralize those global knobs so callers can configure
//! them before spawning analysis worker threads:
//!
//! - [`configure_blob_object_cache`]: `libgit2` caches parsed
//!   commits/trees/tags up to 4 KiB by default, but its blob cache limit is
//!   **0**, meaning blobs are never cached and every historical blob touched
//!   during `blame` gets re-read from the odb and re-inflated. Raising the
//!   per-blob size eligible for caching lets `libgit2` reuse already-inflated
//!   blobs (bounded by `GIT_OPT_SET_CACHE_MAX_SIZE`, 256 MiB by default).
//!   `git2` has no safe wrapper for `GIT_OPT_SET_CACHE_OBJECT_LIMIT`, so this
//!   calls into `libgit2-sys` directly (pinned to the exact version `git2`
//!   uses, see the workspace `Cargo.toml`).
//! - [`set_strict_hash_verification`]: toggles `libgit2`'s SHA-1 verification
//!   on object reads via `git2::opts::strict_hash_verification`.

use std::os::raw::c_int;
use std::sync::{Mutex, Once};

/// Blob size (in bytes) up to which libgit2 will keep a parsed blob in its
/// global object cache. Chosen to cover the vast majority of source files
/// while staying well under the 256 MiB total cache budget.
const BLOB_CACHE_OBJECT_LIMIT: usize = 1024 * 1024;

static INIT: Once = Once::new();

/// Raises libgit2's blob object-cache limit so that blobs re-visited across
/// sampled commits during `blame` are served from the in-memory cache
/// instead of being re-read and re-inflated from the odb.
///
/// This mutates process-global libgit2 state and is not safe to call
/// concurrently with other libgit2 calls, so callers must invoke it once,
/// before spawning any worker threads that touch libgit2 (e.g. before
/// building the rayon thread pool). It is safe to call multiple times: only
/// the first call takes effect.
pub fn configure_blob_object_cache() {
    INIT.call_once(|| {
        let error = set_cache_object_limit(BLOB_CACHE_OBJECT_LIMIT);
        // `GIT_OPT_SET_CACHE_OBJECT_LIMIT` cannot actually fail for a valid
        // object type/size (mirrors `git2::opts::enable_caching`'s
        // `debug_assert!` on the same FFI call), but surface a mismatch
        // loudly in debug builds rather than silently leaving the blob
        // cache disabled.
        debug_assert!(
            error >= 0,
            "git_libgit2_opts(SET_CACHE_OBJECT_LIMIT) failed: {error}"
        );
    });
}

/// Raw FFI call used by [`configure_blob_object_cache`].
fn set_cache_object_limit(limit: usize) -> c_int {
    // Safety: this only mutates the plain, process-global size limit
    // libgit2 checks before caching a parsed object (it has no dependency
    // on `git_libgit2_init` having run yet). Callers of
    // `configure_blob_object_cache` are required to invoke it before
    // spawning any worker threads that touch libgit2, so no other thread
    // is concurrently touching libgit2's global cache state.
    unsafe {
        libgit2_sys::git_libgit2_opts(
            libgit2_sys::GIT_OPT_SET_CACHE_OBJECT_LIMIT as c_int,
            libgit2_sys::GIT_OBJECT_BLOB as c_int,
            limit,
        )
    }
}

/// Currently applied value of `libgit2`'s strict hash verification setting,
/// which is global, process-wide state. The mutex serializes the setter and
/// lets every top-level invocation restore the value it asks for.
static STRICT_HASH_VERIFICATION: Mutex<bool> = Mutex::new(true);

/// Enables or disables `libgit2`'s SHA-1 verification of object contents on
/// every read.
///
/// Disabling verification measurably speeds up `blame_file()` on uncached
/// object reads at the cost of no longer detecting object corruption on
/// read, so it should only be used on repositories whose integrity is
/// trusted. Verification is on by default.
///
/// This is global, process-wide `libgit2` state, not per-repository or
/// per-thread, so call it from a top-level invocation before any analysis
/// starts, and never from inside a worker thread. Callers that disable
/// verification for one analysis should call this again with `true`
/// afterwards so the choice does not leak into later analyses.
pub fn set_strict_hash_verification(enabled: bool) {
    let mut current = STRICT_HASH_VERIFICATION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *current != enabled {
        git2::opts::strict_hash_verification(enabled);
        *current = enabled;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_blob_object_cache_is_idempotent() {
        // Calling this repeatedly (e.g. across multiple `#[test]` fns in
        // the same process, or multiple `analyze_many` calls) must not
        // panic or otherwise misbehave; only the first call should take
        // effect.
        configure_blob_object_cache();
        configure_blob_object_cache();
    }
}
