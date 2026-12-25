# rusty-nimji

A standalone Rust HTTP API and client library for talking directly to Google Gemini's web interface (`StreamGenerate`), paired with a Chrome/Edge extension for grabbing and syncing your browser session cookies.

It compiles to a single binary (`rustls`, no Node.js or headless browser) and gives your web apps a clean REST + SSE API for multi-turn chat, streaming replies, image uploads, Google image search, and image generation.

## What's in this repo

- `crates/nimji-core` — Async Rust client (`reqwest` + `tokio`) handling Gemini's `StreamGenerate` payloads, cookie rotation (`RotateCookies`), resumable image uploads, full-res (`=s0`) image downloads, and per-session conversation history.
- `crates/nimji-api` — Axum HTTP server exposing `/api/v1/*` JSON and SSE endpoints, static image serving (`/images/*`), optional API key auth, and extension sync routes.
- `extension/` — Manifest V3 browser extension for Chrome, Edge, and Brave that reads your signed-in Gemini cookies/tokens and either exports a `.env` file or pushes them directly to a running server.
- `docs/` — [API Reference](docs/API_REFERENCE.md) and [Deployment Guide](docs/DEPLOYMENT.md). Extension details are in [extension/README.md](extension/README.md).

## Requirements

- Rust 1.90+ (`edition = "2024"`)
- Chrome, Edge, or Brave signed in to [gemini.google.com](https://gemini.google.com)

## Setup

### 1. Run the server

```bash
git clone https://github.com/0xp47/rusty-nimji.git
cd rusty-nimji
cp .env.example .env   # optional: set API_KEY, PORT, or ALLOW_ENV_SYNC=true
cargo run --release
```

The server starts on `http://127.0.0.1:8787` by default. You don't need Gemini cookies in `.env` before starting it; it will boot and wait for credentials from the browser extension.

### 2. Connect the browser extension

1. Open `chrome://extensions` (or `edge://extensions`), enable **Developer mode**, click **Load unpacked**, and pick `rusty-nimji/extension`.
2. Click the extension icon, open **Settings** (gear icon), and check:
   - **API Base URL:** `http://127.0.0.1:8787`
   - **API Key:** leave blank unless you set `API_KEY` on the server
   - **Also write to server `.env`:** enable if `ALLOW_ENV_SYNC=true` is set (only updates Gemini keys, keeps your other `.env` settings intact)
   - **Auto-sync:** optionally push rotated cookies automatically in the background
3. Click **Test & Connect**, then **Save Settings**.
4. Open a signed-in [gemini.google.com/app](https://gemini.google.com/app) tab. Once all 6 badges (`SID`, `HSID`, `1PSID`, `1PSIDTS`, `AT`, `F_SID`) are green, click **Sync Credentials to API** (or use **Copy .env** / **Download .env**).

### 3. Check it's working

```bash
curl http://127.0.0.1:8787/health
curl http://127.0.0.1:8787/api/v1/extension/status
curl http://127.0.0.1:8787/api/v1/auth/status
```

## Benchmarks

Measured on Windows 11 x64 (`rustc 1.94.0`, Rust 2024, `--release` with thin LTO + stripped binary, `reqwest 0.13.5`, `axum 0.8.9`, `tower-http 0.7.1`, `base64 0.23.1`) compared against the original Node.js v25.2.0 / TypeScript version on the same machine.

### Local engine & footprint

| Metric | `rusty-nimji` (release) | Node / TS baseline |
| --- | --- | --- |
| Idle memory (RSS) | **7.09 MB** (17.52 MB post-load) | 106.17 MB |
| Binary size | **8.65 MB** single executable | Node runtime + `node_modules` |
| Stream parser + extractor (50 chunks x 2,000 runs) | **44.57 MB/s** (1,416 streams/s, 706 µs/stream) | 39.96 MB/s (1,270 streams/s, 788 µs/stream) |
| Payload build + cookie scoping (20,000 runs) | **72,914 ops/s** (13.7 µs/op) | — |
| Local API (`GET /api/v1/extension/status?probe=false`, 1,000 reqs @ 20 conc) | **1,865 req/s** (0.54 ms avg) | — |

### Live Gemini requests

| Operation | Measured time | Notes |
| --- | --- | --- |
| Keepalive (`RotateCookies` + `/batchexecute`) | **427 ms** | Runs in the background to keep the session alive |
| Extension sync (`POST /api/v1/extension/sync`) | **486 ms** | Hot-swaps creds in memory, verifies session, upserts `.env` |
| Auth probe (`GET /app`) | **540 ms** | Confirms `signed_in: true` and reads `bl_param` |
| Multi-turn `StreamGenerate` | **0.71 ms local overhead** | End-to-end time depends on Google's model latency |

Run the benchmark yourself:

```bash
# Local CPU parser & protocol benchmark (no credentials needed)
cargo run --release --example benchmark

# Include live Gemini auth, keepalive & streaming tests (requires .env)
cargo run --release --example benchmark -- --live
```

## Endpoints

JSON responses use `{ "ok": true, "data": ... }` on success and `{ "ok": false, "error": { "code", "message" } }` on error. Full schemas live in [docs/API_REFERENCE.md](docs/API_REFERENCE.md).

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/` | Built-in Operations & Observability Console (live KPIs, subsystem timelines, route tester, event stream) |
| `GET` | `/telemetry` | Live JSON telemetry snapshot (uptime, RSS memory, latency percentiles, subsystems, routes, events; no secrets) |
| `POST` | `/telemetry/probe` | Trigger an immediate live Gemini auth + system probe and return fresh telemetry |
| `GET` | `/health` | Health check (public) |
| `GET` | `/api/v1/extension/status` | Server settings (`allow_env_sync`, `api_key_required`), extension status & auth state (`?probe=false` skips upstream check) |
| `POST` | `/api/v1/extension/connect` | Extension handshake / connection test |
| `POST` | `/api/v1/extension/sync` | Push fresh credentials from the extension (optional `.env` upsert) |
| `GET` | `/api/v1/auth/status` | Verify whether active Gemini cookies are signed in |
| `POST` | `/api/v1/auth/refresh` | Run `RotateCookies` and refresh `SNlM0e` / `FdrFJe` tokens |
| `POST` | `/api/v1/auth/sync` | Hot-swap credentials in memory |
| `POST` | `/api/v1/chat` | Multi-turn text or vision chat (`session_id` per user) |
| `POST` | `/api/v1/chat/stream` | SSE token streaming (`event: token`, `event: done`, `event: error`) |
| `GET` | `/api/v1/sessions/{id}` | Inspect saved conversation handles |
| `DELETE` | `/api/v1/sessions/{id}` | Clear a session's conversation history |
| `POST` | `/api/v1/images/upload` | Multipart file upload (`file`) -> `ImageAttachment` |
| `POST` | `/api/v1/images/upload/base64` | Base64 or Data URI upload -> `ImageAttachment` |
| `POST` | `/api/v1/images/generate` | Generate full-res (`=s0`) images served under `/images/generated/*` |
| `POST` | `/api/v1/images/search` | Search Google images served under `/images/searched/*` |
| `GET` | `/images/{*path}` | Static file route for downloaded images |

## Usage from a Web App

```ts
const API = process.env.NEXT_PUBLIC_NIMJI_API ?? "http://127.0.0.1:8787";
const KEY = process.env.NEXT_PUBLIC_NIMJI_KEY ?? "";

const headers = (extra: Record<string, string> = {}) => ({
  ...(KEY ? { Authorization: `Bearer ${KEY}` } : {}),
  ...extra,
});
```

If your frontend is public, proxy calls through your backend/route handlers so `API_KEY` stays off the client.

### Chat (`POST /api/v1/chat`)

```ts
export async function sendChat(sessionId: string, prompt: string) {
  const res = await fetch(`${API}/api/v1/chat`, {
    method: "POST",
    headers: headers({ "Content-Type": "application/json" }),
    body: JSON.stringify({ session_id: sessionId, prompt }),
  });
  const json = await res.json();
  if (!json.ok) throw new Error(json.error.message);
  return json.data;
}
```

### SSE streaming (`POST /api/v1/chat/stream`)

```ts
export async function streamChat(
  sessionId: string,
  prompt: string,
  onDelta: (delta: string) => void,
) {
  const res = await fetch(`${API}/api/v1/chat/stream`, {
    method: "POST",
    headers: headers({ "Content-Type": "application/json" }),
    body: JSON.stringify({ session_id: sessionId, prompt }),
  });
  if (!res.ok || !res.body) throw new Error(`HTTP ${res.status}`);

  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let finalData = null;

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });

    const frames = buffer.split("\n\n");
    buffer = frames.pop() ?? "";

    for (const frame of frames) {
      const eventLine = frame.split("\n").find((l) => l.startsWith("event:"));
      const dataLine = frame.split("\n").find((l) => l.startsWith("data:"));
      if (!eventLine || !dataLine) continue;

      const event = eventLine.slice(6).trim();
      const payload = JSON.parse(dataLine.slice(5).trim());

      if (event === "token") onDelta(payload.delta);
      else if (event === "done") finalData = payload;
      else if (event === "error") throw new Error(payload.message);
    }
  }

  return finalData;
}
```

### Image generation (`POST /api/v1/images/generate`)

```ts
export async function generateImage(prompt: string) {
  const res = await fetch(`${API}/api/v1/images/generate`, {
    method: "POST",
    headers: headers({ "Content-Type": "application/json" }),
    body: JSON.stringify({ prompt }),
  });
  const json = await res.json();
  if (!json.ok) throw new Error(json.error.message);
  return json.data.images.map((img: { url: string; file_name: string }) => ({
    ...img,
    fullUrl: `${API}${img.url}`,
  }));
}
```

### Vision upload + chat

```ts
export async function askAboutFile(file: File, prompt: string, sessionId?: string) {
  const form = new FormData();
  form.append("file", file);

  const up = await fetch(`${API}/api/v1/images/upload`, {
    method: "POST",
    headers: headers(),
    body: form,
  }).then((r) => r.json());
  if (!up.ok) throw new Error(up.error.message);

  const chat = await fetch(`${API}/api/v1/chat`, {
    method: "POST",
    headers: headers({ "Content-Type": "application/json" }),
    body: JSON.stringify({
      session_id: sessionId,
      prompt,
      image_attachment: up.data,
    }),
  }).then((r) => r.json());
  if (!chat.ok) throw new Error(chat.error.message);
  return chat.data;
}
```

## Configuration

Settings load in priority order: process env vars -> `.env` -> `config.jsonc` -> built-in defaults (`crates/nimji-core/src/defaults.rs`). See `.env.example` and `config.jsonc` for all tunable timeouts, upstream paths, and limits.

| Variable | Default | Description |
| --- | --- | --- |
| `COOKIES` | *(from extension or `.env`)* | Google/Gemini `Cookie` header (`SID`, `HSID`, `__Secure-1PSID`, `__Secure-1PSIDTS`) |
| `AT_TOKEN` | *(from extension or `.env`)* | Gemini `SNlM0e` token |
| `F_SID` | *(from extension or `.env`)* | Gemini `FdrFJe` session ID |
| `BL_PARAM` | `boq_gemini-web-uiserver_20261218.13_p0` | Gemini web build ID (`cfb2h`) |
| `HOST` | `127.0.0.1` | Bind address (`0.0.0.0` for Docker/LAN) |
| `PORT` | `8787` | Listen port |
| `API_KEY` | *(unset)* | Protects `/api/v1/*` via `Authorization: Bearer` or `X-API-Key` |
| `CORS_ORIGINS` | `*` | Comma-separated allowed origins |
| `IMAGE_DIR` | `./images` | Storage folder served at `/images/*` |
| `SESSION_DIR` | `./sessions` | Per-session JSON folder (set empty `SESSION_DIR=` for memory-only) |
| `MAX_UPLOAD_MB` | `25` | Max request body / image upload size in MB |
| `ALLOW_ENV_SYNC` | `false` | Allow extension sync (`persist_env: true`) to upsert `.env` |
| `KEEPALIVE_ENABLED` | `true` | Background `RotateCookies` + `batchexecute` loop |
| `KEEPALIVE_INTERVAL_MINUTES` | `10` | Keepalive interval |
| `RUST_LOG` | `info,nimji_api=debug,nimji_core=info` | Log verbosity |

## Common issues

- **Chat works, but `/api/v1/images/generate` returns `401 SIGNED_OUT_SESSION`:**
  Gemini web allows anonymous sessions for chat and search, but requires a signed-in Google account for image generation. Check `GET /api/v1/auth/status` — if `signed_in` is `false`, open a signed-in Gemini tab and hit **Sync Credentials to API** in the extension.
- **`SID` or `HSID` badge is red in the extension:**
  Make sure you loaded `rusty-nimji/extension` (v1.0.0) and reloaded it in `chrome://extensions` so `*://*.google.com/*` cookie access is active.
- **CORS errors from your frontend:**
  Add your frontend origin to `CORS_ORIGINS` in `.env` and restart the server.
- **SSE streaming arrives buffered behind Nginx:**
  Turn off proxy buffering (`proxy_buffering off;`) — see [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md).

## Project layout

```text
rusty-nimji/
├── Cargo.toml
├── config.jsonc
├── .env.example
├── docs/
│   ├── API_REFERENCE.md
│   └── DEPLOYMENT.md
├── extension/
│   ├── manifest.json
│   ├── README.md
│   ├── assets/
│   └── src/
│       ├── shared/      (constants.js, env.js, storage.js)
│       ├── background/  (cookies.js, interceptor.js, service-worker.js)
│       └── popup/       (popup.html, popup.css, popup.js)
└── crates/
    ├── nimji-core/      (client, parser, auth, images, protocol, session, config, defaults)
    └── nimji-api/       (axum server, middleware, routes: health, extension, chat, images)
```

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo build --release
```
