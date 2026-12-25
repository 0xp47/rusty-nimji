/* global chrome */

import { DEFAULT_API_URL, normalizeApiUrl } from "./constants.js";

const CAPTURE_KEY = "rustyNimjiCapture";
const SYNC_SETTINGS_KEY = "rustyNimjiSyncSettings";

export function defaultCaptureState() {
  return {
    atToken: "",
    fSid: "",
    blParam: "",
    lastCapturedAt: 0,
    lastUrl: "",
  };
}

export function defaultSyncSettings() {
  return {
    apiUrl: DEFAULT_API_URL,
    apiKey: "",
    persistEnv: false,
    autoSync: false,
  };
}

export async function readCaptureState() {
  const stored = await chrome.storage.local.get(CAPTURE_KEY);
  return { ...defaultCaptureState(), ...(stored[CAPTURE_KEY] || {}) };
}

export async function writeCaptureState(next) {
  await chrome.storage.local.set({ [CAPTURE_KEY]: next });
}

export async function clearCaptureState() {
  await writeCaptureState(defaultCaptureState());
}

export async function readSyncSettings() {
  const stored = await chrome.storage.local.get(SYNC_SETTINGS_KEY);
  return { ...defaultSyncSettings(), ...(stored[SYNC_SETTINGS_KEY] || {}) };
}

export async function writeSyncSettings(patch) {
  const current = await readSyncSettings();
  const next = {
    ...current,
    ...patch,
    apiUrl: normalizeApiUrl(patch.apiUrl ?? current.apiUrl),
    apiKey: String(patch.apiKey ?? current.apiKey ?? "").trim(),
    persistEnv: Boolean(patch.persistEnv ?? current.persistEnv),
    autoSync: Boolean(patch.autoSync ?? current.autoSync),
  };
  await chrome.storage.local.set({ [SYNC_SETTINGS_KEY]: next });
  return next;
}
