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
  readCaptureState,
  readSyncSettings,
  writeCaptureState,
  writeSyncSettings,
} from "../shared/storage.js";
import { collectGeminiCookiesHeader } from "./cookies.js";
import { parseGeminiRpcRequest } from "./interceptor.js";

let lastAutoSyncAt = 0;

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

  return { ok: true, data: body.data };
}

async function maybeAutoSync(storeId) {
  const now = Date.now();
  if (now - lastAutoSyncAt < AUTO_SYNC_COOLDOWN_MS) return;
  const settings = await readSyncSettings();
  if (!settings.autoSync) return;

  lastAutoSyncAt = now;
  try {
    await pushCredentialsToServer(settings, storeId);
  } catch {
    /* server offline — ignore silently during background auto-sync */
  }
}

chrome.webRequest.onBeforeRequest.addListener(
  (details) => {
    const parsed = parseGeminiRpcRequest(details);
    if (parsed) {
      void mergeCapture(parsed).then(() => maybeAutoSync(undefined));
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
    void maybeAutoSync(storeId);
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
