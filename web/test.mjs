import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  encodePktLine,
  concatBytes,
  FLUSH_PKT,
  parseRepoInput,
  buildUploadPackUrl,
  parseLsRefsResponse,
  readFetchPackStream,
} from "./protocol.js";
import {
  generateNColors,
  prepareCurve,
  computeSurvival,
  buildCurveSvg,
  buildSurvivalSvg,
} from "./charts.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

test("parseRepoInput handles shorthands and GitHub URLs", () => {
  assert.deepEqual(parseRepoInput("eapolinario/git-of-theseus"), {
    cloneUrl: "https://github.com/eapolinario/git-of-theseus.git",
    displayName: "eapolinario/git-of-theseus",
    inferredBranch: null,
  });
  assert.deepEqual(
    parseRepoInput("https://github.com/eapolinario/git-of-theseus/tree/feat/wasm"),
    {
      cloneUrl: "https://github.com/eapolinario/git-of-theseus.git",
      displayName: "eapolinario/git-of-theseus",
      inferredBranch: "feat/wasm",
    },
  );
  assert.equal(
    buildUploadPackUrl("https://github.com/a/b.git", "https://cors.isomorphic-git.org"),
    "https://cors.isomorphic-git.org/github.com/a/b.git/git-upload-pack",
  );
});

test("parseLsRefsResponse and readFetchPackStream demux protocol v2", async () => {
  const sha = "ebd40bdc6d608482c0b14fb2a289e34b67e366db";
  const lsBuf = concatBytes([
    encodePktLine(`${sha} HEAD symref-target:refs/heads/master\n`),
    encodePktLine(`${sha} refs/heads/master\n`),
    FLUSH_PKT,
  ]);
  const parsed = parseLsRefsResponse(lsBuf);
  assert.equal(parsed.headOid, sha);
  assert.equal(parsed.defaultBranch, "master");
  assert.equal(parsed.branches.master, sha);
  assert.equal(Object.getPrototypeOf(parsed.branches), null);
  assert.equal(Object.hasOwn(parsed.branches, "constructor"), false);

  const protoSha = "1111111111111111111111111111111111111111";
  const protoBuf = concatBytes([
    encodePktLine(`${protoSha} refs/heads/__proto__\n`),
    FLUSH_PKT,
  ]);
  const protoParsed = parseLsRefsResponse(protoBuf);
  assert.equal(protoParsed.branches["__proto__"], protoSha);

  const fakePack = new Uint8Array([0x50, 0x41, 0x43, 0x4b, 0, 0, 0, 2, 0, 0, 0, 0]);
  const sideband1 = new Uint8Array(1 + fakePack.length);
  sideband1[0] = 1;
  sideband1.set(fakePack, 1);

  const wire = concatBytes([
    encodePktLine("packfile\n"),
    encodePktLine(new Uint8Array([2, 67, 111, 117, 110, 116])),
    encodePktLine(sideband1),
    FLUSH_PKT,
  ]);
  // Feed in tiny 5-byte chunks to exercise chunk-boundary reassembly
  const stream = new ReadableStream({
    start(controller) {
      for (let i = 0; i < wire.length; i += 5) {
        controller.enqueue(wire.subarray(i, i + 5));
      }
      controller.close();
    },
  });
  const outPack = await readFetchPackStream(stream);
  assert.deepEqual(outPack, fakePack);
});

test("charts helpers match got-plot top_n, normalization, and survival math", () => {
  const cols = generateNColors(4);
  assert.equal(cols.length, 4);
  assert.equal(cols[0], "rgb(230, 102, 102)");

  const curve = {
    labels: ["c", "a", "b"],
    ts: ["2020-01-01T00:00:00", "2021-01-01T00:00:00"],
    y: [
      [1, 2],
      [10, 20],
      [5, 10],
    ],
  };
  const stacked = prepareCurve(curve, { maxN: 2, normalize: true, mode: "stack" });
  assert.deepEqual(stacked.labels, ["a", "b", "other"]);
  assert.equal(Math.round(stacked.series[0][0] + stacked.series[1][0] + stacked.series[2][0]), 100);
  const { svg } = buildCurveSvg(stacked, { title: "Test" });
  assert.ok(svg.startsWith("<svg"));

  const survival = computeSurvival({
    deadbeef: [
      [1_600_000_000, 100],
      [1_631_557_600, 50],
    ],
    cafebabe: [[1_631_557_600, 80]],
  });
  assert.ok(survival.points.length >= 2);
  assert.ok(survival.fit.halfLifeYears > 0);
  const survSvg = buildSurvivalSvg(survival);
  assert.ok(survSvg.svg.includes("Exp fit"));
});

test("end-to-end wasm-bindgen package analyzes this repository's packfile", async () => {
  const pkgJs = path.join(__dirname, "pkg", "got_wasm.js");
  const pkgWasm = path.join(__dirname, "pkg", "got_wasm_bg.wasm");
  if (!fs.existsSync(pkgJs) || !fs.existsSync(pkgWasm)) {
    return; // skipped when web/pkg has not been generated yet
  }

  const repoRoot = path.resolve(__dirname, "..");
  const headSha = execFileSync("git", ["rev-parse", "HEAD"], { cwd: repoRoot })
    .toString()
    .trim();
  const packBuf = execFileSync("git", ["pack-objects", "--stdout", "--revs"], {
    cwd: repoRoot,
    input: `${headSha}\n`,
    stdio: ["pipe", "pipe", "ignore"],
    maxBuffer: 64 * 1024 * 1024,
  });

  const mod = await import(pkgJs);
  await mod.default({ module_or_path: fs.readFileSync(pkgWasm) });

  const phases = [];
  const res = mod.analyzePack(
    new Uint8Array(packBuf),
    JSON.stringify({
      head_oid: headSha,
      default_branch: "master",
      branches: { master: headSha },
      branch: "",
      cohort_format: "%Y",
      interval_secs: 7 * 86400,
    }),
    (p) => phases.push(p.phase),
  );

  assert.ok(res.cohorts.labels.length > 0);
  assert.ok(res.languages.labels.includes("Rust"));
  assert.ok(res.meta.files_blamed > 0);
  assert.ok(phases.includes("indexing_pack"));
  assert.ok(phases.includes("blaming"));
});
