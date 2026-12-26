# Rusty Nimji HTTP & SSE API Reference

Base URL (default): `http://127.0.0.1:8787`

---

## Authentication

- `GET /health` and `GET /images/*` are public.
- All `/api/v1/*` endpoints require an API key **when `API_KEY` is set** in `.env`:
  - `Authorization: Bearer <API_KEY>` **or**
  - `X-API-Key: <API_KEY>`
- When `API_KEY` is empty/unset, `/api/v1/*` is open for local development.

---

## Response Envelopes & Error Codes

### Success Envelope
```json
{
  "ok": true,
  "data": {}
}
```

### Error Envelope
```json
{
  "ok": false,
  "error": {
    "code": "BAD_REQUEST",
    "message": "Field 'prompt' must not be empty"
  }
}
```

| Error Code | HTTP Status | Meaning |
| --- | --- | --- |
| `BAD_REQUEST` | `400` | Invalid JSON, empty required field, or malformed base64/multipart input |
| `UNAUTHORIZED` | `401` | Missing or wrong `API_KEY` |
| `SIGNED_OUT_SESSION` | `401` | Gemini cookies are expired/signed-out (re-sync via extension or update `.env`) |
| `MISSING_CONFIG` | `503` | Required Gemini credentials missing |
| `UPSTREAM_HTTP_ERROR` | `502` | Gemini returned a non-200 HTTP status |
| `IMAGE_UPLOAD_FAILED` | `502` | Google resumable upload failed |
| `IMAGE_DOWNLOAD_FAILED` | `502` | Downloading generated/searched image failed |
| `INTERNAL_ERROR` | `500` | Unexpected I/O or runtime error |

---

## Endpoints

### 1. Operations Console, Telemetry & Health

#### `GET /`
Serves the built-in **Rusty Nimji System Status** page (embedded HTML/CSS/JS inside the single binary) with live uptime/traffic/latency/memory metrics, 60-minute service timelines, active endpoints, recent activity, and a direct **Open Chat** link to `/chat`.

#### `GET /chat`
Serves the embedded **Rusty Nimji Chat Workspace** (streaming chat, live Gemini model selector, vision uploads, image generation/search, and full edit/undo/redo/delete controls).

#### `GET /telemetry` (and `GET /api/v1/telemetry`)
Returns a live JSON telemetry snapshot (`system`, `traffic`, `memory`, `storage`, `auth`, `extension`, `subsystems`, `endpoints`, `events`). Never includes raw `COOKIES`, `AT_TOKEN`, `F_SID`, or `API_KEY` values.

#### `POST /telemetry/probe` (and `POST /api/v1/telemetry/probe`)
Triggers an immediate live probe of `gemini.google.com/app` and local storage, appends a fresh sample to the subsystem timelines, and returns the updated telemetry snapshot.

#### `GET /health`
```json
{
  "ok": true,
  "data": {
    "service": "rusty-nimji",
    "version": "1.0.0",
    "status": "ok"
  }
}
```

#### `GET /api/v1/auth/status`
Probes `https://gemini.google.com/app` to verify whether active cookies are signed in.
```json
{
  "ok": true,
  "data": {
    "signed_in": true,
    "status_code": 200,
    "bl_param": "boq_gemini-web-uiserver_20261218.13_p0",
    "rotated_cookies": false
  }
}
```

#### `POST /api/v1/auth/refresh`
Calls Google `RotateCookies` and refreshes in-memory `SNlM0e` / `FdrFJe` / `bl_param` tokens.

#### `POST /api/v1/auth/sync`
Hot-swaps Gemini credentials in memory (also used by the **Rusty Nimji Auth Bridge** extension) and verifies signed-in status immediately. When `persist_env: true` and `ALLOW_ENV_SYNC=true`, safely upserts `COOKIES`, `AT_TOKEN`, `F_SID`, and `BL_PARAM` in `.env` without clobbering other server settings.

Request body:
```json
{
  "cookies": "SID=...; HSID=...; __Secure-1PSID=...; __Secure-1PSIDTS=...",
  "at_token": "EXAMPLE_AT_TOKEN:1700000000000",
  "f_sid": "-1234567890123456789",
  "bl_param": "boq_gemini-web-uiserver_20261218.13_p0",
  "persist_env": false
}
```

Response:
```json
{
  "ok": true,
  "data": {
    "updated_in_memory": true,
    "persisted_to_env": false,
    "auth_status": {
      "signed_in": true,
      "status_code": 200,
      "bl_param": "boq_gemini-web-uiserver_20261218.13_p0",
      "rotated_cookies": false
    }
  }
}
```

---

### 1b. Browser Extension Bridge

#### `GET /api/v1/extension/status`
Inspects server capabilities (`allow_env_sync`, `api_key_required`, `credentials_configured`) and live browser extension connection state. Pass `?probe=false` to skip probing `gemini.google.com/app` for a sub-millisecond check.

```json
{
  "ok": true,
  "data": {
    "service": "rusty-nimji",
    "version": "1.0.0",
    "api_base_url": "http://127.0.0.1:8787",
    "api_key_required": false,
    "allow_env_sync": true,
    "keepalive_enabled": true,
    "keepalive_interval_minutes": 10,
    "credentials_configured": true,
    "extension": {
      "connected": true,
      "extension_id": "abcdefghijklmnop",
      "extension_version": "1.0.0",
      "browser": "Chrome",
      "auto_sync": true,
      "last_connected_at_ms": 1798171000000,
      "last_sync_at_ms": 1798171005000
    },
    "auth_status": {
      "signed_in": true,
      "status_code": 200,
      "bl_param": "boq_gemini-web-uiserver_20261218.13_p0",
      "rotated_cookies": false
    }
  }
}
```

#### `POST /api/v1/extension/connect`
Handshake & connection test called by the extension's **Settings → Test & Connect** button and on popup startup.

Request body:
```json
{
  "extension_id": "abcdefghijklmnop",
  "extension_version": "1.0.0",
  "browser": "Chrome",
  "auto_sync": false,
  "probe": true
}
```

Returns the same `ExtensionStatusResponse` envelope as `GET /api/v1/extension/status`.

#### `POST /api/v1/extension/sync`
Pushes fresh signed-in Gemini credentials from the browser extension into `rusty-nimji`, updates live bridge state (`last_sync_at_ms`), safely upserts `.env` when `persist_env: true` and `ALLOW_ENV_SYNC=true`, and immediately verifies the session.

Request body:
```json
{
  "cookies": "SID=...; HSID=...; __Secure-1PSID=...; __Secure-1PSIDTS=...",
  "at_token": "EXAMPLE_AT_TOKEN:1700000000000",
  "f_sid": "-1234567890123456789",
  "bl_param": "boq_gemini-web-uiserver_20261218.13_p0",
  "persist_env": true,
  "extension_id": "abcdefghijklmnop",
  "extension_version": "1.0.0",
  "browser": "Chrome",
  "auto_sync": true
}
```

---

### 2. Models, Chat, SSE Streaming & Multi-Session Memory

#### `GET /api/v1/models`
Queries Gemini Web (`GetUserStatus`) for the live models enabled on the active account and returns **only unlocked, available** chat models (locked/upsell models are omitted). Pass `?refresh=true` to bypass the 5-minute in-memory cache.

Response:
```json
{
  "ok": true,
  "data": {
    "account_status": "AVAILABLE",
    "signed_in": true,
    "policy_name": "neon_launch_...",
    "models": [
      {
        "id": "cf41b0e0dd7d53e5",
        "title": "Auto",
        "subtitle": "Adapts to your needs",
        "short_name": "Auto",
        "locked": false,
        "is_default": true,
        "mode_id": "cf41b0e0dd7d53e5",
        "mode_category": 6,
        "mode_category_name": "MODE_CATEGORY_FLASH_LITE"
      },
      {
        "id": "56fdd199312815e2",
        "title": "Everyday help",
        "subtitle": "Helium",
        "short_name": "Helium",
        "badge": "New",
        "locked": false,
        "is_default": false,
        "mode_id": "56fdd199312815e2",
        "mode_category": 1,
        "mode_category_name": "MODE_CATEGORY_FAST"
      }
    ],
    "locked_count": 1,
    "default_model_id": "cf41b0e0dd7d53e5",
    "fetched_at_ms": 1798195600000
  }
}
```

#### `POST /api/v1/chat`
Request body:
```json
{
  "prompt": "Explain Rust borrowing in two sentences.",
  "session_id": "user-42",
  "model": "cf41b0e0dd7d53e5",
  "include_images": true,
  "image_attachment": null,
  "image_base64": null,
  "image_filename": null,
  "image_mime_type": null
}
```
- `model` (optional): any unlocked model `id`, `short_name`, or `title` returned by `GET /api/v1/models` (or aliases `"auto"`, `"fast"`, `"thinking"`). Requesting a locked or unavailable model returns `400 BAD_REQUEST`.
- If `session_id` is omitted, a new UUID session ID is generated and returned.
- Pass either `image_attachment` (from `/api/v1/images/upload`) **or** inline `image_base64` (raw base64 or `data:image/png;base64,...`) for multimodal vision queries.

Response:
```json
{
  "ok": true,
  "data": {
    "session_id": "user-42",
    "model": "cf41b0e0dd7d53e5",
    "model_label": "Auto",
    "text": "Rust borrowing lets you reference data without taking ownership...",
    "images": [
      {
        "file_name": "image-1798170451404-1b4510.jpg",
        "url": "/images/generated/image-1798170451404-1b4510.jpg",
        "mime_type": "image/jpeg",
        "size_bytes": 179204
      }
    ],
    "image_urls": [],
    "sources": [
      { "title": "The Rust Programming Language", "url": "https://doc.rust-lang.org/book/" }
    ],
    "conversation": {
      "conversation_id": "c_...",
      "response_id": "r_...",
      "choice_id": "rc_..."
    },
    "meta": {
      "status_code": 200,
      "content_type": "application/json; charset=utf-8",
      "raw_size": 24512,
      "chunk_count": 11
    }
  }
}
```

#### `POST /api/v1/chat/stream`
Accepts the exact same JSON body as `POST /api/v1/chat` and responds with `Content-Type: text/event-stream`, `Cache-Control: no-cache, no-transform`, and `X-Accel-Buffering: no` so reverse proxies/CDNs flush tokens immediately.

Events emitted:
```text
event: ready
data: {"session_id":"user-42","model":"cf41b0e0dd7d53e5","model_label":"Auto"}

event: thought
data: {"delta":"Reasoning step..."}

event: token
data: {"delta":"Hello"}

event: token
data: {"delta":" world!"}

event: replace
data: {"text":"Hello world![cite: 1]"}

event: done
data: {"session_id":"user-42","text":"Hello world!","image_urls":[],"sources":[],"conversation":{...},"meta":{...}}
```
On error:
```text
event: error
data: {"code":"SIGNED_OUT_SESSION","message":"..."}
```

#### `GET /api/v1/sessions/{id}`
Returns the stored `conversation` handles, metadata (`title`, `pinned`), `turn_count`, `can_undo`, `can_redo`, and recorded `turns` checkpoints for `{id}`.

#### `PATCH /api/v1/sessions/{id}`
Renames and/or pins/unpins a conversation locally and syncs to `gemini.google.com` (`UpdateConversation` / `MUAZcd` and `BatchPinConversations` / `YRqng`).

Request body:
```json
{
  "title": "Project Architecture Notes",
  "pinned": true,
  "conversation_id": "c_optional_fallback",
  "sync_remote": true
}
```

#### `DELETE /api/v1/sessions/{id}`
Permanently deletes the conversation on `gemini.google.com` (`DeleteConversation` / `GzXR5e`) and clears local session memory/disk state.
- Query params:
  - `delete_remote` (boolean, default `true`): set `false` to clear only local session state.
  - `conversation_id` (optional string `c_...`): fallback Gemini conversation ID if local state was cleared or restarted.

Response:
```json
{
  "ok": true,
  "data": {
    "session_id": "user-42",
    "conversation_id": "c_...",
    "cleared": true,
    "deleted_remote": true
  }
}
```

#### `POST /api/v1/sessions/{id}/undo`
Rolls back the most recent turn onto `redo_stack`, restores its parent Gemini conversation handles, and updates Gemini's active turn pointer (`MarkLastConversationTurn` / `kOWVAe`). Optional JSON body `{ "delete_remote_if_empty": true, "conversation_id": "c_..." }` also deletes the remote Gemini chat if undoing turn 0 leaves the session empty.

#### `POST /api/v1/sessions/{id}/redo`
Restores the most recently undone turn from `redo_stack` and updates Gemini's active turn pointer (`kOWVAe`).

#### `POST /api/v1/sessions/{id}/rewind`
Rewinds session history to just before `turn_index` (used for editing a previous user prompt, regenerating an assistant reply, or truncating from a specific message).
```json
{
  "turn_index": 1,
  "parent_conversation": { "conversation_id": "c_...", "response_id": "r_...", "choice_id": "rc_..." },
  "delete_remote_if_empty": false
}
```

---

### 3. Images (Upload, Generate, Search & Static Serving)

#### `POST /api/v1/images/upload`
- Content-Type: `multipart/form-data` (field name: `file`, up to 25 MB).
- Returns `{ ok: true, data: { token_path, mime_type, file_name } }`.

#### `POST /api/v1/images/upload/base64`
```json
{
  "file_name": "photo.png",
  "mime_type": "image/png",
  "data_base64": "data:image/png;base64,iVBORw0KGgo..."
}
```

#### `POST /api/v1/images/generate`
Generates full-resolution (`=s0`) image(s) via Gemini and downloads them into `<IMAGE_DIR>/generated/`.

Request body:
```json
{
  "prompt": "a glowing sapphire origami owl on a dark wooden desk",
  "session_id": "optional-session-id",
  "include_base64": false
}
```

Response:
```json
{
  "ok": true,
  "data": {
    "session_id": "...",
    "text": null,
    "thought": "**Designing Scene**...",
    "images": [
      {
        "file_name": "image-1798170451404-1b4510.jpg",
        "url": "/images/generated/image-1798170451404-1b4510.jpg",
        "mime_type": "image/jpeg",
        "size_bytes": 179204
      }
    ],
    "source_urls": ["https://lh3.googleusercontent.com/rd-gg-dl/...=s0"],
    "meta": { "status_code": 200, "content_type": "application/json; charset=utf-8", "raw_size": 78200, "chunk_count": 19 }
  }
}
```

#### `POST /api/v1/images/search`
Request body:
```json
{
  "query": "cute red panda",
  "session_id": "optional-session-id",
  "save_images": true,
  "include_base64": false
}
```
Returns downloaded images served at `/images/searched/<file_name>` plus filtered `sources`.

#### `GET /images/{*path}`
Serves files from `IMAGE_DIR` (e.g. `GET /images/generated/image-xxx.jpg`).
