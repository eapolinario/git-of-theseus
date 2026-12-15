# `git-of-theseus` in the Browser (WebAssembly)

Static single-page web application — hosted on **GitHub Pages** at **[eapolinario.github.io/git-of-theseus](https://eapolinario.github.io/git-of-theseus/)** — that runs `git-of-theseus` entirely in the browser on **public** Git repositories.

## Architecture

1. **`web/protocol.js` (Git Wire Protocol v2):** Fetches only the target branch's Git v2 `.pack` stream via `POST .../git-upload-pack` (`Git-Protocol: version=2`, `command=ls-refs` + `command=fetch` with `ofs-delta` and `filter blob:limit=524288`) straight into a `Uint8Array` — no `isomorphic-git` or virtual filesystem needed.
2. **`crates/got-wasm` (`wasm32-unknown-unknown`):** Pure-Rust `InMemoryPackBackend` built on `gitoxide` (`gix-pack`, `gix-object`, `gix-blame`, `gix-mailmap`) implementing `got_core::backend::GitBackend`. Produces the exact same 7 JSON structures (`cohorts`, `languages`, `authors`, `exts`, `dirs`, `domains`, `survival`) as the native CLI.
3. **`web/worker.js` (Web Worker):** Runs packfile download, object indexing, and blame off the main UI thread with live progress callbacks and instant cancellation (`worker.terminate()`).
4. **`web/charts.js`:** Zero-dependency SVG stack, line, normalized percentage, and Kaplan–Meier survival curves (with golden-section exponential half-life fit) matching `got-plot`.

## Local Development

Build the WASM package into `web/pkg/` and serve `web/` over HTTP:

```bash
just wasm-build
python3 -m http.server 8000 --directory web
# Open http://localhost:8000
```

## CORS Proxy & Self-Hosting

`github.com/<owner>/<repo>.git/git-upload-pack` does not return `Access-Control-Allow-Origin` headers to browsers. The UI defaults to `https://cors.isomorphic-git.org` for zero-infrastructure demos and allows overriding the proxy URL in **Advanced Filters & CORS Proxy Settings**.

For dedicated production traffic without third-party rate limits, deploy a stateless ~25-line Cloudflare Worker locked to public `github.com` `git-upload-pack` endpoints:

```js
export default {
  async fetch(req) {
    const cors = {
      "Access-Control-Allow-Origin": "*",
      "Access-Control-Allow-Methods": "POST, OPTIONS",
      "Access-Control-Allow-Headers": "Content-Type, Accept, Git-Protocol",
    };
    if (req.method === "OPTIONS") return new Response(null, { status: 204, headers: cors });
    const url = new URL(req.url);
    if (req.method !== "POST" || !/^\/github\.com\/[^/]+\/[^/]+\.git\/git-upload-pack$/.test(url.pathname)) {
      return new Response("Forbidden", { status: 403, headers: cors });
    }
    const upstream = await fetch(`https:/${url.pathname}`, {
      method: "POST",
      headers: {
        "Content-Type": req.headers.get("Content-Type") || "application/x-git-upload-pack-request",
        "Accept": req.headers.get("Accept") || "application/x-git-upload-pack-result",
        "Git-Protocol": req.headers.get("Git-Protocol") || "version=2",
        "User-Agent": "git/git-of-theseus-web",
      },
      body: req.body,
    });
    const headers = new Headers(cors);
    headers.set("Content-Type", upstream.headers.get("Content-Type") || "application/octet-stream");
    return new Response(upstream.body, { status: upstream.status, headers });
  },
};
```

## Limitations

- **Public repositories only:** Private repositories require authentication; run the native `git-of-theseus-analyze` CLI locally instead.
- **Repository scale:** Small and medium repositories (<1,500 commits, <50 MB filtered pack) analyze in ~0.3–15 seconds in a single Web Worker. Very large repositories or monorepos can exceed browser tab memory/CPU budgets; increase the **Sampling Interval** (e.g. 30 or 90 days) for deep histories.
- **`--ignore-whitespace`:** Not currently supported by `gix-blame` in the WASM backend.
