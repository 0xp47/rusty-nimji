/* global chrome, fetch, navigator */

import {
  API_PATHS,
  AUTO_SYNC_COOLDOWN_MS,
  AUTO_SYNC_WATCH_COOKIES,
  GEMINI_URLS,
  getExtensionVersion,
  normalizeApiUrl,
} from "../shared/constants.js";
import { buildEnvBlock, inspectAuthCookies, normalizeEnvValue } from "../shared/env.js";
import {
  clearCaptureState,
  readAutoSyncMeta,
  readCaptureState,
  readSyncSettings,
  writeAutoSyncMeta,
  writeCaptureState,
  writeSyncSettings,
} from "../shared/storage.js";
import { collectGeminiCookiesHeader } from "./cookies.js";
import { parseGeminiRpcRequest } from "./interceptor.js";

const AUTO_SYNC_DEBOUNCE_MS = 650;
let autoSyncTimer = null;
let autoSyncInFlight = false;
let pendingAutoSyncStoreId;

function computePayloadDigest(exported) {
  const raw = `${exported.cookies}|${exported.atToken}|${exported.fSid}|${exported.blParam}`;
  let h1 = 0xdeadbeef;
  let h2 = 0x41c6ce57;
  for (let i = 0; i < raw.length; i++) {
    const ch = raw.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 2654435761);
    h2 = Math.imul(h2 ^ ch, 1597334677);
  }
  h1 = Math.imul(h1 ^ (h1 >>> 16), 2246822507) ^ Math.imul(h2 ^ (h2 >>> 13), 3266489909);
  h2 = Math.imul(h2 ^ (h2 >>> 16), 2246822507) ^ Math.imul(h1 ^ (h1 >>> 13), 3266489909);
  return `${(h2 >>> 0).toString(16).padStart(8, "0")}${(h1 >>> 0).toString(16).padStart(8, "0")}`;
}

function detectBrowserName() {
  const ua = typeof navigator !== "undefined" ? navigator.userAgent || "" : "";
  if (ua.includes("Edg/")) return "Edge";
  if (ua.includes("Brave")) return "Brave";
  if (ua.includes("Chrome/")) return "Chrome";
  return "Chromium";
}

function getExtensionMeta(autoSync) {
  return {
    extension_id: chrome.runtime.id || undefined,
    extension_version: getExtensionVersion(),
    browser: detectBrowserName(),
    auto_sync: Boolean(autoSync),
  };
}

function buildAuthHeaders(apiKey, includeJson = true) {
  const headers = {};
  if (includeJson) {
    headers["Content-Type"] = "application/json";
  }
  if (apiKey) {
    headers.Authorization = `Bearer ${apiKey}`;
  }
  return headers;
}

async function mergeCapture(patch) {
  const current = await readCaptureState();
  const next = {
    atToken: normalizeEnvValue(patch.atToken) || current.atToken,
    fSid: normalizeEnvValue(patch.fSid) || current.fSid,
    blParam: normalizeEnvValue(patch.blParam) || current.blParam,
    lastCapturedAt: patch.lastCapturedAt || Date.now(),
    lastUrl: patch.lastUrl || current.lastUrl,
  };
  await writeCaptureState(next);
  return next;
}

async function buildExportPayload(storeId) {
  const [cookies, state] = await Promise.all([
    collectGeminiCookiesHeader(storeId),
    readCaptureState(),
  ]);

  const atToken = normalizeEnvValue(state.atToken);
  const fSid = normalizeEnvValue(state.fSid);
  const blParam = normalizeEnvValue(state.blParam);
  const cookieHealth = inspectAuthCookies(cookies);
  const envBlock = buildEnvBlock({ cookies, atToken, fSid, blParam });

  return {
    ok: true,
    cookies,
    atToken,
    fSid,
    blParam,
    envBlock,
    health: {
      ...cookieHealth,
      atToken: Boolean(atToken),
      fSid: Boolean(fSid),
      blParam: Boolean(blParam),
    },
    hasAll: Boolean(cookies && cookieHealth.isSignedInComplete && atToken && fSid),
    lastCapturedAt: state.lastCapturedAt,
    lastUrl: state.lastUrl,
  };
}

async function connectToServer(settings, probe = true) {
  const apiUrl = normalizeApiUrl(settings.apiUrl);
  const apiKey = String(settings.apiKey || "").trim();

  const res = await fetch(`${apiUrl}${API_PATHS.connect}`, {
    method: "POST",
    headers: buildAuthHeaders(apiKey, true),
    body: JSON.stringify({
      ...getExtensionMeta(settings.autoSync),
      probe: Boolean(probe),
    }),
  });

  const body = await res.json().catch(() => null);
  if (!res.ok || !body?.ok) {
    const msg = body?.error?.message || `HTTP ${res.status}`;
    return { ok: false, status: res.status, error: msg };
  }
  return { ok: true, data: body.data };
}

async function pushCredentialsToServer(settings, storeId) {
  const apiUrl = normalizeApiUrl(settings.apiUrl);
  const apiKey = String(settings.apiKey || "").trim();
  const persistEnv = Boolean(settings.persistEnv);

  const exported = await buildExportPayload(storeId);
  if (!exported.hasAll) {
    return {
      ok: false,
      error: "Missing required signed-in tokens or cookies (SID/HSID/1PSID/AT/F_SID).",
    };
  }

  const res = await fetch(`${apiUrl}${API_PATHS.sync}`, {
    method: "POST",
    headers: buildAuthHeaders(apiKey, true),
    body: JSON.stringify({
      cookies: exported.cookies,
      at_token: exported.atToken,
      f_sid: exported.fSid,
      bl_param: exported.blParam || undefined,
      persist_env: persistEnv,
      ...getExtensionMeta(settings.autoSync),
    }),
  });

  const body = await res.json().catch(() => null);
  if (!res.ok || !body?.ok) {
    const msg = body?.error?.message || `HTTP ${res.status}`;
    return { ok: false, status: res.status, error: msg };
  }

  await writeAutoSyncMeta({
    lastAutoSyncAt: Date.now(),
    lastDigest: computePayloadDigest(exported),
    lastApiUrl: apiUrl,
  });

  return { ok: true, data: body.data };
}

async function runAutoSyncNow(storeId) {
  if (autoSyncInFlight) return;
  autoSyncInFlight = true;
  try {
    const [settings, meta] = await Promise.all([readSyncSettings(), readAutoSyncMeta()]);
    if (!settings.autoSync) return;

    const apiUrl = normalizeApiUrl(settings.apiUrl);
    const now = Date.now();
    const exported = await buildExportPayload(storeId);
    if (!exported.hasAll) return;

    const digest = computePayloadDigest(exported);
    const sameEndpoint = meta.lastApiUrl === apiUrl;
    const sameCredentials = sameEndpoint && meta.lastDigest === digest;
    const withinCooldown = sameEndpoint && now - meta.lastAutoSyncAt < AUTO_SYNC_COOLDOWN_MS;

    // Skip pushing identical credentials repeatedly across MV3 service-worker wakeups,
    // and enforce the cooldown window even when non-auth cookies change rapidly.
    if (sameCredentials || withinCooldown) {
      return;
    }

    await pushCredentialsToServer(settings, storeId);
  } catch {
    /* server offline — ignore silently during background auto-sync */
  } finally {
    autoSyncInFlight = false;
  }
}

function scheduleAutoSync(storeId) {
  if (storeId) pendingAutoSyncStoreId = storeId;
  if (autoSyncTimer !== null) return;
  autoSyncTimer = setTimeout(() => {
    const sid = pendingAutoSyncStoreId;
    autoSyncTimer = null;
    pendingAutoSyncStoreId = undefined;
    void runAutoSyncNow(sid);
  }, AUTO_SYNC_DEBOUNCE_MS);
}

chrome.webRequest.onBeforeRequest.addListener(
  (details) => {
    const parsed = parseGeminiRpcRequest(details);
    if (parsed) {
      void mergeCapture(parsed).then(() => scheduleAutoSync(undefined));
    }
  },
  {
    urls: [GEMINI_URLS.streamGeneratePattern, GEMINI_URLS.batchexecutePattern],
  },
  ["requestBody"],
);

chrome.cookies.onChanged.addListener((changeInfo) => {
  if (changeInfo.removed || !changeInfo.cookie) return;
  const { domain, name, storeId } = changeInfo.cookie;
  if (AUTO_SYNC_WATCH_COOKIES.has(name) && domain.endsWith(GEMINI_URLS.googleDomain)) {
    scheduleAutoSync(storeId);
  }
});

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (!message || typeof message !== "object") return false;

  if (message.type === "clear-capture") {
    void (async () => {
      await clearCaptureState();
      sendResponse({ ok: true });
    })();
    return true;
  }

  if (message.type === "save-dom-tokens") {
    void (async () => {
      await mergeCapture({
        atToken: message.atToken,
        fSid: message.fSid,
        blParam: message.blParam,
        lastUrl: message.url,
        lastCapturedAt: Date.now(),
      });
      sendResponse({ ok: true });
    })();
    return true;
  }

  if (message.type === "get-export") {
    void (async () => {
      try {
        const payload = await buildExportPayload(message.storeId);
        sendResponse(payload);
      } catch (err) {
        sendResponse({ ok: false, error: err instanceof Error ? err.message : String(err) });
      }
    })();
    return true;
  }

  if (message.type === "get-sync-settings") {
    void (async () => {
      const settings = await readSyncSettings();
      sendResponse({ ok: true, settings });
    })();
    return true;
  }

  if (message.type === "save-sync-settings") {
    void (async () => {
      try {
        const saved = await writeSyncSettings({
          apiUrl: message.apiUrl,
          apiKey: message.apiKey,
          persistEnv: message.persistEnv,
          autoSync: message.autoSync,
        });
        sendResponse({ ok: true, settings: saved });
      } catch (err) {
        sendResponse({ ok: false, error: err instanceof Error ? err.message : String(err) });
      }
    })();
    return true;
  }

  if (message.type === "connect-api") {
    void (async () => {
      try {
        const settings =
          message.apiUrl !== undefined
            ? await writeSyncSettings({
                apiUrl: message.apiUrl,
                apiKey: message.apiKey,
                persistEnv: message.persistEnv,
                autoSync: message.autoSync,
              })
            : await readSyncSettings();
        const result = await connectToServer(settings, message.probe !== false);
        sendResponse({ ...result, settings });
      } catch (err) {
        sendResponse({
          ok: false,
          error: err instanceof Error ? err.message : String(err),
        });
      }
    })();
    return true;
  }

  if (message.type === "sync-to-api") {
    void (async () => {
      try {
        const settings =
          message.apiUrl !== undefined
            ? await writeSyncSettings({
                apiUrl: message.apiUrl,
                apiKey: message.apiKey,
                persistEnv: message.persistEnv,
                autoSync: message.autoSync,
              })
            : await readSyncSettings();

        const result = await pushCredentialsToServer(settings, message.storeId);
        sendResponse({ ...result, settings });
      } catch (err) {
        sendResponse({
          ok: false,
          error: err instanceof Error ? err.message : String(err),
        });
      }
    })();
    return true;
  }

  return false;
});
