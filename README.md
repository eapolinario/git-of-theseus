# Git of Theseus

> *If a ship's planks are replaced one by one over time, is it still the same ship?*

Git of Theseus analyzes the evolution of a Git repository over time, answering questions like: how much of the code written in 2018 still exists today? Which authors' code has the longest survival half-life? How has the codebase grown across different file types?

Here's an example running it on this very repository — code broken down by the year it was added:

![git-of-theseus cohort stack plot](pics/got-cohorts.png)

## Installation

### Pre-built binaries

Download the archive for your platform from [GitHub Releases](https://github.com/eapolinario/git-of-theseus/releases), then extract its contents and add them to your `PATH`. Replace `<tag>` below with the release tag, including its leading `v` (for example, `v0.4.0`). On Linux:

```shell
curl -LO https://github.com/eapolinario/git-of-theseus/releases/download/<tag>/git-of-theseus-<tag>-x86_64-unknown-linux-gnu.tar.gz
tar -xzf git-of-theseus-<tag>-x86_64-unknown-linux-gnu.tar.gz
mkdir -p ~/.local/bin
install -m 755 \
  git-of-theseus-<tag>-x86_64-unknown-linux-gnu/git-of-theseus-analyze \
  git-of-theseus-<tag>-x86_64-unknown-linux-gnu/git-of-theseus-line-plot \
  git-of-theseus-<tag>-x86_64-unknown-linux-gnu/git-of-theseus-stack-plot \
  git-of-theseus-<tag>-x86_64-unknown-linux-gnu/git-of-theseus-survival-plot \
  ~/.local/bin/
```

Ensure `~/.local/bin` is on your `PATH`. Releases provide archives for Linux x86_64, macOS x86_64 and Apple Silicon, and Windows x86_64. On Windows, extract the `.zip` archive and add the directory containing the `.exe` files to your `PATH`.

### Windows with WinGet

After the package manifest for a release has been accepted into the [Windows
Package Manager Community Repository](https://github.com/microsoft/winget-pkgs),
install or upgrade all four commands without a Rust toolchain:

```powershell
winget install --id Eapolinario.GitOfTheseus --exact
winget upgrade --id Eapolinario.GitOfTheseus --exact
```

The portable package places `git-of-theseus-analyze`,
`git-of-theseus-line-plot`, `git-of-theseus-stack-plot`, and
`git-of-theseus-survival-plot` on `PATH`. Run `winget list --id Eapolinario.GitOfTheseus --exact` to confirm the installed version.

Maintainers: every tagged release generates and validates the versioned WinGet
manifests alongside the release assets. Follow the submission procedure in
[the WinGet release guide](docs/winget.md) to submit them to the community
repository.

The Linux binaries link against system libraries, so a minimal installation may need them installed first (fontconfig and FreeType for plotting, OpenSSL for HTTPS support in libgit2):

```shell
# Debian/Ubuntu
sudo apt-get install -y libfontconfig1 libfreetype6 libssl3
# Fedora/RHEL
sudo dnf install -y fontconfig freetype openssl-libs
```

### Homebrew (macOS releases)

After a tagged release has published the macOS archives and generated `Formula/git-of-theseus.rb`, install on Intel or Apple Silicon by tapping this repository directly:

```shell
brew tap eapolinario/git-of-theseus https://github.com/eapolinario/git-of-theseus
brew install eapolinario/git-of-theseus/git-of-theseus
```

This installs all four executables: `git-of-theseus-analyze`, `git-of-theseus-line-plot`, `git-of-theseus-stack-plot`, and `git-of-theseus-survival-plot`. To upgrade to the latest release:

```shell
brew update
brew upgrade eapolinario/git-of-theseus/git-of-theseus
```

The generated formula downloads the same prebuilt macOS binaries published to [GitHub Releases](https://github.com/eapolinario/git-of-theseus/releases). Its version, download URLs, and checksums are updated automatically by the release workflow (`.github/workflows/release.yml`) whenever a new `vX.Y.Z` tag is pushed, so `brew upgrade` always matches the latest tagged release.

### Build from source

Clone the repository and build with Cargo:

```shell
git clone https://github.com/eapolinario/git-of-theseus.git
cd git-of-theseus
cargo build --release
```

Executables will be in `target/release/`. Add that directory to your `$PATH`, or run them directly:

```shell
./target/release/git-of-theseus-analyze --help
```

Release versioning and tag preparation are documented in
[`docs/releasing.md`](docs/releasing.md).

## Browser / WebAssembly App (Public GitHub Repos)

Try it in your browser at **[eapolinario.github.io/git-of-theseus](https://eapolinario.github.io/git-of-theseus/)**.

`git-of-theseus` compiles to WebAssembly (`crates/got-wasm`) and ships a static browser frontend in [`web/`](web/README.md) published automatically to GitHub Pages (`.github/workflows/pages.yml`). It fetches public repositories directly into memory via Git Wire Protocol v2 (`ls-refs` + `fetch`) and runs `got-core` on top of a pure-Rust `gitoxide` (`gix-pack` + `gix-blame`) backend inside a Web Worker.

To build and run the web app locally:

```shell
just wasm-build
python3 -m http.server 8000 --directory web
# Open http://localhost:8000
```

See [`web/README.md`](web/README.md) for CORS proxy configuration and repository-size limits.

## Usage

### Step 1 — Analyze a repository

```shell
git-of-theseus-analyze <path-to-repo> --outdir <output-dir>
```

This writes several JSON files to `<output-dir>`:

| File | Contents |
|------|----------|
| `cohorts.json` | Lines of code grouped by the year they were added |
| `authors.json` | Lines of code grouped by author |
| `exts.json` | Lines of code grouped by file extension |
| `languages.json` | Lines of code grouped by language (derived from GitHub Linguist filename/extension mappings) |
| `dirs.json` | Lines of code grouped by top-level directory |
| `domains.json` | Lines of code grouped by author email domain |
| `survival.json` | Data for survival curve estimation |

Analysis can take a while on large repos. Run `git-of-theseus-analyze --help` for all options including `--interval`, `--branch`, `--ignore`, and `--only`. For repositories with long histories, opt in to write a commit graph before analysis:

```shell
git-of-theseus-analyze --opt <path-to-repo> --outdir <output-dir>
```

This runs `git commit-graph write --reachable` for each requested repository. It requires Git 2.18+ and changes only repository commit-graph metadata; `libgit2`'s revwalk (used by this tool's history walk) reads the commit-graph when present, which can make history traversal about 1.1–2x faster, though end-to-end analysis gains are usually smaller because blame dominates runtime.

Blame dominates analysis time, and roughly 16% of that is spent on `libgit2` verifying the SHA-1 hash of every object it reads. `--skip-hash-verification` turns that check off, at the cost of no longer detecting a corrupted repository:

```shell
git-of-theseus-analyze --skip-hash-verification <path-to-repo> --outdir <output-dir>
```

This is a global, process-wide `libgit2` setting applied once at startup, before any analysis begins and never per worker thread, so it is off by default: only enable it if you trust the repository's integrity (e.g. a freshly cloned/verified repo). Output is byte-identical with and without the flag (verified against the local test fixtures and against [eapolinario/flyte](https://github.com/eapolinario/flyte)). Benchmarked with `--measure-time` on [eapolinario/flyte](https://github.com/eapolinario/flyte) (~4,900 commits, 15,315 blamed files, 16 worker threads, with `libgit2` blob caching enabled): cumulative worker blame time dropped from 5477.4s to 4582.3s (~16% reduction), user CPU dropped from 4323.5s to 3162.0s (~27%), and wall-clock `analyze` time dropped from 6m50s to 5m15s (~23%).

### Analyzing multiple repositories

Pass two or more repository paths to analyze them in one run:

```shell
git-of-theseus-analyze repo-one repo-two --outdir got
```

Each repository writes the normal JSON files to a named subdirectory:
`got/repo-one/cohorts.json`, `got/repo-two/cohorts.json`, and so on. If two
repositories have the same directory name, a numeric suffix is added.

### Plotting

The Rust implementation includes the full pipeline — analyze + line/stack/survival plots. Line, stack, and survival plots accept multiple input files. Line and stack plots align repository timelines, carry values forward between samples, and prefix labels with the repository directory name:

```shell
git-of-theseus-line-plot got/repo-one/authors.json got/repo-two/authors.json
git-of-theseus-stack-plot got/repo-one/cohorts.json got/repo-two/cohorts.json
git-of-theseus-survival-plot got/repo-one/survival.json got/repo-two/survival.json
```

Build and run end-to-end:

```shell
cargo build --release
OUT=got-rs
./target/release/git-of-theseus-analyze <path-to-repo> --outdir $OUT
./target/release/git-of-theseus-stack-plot $OUT/cohorts.json --outfile cohorts.png
./target/release/git-of-theseus-line-plot   $OUT/authors.json --normalize --outfile authors.png
./target/release/git-of-theseus-survival-plot $OUT/survival.json --exp-fit --outfile survival.png
```

Analyzing multiple repositories and overlaying their plots works the same way:

```shell
./target/release/git-of-theseus-analyze repo-one repo-two --outdir got-rs
./target/release/git-of-theseus-line-plot got-rs/repo-one/authors.json got-rs/repo-two/authors.json --outfile authors.svg
./target/release/git-of-theseus-stack-plot got-rs/repo-one/cohorts.json got-rs/repo-two/cohorts.json --outfile cohorts.svg
./target/release/git-of-theseus-survival-plot got-rs/repo-one/survival.json got-rs/repo-two/survival.json --outfile survival.svg
```

`git-of-theseus-analyze` additionally supports `--merge`: instead of one output subdirectory per repository, it
combines every repository into a single set of output files written
directly to `--outdir`. Series for a label shared across repositories
(the same author, extension, language, cohort, directory, or domain) are aligned
onto a shared timeline and summed, so the result reads as if all the
repositories were one project:

```shell
./target/release/git-of-theseus-analyze repo-one repo-two --outdir got-rs-merged --merge
./target/release/git-of-theseus-stack-plot got-rs-merged/cohorts.json --outfile cohorts-merged.png
```

All Rust plot binaries support both PNG and SVG output (chosen by file extension)
and accept the existing plot flags (`--outfile`, `--max-n`, `--normalize`,
`--exp-fit`, `--years`). `--display` is currently a no-op. The Rust
line and stack plot commands support the same optional `--events` manifest.

The Rust CLI is now the only shipped implementation; the Python package has
been removed. A handful of features from the former Python CLI are not yet
implemented in Rust and are documented below as a breaking change rather than
a gap versus a still-available reference implementation: interactive SIGINT
pause/resume. Invocations that relied on that flag will now fail; see the
deferred-features checklist below for tracking. `--merge` is the reverse
case: a Rust-only addition that had no Python equivalent.

Mailmap author/email rewriting is implemented: `git-of-theseus-analyze`
resolves each commit's author identity through the repository's `.mailmap`
(via `git2::Repository::mailmap` / `Mailmap::resolve_signature`), mirroring
the Python `get_mailmap_author_name_email` helper.

##### Rust port — TODO

The Rust port is being delivered incrementally. Tracked work:

**Part 1 — got-core / got-cli scaffold (this PR)**
- [x] Cargo workspace with `got-core` library and `got-cli` (`git-of-theseus-analyze`) binary
- [x] Commit walking, interval-based commit sampling, tree enumeration, `--only` / `--ignore` / default-filetype filtering
- [x] Default-filetype list snapshot generated from pygments via `scripts/gen_filetypes.py`
- [x] Parallel blame via rayon with per-thread `git2::Repository`
- [x] Fast diff that skips blame on unchanged blobs
- [x] JSON output matching `cohorts.json` / `exts.json` / `authors.json` / `dirs.json` / `domains.json` / `survival.json`, consumable by the existing Python plot scripts
- [x] Multi-repository analysis (`git-of-theseus-analyze repo-a repo-b ...`) and multi-input line/stack/survival plots, matching the Python CLI
- [x] `--merge`: combine multiple repositories into a single, summed set of output files (Rust-only; no Python equivalent yet)
- [x] Unit + end-to-end integration tests; `fmt --check`, `clippy -D warnings`, build/test in CI; CI cross-checks Rust JSON via the Python plot scripts

**Part 1.x — fill in deferred Python features**
- [x] `mailmap` author/email rewriting (the Python `get_mailmap_author_name_email` helper)
- [x] `--opt` flag: write `git commit-graph` metadata before analysis for faster history walking on large repos (`libgit2`'s revwalk reads the commit-graph when present)
- [x] `--skip-hash-verification` flag: opt-in, process-global `libgit2` setting to skip SHA-1 verification of object reads for faster blame (Rust-only; no Python equivalent)
- [ ] Interactive SIGINT pause / process-count adjustment (the `handler` function in the Python CLI)
- [ ] Warn-and-fall-back behaviour exactly matching Python when `--branch` does not exist (currently emits a one-line warning to stderr; Python uses `warnings.warn` and special-cases detached HEAD)
- [ ] Investigate cohort-bucket distribution differences vs Python (libgit2 vs `git blame` rename detection — totals already match exactly)

**Part 2 — `got-wasm` web target**
- [x] New `crates/got-wasm` crate exposing `analyzePack` to JS via `wasm-bindgen`
- [x] `GitBackend` trait abstraction in `got-core` so WASM plugs in a pure-Rust `gitoxide` (`gix-pack` + `gix-blame`) in-memory packfile backend instead of `git2`
- [x] Static `web/` frontend (GitHub Pages-ready): fetches public repos via Git Wire Protocol v2 (`ls-refs` + `fetch` with partial-clone blob cap) and renders interactive charts
- [x] Run packfile download and blame on a dedicated Web Worker so the UI stays responsive

**Part 3 — Rust ports of plot CLIs**
- [x] `git-of-theseus-line-plot`, `git-of-theseus-stack-plot`, `git-of-theseus-survival-plot` binaries built on [`plotters`](https://crates.io/crates/plotters), with PNG + SVG output and exp-fit parity to scipy's Nelder-Mead (verified to 6 decimals on a real `survival.json`)
- [ ] Switch `plotters` to `default-features = false` + `ab_glyph` + a bundled font (e.g. DejaVuSans) so the Rust CLI no longer requires system `fontconfig`/`freetype` (and drop those deps from `flake.nix`)
- [ ] Wire `--display` to actually open the rendered file (e.g. via the `open` crate / `xdg-open`); currently a no-op that prints a hint
- [ ] Visual-regression snapshot tests for the rendered PNGs (golden-file diff with a small tolerance) once the rendering style stabilizes
- [ ] Investigate visual parity with matplotlib's `ggplot` style: tick density, axis label font size, legend placement
- [x] Deprecate and remove the Python plot scripts now that Rust parity is reached

**Part 4 — Cutover**
- [x] Rename `git-of-theseus-analyze-rs` → `git-of-theseus-analyze` now that the Rust CLI ships under the original command names
- [x] Ship pre-built binaries (release workflow + GitHub Releases)
- [x] Update `Dockerfile`, `flake.nix`, `Justfile`, and the existing CI matrix accordingly
- [x] Remove the Python `analyze.py` (and the rest of the Python package)


### Step 2 — Generate plots

**Stack plot** (cohorts, authors, languages, file extensions, or directories):

```shell
git-of-theseus-stack-plot <output-dir>/cohorts.json
git-of-theseus-stack-plot <output-dir>/authors.json
git-of-theseus-stack-plot <output-dir>/languages.json --outfile languages.png
git-of-theseus-stack-plot <output-dir>/exts.json --outfile exts.png
```

See [`examples/languages.json`](examples/languages.json) for a sample `languages.json` curve you can plot directly (including with `--events examples/events.yaml`).

**Survival plot** (percentage of lines still present after N years):

```shell
git-of-theseus-survival-plot <output-dir>/survival.json
git-of-theseus-survival-plot <output-dir>/survival.json --exp-fit
```

**Line plot** (normalized trends for authors or cohorts):

```shell
git-of-theseus-line-plot <output-dir>/authors.json --normalize
```

### Add event markers

Line and stack plots use calendar-time x axes. Add external event markers
with a YAML manifest:

```shell
git-of-theseus-line-plot <output-dir>/authors.json \
  --events examples/events.yaml --outfile authors-with-events.png
git-of-theseus-stack-plot <output-dir>/cohorts.json \
  --events examples/events.yaml --outfile cohorts-with-events.png
git-of-theseus-line-plot <output-dir>/authors.json \
  --events examples/events.yaml --outfile authors-with-events.svg
git-of-theseus-stack-plot <output-dir>/cohorts.json \
  --events examples/events.yaml --outfile cohorts-with-events.svg
```

Each marker has a number above the chart. The event key below the chart
shows its date, provider, event type, label, and scope. Events on the same
date keep separate numbers. Nearby numbers use separate rows to prevent
overlap. Long key entries wrap, and the output height increases as needed.
The data area and axis limits do not change.

SVG files also have tooltips. Open the `.svg` file directly in a web
browser. Hold the pointer over an event line, its number, or its key entry
to see the full label, date, provider, model, event type, scope, source,
and notes. Notes are omitted when empty. Sources are plain text; the plot
does not open them or run scripts. Events on the same date share a line
position, so use their separate numbers or key entries to inspect each one.
PNG files keep the same static chart and key.

To use a local manifest in PowerShell:

```powershell
cargo run -p got-cli --bin git-of-theseus-stack-plot -- `
  .\got\cohorts.json --events "C:\path\to\model-releases.yaml" `
  --outfile .\cohorts-with-events.svg
```

The manifest has `schema_version: 1` and an `events` list. Each event requires
`date`, `provider`, `model`, `event`, `scope`, `label`, and `source`.
Dates support ISO `YYYY-MM-DD` values and ISO timestamps; timezone-aware
timestamps are converted to UTC before their calendar date is used. Valid
event values are `announced`, `available`, `pilot`, `default`, and `retired`.
Partial dates such as `2026-09` are rejected. Quote dates to keep them
portable between YAML tools. The optional `notes` field must be a string.
Extra fields, such as `window`, `coverage`, `limitations`, and per-event
evidence, are allowed. The `window` field is metadata; it does not crop the
plot. An omitted schema version defaults to 1.

`provider` controls a stable line color.
`event` controls the line style. The key also states the provider and
event type, so it does not rely on color alone. Events outside the plot
range are ignored and do not expand the axis. An empty manifest, or one
with no events in range, leaves the plot unchanged. Invalid manifests
produce an error before the output file is written.

Event markers describe external dates only. `announced` and `available` do not
mean that code used the model, and the chart makes no causal claim. Shaded
intervals are not inferred from overlapping releases. The survival plot is
not calendar-time data: its x axis is elapsed code age in years, so
`--events` is rejected by both survival plot commands. The tools read the
manifest locally. They do not fetch or verify the sources in it.

Rust callers can set `events: Some(path)` in `LinePlotOptions` or
`StackPlotOptions`. Omit `events` to keep the normal plot behavior.

Shared fixtures in `tests/fixtures` cover dates, same-day events, all event
types, and out-of-range events. Run the tests with
`cargo test --workspace --locked`.

All commands accept `--help` for the full list of options.

## Sample Plots

The following plots were generated by running Git of Theseus on **its own repository**.

### Code by cohort (year added)

Lines of code broken down by the year they were first committed:

![Cohort stack plot](pics/got-cohorts.png)

### Code by file extension

The codebase is almost entirely Python, with shell scripts and Nix/TOML files added in later years:

![Extensions stack plot](pics/got-exts.png)

### Code by author

Contributions over time from each author:

![Authors stack plot](pics/got-authors.png)

### Author contributions (normalized)

The same data normalized to 100%:

![Authors normalized](pics/got-authors-normalized.png)

### Survival of a line of code

What percentage of lines written at a given point in time are still present N years later, estimated using [Kaplan-Meier](https://en.wikipedia.org/wiki/Kaplan%E2%80%93Meier_estimator):

![Survival plot](pics/got-survival.png)

With an exponential decay fit:

![Survival plot with exp fit](pics/got-survival-exp-fit.png)

## Analyzing Multiple Repositories

See [Analyzing multiple repositories](#analyzing-multiple-repositories) in
Step 1 above for how to analyze several repositories in one run (or
separately) and feed the results into any plot command — line, stack, or
survival:

```shell
git-of-theseus-analyze /path/to/repo-a --outdir repo-a-data
git-of-theseus-analyze /path/to/repo-b --outdir repo-b-data
git-of-theseus-survival-plot repo-a-data/survival.json repo-b-data/survival.json --exp-fit
```

## Working with Authors

If the same contributor appears under multiple names or email addresses, create a [`.mailmap`](https://git-scm.com/docs/gitmailmap) file in the root of the repository to deduplicate them.

To list unique author/email combinations:

**macOS / Linux**
```shell
git log --pretty=format:"%an %ae" | sort | uniq
```

**Windows PowerShell**
```powershell
git log --pretty=format:"%an %ae" | Sort-Object | Select-Object -Unique
```

## Related Projects

[Hercules](https://github.com/src-d/hercules) by [Markovtsev Vadim](https://twitter.com/tmarkhor) performs a similar analysis and claims to be 20%–6x faster. There's a good [blog post](https://web.archive.org/web/20180918135417/https://blog.sourced.tech/post/hercules.v4/) covering the complexity involved in analyzing Git history.
