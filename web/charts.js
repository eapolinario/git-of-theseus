// Pure-JS port of got-plot's color palette, top-N curve trimming/normalization,
// Kaplan-Meier survival curve + golden-section exponential fit, and SVG rendering.

const SECONDS_PER_YEAR = 365.25 * 24 * 60 * 60;

/**
 * Reproduces `got_plot::colors::generate_n_colors` (greedy farthest-point RGB).
 * @param {number} n
 * @returns {string[]} CSS rgb(...) strings
 */
export function generateNColors(n) {
  if (n <= 0) return [];
  const start = 0.4;
  const stop = 0.9;
  const num = 6;
  const step = (stop - start) / (num - 1);
  const vs = Array.from({ length: num }, (_, i) => start + i * step);

  /** @type {[number, number, number][]} */
  const colors = [[0.9, 0.4, 0.4]];
  while (colors.length < n) {
    let best = null;
    let bestKey = -Infinity;
    for (const r of vs) {
      for (const g of vs) {
        for (const b of vs) {
          let minDist = Infinity;
          for (const [cr, cg, cb] of colors) {
            const dr = r - cr;
            const dg = g - cg;
            const db = b - cb;
            const d = dr * dr + dg * dg + db * db;
            if (d < minDist) minDist = d;
          }
          if (minDist > bestKey) {
            bestKey = minDist;
            best = [r, g, b];
          }
        }
      }
    }
    colors.push(best);
  }

  return colors.slice(0, n).map(([r, g, b]) =>
    `rgb(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)})`,
  );
}

/**
 * Trims and optionally normalizes a CurveJson (`{ y, ts, labels }`), matching
 * `got_plot::curve::Curve::{top_n, normalize, normalize_by}`.
 * @param {{ y: number[][], ts: string[], labels: string[] }} curve
 * @param {{ maxN?: number, normalize?: boolean, mode?: "stack" | "line" }} opts
 */
export function prepareCurve(curve, { maxN = 20, normalize = false, mode = "stack" } = {}) {
  const aggregateOther = mode === "stack";
  const nPts = curve.ts.length;
  const pretrimSums = new Array(nPts).fill(0);
  for (const row of curve.y) {
    for (let i = 0; i < nPts; i++) pretrimSums[i] += row[i];
  }

  let labels = curve.labels.slice();
  let rows = curve.y.map((r) => r.slice());

  if (rows.length > maxN) {
    const indices = rows.map((_, i) => i);
    indices.sort((a, b) => {
      let maxA = 0;
      let maxB = 0;
      for (const v of rows[a]) if (v > maxA) maxA = v;
      for (const v of rows[b]) if (v > maxB) maxB = v;
      return maxB - maxA;
    });
    const kept = indices.slice(0, maxN);
    const dropped = indices.slice(maxN);
    kept.sort((a, b) => (labels[a] < labels[b] ? -1 : labels[a] > labels[b] ? 1 : 0));

    const newRows = kept.map((idx) => rows[idx]);
    const newLabels = kept.map((idx) => labels[idx]);
    if (aggregateOther && dropped.length > 0) {
      const other = new Array(nPts).fill(0);
      for (const idx of dropped) {
        for (let t = 0; t < nPts; t++) other[t] += rows[idx][t];
      }
      newRows.push(other);
      newLabels.push("other");
    }
    rows = newRows;
    labels = newLabels;
  }

  const series = normalize
    ? rows.map((row) =>
        row.map((v, i) => (pretrimSums[i] === 0 ? 0 : (100 * v) / pretrimSums[i])),
      )
    : rows;

  const dates = curve.ts.map((iso) => new Date(`${iso}Z`));
  return {
    labels,
    ts: curve.ts,
    dates,
    series,
    totals: pretrimSums,
    normalize,
    mode,
  };
}

/**
 * Computes the Kaplan-Meier survival curve and optional exponential decay fit,
 * matching `got_plot::survival`.
 * @param {Record<string, [number, number][]>} survivalMap
 * @param {{ years?: number, expFit?: boolean }} opts
 */
export function computeSurvival(survivalMap, { years = 5, expFit = true } = {}) {
  /** @type {Map<number, [number, number]>} */
  const deltaMap = new Map();
  let totalN = 0;

  const addDelta = (dt, dk, dn) => {
    const prev = deltaMap.get(dt);
    if (prev) {
      prev[0] += dk;
      prev[1] += dn;
    } else {
      deltaMap.set(dt, [dk, dn]);
    }
  };

  for (const history of Object.values(survivalMap)) {
    if (!history || history.length === 0) continue;
    const [t0, origCount] = history[0];
    totalN += origCount;
    let lastCount = origCount;
    for (let i = 1; i < history.length; i++) {
      const [t, count] = history[i];
      addDelta(t - t0, count - lastCount, 0);
      lastCount = count;
    }
    const lastT = history[history.length - 1][0];
    addDelta(lastT - t0, -lastCount, -origCount);
  }

  const sortedDeltas = Array.from(deltaMap.entries()).sort((a, b) => a[0] - b[0]);

  /** @type {[number, number][]} */
  const points = [];
  if (sortedDeltas.length > 0 && sortedDeltas[0][0] > 0) {
    points.push([0, 100]);
  }
  let curN = totalN;
  let p = 1.0;
  for (const [dt, [deltaK, deltaN]] of sortedDeltas) {
    const yr = dt / SECONDS_PER_YEAR;
    if (yr <= years) {
      points.push([yr, 100 * p]);
    }
    if (curN > 0) {
      p *= 1 + deltaK / curN;
    }
    curN += deltaN;
    if (p < 0.05) break;
  }

  let fit = null;
  if (expFit && sortedDeltas.length > 1 && totalN > 0) {
    const fitLoss = (k) => {
      let loss = 0;
      let nMut = totalN;
      let prob = 1.0;
      for (const [dt, [dk, dn]] of sortedDeltas) {
        const pred = nMut * Math.exp((-k * dt) / SECONDS_PER_YEAR);
        const actual = nMut * prob;
        const diff = actual - pred;
        loss += diff * diff;
        if (nMut > 0) prob *= 1 + dk / nMut;
        nMut += dn;
      }
      return loss;
    };

    let lo = 1e-4;
    let hi = 20.0;
    const invphi = 1 / ((1 + Math.sqrt(5)) / 2);
    let c = hi - (hi - lo) * invphi;
    let d = lo + (hi - lo) * invphi;
    let fc = fitLoss(c);
    let fd = fitLoss(d);
    for (let iter = 0; iter < 100; iter++) {
      if (fc < fd) {
        hi = d;
        d = c;
        fd = fc;
        c = hi - (hi - lo) * invphi;
        fc = fitLoss(c);
      } else {
        lo = c;
        c = d;
        fc = fd;
        d = lo + (hi - lo) * invphi;
        fd = fitLoss(d);
      }
      if (Math.abs(hi - lo) < 1e-9) break;
    }
    const k = 0.5 * (lo + hi);
    const halfLifeYears = Math.LN2 / k;
    const fitPoints = Array.from({ length: 121 }, (_, i) => {
      const t = (years * i) / 120;
      return [t, 100 * Math.exp(-k * t)];
    });
    fit = { k, halfLifeYears, points: fitPoints };
  }

  return {
    points,
    fit,
    years,
    totalCommits: Object.keys(survivalMap).length,
    totalLines: totalN,
  };
}

function escapeXml(str) {
  return String(str)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function formatCompactNumber(val, isPercent) {
  if (isPercent) return `${val.toFixed(val >= 10 ? 0 : 1)}%`;
  if (val >= 1_000_000) return `${(val / 1_000_000).toFixed(2)}M`;
  if (val >= 10_000) return `${(val / 1_000).toFixed(1)}k`;
  return Math.round(val).toLocaleString("en-US");
}

function niceTicks(maxVal, count = 6) {
  if (maxVal <= 0) return [0, 1];
  const rawStep = maxVal / count;
  const mag = Math.pow(10, Math.floor(Math.log10(rawStep)));
  const norm = rawStep / mag;
  let step;
  if (norm <= 1) step = 1 * mag;
  else if (norm <= 2) step = 2 * mag;
  else if (norm <= 5) step = 5 * mag;
  else step = 10 * mag;
  const ticks = [];
  for (let v = 0; v <= maxVal + step * 0.01; v += step) {
    ticks.push(Number(v.toPrecision(10)));
  }
  return ticks;
}

/**
 * Builds an SVG string + coordinate metadata for a stack or line plot.
 */
export function buildCurveSvg(prepared, { width = 1040, height = 520, title = "" } = {}) {
  const { labels, dates, series, normalize, mode } = prepared;
  const margin = { top: title ? 40 : 22, right: 230, bottom: 48, left: 74 };
  const plotW = width - margin.left - margin.right;
  const plotH = height - margin.top - margin.bottom;

  if (dates.length === 0 || series.length === 0) {
    return {
      svg: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}"><text x="${width / 2}" y="${height / 2}" text-anchor="middle" fill="#64748b" font-family="system-ui, sans-serif">No matching files or commits to plot.</text></svg>`,
      layout: null,
    };
  }

  const nPts = dates.length;
  const cum = [];
  if (mode === "stack") {
    const acc = new Array(nPts).fill(0);
    for (const row of series) {
      for (let i = 0; i < nPts; i++) acc[i] += row[i];
      cum.push(acc.slice());
    }
  }

  let yMaxRaw = 1;
  if (normalize) {
    yMaxRaw = 100;
  } else if (mode === "stack" && cum.length > 0) {
    yMaxRaw = Math.max(1, ...cum[cum.length - 1]) * 1.05;
  } else {
    for (const row of series) {
      for (const v of row) if (v * 1.05 > yMaxRaw) yMaxRaw = v * 1.05;
    }
  }

  const yTicks = normalize ? [0, 20, 40, 60, 80, 100] : niceTicks(yMaxRaw, 5);
  const yMax = Math.max(yMaxRaw, yTicks[yTicks.length - 1] || 1);

  const tMin = dates[0].getTime();
  const tMax = dates[nPts - 1].getTime();
  const tSpan = Math.max(1, tMax - tMin);

  const xOf = (idx) =>
    nPts === 1 ? margin.left + plotW / 2 : margin.left + ((dates[idx].getTime() - tMin) / tSpan) * plotW;
  const yOf = (v) => margin.top + plotH - (Math.min(Math.max(v, 0), yMax) / yMax) * plotH;

  const palette = generateNColors(labels.length);
  const parts = [];
  parts.push(
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="100%" height="auto" role="img">`,
    `<rect width="${width}" height="${height}" fill="#ffffff"/>`,
    `<rect x="${margin.left}" y="${margin.top}" width="${plotW}" height="${plotH}" fill="#f1f5f9" rx="2"/>`,
  );

  if (title) {
    parts.push(
      `<text x="${margin.left}" y="26" font-family="system-ui, -apple-system, sans-serif" font-size="15" font-weight="600" fill="#0f172a">${escapeXml(title)}</text>`,
    );
  }

  // Y grid + labels
  for (const tick of yTicks) {
    if (tick > yMax * 1.001) continue;
    const y = yOf(tick);
    parts.push(
      `<line x1="${margin.left}" y1="${y.toFixed(1)}" x2="${margin.left + plotW}" y2="${y.toFixed(1)}" stroke="#ffffff" stroke-width="1.2"/>`,
      `<text x="${margin.left - 10}" y="${(y + 4).toFixed(1)}" text-anchor="end" font-family="ui-monospace, monospace" font-size="11.5" fill="#475569">${escapeXml(formatCompactNumber(tick, normalize))}</text>`,
    );
  }

  // X ticks (~6 evenly spaced across time range)
  const xTickCount = Math.min(7, nPts);
  for (let i = 0; i < xTickCount; i++) {
    const frac = xTickCount === 1 ? 0.5 : i / (xTickCount - 1);
    const t = tMin + frac * (tMax - tMin);
    const x = margin.left + frac * plotW;
    const d = new Date(t);
    const lbl = tSpan > 400 * 86400 * 1000
      ? d.toISOString().slice(0, 7)
      : d.toISOString().slice(0, 10);
    parts.push(
      `<line x1="${x.toFixed(1)}" y1="${margin.top}" x2="${x.toFixed(1)}" y2="${margin.top + plotH}" stroke="#ffffff" stroke-width="1.2"/>`,
      `<text x="${x.toFixed(1)}" y="${margin.top + plotH + 22}" text-anchor="middle" font-family="ui-monospace, monospace" font-size="11.5" fill="#475569">${lbl}</text>`,
    );
  }

  // Series polygons or lines
  if (mode === "stack") {
    for (let s = 0; s < series.length; s++) {
      const upper = cum[s];
      const lower = s === 0 ? null : cum[s - 1];
      if (nPts === 1) {
        const yTop = yOf(upper[0]);
        const yBot = yOf(lower ? lower[0] : 0);
        parts.push(
          `<rect x="${margin.left + plotW * 0.25}" y="${yTop.toFixed(1)}" width="${plotW * 0.5}" height="${Math.max(1, yBot - yTop).toFixed(1)}" fill="${palette[s]}" opacity="0.92"/>`,
        );
        continue;
      }
      const pts = [];
      for (let i = 0; i < nPts; i++) {
        pts.push(`${xOf(i).toFixed(1)},${yOf(upper[i]).toFixed(1)}`);
      }
      for (let i = nPts - 1; i >= 0; i--) {
        pts.push(`${xOf(i).toFixed(1)},${yOf(lower ? lower[i] : 0).toFixed(1)}`);
      }
      parts.push(`<polygon points="${pts.join(" ")}" fill="${palette[s]}" opacity="0.93"/>`);
    }
  } else {
    for (let s = 0; s < series.length; s++) {
      const row = series[s];
      if (nPts === 1) {
        parts.push(`<circle cx="${xOf(0).toFixed(1)}" cy="${yOf(row[0]).toFixed(1)}" r="4" fill="${palette[s]}"/>`);
        continue;
      }
      const dPath = row
        .map((v, i) => `${i === 0 ? "M" : "L"}${xOf(i).toFixed(1)},${yOf(v).toFixed(1)}`)
        .join(" ");
      parts.push(`<path d="${dPath}" fill="none" stroke="${palette[s]}" stroke-width="2.2" stroke-linejoin="round"/>`);
    }
  }

  // Axes border & Y-axis title
  const yAxisLabel = normalize ? "Share of lines of code (%)" : "Lines of code";
  parts.push(
    `<rect x="${margin.left}" y="${margin.top}" width="${plotW}" height="${plotH}" fill="none" stroke="#cbd5e1" stroke-width="1"/>`,
    `<text transform="translate(18, ${margin.top + plotH / 2}) rotate(-90)" text-anchor="middle" font-family="system-ui, sans-serif" font-size="12" fill="#475569">${yAxisLabel}</text>`,
  );

  // Legend on right
  const legendX = margin.left + plotW + 16;
  const maxLegendRows = Math.min(labels.length, Math.floor(plotH / 20));
  for (let i = 0; i < maxLegendRows; i++) {
    const ly = margin.top + 12 + i * 20;
    const rawLabel = labels[i];
    const displayLabel = rawLabel.length > 25 ? `${rawLabel.slice(0, 24)}…` : rawLabel;
    parts.push(
      `<rect x="${legendX}" y="${ly - 9}" width="12" height="12" rx="2" fill="${palette[i]}"/>`,
      `<text x="${legendX + 18}" y="${ly + 1}" font-family="system-ui, sans-serif" font-size="12" fill="#1e293b"><title>${escapeXml(rawLabel)}</title>${escapeXml(displayLabel)}</text>`,
    );
  }

  // Hover guide line placeholder (manipulated via DOM by app.js)
  parts.push(
    `<line id="got-hover-line" x1="0" y1="${margin.top}" x2="0" y2="${margin.top + plotH}" stroke="#0f172a" stroke-width="1" stroke-dasharray="4 3" visibility="hidden"/>`,
    `</svg>`,
  );

  return {
    svg: parts.join(""),
    layout: {
      width,
      height,
      margin,
      plotW,
      plotH,
      dates,
      labels,
      series,
      palette,
      normalize,
      xCoords: dates.map((_, i) => xOf(i)),
    },
  };
}

/**
 * Builds an SVG string for the Kaplan-Meier code survival plot.
 */
export function buildSurvivalSvg(survival, { width = 1040, height = 520, repoLabel = "Repository" } = {}) {
  const { points, fit, years } = survival;
  const margin = { top: 40, right: 230, bottom: 48, left: 74 };
  const plotW = width - margin.left - margin.right;
  const plotH = height - margin.top - margin.bottom;

  if (!points || points.length === 0) {
    return {
      svg: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}"><text x="${width / 2}" y="${height / 2}" text-anchor="middle" fill="#64748b" font-family="system-ui, sans-serif">Not enough commit history for survival estimation.</text></svg>`,
      layout: null,
    };
  }

  const xOf = (yr) => margin.left + (Math.min(Math.max(yr, 0), years) / years) * plotW;
  const yOf = (pct) => margin.top + plotH - (Math.min(Math.max(pct, 0), 100) / 100) * plotH;

  const parts = [
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="100%" height="auto" role="img">`,
    `<rect width="${width}" height="${height}" fill="#ffffff"/>`,
    `<rect x="${margin.left}" y="${margin.top}" width="${plotW}" height="${plotH}" fill="#f1f5f9" rx="2"/>`,
    `<text x="${margin.left}" y="26" font-family="system-ui, sans-serif" font-size="15" font-weight="600" fill="#0f172a">% of lines still present in code after n years</text>`,
  ];

  for (const pct of [0, 20, 40, 60, 80, 100]) {
    const y = yOf(pct);
    parts.push(
      `<line x1="${margin.left}" y1="${y.toFixed(1)}" x2="${margin.left + plotW}" y2="${y.toFixed(1)}" stroke="#ffffff" stroke-width="1.2"/>`,
      `<text x="${margin.left - 10}" y="${(y + 4).toFixed(1)}" text-anchor="end" font-family="ui-monospace, monospace" font-size="11.5" fill="#475569">${pct}%</text>`,
    );
  }

  const xTicks = niceTicks(years, 5);
  for (const yr of xTicks) {
    if (yr > years * 1.001) continue;
    const x = xOf(yr);
    parts.push(
      `<line x1="${x.toFixed(1)}" y1="${margin.top}" x2="${x.toFixed(1)}" y2="${margin.top + plotH}" stroke="#ffffff" stroke-width="1.2"/>`,
      `<text x="${x.toFixed(1)}" y="${margin.top + plotH + 22}" text-anchor="middle" font-family="ui-monospace, monospace" font-size="11.5" fill="#475569">${yr}y</text>`,
    );
  }

  const kmPath = points
    .map(([yr, pct], i) => `${i === 0 ? "M" : "L"}${xOf(yr).toFixed(1)},${yOf(pct).toFixed(1)}`)
    .join(" ");
  parts.push(`<path d="${kmPath}" fill="none" stroke="rgb(230, 102, 102)" stroke-width="2.5" stroke-linejoin="round"/>`);

  if (fit) {
    const fitPath = fit.points
      .map(([yr, pct], i) => `${i === 0 ? "M" : "L"}${xOf(yr).toFixed(1)},${yOf(pct).toFixed(1)}`)
      .join(" ");
    parts.push(
      `<path d="${fitPath}" fill="none" stroke="#1e293b" stroke-width="2" stroke-dasharray="6 4"/>`,
    );
  }

  parts.push(
    `<rect x="${margin.left}" y="${margin.top}" width="${plotW}" height="${plotH}" fill="none" stroke="#cbd5e1" stroke-width="1"/>`,
    `<text x="${margin.left + plotW / 2}" y="${height - 8}" text-anchor="middle" font-family="system-ui, sans-serif" font-size="12" fill="#475569">Years since line was committed</text>`,
    `<text transform="translate(18, ${margin.top + plotH / 2}) rotate(-90)" text-anchor="middle" font-family="system-ui, sans-serif" font-size="12" fill="#475569">Surviving share (%)</text>`,
  );

  const legendX = margin.left + plotW + 16;
  parts.push(
    `<line x1="${legendX}" y1="${margin.top + 12}" x2="${legendX + 16}" y2="${margin.top + 12}" stroke="rgb(230, 102, 102)" stroke-width="2.5"/>`,
    `<text x="${legendX + 22}" y="${margin.top + 16}" font-family="system-ui, sans-serif" font-size="12" fill="#1e293b">${escapeXml(repoLabel.slice(0, 24))}</text>`,
  );
  if (fit) {
    parts.push(
      `<line x1="${legendX}" y1="${margin.top + 36}" x2="${legendX + 16}" y2="${margin.top + 36}" stroke="#1e293b" stroke-width="2" stroke-dasharray="5 3"/>`,
      `<text x="${legendX + 22}" y="${margin.top + 40}" font-family="system-ui, sans-serif" font-size="12" fill="#1e293b">Exp fit (t½ = ${fit.halfLifeYears.toFixed(2)}y)</text>`,
    );
  }

  parts.push(`</svg>`);
  return { svg: parts.join(""), layout: null };
}
