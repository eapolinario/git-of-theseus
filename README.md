# Git of Theseus

> *If a ship's planks are replaced one by one over time, is it still the same ship?*

Git of Theseus tracks how code in a Git repository ages, survives, and gets replaced over time. It samples a branch's commit history, runs `git blame` across tracked source files, and produces time-series data and charts showing:

- How much code written in a given year still exists today
- What share of the codebase belongs to each author, language, file extension, directory, or email domain
- What fraction of lines survive *N* years after being committed, estimated with a [Kaplan-Meier](https://en.wikipedia.org/wiki/Kaplan%E2%80%93Meier_estimator) curve and an optional exponential half-life fit

This repository is a Rust and WebAssembly port of [Erik Bernhardsson's `git-of-theseus`](https://github.com/erikbern/git-of-theseus) ([blog post](https://erikbern.com/2016/12/05/the-half-life-of-code.html)). It ships four native CLI binaries (`git-of-theseus-analyze`, `git-of-theseus-stack-plot`, `git-of-theseus-line-plot`, and `git-of-theseus-survival-plot`) and a browser-based analyzer for public repositories.

Here is [`axboe/liburing`](https://github.com/axboe/liburing) broken down by the year each line of code was added:

![Cohort stack plot of axboe/liburing](pics/liburing-cohorts.png)

## Try It in the Browser

You can analyze public GitHub repositories without installing anything at **[eapolinario.github.io/git-of-theseus](https://eapolinario.github.io/git-of-theseus/)**.

The web app compiles the analyzer to WebAssembly (`crates/got-wasm`) on top of [`gitoxide`](https://github.com/GitoxideLabs/gitoxide) (`gix-pack` and `gix-blame`). It fetches a repository's filtered packfile over Git Wire Protocol v2 inside a Web Worker and renders interactive SVG charts in the page. Private repositories and large monorepos should use the native CLI instead. See [`web/README.md`](web/README.md) for local setup, size limits, and CORS proxy options.

## Installation

All native installation methods provide the same four executables: `git-of-theseus-analyze`, `git-of-theseus-stack-plot`, `git-of-theseus-line-plot`, and `git-of-theseus-survival-plot`.

### Homebrew (macOS)

On Intel or Apple Silicon Macs, tap this repository and install:

```shell
brew tap eapolinario/git-of-theseus https://github.com/eapolinario/git-of-theseus
brew install eapolinario/git-of-theseus/git-of-theseus
```

Upgrade later with `brew update && brew upgrade eapolinario/git-of-theseus/git-of-theseus`.

### WinGet (Windows)

On Windows (x64 and ARM64):

```powershell
winget install --id Eapolinario.GitOfTheseus --exact
```

Upgrade with `winget upgrade --id Eapolinario.GitOfTheseus --exact`.

### Prebuilt Binaries

Tagged releases on [GitHub Releases](https://github.com/eapolinario/git-of-theseus/releases) include archives for:

- Linux (`x86_64-unknown-linux-gnu.tar.gz`)
- macOS (`aarch64-apple-darwin.tar.gz`, `x86_64-apple-darwin.tar.gz`)
- Windows (`x86_64-pc-windows-msvc.zip`, `aarch64-pc-windows-msvc.zip`)

Download the archive for your platform, extract it, and put the four binaries on your `PATH`. On Linux, replace `<tag>` with a release tag such as `v0.6.0`:

```shell
curl -LO https://github.com/eapolinario/git-of-theseus/releases/download/<tag>/git-of-theseus-<tag>-x86_64-unknown-linux-gnu.tar.gz
tar -xzf git-of-theseus-<tag>-x86_64-unknown-linux-gnu.tar.gz
mkdir -p ~/.local/bin
install -m 755 git-of-theseus-<tag>-x86_64-unknown-linux-gnu/git-of-theseus-* ~/.local/bin/
```

The Linux binaries link against `fontconfig`, `freetype`, and `openssl`. Minimal container or server images may need those runtime packages installed:

```shell
# Debian / Ubuntu
sudo apt-get install -y libfontconfig1 libfreetype6 libssl3

# Fedora / RHEL
sudo dnf install -y fontconfig freetype openssl-libs
```

### Nix and Docker

With Nix flakes enabled:

```shell
nix build github:eapolinario/git-of-theseus
./result/bin/git-of-theseus-analyze --help
```

Or with Docker:

```shell
docker build -t git-of-theseus .
docker run --rm -v /path/to/repo:/repo:ro -v "$PWD/out:/out" \
  git-of-theseus git-of-theseus-analyze /repo --outdir /out
```

### Build from Source

Building from source requires Rust 1.74+ and `pkg-config`, plus development headers for `fontconfig`, `freetype`, and `openssl` on Linux (`libfontconfig1-dev libfreetype6-dev libssl-dev` on Debian/Ubuntu):

```shell
git clone https://github.com/eapolinario/git-of-theseus.git
cd git-of-theseus
cargo build --release -p got-cli
```

The compiled binaries are placed in `target/release/`.

## Usage

### 1. Analyze a Repository

```shell
git-of-theseus-analyze /path/to/repo --outdir got
```

By default, `git-of-theseus-analyze` walks the `master` branch, samples one commit per week (`--interval 604800`), blames known source-code file types in parallel across available CPU threads, and writes seven JSON files to `--outdir`:

| File | Contents |
|------|----------|
| `cohorts.json` | Lines of code grouped by the year they were added (`--cohortfm`, default `%Y`) |
| `authors.json` | Lines of code grouped by commit author |
| `exts.json` | Lines of code grouped by file extension |
| `languages.json` | Lines of code grouped by language (using GitHub Linguist filename and extension rules) |
| `dirs.json` | Lines of code grouped by top-level directory |
| `domains.json` | Lines of code grouped by author email domain |
| `survival.json` | Per-commit line survival history for survival curve estimation |

Useful flags (run `git-of-theseus-analyze --help` for the full list):

- `--branch <NAME>`: analyze a branch other than `master` (for example, `--branch main`).
- `--interval <SECONDS>`: minimum seconds between sampled commits (default `604800`, or 7 days).
- `--cohortfm <FORMAT>`: `strftime` pattern for cohort buckets, such as `%Y-%m` for monthly cohorts.
- `--only <GLOB>` / `--ignore <GLOB>`: include or exclude matching paths; both flags can be repeated.
- `--all-filetypes`: include non-code text files instead of filtering to known source file types.
- `--ignore-whitespace`: ignore whitespace-only changes during `git blame`.
- `--procs <N>`: worker thread count for parallel blame (defaults to `std::thread::available_parallelism()`, falling back to `1`).
- `--quiet`: hide the progress bar.

#### Deduplicating Authors

`git-of-theseus-analyze` automatically applies a repository's [`.mailmap`](https://git-scm.com/docs/gitmailmap) when resolving author names and email addresses. If the same contributor committed under multiple identities, list the unique pairs in the repo and map them in `.mailmap`:

```shell
git log --pretty=format:"%an <%ae>" | sort -u
```

#### Speeding Up Large Repositories

Two opt-in flags help on repositories with deep histories:

- `--opt`: runs `git commit-graph write --reachable` on each target repository before analysis (requires Git 2.18+). `libgit2` uses the commit-graph file during revision walking, cutting traversal overhead.
- `--skip-hash-verification`: disables `libgit2`'s SHA-1 verification when reading Git objects. Blame dominates runtime, and skipping hash checks typically reduces wall-clock analysis time by 16–23% on large repositories while producing identical output. Because corrupted Git objects will not be detected while this flag is active, use it only on repositories you trust.

### 2. Plot the Results

All three plot commands write PNG by default and switch to SVG automatically when `--outfile` ends in `.svg`.

#### Stack Plots

Stack plots work well for `cohorts.json`, `authors.json`, `languages.json`, `exts.json`, `dirs.json`, and `domains.json`. Pass `--normalize` to plot percentages instead of raw line counts, and `--max-n <N>` (default `20`) to cap the number of bands before summing the rest into `other`:

```shell
git-of-theseus-stack-plot got/cohorts.json --outfile cohorts.png
git-of-theseus-stack-plot got/languages.json --outfile languages.png
git-of-theseus-stack-plot got/dirs.json --normalize --outfile dirs-share.svg
```

Running `git-of-theseus-stack-plot` on `languages.json` from [`open-telemetry/opentelemetry-demo`](https://github.com/open-telemetry/opentelemetry-demo) shows how a polyglot repository shifts across Go, C, C++, TypeScript, Python, Rust, and other languages over time:

![Languages stack plot of open-telemetry/opentelemetry-demo](pics/otel-languages.png)

#### Line Plots

Line plots track individual series without stacking them. `--max-n <N>` (default `20`) keeps only the top *N* series and drops the rest rather than grouping them into `other` (`git-of-theseus-survival-plot` does not accept `--max-n`). With `--normalize`, each kept line shows its percentage share of the full untrimmed total:

```shell
git-of-theseus-line-plot got/authors.json --normalize --outfile authors-normalized.png
```

Author share over time in [`axboe/liburing`](https://github.com/axboe/liburing):

![Normalized author line plot of axboe/liburing](pics/liburing-authors-normalized.png)

#### Survival Plots

`git-of-theseus-survival-plot` estimates how long lines of code last after they are written. Pass `--exp-fit` to fit an exponential decay curve (`100 * exp(-k * t)`) and print the estimated half-life, and `--years <N>` (default `5`) to set the horizontal axis range:

```shell
git-of-theseus-survival-plot got/survival.json --exp-fit --outfile survival.png
```

Line-of-code survival in [`axboe/liburing`](https://github.com/axboe/liburing), with a fitted half-life of 2.67 years:

![Survival plot with exponential fit for axboe/liburing](pics/liburing-survival-exp-fit.png)

### 3. Multiple Repositories

Pass multiple paths to `git-of-theseus-analyze` to analyze several repositories in a single invocation:

```shell
git-of-theseus-analyze /path/to/jq /path/to/liburing /path/to/opentelemetry-demo --outdir got
```

Each repository gets its own subdirectory under `--outdir` (`got/jq/`, `got/liburing/`, `got/opentelemetry-demo/`). You can feed multiple JSON files directly into any plot command to compare projects on a shared axis:

```shell
git-of-theseus-survival-plot \
  got/jq/survival.json \
  got/liburing/survival.json \
  got/opentelemetry-demo/survival.json \
  --outfile multi-repo-survival.png
```

![Survival comparison across jq, liburing, and opentelemetry-demo](pics/multi-repo-survival.png)

Line and stack plots also accept multiple input files, aligning timestamps across repositories and prefixing each label with its repository directory name.

If you want to treat several repositories as a single combined project instead of comparing them separately, pass `--merge` during analysis. Shared labels (such as the same author, cohort year, or language across microservices) are aligned in time and summed into one set of JSON files in `--outdir`:

```shell
git-of-theseus-analyze repo-a repo-b --merge --outdir got-merged
git-of-theseus-stack-plot got-merged/cohorts.json --outfile merged-cohorts.png
```

### 4. Annotating Plots with External Events

Line and stack plots use calendar dates on the x axis and can overlay vertical reference markers from a YAML file via `--events`:

```shell
git-of-theseus-stack-plot got/cohorts.json \
  --events examples/events.yaml \
  --outfile cohorts-events.svg
```

See [`examples/events.yaml`](examples/events.yaml) for a working manifest (and [`examples/languages.json`](examples/languages.json) for a small sample dataset you can plot right away). Each entry under `events` defines:

- `date`: ISO date (`"YYYY-MM-DD"`) or timestamp, quoted as a string
- `provider`: group name used to assign a consistent line color
- `event`: one of `announced`, `available`, `pilot`, `default`, or `retired` (controls the dash pattern)
- `label` and `scope`: shown alongside `date`, `provider`, and `event` in the key below the chart (both PNG and SVG)
- `model`, `source`, and optional `notes`: shown in hover tooltips when rendered to `.svg` (`model` and `source` are still required in the manifest when rendering PNG, though static PNG output only displays the chart key)

Events outside the repository's date range are ignored without stretching the axis. Markers record external calendar dates only and do not imply that a repository used a given tool or model. Because survival plots measure elapsed code age rather than calendar dates, `git-of-theseus-survival-plot` rejects `--events`.

## Repository Layout and Development

The Cargo workspace contains four crates plus the static web frontend:

- `crates/got-core`: core commit sampling, `GitBackend` trait, `libgit2` native backend, Linguist language mapping, multi-repo merging, and JSON serialization
- `crates/got-plot`: PNG and SVG chart rendering built on [`plotters`](https://crates.io/crates/plotters)
- `crates/got-cli`: command-line binaries for analysis and plotting
- `crates/got-wasm`: `wasm32-unknown-unknown` bindings and in-memory packfile backend powered by `gitoxide`
- `web/`: static browser UI deployed to GitHub Pages

Common development recipes are listed in the [`Justfile`](Justfile):

```shell
just unit-test   # fmt, clippy, and cargo test --workspace
just web-test    # build got-wasm and run Node.js end-to-end tests
just web-serve   # build got-wasm and serve web/ on http://localhost:8000
```

Maintainer documentation for cutting releases and publishing WinGet manifests lives in [`docs/releasing.md`](docs/releasing.md) and [`docs/winget.md`](docs/winget.md).

## Credits and Related Projects

- Created by [Erik Bernhardsson](https://erikbern.com/) as [`erikbern/git-of-theseus`](https://github.com/erikbern/git-of-theseus).
- [Hercules](https://github.com/src-d/hercules) performs related Git history and code survival analyses; see [its architecture write-up](https://web.archive.org/web/20180918135417/https://blog.sourced.tech/post/hercules.v4/) for background on blaming large Git histories.

Licensed under the [Apache License, Version 2.0](LICENSE).
