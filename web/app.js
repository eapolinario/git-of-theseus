import { parseRepoInput } from "./protocol.js";
import {
  prepareCurve,
  computeSurvival,
  buildCurveSvg,
  buildSurvivalSvg,
} from "./charts.js";

const CURVE_TABS = [
  { key: "cohorts", label: "Cohorts", title: "Lines of code by cohort (date added)", filename: "cohorts.json" },
  { key: "languages", label: "Languages", title: "Lines of code by language (GitHub Linguist)", filename: "languages.json" },
  { key: "authors", label: "Authors", title: "Lines of code by author", filename: "authors.json" },
  { key: "exts", label: "Extensions", title: "Lines of code by file extension", filename: "exts.json" },
  { key: "dirs", label: "Directories", title: "Lines of code by top-level directory", filename: "dirs.json" },
  { key: "domains", label: "Email Domains", title: "Lines of code by author email domain", filename: "domains.json" },
  { key: "survival", label: "Survival", title: "Kaplan-Meier code survival curve", filename: "survival.json" },
];

const state = {
  worker: null,
  activeRunId: 0,
  running: false,
  analysis: null,
  activeTab: "cohorts",
  plotMode: "stack", // "stack" | "line"
  normalize: false,
  maxN: 20,
  expFit: true,
  survivalYears: 5,
  currentSvg: "",
  currentLayout: null,
};

const els = {
  form: document.getElementById("analyze-form"),
  repoInput: document.getElementById("repo-input"),
  branchInput: document.getElementById("branch-input"),
  intervalSelect: document.getElementById("interval-select"),
  cohortSelect: document.getElementById("cohort-select"),
  maxNInput: document.getElementById("maxn-input"),
  onlyInput: document.getElementById("only-input"),
  ignoreInput: document.getElementById("ignore-input"),
  allFiletypesInput: document.getElementById("all-filetypes-input"),
  blobLimitSelect: document.getElementById("blob-limit-select"),
  proxyInput: document.getElementById("proxy-input"),
  runBtn: document.getElementById("run-btn"),
  cancelBtn: document.getElementById("cancel-btn"),
  progressPanel: document.getElementById("progress-panel"),
  progressLabel: document.getElementById("progress-label"),
  progressDetail: document.getElementById("progress-detail"),
  progressFill: document.getElementById("progress-fill"),
  errorBanner: document.getElementById("error-banner"),
  warningsBanner: document.getElementById("warnings-banner"),
  resultsSection: document.getElementById("results-section"),
  statsSummary: document.getElementById("stats-summary"),
  tabsBar: document.getElementById("tabs-bar"),
  curveControls: document.getElementById("curve-controls"),
  survivalControls: document.getElementById("survival-controls"),
  modeStackBtn: document.getElementById("mode-stack-btn"),
  modeLineBtn: document.getElementById("mode-line-btn"),
  normalizeToggle: document.getElementById("normalize-toggle"),
  expFitToggle: document.getElementById("exp-fit-toggle"),
  yearsSelect: document.getElementById("years-select"),
  chartContainer: document.getElementById("chart-container"),
  tooltip: document.getElementById("chart-tooltip"),
  downloadSvgBtn: document.getElementById("download-svg-btn"),
  downloadJsonBtn: document.getElementById("download-json-btn"),
  downloadAllBtn: document.getElementById("download-all-btn"),
};

function spawnWorker() {
  if (state.worker) {
    state.worker.terminate();
  }
  const worker = new Worker(new URL("./worker.js", import.meta.url), {
    type: "module",
  });
  worker.addEventListener("message", handleWorkerMessage);
  worker.addEventListener("error", (err) => {
    setRunning(false);
    showError(`Web Worker error: ${err.message || "failed to initialize WASM module (did you run just web-build?)"}`);
  });
  state.worker = worker;
  return worker;
}

function setRunning(running) {
  state.running = running;
  els.runBtn.disabled = running;
  els.cancelBtn.hidden = !running;
  els.progressPanel.hidden = !running;
  document.querySelectorAll("[data-example-repo]").forEach((btn) => {
    btn.disabled = running;
  });
}

function showError(msg) {
  if (!msg) {
    els.errorBanner.hidden = true;
    els.errorBanner.textContent = "";
    return;
  }
  els.errorBanner.textContent = msg;
  els.errorBanner.hidden = false;
}

function showWarnings(warnings) {
  if (!warnings || warnings.length === 0) {
    els.warningsBanner.hidden = true;
    els.warningsBanner.innerHTML = "";
    return;
  }
  els.warningsBanner.innerHTML = warnings
    .map((w) => `<div>⚠️ ${escapeHtml(w)}</div>`)
    .join("");
  els.warningsBanner.hidden = false;
}

function escapeHtml(s) {
  return String(s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

function parseGlobList(raw) {
  return (raw || "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

function handleWorkerMessage(event) {
  const msg = event.data;
  if (!msg || msg.id !== state.activeRunId) return;

  if (msg.type === "progress") {
    updateProgressUI(msg);
    return;
  }

  if (msg.type === "error") {
    setRunning(false);
    showError(msg.error);
    return;
  }

  if (msg.type === "result") {
    setRunning(false);
    state.analysis = {
      repoDisplay: msg.repoDisplay || "Repository",
      data: msg.result,
      packBytesLen: msg.packBytesLen,
      defaultBranch: msg.defaultBranch,
      elapsedMs: msg.elapsedMs,
    };
    showWarnings(msg.result.meta?.warnings || []);
    renderSummary();
    els.resultsSection.hidden = false;
    renderActiveChart();
  }
}

function updateProgressUI({ phase, message, completed, total, bytesDownloaded }) {
  els.progressLabel.textContent = message || "Working…";
  let pct = 15;
  let detail = "";

  if (phase === "resolving_refs") {
    pct = 8;
  } else if (phase === "downloading_pack") {
    pct = 25;
    if (bytesDownloaded) {
      detail = `${(bytesDownloaded / (1024 * 1024)).toFixed(2)} MB`;
    }
  } else if (phase === "indexing_pack") {
    pct = 38;
  } else if (phase === "listing_commits") {
    pct = 45;
    if (completed) detail = `${completed.toLocaleString()} commits`;
  } else if (phase === "sampling_commits") {
    pct = 50;
  } else if (phase === "discovering_entries") {
    const ratio = total ? completed / total : 0;
    pct = 50 + Math.round(ratio * 15);
    if (total) detail = `${completed} / ${total} snapshots`;
  } else if (phase === "blaming") {
    const ratio = total ? completed / total : 0;
    pct = 65 + Math.round(ratio * 34);
    if (total) detail = `${completed.toLocaleString()} / ${total.toLocaleString()} entries`;
  }

  els.progressDetail.textContent = detail;
  els.progressFill.style.width = `${Math.min(99, Math.max(5, pct))}%`;
}

function renderSummary() {
  if (!state.analysis) return;
  const { repoDisplay, data, packBytesLen, elapsedMs } = state.analysis;
  const meta = data.meta;
  const packMb = (packBytesLen / (1024 * 1024)).toFixed(2);
  const secs = (elapsedMs / 1000).toFixed(2);

  els.statsSummary.innerHTML = [
    [`Repository`, repoDisplay],
    [`Pack size`, `${packMb} MB`],
    [`Git objects`, meta.indexed_objects.toLocaleString()],
    [`Sampled commits`, meta.sampled_commits.toLocaleString()],
    [`Files blamed`, meta.files_blamed.toLocaleString()],
    [`Wall time`, `${secs}s`],
  ]
    .map(
      ([k, v]) =>
        `<div class="stat-pill"><span class="stat-label">${escapeHtml(k)}</span><span class="stat-value">${escapeHtml(v)}</span></div>`,
    )
    .join("");
}

function renderTabs() {
  els.tabsBar.innerHTML = CURVE_TABS.map(
    (t) =>
      `<button type="button" class="tab-btn ${t.key === state.activeTab ? "active" : ""}" data-tab="${t.key}">${escapeHtml(t.label)}</button>`,
  ).join("");
}

function renderActiveChart() {
  if (!state.analysis) return;
  renderTabs();

  const tabMeta = CURVE_TABS.find((t) => t.key === state.activeTab) || CURVE_TABS[0];
  const isSurvival = tabMeta.key === "survival";
  els.curveControls.hidden = isSurvival;
  els.survivalControls.hidden = !isSurvival;

  els.modeStackBtn.classList.toggle("active", state.plotMode === "stack");
  els.modeLineBtn.classList.toggle("active", state.plotMode === "line");
  els.normalizeToggle.checked = state.normalize;
  els.expFitToggle.checked = state.expFit;

  els.tooltip.hidden = true;

  const repoLabel = state.analysis.repoDisplay || "Repository";

  if (isSurvival) {
    const surv = computeSurvival(state.analysis.data.survival, {
      years: state.survivalYears,
      expFit: state.expFit,
    });
    const { svg } = buildSurvivalSvg(surv, {
      repoLabel,
    });
    state.currentSvg = svg;
    state.currentLayout = null;
    els.chartContainer.innerHTML = svg;
    return;
  }

  const curveJson = state.analysis.data[tabMeta.key];
  const prepared = prepareCurve(curveJson, {
    maxN: state.maxN,
    normalize: state.normalize,
    mode: state.plotMode,
  });
  const { svg, layout } = buildCurveSvg(prepared, {
    title: `${repoLabel} — ${tabMeta.title}`,
  });
  state.currentSvg = svg;
  state.currentLayout = layout;
  els.chartContainer.innerHTML = svg;
}

function handleChartHover(event) {
  const layout = state.currentLayout;
  if (!layout || !layout.xCoords || layout.xCoords.length === 0) {
    els.tooltip.hidden = true;
    return;
  }

  const svgEl = els.chartContainer.querySelector("svg");
  if (!svgEl) return;
  const rect = svgEl.getBoundingClientRect();
  if (rect.width === 0) return;

  const scaleX = layout.width / rect.width;
  const svgX = (event.clientX - rect.left) * scaleX;
  if (svgX < layout.margin.left || svgX > layout.margin.left + layout.plotW) {
    els.tooltip.hidden = true;
    const guide = svgEl.querySelector("#got-hover-line");
    if (guide) guide.setAttribute("visibility", "hidden");
    return;
  }

  // Nearest timestamp index
  let bestIdx = 0;
  let bestDist = Infinity;
  for (let i = 0; i < layout.xCoords.length; i++) {
    const d = Math.abs(layout.xCoords[i] - svgX);
    if (d < bestDist) {
      bestDist = d;
      bestIdx = i;
    }
  }

  const guide = svgEl.querySelector("#got-hover-line");
  if (guide) {
    const xPos = layout.xCoords[bestIdx].toFixed(1);
    guide.setAttribute("x1", xPos);
    guide.setAttribute("x2", xPos);
    guide.setAttribute("visibility", "visible");
  }

  const dateStr = layout.dates[bestIdx].toISOString().slice(0, 10);
  const rows = layout.labels
    .map((label, sIdx) => ({
      label,
      val: layout.series[sIdx][bestIdx],
      color: layout.palette[sIdx],
    }))
    .filter((r) => r.val > 0)
    .sort((a, b) => b.val - a.val)
    .slice(0, 12);

  const fmtVal = (v) =>
    layout.normalize ? `${v.toFixed(1)}%` : Math.round(v).toLocaleString("en-US");

  els.tooltip.innerHTML = `
    <div class="tt-date">${dateStr}</div>
    ${rows
      .map(
        (r) => `<div class="tt-row">
          <span class="tt-swatch" style="background:${r.color}"></span>
          <span class="tt-name">${escapeHtml(r.label)}</span>
          <span class="tt-val">${fmtVal(r.val)}</span>
        </div>`,
      )
      .join("")}
  `;
  els.tooltip.hidden = false;

  const containerRect = els.chartContainer.getBoundingClientRect();
  const relX = event.clientX - containerRect.left;
  const relY = event.clientY - containerRect.top;
  const placeLeft = relX > containerRect.width * 0.58;
  els.tooltip.style.left = placeLeft ? `${Math.max(8, relX - 250)}px` : `${relX + 16}px`;
  els.tooltip.style.top = `${Math.max(8, relY - 12)}px`;
}

function triggerDownload(filename, content, mimeType) {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

function startAnalysisFromForm() {
  showError("");
  showWarnings([]);

  let parsedRepo;
  try {
    parsedRepo = parseRepoInput(els.repoInput.value);
  } catch (err) {
    showError(err.message);
    return;
  }

  const branch = els.branchInput.value.trim() || parsedRepo.inferredBranch || "";
  const intervalSecs = Number(els.intervalSelect.value) || 604800;
  const cohortFormat = els.cohortSelect.value || "%Y";
  const maxN = Math.max(3, Math.min(50, Number(els.maxNInput.value) || 20));
  state.maxN = maxN;

  // Clear any previous analysis/chart state so failed or cancelled runs never
  // show old curves under the new repository's name.
  state.analysis = null;
  state.currentSvg = "";
  state.currentLayout = null;
  els.resultsSection.hidden = true;
  els.tooltip.hidden = true;

  // Update shareable URL query parameter without reloading
  const url = new URL(window.location.href);
  url.searchParams.set("repo", parsedRepo.displayName);
  if (branch) url.searchParams.set("branch", branch);
  else url.searchParams.delete("branch");
  window.history.replaceState({}, "", url);

  // Terminate any in-flight Worker before starting a new run, otherwise reuse
  // an idle initialized Worker.
  const worker = state.running || !state.worker ? spawnWorker() : state.worker;
  const runId = ++state.activeRunId;
  setRunning(true);
  els.progressFill.style.width = "6%";
  els.progressLabel.textContent = "Initializing WebAssembly module…";
  els.progressDetail.textContent = "";

  worker.postMessage({
    type: "analyze",
    id: runId,
    payload: {
      repoDisplay: parsedRepo.displayName,
      cloneUrl: parsedRepo.cloneUrl,
      proxyUrl: els.proxyInput.value.trim(),
      branch,
      blobLimitBytes: Number(els.blobLimitSelect.value),
      cohortFormat,
      intervalSecs,
      only: parseGlobList(els.onlyInput.value),
      ignore: parseGlobList(els.ignoreInput.value),
      allFiletypes: els.allFiletypesInput.checked,
    },
  });
}

// Wire event listeners
els.form.addEventListener("submit", (e) => {
  e.preventDefault();
  startAnalysisFromForm();
});

els.cancelBtn.addEventListener("click", () => {
  state.activeRunId++;
  spawnWorker(); // immediately kills in-flight fetch + WASM work
  setRunning(false);
});

document.querySelectorAll("[data-example-repo]").forEach((btn) => {
  btn.addEventListener("click", () => {
    els.repoInput.value = btn.getAttribute("data-example-repo");
    els.branchInput.value = "";
    startAnalysisFromForm();
  });
});

els.tabsBar.addEventListener("click", (e) => {
  const btn = e.target.closest("[data-tab]");
  if (!btn) return;
  state.activeTab = btn.getAttribute("data-tab");
  renderActiveChart();
});

els.modeStackBtn.addEventListener("click", () => {
  state.plotMode = "stack";
  renderActiveChart();
});

els.modeLineBtn.addEventListener("click", () => {
  state.plotMode = "line";
  renderActiveChart();
});

els.normalizeToggle.addEventListener("change", () => {
  state.normalize = els.normalizeToggle.checked;
  renderActiveChart();
});

els.expFitToggle.addEventListener("change", () => {
  state.expFit = els.expFitToggle.checked;
  renderActiveChart();
});

els.yearsSelect.addEventListener("change", () => {
  state.survivalYears = Number(els.yearsSelect.value) || 5;
  renderActiveChart();
});

els.maxNInput.addEventListener("change", () => {
  state.maxN = Math.max(3, Math.min(50, Number(els.maxNInput.value) || 20));
  if (state.analysis) renderActiveChart();
});

els.chartContainer.addEventListener("mousemove", handleChartHover);
els.chartContainer.addEventListener("mouseleave", () => {
  els.tooltip.hidden = true;
  const guide = els.chartContainer.querySelector("#got-hover-line");
  if (guide) guide.setAttribute("visibility", "hidden");
});

els.downloadSvgBtn.addEventListener("click", () => {
  if (!state.currentSvg || !state.analysis) return;
  const slug = (state.analysis.repoDisplay || "repo").replace(/[^A-Za-z0-9_.-]+/g, "_");
  triggerDownload(`${slug}-${state.activeTab}.svg`, state.currentSvg, "image/svg+xml");
});

els.downloadJsonBtn.addEventListener("click", () => {
  if (!state.analysis) return;
  const tabMeta = CURVE_TABS.find((t) => t.key === state.activeTab) || CURVE_TABS[0];
  const payload = state.analysis.data[tabMeta.key];
  triggerDownload(tabMeta.filename, JSON.stringify(payload, null, 2), "application/json");
});

els.downloadAllBtn.addEventListener("click", () => {
  if (!state.analysis) return;
  for (const tab of CURVE_TABS) {
    const payload = state.analysis.data[tab.key];
    triggerDownload(tab.filename, JSON.stringify(payload), "application/json");
  }
});

// Hydrate from URL query params if present
const params = new URLSearchParams(window.location.search);
if (params.get("repo")) {
  els.repoInput.value = params.get("repo");
  if (params.get("branch")) {
    els.branchInput.value = params.get("branch");
  }
}
renderTabs();
