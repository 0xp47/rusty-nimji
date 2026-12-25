/* global chrome, document, navigator, window, Blob, URL, URLSearchParams */

import {
  API_PATHS,
  DEFAULT_API_URL,
  GEMINI_URLS,
  getExtensionVersion,
  normalizeApiUrl,
} from "../shared/constants.js";

const extSubtitle = document.getElementById("extSubtitle");
const mainView = document.getElementById("mainView");
const settingsView = document.getElementById("settingsView");
const settingsToggleBtn = document.getElementById("settingsToggleBtn");
const openSettingsLink = document.getElementById("openSettingsLink");
const backBtn = document.getElementById("backBtn");

const apiConnBar = document.getElementById("apiConnBar");
const apiConnText = document.getElementById("apiConnText");
const statusEl = document.getElementById("status");
const settingsStatusEl = document.getElementById("settingsStatus");
const envOutputEl = document.getElementById("envOutput");

const refreshBtn = document.getElementById("refreshBtn");
const copyBtn = document.getElementById("copyBtn");
const downloadBtn = document.getElementById("downloadBtn");
const clearBtn = document.getElementById("clearBtn");
const syncBtn = document.getElementById("syncBtn");

const apiUrlInput = document.getElementById("apiUrlInput");
const apiKeyInput = document.getElementById("apiKeyInput");
const toggleKeyBtn = document.getElementById("toggleKeyBtn");
const persistEnvCheckbox = document.getElementById("persistEnvCheckbox");
const autoSyncCheckbox = document.getElementById("autoSyncCheckbox");
const testConnectBtn = document.getElementById("testConnectBtn");
const saveSettingsBtn = document.getElementById("saveSettingsBtn");

const infoConnState = document.getElementById("infoConnState");
const infoVersion = document.getElementById("infoVersion");
const infoEnvSync = document.getElementById("infoEnvSync");
const infoGeminiSignedIn = document.getElementById("infoGeminiSignedIn");

const badges = {
  sid: document.getElementById("badgeSid"),
  hsid: document.getElementById("badgeHsid"),
  psid1: document.getElementById("badgePsid"),
  psid1ts: document.getElementById("badgePsidTs"),
  atToken: document.getElementById("badgeAt"),
  fSid: document.getElementById("badgeFsid"),
};

let isSettingsOpen = false;

function formatTime(ms) {
  if (!ms || !Number.isFinite(ms)) return "never";
  return new Date(ms).toLocaleTimeString();
}

function setStatus(text, ok) {
  statusEl.textContent = text;
  statusEl.className = ok ? "status success" : "status error";
}

function setSettingsStatus(text, kind = "info") {
  if (!text) {
    settingsStatusEl.classList.add("hidden");
    return;
  }
  settingsStatusEl.textContent = text;
  settingsStatusEl.className = `status ${kind}`;
}

function showView(view) {
  isSettingsOpen = view === "settings";
  mainView.classList.toggle("hidden", isSettingsOpen);
  settingsView.classList.toggle("hidden", !isSettingsOpen);
  settingsToggleBtn.classList.toggle("active", isSettingsOpen);
}

function updateBadges(health) {
  if (!health) return;
  for (const [key, el] of Object.entries(badges)) {
    if (!el) continue;
    el.className = health[key] ? "badge ok" : "badge missing";
  }
}

function readFormSettings() {
  return {
    apiUrl: normalizeApiUrl(apiUrlInput.value),
    apiKey: (apiKeyInput.value || "").trim(),
    persistEnv: Boolean(persistEnvCheckbox.checked),
    autoSync: Boolean(autoSyncCheckbox.checked),
  };
}

function renderServerInfo(connRes, apiUrl) {
  if (connRes?.ok && connRes.data) {
    const data = connRes.data;
    const hostLabel = apiUrl.replace(/^https?:\/\//, "");
    const signedIn = data.auth_status?.signed_in;
    apiConnBar.className = "conn-bar connected";
    apiConnText.textContent = signedIn
      ? `API Connected (${hostLabel}) · Signed in`
      : data.credentials_configured
        ? `API Connected (${hostLabel}) · Needs sync`
        : `API Connected (${hostLabel}) · Waiting for sync`;

    infoConnState.textContent = "Connected";
    infoVersion.textContent = data.version ? `v${data.version}` : "—";
    infoEnvSync.textContent = data.allow_env_sync ? "Enabled" : "Disabled";
    infoGeminiSignedIn.textContent = signedIn
      ? "Signed in"
      : data.credentials_configured
        ? "Signed out / expired"
        : "Not configured yet";
  } else {
    apiConnBar.className = "conn-bar disconnected";
    apiConnText.textContent = `API Disconnected (${connRes?.error || "offline"})`;
    infoConnState.textContent = connRes?.status === 401 ? "Unauthorized (API Key)" : "Offline";
    infoVersion.textContent = "—";
    infoEnvSync.textContent = "—";
    infoGeminiSignedIn.textContent = "—";
  }
}

function isValidApiUrl(apiUrl) {
  try {
    const parsed = new URL(apiUrl);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

async function getActiveGeminiStoreId() {
  try {
    const tabs = await chrome.tabs.query({ url: GEMINI_URLS.tabPattern });
    return tabs[0]?.cookieStoreId;
  } catch {
    return undefined;
  }
}

async function requestExport() {
  const storeId = await getActiveGeminiStoreId();
  return chrome.runtime.sendMessage({ type: "get-export", storeId });
}

async function tryScrapeTokensFromTab() {
  try {
    const tabs = await chrome.tabs.query({ url: GEMINI_URLS.tabPattern });
    for (const tab of tabs) {
      if (tab.id === undefined) continue;
      const results = await chrome.scripting.executeScript({
        target: { tabId: tab.id },
        world: "MAIN",
        func: () => {
          const wiz = window.WIZ_global_data;
          if (!wiz) return null;
          return {
            atToken: wiz.SNlM0e || "",
            fSid: wiz.FdrFJe || "",
            blParam: wiz.cfb2h || "",
          };
        },
      });
      const data = results?.[0]?.result;
      if (data && (data.atToken || data.fSid)) {
        await chrome.runtime.sendMessage({
          type: "save-dom-tokens",
          atToken: data.atToken,
          fSid: data.fSid,
          blParam: data.blParam,
          url: tab.url || "",
        });
        return true;
      }
    }
  } catch {
    /* tab not ready or scripting blocked */
  }
  return false;
}

async function focusOrOpenGemini() {
  try {
    const tabs = await chrome.tabs.query({ url: GEMINI_URLS.tabPattern });
    if (tabs.length === 0) {
      await chrome.tabs.create({ url: GEMINI_URLS.app });
      return;
    }
    const tab = tabs[0];
    if (tab?.id !== undefined) {
      await chrome.tabs.update(tab.id, { active: true });
      if (tab.windowId) {
        await chrome.windows.update(tab.windowId, { focused: true });
      }
    }
  } catch {
    /* ignore */
  }
}

async function directConnectFallback(settings) {
  const apiUrl = normalizeApiUrl(settings.apiUrl);
  const headers = { "Content-Type": "application/json" };
  if (settings.apiKey) headers.Authorization = `Bearer ${settings.apiKey}`;
  try {
    const res = await fetch(`${apiUrl}${API_PATHS.connect}`, {
      method: "POST",
      headers,
      body: JSON.stringify({
        extension_id: chrome.runtime.id || undefined,
        extension_version: getExtensionVersion(),
        browser: "Chromium",
        auto_sync: Boolean(settings.autoSync),
        probe: true,
      }),
    });
    const body = await res.json().catch(() => null);
    if (!res.ok || !body?.ok) {
      return { ok: false, status: res.status, error: body?.error?.message || `HTTP ${res.status}` };
    }
    return { ok: true, data: body.data, settings };
  } catch (err) {
    return {
      ok: false,
      error: `${err instanceof Error ? err.message : String(err)} (reload extension in chrome://extensions if version is outdated)`,
    };
  }
}

async function checkApiConnection(useFormValues = false) {
  const settings = useFormValues ? readFormSettings() : null;
  const msg = settings
    ? { type: "connect-api", ...settings, probe: true }
    : { type: "connect-api", probe: true };
  let res = await chrome.runtime.sendMessage(msg);
  if (!res) {
    // Fallback if background service worker hasn't been reloaded yet
    res = await directConnectFallback(settings || readFormSettings());
  }
  const url = normalizeApiUrl(settings?.apiUrl || res?.settings?.apiUrl || apiUrlInput.value);
  renderServerInfo(res, url);
  return res;
}

async function refresh() {
  await tryScrapeTokensFromTab();
  const [result] = await Promise.all([requestExport(), checkApiConnection(false)]);

  if (!result || !result.ok) {
    setStatus(result?.error || "Failed to read extension state.", false);
    return;
  }

  envOutputEl.value = result.envBlock || "";
  updateBadges(result.health);

  if (result.hasAll) {
    setStatus(
      `Ready — full signed-in session captured (${formatTime(result.lastCapturedAt)}).`,
      true,
    );
  } else if (result.cookies && !result.health?.hasCoreSid) {
    setStatus(
      "Missing SID/HSID cookies. Sign in at gemini.google.com and ensure site permissions are enabled.",
      false,
    );
  } else if (result.cookies && !result.health?.hasSecureSid) {
    setStatus(
      "Signed-out cookies detected. Click here to open & sign in at gemini.google.com.",
      false,
    );
  } else {
    setStatus(
      "Missing AT_TOKEN or F_SID. Click here to open/focus gemini.google.com, then click Refresh.",
      false,
    );
  }
}

settingsToggleBtn.addEventListener("click", () => {
  showView(isSettingsOpen ? "main" : "settings");
});

openSettingsLink.addEventListener("click", () => {
  showView("settings");
});

backBtn.addEventListener("click", () => {
  showView("main");
});

toggleKeyBtn.addEventListener("click", () => {
  const showing = apiKeyInput.type === "text";
  apiKeyInput.type = showing ? "password" : "text";
  toggleKeyBtn.textContent = showing ? "Show" : "Hide";
});

saveSettingsBtn.addEventListener("click", async () => {
  const settings = readFormSettings();
  if (!isValidApiUrl(settings.apiUrl)) {
    setSettingsStatus("Enter a valid http:// or https:// API Base URL.", "error");
    return;
  }
  const saved = await chrome.runtime.sendMessage({
    type: "save-sync-settings",
    ...settings,
  });
  if (!saved?.ok) {
    setSettingsStatus(`Failed saving settings: ${saved?.error || "unknown error"}`, "error");
    return;
  }
  setSettingsStatus("Settings saved. Testing API connection...", "info");
  const conn = await checkApiConnection(true);
  if (conn?.ok) {
    const ver = conn.data?.version ? ` v${conn.data.version}` : "";
    setSettingsStatus(`Settings saved & connected to rusty-nimji${ver}.`, "success");
  } else {
    setSettingsStatus(
      `Settings saved, but API is unreachable: ${conn?.error || "offline"}`,
      "error",
    );
  }
});

testConnectBtn.addEventListener("click", async () => {
  testConnectBtn.disabled = true;
  try {
    const settings = readFormSettings();
    if (!isValidApiUrl(settings.apiUrl)) {
      setSettingsStatus("Enter a valid http:// or https:// API Base URL.", "error");
      return;
    }
    setSettingsStatus("Connecting to Rusty Nimji API...", "info");
    const conn = await checkApiConnection(true);
    if (conn?.ok) {
      const envNote = conn.data?.allow_env_sync
        ? "ALLOW_ENV_SYNC is enabled."
        : "ALLOW_ENV_SYNC is disabled on server.";
      setSettingsStatus(`Connected! ${envNote}`, "success");
    } else {
      setSettingsStatus(`Connection failed: ${conn?.error || "API unreachable"}`, "error");
    }
  } finally {
    testConnectBtn.disabled = false;
  }
});

refreshBtn.addEventListener("click", () => {
  void refresh();
});

copyBtn.addEventListener("click", async () => {
  const text = envOutputEl.value;
  if (!text) {
    setStatus("Nothing to copy yet.", false);
    return;
  }
  try {
    await navigator.clipboard.writeText(text);
    setStatus("Copied clean .env block to clipboard.", true);
  } catch {
    setStatus("Clipboard blocked — copy manually from the box.", false);
  }
});

downloadBtn.addEventListener("click", () => {
  const text = envOutputEl.value;
  if (!text) {
    setStatus("Nothing to download yet.", false);
    return;
  }
  const blob = new Blob([text], { type: "text/plain;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = ".env";
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  URL.revokeObjectURL(url);
  setStatus("Downloaded UTF-8 .env file.", true);
});

syncBtn.addEventListener("click", async () => {
  syncBtn.disabled = true;
  setStatus("Syncing credentials to Rusty Nimji API...", true);
  try {
    const settings = readFormSettings();
    if (!isValidApiUrl(settings.apiUrl)) {
      setStatus("Invalid API Base URL. Open Settings to check your URL.", false);
      return;
    }
    const storeId = await getActiveGeminiStoreId();
    const res = await chrome.runtime.sendMessage({
      type: "sync-to-api",
      storeId,
      ...settings,
    });
    if (!res?.ok) {
      setStatus(`API sync failed: ${res?.error || "unknown error"}`, false);
    } else if (res.data?.auth_status?.signed_in) {
      const saved = res.data.persisted_to_env
        ? " + saved to server .env"
        : settings.persistEnv && !res.data.allow_env_sync
          ? " (in-memory only; enable ALLOW_ENV_SYNC=true on server to write .env)"
          : "";
      setStatus(`Synced & verified signed-in on API${saved}!`, true);
      await checkApiConnection(false);
    } else {
      setStatus(
        `Synced, but API reported signed-out: ${res.data?.auth_status?.reason || "check cookies"}`,
        false,
      );
      await checkApiConnection(false);
    }
  } finally {
    syncBtn.disabled = false;
  }
});

clearBtn.addEventListener("click", async () => {
  await chrome.runtime.sendMessage({ type: "clear-capture" });
  await refresh();
  setStatus("Captured tokens cleared.", true);
});

statusEl.addEventListener("click", () => {
  void focusOrOpenGemini();
});

async function init() {
  if (extSubtitle) {
    extSubtitle.textContent = `Auth Bridge v${getExtensionVersion()}`;
  }
  apiUrlInput.placeholder = DEFAULT_API_URL;

  const params = new URLSearchParams(window.location.search);
  if (params.get("view") === "settings") {
    showView("settings");
  }

  const settingsRes = await chrome.runtime.sendMessage({ type: "get-sync-settings" });
  if (settingsRes?.ok && settingsRes.settings) {
    apiUrlInput.value = normalizeApiUrl(settingsRes.settings.apiUrl);
    apiKeyInput.value = settingsRes.settings.apiKey || "";
    persistEnvCheckbox.checked = Boolean(settingsRes.settings.persistEnv);
    autoSyncCheckbox.checked = Boolean(settingsRes.settings.autoSync);
  } else {
    apiUrlInput.value = DEFAULT_API_URL;
  }
  await refresh();
}

void init();
