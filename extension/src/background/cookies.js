/* global chrome */

import { CORE_GOOGLE_AUTH_COOKIES, GEMINI_URLS } from "../shared/constants.js";

/**
 * Collects the complete Gemini `Cookie:` header for the given Chrome cookie store,
 * preferring exact `gemini.google.com` host cookies (`OSID`, `__Secure-OSID`) while
 * merging all required `.google.com` auth cookies (`SID`, `HSID`, `__Secure-1PSID*`, etc.).
 */
export async function collectGeminiCookiesHeader(storeId) {
  const withStore = (query) => (storeId ? { ...query, storeId } : query);

  const [geminiCookies, googleDomainCookies, accountsCookies] = await Promise.all([
    chrome.cookies.getAll(withStore({ url: GEMINI_URLS.origin })),
    chrome.cookies.getAll(withStore({ domain: GEMINI_URLS.googleDomain })),
    chrome.cookies.getAll(withStore({ url: GEMINI_URLS.accountsOrigin })),
  ]);

  const byName = new Map();
  const addCookie = (cookie, keepExisting) => {
    if (!cookie || !cookie.name || typeof cookie.value !== "string") return;
    if (keepExisting && byName.has(cookie.name)) return;
    byName.set(cookie.name, cookie.value);
  };

  for (const c of geminiCookies) {
    addCookie(c, false);
  }

  for (const list of [googleDomainCookies, accountsCookies]) {
    for (const c of list) {
      const isGoogleRoot =
        c.domain === `.${GEMINI_URLS.googleDomain}` || c.domain === GEMINI_URLS.googleDomain;
      if (isGoogleRoot && CORE_GOOGLE_AUTH_COOKIES.has(c.name)) {
        addCookie(c, true);
      }
    }
  }

  return [...byName.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, value]) => `${name}=${value}`)
    .join("; ");
}
