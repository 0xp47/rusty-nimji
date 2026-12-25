/* global chrome */

/**
 * Single source of truth for Rusty Nimji Auth Bridge defaults, API routes,
 * and Gemini web endpoints (no duplicated literals across extension modules).
 */

export const DEFAULT_API_URL = "http://127.0.0.1:8787";

export const API_PATHS = Object.freeze({
  connect: "/api/v1/extension/connect",
  status: "/api/v1/extension/status",
  sync: "/api/v1/extension/sync",
});

export const GEMINI_URLS = Object.freeze({
  origin: "https://gemini.google.com/",
  app: "https://gemini.google.com/app",
  accountsOrigin: "https://accounts.google.com/",
  googleDomain: "google.com",
  tabPattern: "*://gemini.google.com/*",
  streamGeneratePattern:
    "https://gemini.google.com/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate*",
  batchexecutePattern: "https://gemini.google.com/_/BardChatUi/data/batchexecute*",
  streamGeneratePathMatch: "BardFrontendService/StreamGenerate",
  batchexecutePathMatch: "/data/batchexecute",
});

export const CORE_GOOGLE_AUTH_COOKIES = new Set([
  "SID",
  "HSID",
  "SSID",
  "APISID",
  "SAPISID",
  "SIDCC",
  "__Secure-1PSID",
  "__Secure-1PSIDTS",
  "__Secure-1PSIDCC",
  "__Secure-1PSIDRTS",
  "__Secure-1PAPISID",
  "__Secure-3PSID",
  "__Secure-3PSIDTS",
  "__Secure-3PSIDCC",
  "__Secure-3PSIDRTS",
  "__Secure-3PAPISID",
  "NID",
  "AEC",
]);

export const AUTO_SYNC_WATCH_COOKIES = new Set([
  "SID",
  "HSID",
  "__Secure-1PSID",
  "__Secure-1PSIDTS",
  "__Secure-1PSIDCC",
  "__Secure-3PSIDTS",
]);

export const AUTO_SYNC_COOLDOWN_MS = 300_000;

export function getExtensionVersion() {
  return chrome?.runtime?.getManifest?.()?.version || "0.0.0";
}

export function normalizeApiUrl(raw) {
  const cleaned = String(raw || "")
    .trim()
    .replace(/\/+$/, "");
  return cleaned || DEFAULT_API_URL;
}
