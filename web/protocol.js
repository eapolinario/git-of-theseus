// Minimal Git Wire Protocol v2 client for fetching a single-branch packfile
// directly into a Uint8Array in the browser (no isomorphic-git or virtual FS).

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export const FLUSH_PKT = encoder.encode("0000");
export const DELIM_PKT = encoder.encode("0001");

/**
 * Encodes a string or Uint8Array payload into a 4-hex-digit Git pkt-line.
 * @param {string | Uint8Array} payload
 * @returns {Uint8Array}
 */
export function encodePktLine(payload) {
  const bytes = typeof payload === "string" ? encoder.encode(payload) : payload;
  const totalLen = bytes.length + 4;
  if (totalLen > 65520) {
    throw new Error(`pkt-line payload too large: ${bytes.length} bytes`);
  }
  const hex = totalLen.toString(16).padStart(4, "0");
  const out = new Uint8Array(totalLen);
  out.set(encoder.encode(hex), 0);
  out.set(bytes, 4);
  return out;
}

/**
 * Concatenates multiple Uint8Arrays into a single buffer.
 * @param {Uint8Array[]} chunks
 * @returns {Uint8Array}
 */
export function concatBytes(chunks) {
  let total = 0;
  for (const c of chunks) total += c.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.length;
  }
  return out;
}

/**
 * Parses a GitHub shorthand ("owner/repo") or full HTTPS URL into a canonical
 * Git smart-HTTP repository URL and optional inferred branch.
 * @param {string} raw
 * @returns {{ cloneUrl: string, displayName: string, inferredBranch: string | null }}
 */
export function parseRepoInput(raw) {
  const trimmed = (raw || "").trim();
  if (!trimmed) {
    throw new Error("Please enter a GitHub repository (e.g. owner/repo or https://github.com/owner/repo).");
  }

  // Shorthand: owner/repo
  const shorthand = trimmed.match(/^([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+?)(?:\.git)?\/?$/);
  if (shorthand) {
    const [, owner, repo] = shorthand;
    return {
      cloneUrl: `https://github.com/${owner}/${repo}.git`,
      displayName: `${owner}/${repo}`,
      inferredBranch: null,
    };
  }

  let parsed;
  try {
    parsed = new URL(trimmed.includes("://") ? trimmed : `https://${trimmed}`);
  } catch {
    throw new Error(`Invalid repository URL or shorthand: "${trimmed}"`);
  }

  if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
    throw new Error("Only http(s) Git repository URLs are supported in the browser.");
  }

  const parts = parsed.pathname.split("/").filter(Boolean);
  if ((parsed.hostname === "github.com" || parsed.hostname === "www.github.com") && parts.length >= 2) {
    const owner = parts[0];
    const repo = parts[1].replace(/\.git$/, "");
    let inferredBranch = null;
    if (parts[2] === "tree" && parts.length >= 4) {
      inferredBranch = decodeURIComponent(parts.slice(3).join("/"));
    }
    return {
      cloneUrl: `https://github.com/${owner}/${repo}.git`,
      displayName: `${owner}/${repo}`,
      inferredBranch,
    };
  }

  const cleanPath = parsed.pathname.replace(/\/+$/, "");
  const clonePath = cleanPath.endsWith(".git") ? cleanPath : `${cleanPath}.git`;
  return {
    cloneUrl: `${parsed.protocol}//${parsed.host}${clonePath}`,
    displayName: `${parsed.host}${cleanPath.replace(/\.git$/, "")}`,
    inferredBranch: null,
  };
}

/**
 * Combines a CORS proxy base URL with a target HTTPS URL using standard
 * `https://cors-proxy.example/host/path` conventions.
 * @param {string} cloneUrl
 * @param {string} proxyBase
 * @returns {string}
 */
export function buildUploadPackUrl(cloneUrl, proxyBase) {
  const endpoint = `${cloneUrl.replace(/\/+$/, "")}/git-upload-pack`;
  const cleanProxy = (proxyBase || "").trim().replace(/\/+$/, "");
  if (!cleanProxy) {
    return endpoint;
  }
  const target = new URL(endpoint);
  return `${cleanProxy}/${target.host}${target.pathname}${target.search}`;
}

/**
 * Parses a Git Wire Protocol v2 `ls-refs` response buffer.
 * @param {Uint8Array} buf
 * @returns {{ headOid: string | null, defaultBranch: string | null, branches: Record<string, string> }}
 */
export function parseLsRefsResponse(buf) {
  let pos = 0;
  let headOid = null;
  let defaultBranch = null;
  /** @type {Record<string, string>} */
  const branches = Object.create(null);

  while (pos + 4 <= buf.length) {
    const lenHex = decoder.decode(buf.subarray(pos, pos + 4));
    pos += 4;
    if (lenHex === "0000") break;
    if (lenHex === "0001" || lenHex === "0002") continue;

    const pktLen = parseInt(lenHex, 16);
    if (Number.isNaN(pktLen) || pktLen < 4 || pos + (pktLen - 4) > buf.length) {
      throw new Error(`Malformed pkt-line header in ls-refs response: "${lenHex}"`);
    }
    const lineBytes = buf.subarray(pos, pos + pktLen - 4);
    pos += pktLen - 4;
    const line = decoder.decode(lineBytes).replace(/\n$/, "");
    if (!line) continue;

    const parts = line.split(" ");
    const oid = parts[0];
    const refName = parts[1];
    if (!oid || !refName || !/^[0-9a-fA-F]{40}$/.test(oid)) continue;

    if (refName === "HEAD") {
      headOid = oid.toLowerCase();
      for (const attr of parts.slice(2)) {
        if (attr.startsWith("symref-target:refs/heads/")) {
          defaultBranch = attr.slice("symref-target:refs/heads/".length);
        }
      }
    } else if (refName.startsWith("refs/heads/")) {
      const shortName = refName.slice("refs/heads/".length);
      branches[shortName] = oid.toLowerCase();
    }
  }

  if (!headOid) {
    const fallback =
      defaultBranch && Object.hasOwn(branches, defaultBranch)
        ? branches[defaultBranch]
        : (Object.hasOwn(branches, "main") ? branches.main : null) ||
          (Object.hasOwn(branches, "master") ? branches.master : null) ||
          Object.values(branches)[0] ||
          null;
    headOid = fallback;
  }

  return { headOid, defaultBranch, branches };
}

/**
 * Incrementally demultiplexes a Git Protocol v2 `fetch` response stream and
 * extracts sideband channel 1 (raw PACK bytes).
 * @param {ReadableStream<Uint8Array>} stream
 * @param {(packBytesSoFar: number, serverProgress?: string) => void} [onProgress]
 * @returns {Promise<Uint8Array>}
 */
export async function readFetchPackStream(stream, onProgress) {
  const reader = stream.getReader();
  /** @type {Uint8Array[]} */
  const packChunks = [];
  let packBytesTotal = 0;

  let pending = new Uint8Array(0);
  let inPackfileSection = false;
  let finished = false;

  const appendPending = (chunk) => {
    if (pending.length === 0) {
      pending = chunk;
      return;
    }
    const merged = new Uint8Array(pending.length + chunk.length);
    merged.set(pending, 0);
    merged.set(chunk, pending.length);
    pending = merged;
  };

  while (!finished) {
    const { value, done } = await reader.read();
    if (value && value.length > 0) {
      appendPending(value);
    }

    let cursor = 0;
    while (cursor + 4 <= pending.length) {
      const lenHex = decoder.decode(pending.subarray(cursor, cursor + 4));
      if (lenHex === "0000") {
        cursor += 4;
        if (inPackfileSection) {
          finished = true;
          break;
        }
        continue;
      }
      if (lenHex === "0001" || lenHex === "0002") {
        cursor += 4;
        continue;
      }

      const pktLen = parseInt(lenHex, 16);
      if (Number.isNaN(pktLen) || pktLen < 4) {
        throw new Error(`Invalid pkt-line length "${lenHex}" in fetch stream`);
      }
      if (cursor + pktLen > pending.length) {
        break; // wait for more network bytes
      }

      const payload = pending.subarray(cursor + 4, cursor + pktLen);
      cursor += pktLen;

      if (!inPackfileSection) {
        const text = decoder.decode(payload).replace(/\n$/, "");
        if (text === "packfile") {
          inPackfileSection = true;
        } else if (text.startsWith("ERR ")) {
          throw new Error(`Remote git error: ${text.slice(4)}`);
        }
        continue;
      }

      if (payload.length === 0) continue;
      const band = payload[0];
      const data = payload.subarray(1);
      if (band === 1) {
        const copy = new Uint8Array(data.length);
        copy.set(data);
        packChunks.push(copy);
        packBytesTotal += copy.length;
        if (onProgress) onProgress(packBytesTotal);
      } else if (band === 2) {
        if (onProgress) {
          const msg = decoder.decode(data).trim();
          if (msg) onProgress(packBytesTotal, msg);
        }
      } else if (band === 3) {
        throw new Error(`Remote git error: ${decoder.decode(data).trim()}`);
      }
    }

    if (cursor > 0) {
      pending = pending.slice(cursor);
    }
    if (done) break;
  }

  const pack = concatBytes(packChunks);
  if (pack.length < 12 || decoder.decode(pack.subarray(0, 4)) !== "PACK") {
    throw new Error("Server response did not contain a valid Git PACK stream.");
  }
  return pack;
}

/**
 * Resolves repository refs and downloads a single-branch Git v2 packfile.
 * @param {object} params
 * @param {string} params.cloneUrl
 * @param {string} params.proxyUrl
 * @param {string} [params.branch]
 * @param {number} [params.blobLimitBytes]
 * @param {AbortSignal} [params.signal]
 * @param {(event: { phase: string, message: string, bytesDownloaded?: number }) => void} [params.onProgress]
 * @param {typeof fetch} [params.fetchImpl]
 */
export async function fetchRepoPack({
  cloneUrl,
  proxyUrl,
  branch = "",
  blobLimitBytes = 524288,
  signal,
  onProgress,
  fetchImpl = fetch,
}) {
  const uploadPackUrl = buildUploadPackUrl(cloneUrl, proxyUrl);
  const headers = {
    "Content-Type": "application/x-git-upload-pack-request",
    Accept: "application/x-git-upload-pack-result",
    "Git-Protocol": "version=2",
  };

  if (onProgress) {
    onProgress({
      phase: "resolving_refs",
      message: "Resolving repository branches via Git Protocol v2…",
    });
  }

  const lsRefsBody = concatBytes([
    encodePktLine("command=ls-refs\n"),
    DELIM_PKT,
    encodePktLine("symrefs\n"),
    encodePktLine("peel\n"),
    encodePktLine("ref-prefix HEAD\n"),
    encodePktLine("ref-prefix refs/heads/\n"),
    FLUSH_PKT,
  ]);

  const refsResp = await fetchImpl(uploadPackUrl, {
    method: "POST",
    headers,
    body: lsRefsBody,
    signal,
  });

  if (!refsResp.ok) {
    if (refsResp.status === 401 || refsResp.status === 404) {
      throw new Error(
        `Repository not found or is private (HTTP ${refsResp.status}). Only public repositories are supported.`,
      );
    }
    throw new Error(`Failed to query repository refs (HTTP ${refsResp.status} ${refsResp.statusText}).`);
  }

  const refsBuf = new Uint8Array(await refsResp.arrayBuffer());
  const { headOid, defaultBranch, branches } = parseLsRefsResponse(refsBuf);
  if (!headOid) {
    throw new Error("Repository appears to be empty (no commits found on HEAD).");
  }

  const requestedBranch = branch.trim();
  const targetOid =
    requestedBranch && Object.hasOwn(branches, requestedBranch)
      ? branches[requestedBranch]
      : headOid;

  const fetchArgs = [
    encodePktLine("command=fetch\n"),
    DELIM_PKT,
    encodePktLine("ofs-delta\n"),
    encodePktLine("no-progress\n"),
  ];
  if (blobLimitBytes && blobLimitBytes > 0) {
    fetchArgs.push(encodePktLine(`filter blob:limit=${Math.floor(blobLimitBytes)}\n`));
  }
  fetchArgs.push(encodePktLine(`want ${targetOid}\n`));
  fetchArgs.push(encodePktLine("done\n"));
  fetchArgs.push(FLUSH_PKT);

  if (onProgress) {
    onProgress({
      phase: "downloading_pack",
      message: "Downloading packfile…",
      bytesDownloaded: 0,
    });
  }

  const packResp = await fetchImpl(uploadPackUrl, {
    method: "POST",
    headers,
    body: concatBytes(fetchArgs),
    signal,
  });

  if (!packResp.ok || !packResp.body) {
    throw new Error(`Failed to download packfile (HTTP ${packResp.status} ${packResp.statusText}).`);
  }

  const packBytes = await readFetchPackStream(packResp.body, (bytesSoFar) => {
    if (onProgress) {
      const mb = (bytesSoFar / (1024 * 1024)).toFixed(2);
      onProgress({
        phase: "downloading_pack",
        message: `Downloading packfile (${mb} MB)…`,
        bytesDownloaded: bytesSoFar,
      });
    }
  });

  return {
    packBytes,
    headOid,
    defaultBranch,
    branches,
    targetOid,
  };
}
