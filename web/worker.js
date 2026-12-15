// Dedicated Web Worker (#31): downloads the repository .pack via Git Wire
// Protocol v2 (#30) and runs got-wasm (#28) off the main UI thread.

import initWasm, { analyzePack } from "./pkg/got_wasm.js";
import { fetchRepoPack } from "./protocol.js";

let wasmReady = null;

async function ensureWasm() {
  if (!wasmReady) {
    wasmReady = initWasm().catch((err) => {
      wasmReady = null;
      throw err;
    });
  }
  await wasmReady;
}

self.addEventListener("message", async (event) => {
  const msg = event.data;
  if (!msg || msg.type !== "analyze") return;

  const { id, payload } = msg;
  const startedAt = performance.now();

  try {
    await ensureWasm();

    const {
      repoDisplay,
      cloneUrl,
      proxyUrl,
      branch,
      blobLimitBytes,
      cohortFormat,
      intervalSecs,
      only,
      ignore,
      allFiletypes,
    } = payload;

    const fetched = await fetchRepoPack({
      cloneUrl,
      proxyUrl,
      branch,
      blobLimitBytes,
      onProgress: (prog) => {
        self.postMessage({
          type: "progress",
          id,
          phase: prog.phase,
          message: prog.message,
          bytesDownloaded: prog.bytesDownloaded ?? null,
          completed: null,
          total: null,
        });
      },
    });

    const request = {
      head_oid: fetched.headOid,
      default_branch: fetched.defaultBranch,
      branches: fetched.branches,
      branch: branch || "",
      cohort_format: cohortFormat,
      interval_secs: intervalSecs,
      only,
      ignore,
      all_filetypes: Boolean(allFiletypes),
      ignore_whitespace: false,
    };

    const result = analyzePack(
      fetched.packBytes,
      JSON.stringify(request),
      (wasmProg) => {
        self.postMessage({
          type: "progress",
          id,
          phase: wasmProg.phase,
          message: wasmProg.message,
          completed: wasmProg.completed ?? null,
          total: wasmProg.total ?? null,
          bytesDownloaded: fetched.packBytes.byteLength,
        });
      },
    );

    const elapsedMs = Math.round(performance.now() - startedAt);
    self.postMessage({
      type: "result",
      id,
      repoDisplay: repoDisplay || "",
      result,
      packBytesLen: fetched.packBytes.byteLength,
      defaultBranch: fetched.defaultBranch,
      elapsedMs,
    });
  } catch (err) {
    self.postMessage({
      type: "error",
      id,
      error: err instanceof Error ? err.message : String(err),
    });
  }
});
