//! Path-based programming language classification derived from GitHub Linguist.
//!
//! Maps repository-relative paths to canonical Linguist language names (with
//! Linguist `group` rollups applied, e.g. `.tsx` -> `"TypeScript"`,
//! `.f90` -> `"Fortran"`). Static path-only lookup performs no extra Git I/O
//! and keeps analysis zero-dependency and WASM-compatible.

mod data {
    include!("languages_data.rs");
}

pub use data::{EXTENSION_LANGUAGES, FILENAME_LANGUAGES};

/// Fallback language label used when a path does not match any known filename
/// or extension (for example, unrecognized files included via
/// `--all-filetypes`). Intentionally distinct from `got-plot`'s `"other"`
/// top-N rollup label.
pub const UNKNOWN_LANGUAGE: &str = "Unknown";

/// Classifies a forward-slash, repo-relative `path` into a canonical GitHub
/// Linguist language name (or [`UNKNOWN_LANGUAGE`] if unrecognized).
///
/// Precedence:
/// 1. Exact lowercased basename match against [`FILENAME_LANGUAGES`]
///    (e.g. `Dockerfile`, `Makefile`, `CMakeLists.txt`, `Cargo.lock`, `.bashrc`).
/// 2. Well-known filename prefix conventions (`Dockerfile.*`, `Containerfile.*`,
///    `Makefile.*`, `.bash_*`, `bash_*`).
/// 3. Longest-suffix extension match (case-insensitive) against
///    [`EXTENSION_LANGUAGES`], so compound extensions like `.gradle.kts` or
///    `.rs.in` match before single extensions.
/// 4. Fallback to [`UNKNOWN_LANGUAGE`].
pub fn language_for_path(path: &str) -> &'static str {
    let basename = path.rsplit('/').next().unwrap_or(path);
    if basename.is_empty() {
        return UNKNOWN_LANGUAGE;
    }

    let lower = basename.to_ascii_lowercase();

    if let Some(lang) = lookup(FILENAME_LANGUAGES, &lower) {
        return lang;
    }

    if lower.starts_with("dockerfile.") || lower.starts_with("containerfile.") {
        return "Dockerfile";
    }
    if lower.starts_with("makefile.") {
        return "Makefile";
    }
    if lower.starts_with(".bash_") || lower.starts_with("bash_") {
        return "Shell";
    }

    // Scan dot positions from left to right starting at byte index 1 (skipping
    // a leading dot on dotfiles) so compound extensions win over shorter ones.
    // ASCII '.' (0x2E) is never a UTF-8 continuation byte, so slicing at `idx`
    // is always valid UTF-8.
    let bytes = lower.as_bytes();
    let mut idx = 1;
    while idx < bytes.len() {
        if bytes[idx] == b'.' {
            if let Some(lang) = lookup(EXTENSION_LANGUAGES, &lower[idx..]) {
                return lang;
            }
        }
        idx += 1;
    }

    UNKNOWN_LANGUAGE
}

fn lookup(table: &'static [(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table
        .binary_search_by_key(&key, |&(k, _)| k)
        .ok()
        .map(|i| table[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_strictly_sorted_and_lowercase() {
        for (name, table) in [
            ("FILENAME_LANGUAGES", FILENAME_LANGUAGES),
            ("EXTENSION_LANGUAGES", EXTENSION_LANGUAGES),
        ] {
            assert!(!table.is_empty(), "{name} should not be empty");
            for &(k, v) in table {
                assert_eq!(
                    k,
                    k.to_ascii_lowercase(),
                    "{name} key {k:?} must be lowercase"
                );
                assert!(!v.is_empty(), "{name} value for {k:?} must be non-empty");
            }
            for pair in table.windows(2) {
                assert!(
                    pair[0].0 < pair[1].0,
                    "{name} is not strictly sorted: {:?} >= {:?}",
                    pair[0].0,
                    pair[1].0
                );
            }
        }
    }

    #[test]
    fn groups_multi_extension_languages() {
        assert_eq!(language_for_path("src/main.c"), "C");
        assert_eq!(language_for_path("include/util.h"), "C");

        assert_eq!(language_for_path("src/engine.cpp"), "C++");
        assert_eq!(language_for_path("src/engine.cc"), "C++");
        assert_eq!(language_for_path("src/engine.cxx"), "C++");
        assert_eq!(language_for_path("include/engine.hpp"), "C++");
        assert_eq!(language_for_path("include/engine.hh"), "C++");

        assert_eq!(language_for_path("web/app.ts"), "TypeScript");
        assert_eq!(language_for_path("web/App.tsx"), "TypeScript");
        assert_eq!(language_for_path("web/mod.mts"), "TypeScript");
        assert_eq!(language_for_path("web/mod.cts"), "TypeScript");

        assert_eq!(language_for_path("web/app.js"), "JavaScript");
        assert_eq!(language_for_path("web/App.jsx"), "JavaScript");
        assert_eq!(language_for_path("web/mod.mjs"), "JavaScript");
        assert_eq!(language_for_path("web/mod.cjs"), "JavaScript");

        assert_eq!(language_for_path("pkg/mod.py"), "Python");
        assert_eq!(language_for_path("pkg/mod.pyi"), "Python");
        assert_eq!(language_for_path("pkg/mod.pyw"), "Python");

        assert_eq!(language_for_path("crates/got-core/src/lib.rs"), "Rust");
        assert_eq!(language_for_path("src/generated.rs.in"), "Rust");

        assert_eq!(language_for_path("scripts/run.sh"), "Shell");
        assert_eq!(language_for_path("scripts/run.bash"), "Shell");
        assert_eq!(language_for_path("scripts/run.zsh"), "Shell");
        assert_eq!(language_for_path("scripts/run.fish"), "Shell");
    }

    #[test]
    fn recognizes_exact_and_prefixed_filenames() {
        assert_eq!(language_for_path("Dockerfile"), "Dockerfile");
        assert_eq!(language_for_path("docker/dockerfile"), "Dockerfile");
        assert_eq!(language_for_path("Containerfile"), "Dockerfile");
        assert_eq!(language_for_path("docker/Dockerfile.dev"), "Dockerfile");
        assert_eq!(language_for_path("docker/Dockerfile.py"), "Dockerfile");
        assert_eq!(language_for_path("Containerfile.alpine"), "Dockerfile");

        assert_eq!(language_for_path("Makefile"), "Makefile");
        assert_eq!(language_for_path("GNUmakefile"), "Makefile");
        assert_eq!(language_for_path("build/Makefile.linux"), "Makefile");

        assert_eq!(language_for_path("CMakeLists.txt"), "CMake");
        assert_eq!(language_for_path("BUILD.bazel"), "Starlark");
        assert_eq!(language_for_path("Gemfile"), "Ruby");
        assert_eq!(language_for_path("Rakefile"), "Ruby");
        assert_eq!(language_for_path("Justfile"), "Just");
        assert_eq!(language_for_path("Cargo.lock"), "TOML");
        assert_eq!(language_for_path(".bashrc"), "Shell");
        assert_eq!(language_for_path(".bash_local"), "Shell");
        assert_eq!(language_for_path(".gitignore"), "Ignore List");
    }

    #[test]
    fn handles_compound_extensions_and_case_insensitivity() {
        assert_eq!(language_for_path("app/build.gradle.kts"), "Gradle");
        assert_eq!(language_for_path("templates/config.yaml.j2"), "Jinja");
        assert_eq!(language_for_path("lib/view.html.eex"), "HTML");
        assert_eq!(language_for_path("src/MAIN.RS"), "Rust");
        assert_eq!(language_for_path("docs/README.MD"), "Markdown");
        assert_eq!(language_for_path("DOCKERFILE"), "Dockerfile");
        assert_eq!(language_for_path("src/my.module.test.ts"), "TypeScript");
    }

    #[test]
    fn resolves_well_known_ambiguous_extensions() {
        assert_eq!(language_for_path("lib.rs"), "Rust");
        assert_eq!(language_for_path("README.md"), "Markdown");
        assert_eq!(language_for_path("config.yaml"), "YAML");
        assert_eq!(language_for_path("config.yml"), "YAML");
        assert_eq!(language_for_path("package.json"), "JSON");
        assert_eq!(language_for_path("notes.txt"), "Text");
        assert_eq!(language_for_path("foo.h"), "C");
        assert_eq!(language_for_path("AppDelegate.m"), "Objective-C");
        assert_eq!(language_for_path("alu.v"), "Verilog");
        assert_eq!(language_for_path("solver.f"), "Fortran");
        assert_eq!(language_for_path("solver.f90"), "Fortran");
        assert_eq!(language_for_path("app.d"), "D");
        assert_eq!(language_for_path("script.pl"), "Perl");
        assert_eq!(language_for_path("query.sql"), "SQL");
        assert_eq!(language_for_path("build.sc"), "Scala");
        assert_eq!(language_for_path("analysis.R"), "R");
        assert_eq!(language_for_path("Program.cs"), "C#");
        assert_eq!(language_for_path("Program.fs"), "F#");
        assert_eq!(language_for_path("parser.ml"), "OCaml");
        assert_eq!(language_for_path("main.odin"), "Odin");
        assert_eq!(language_for_path("flake.nix"), "Nix");
    }

    #[test]
    fn falls_back_to_unknown_on_unrecognized_or_degenerate_paths() {
        assert_eq!(language_for_path("foo.not_a_real_ext"), UNKNOWN_LANGUAGE);
        assert_eq!(language_for_path("extensionless_blob"), UNKNOWN_LANGUAGE);
        assert_eq!(language_for_path(".unknown_dotfile"), UNKNOWN_LANGUAGE);
        assert_eq!(language_for_path("trailing."), UNKNOWN_LANGUAGE);
        assert_eq!(language_for_path(""), UNKNOWN_LANGUAGE);
        assert_eq!(language_for_path("dir/"), UNKNOWN_LANGUAGE);
        assert_eq!(language_for_path("dir/.."), UNKNOWN_LANGUAGE);
        assert_eq!(language_for_path("dir/日本語.rs"), "Rust");
        assert_eq!(language_for_path("dir/日本語"), UNKNOWN_LANGUAGE);
    }
}
