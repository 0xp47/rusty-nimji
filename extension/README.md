# Rusty Nimji Auth Bridge (Browser Extension v1.0)

Chrome / Edge / Brave **Manifest V3** extension that captures all signed-in Gemini credentials required by `rusty-nimji`, connects directly to your running `rusty-nimji` server via its Extension Bridge API (`/api/v1/extension/connect`, `/status`, `/sync`), and supports one-click or automatic background syncing plus clean `.env` export.

---

## What It Captures

| Credential | Source | Purpose |
| --- | --- | --- |
| `COOKIES` | `chrome.cookies.getAll` across `gemini.google.com`, `.google.com`, and `accounts.google.com` (active `cookieStoreId`) | Full Google/Gemini session cookies including **`SID`, `HSID`, `APISID`, `SIDCC`, `__Secure-1PSID`, `__Secure-1PSIDTS`, `OSID`, `__Secure-OSID`** |
| `AT_TOKEN` | DOM `window.WIZ_global_data.SNlM0e` + `webRequest` interception fallback | Anti-CSRF `at=` form parameter |
| `F_SID` | DOM `window.WIZ_global_data.FdrFJe` + `webRequest` interception fallback | Gemini session query parameter (`f.sid=`) |
| `BL_PARAM` | DOM `window.WIZ_global_data.cfb2h` + `webRequest` interception fallback | Active Gemini build string (`bl=`) |

---

## File Structure

```text
extension/
├── manifest.json                      # MV3 manifest (ES module SW, options_ui, optional_host_permissions)
├── README.md                          # This guide
├── assets/                            # Extension icons (16, 32, 48, 128)
└── src/
    ├── shared/
    │   ├── constants.js               # Single source of truth for default URL, API paths & Gemini endpoints
    │   ├── env.js                     # Credential normalization, .env quoting, auth cookie checks
    │   └── storage.js                 # chrome.storage.local persistence for tokens & API Settings
    ├── background/
    │   ├── cookies.js                 # Multi-domain / multi-store cookie collector
    │   ├── interceptor.js             # StreamGenerate & batchexecute network fallback parser
    │   └── service-worker.js          # MV3 background router (connect-api, sync-to-api, auto-sync)
    └── popup/
        ├── popup.html                 # Main capture view + dedicated Settings screen
        ├── popup.css                  # Dark Rust/slate UI styling
        └── popup.js                   # Zero-click WIZ_global_data scraper, Settings & API bridge UI
```

---

## Installation (Unpacked Developer Mode)

1. Open your browser's extensions page:
   - Chrome: `chrome://extensions`
   - Edge: `edge://extensions`
   - Brave: `brave://extensions`
2. Enable **Developer mode** (top-right toggle).
3. Click **Load unpacked**.
4. Select the folder `rusty-nimji/extension`.
5. Pin **Rusty Nimji Auth Bridge** to your toolbar for quick access.

---

## Connecting to `rusty-nimji` (Settings & Live Sync)

You can start `rusty-nimji` even **before** creating a `.env` file, then connect the extension directly:

1. Start `rusty-nimji` (`cargo run --release` — listens on `http://127.0.0.1:8787` by default).
2. Click the **Rusty Nimji Auth Bridge** toolbar icon, then click the **Settings** gear button (top-right) — or right-click the extension icon → **Options**.
3. Configure your server connection:
   - **API Base URL:** `http://127.0.0.1:8787` (or your remote server URL — Chrome will prompt for host permission on non-localhost origins).
   - **API Key (optional):** Leave blank if `API_KEY` is unset on the server, or enter your server's `API_KEY`.
   - **Also write to server `.env`:** Check this to persist synced credentials into the server's `.env` file without overwriting other server settings (requires `ALLOW_ENV_SYNC=true` on the server).
   - **Auto-sync when Gemini session updates:** Optional toggle to automatically push rotated cookies/tokens in the background.
4. Click **Test & Connect** (calls `POST /api/v1/extension/connect`) and **Save Settings**. The Server Status card will show `Connected`, server version, and whether `ALLOW_ENV_SYNC` is enabled.
5. Return to the main view on a signed-in [https://gemini.google.com/app](https://gemini.google.com/app) tab, confirm all 6 badges (`SID`, `HSID`, `1PSID`, `1PSIDTS`, `AT`, `F_SID`) are green, and click **Sync Credentials to API** (`POST /api/v1/extension/sync`).

You can also export manually at any time using **Copy .env** or **Download .env**.

---

## Why `*://*.google.com/*` Host Permissions Are Required

Google sets `SID`, `HSID`, `APISID`, and `SIDCC` on `.google.com` with `Secure=false`. In Chromium MV3, declaring only `https://*.google.com/*` causes `chrome.cookies.getAll()` to silently omit all `Secure=false` cookies, which breaks authenticated sessions and `/draw` image generation on `gemini.google.com`. Declaring `*://*.google.com/*` ensures Chrome exposes the complete signed-in cookie set.

---

## Privacy & Security

- Runs **100% locally** in your browser — no external analytics, tracking, or third-party servers.
- Only contacts your own configured `rusty-nimji` URL when connecting, clicking **Sync Credentials to API**, or when **Auto-sync** is enabled.
- Treat your exported `.env` like a password: never commit `.env` to Git or share it publicly.

---

## Troubleshooting

- **`SID` or `HSID` badge is red:** Make sure you are signed into Google at `https://gemini.google.com`, reload the extension on `chrome://extensions`, and verify the extension has site access enabled under **Details → Site access**.
- **`AT` or `F_SID` badge is red:** Click the red status banner to focus/open `https://gemini.google.com/app`, wait for the page to finish loading (or send one message in Gemini), then click **Refresh**.
- **Server Status shows `Unauthorized (API Key)`:** Open **Settings** and enter the matching `API_KEY` from your server `.env`.
- **Sync succeeds in memory but does not write `.env`:** Set `ALLOW_ENV_SYNC=true` in your server environment/`.env` and restart `rusty-nimji`.
