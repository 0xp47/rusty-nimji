/**
 * Credential normalization, validation, and `.env` block formatting.
 */

export function normalizeEnvValue(value) {
  return String(value || "")
    .replace(/\r?\n/g, "")
    .trim();
}

export function shellQuote(value) {
  return `'${normalizeEnvValue(value).replace(/'/g, "'\\''")}'`;
}

/**
 * Inspects a `Cookie:` string and reports presence of all critical Google/Gemini
 * auth cookies required for full signed-in features (including /draw image gen).
 */
export function inspectAuthCookies(cookiesHeader) {
  const raw = String(cookiesHeader || "");
  const has = (name) => new RegExp(`(?:^|;\\s*)${name}=[^;\\s]+`).test(raw);

  const checks = {
    sid: has("SID"),
    hsid: has("HSID"),
    psid1: has("__Secure-1PSID"),
    psid1ts: has("__Secure-1PSIDTS"),
    osid: has("OSID") || has("__Secure-OSID"),
  };

  return {
    ...checks,
    hasCoreSid: checks.sid && checks.hsid,
    hasSecureSid: checks.psid1 && checks.psid1ts,
    isSignedInComplete: checks.sid && checks.hsid && checks.psid1 && checks.psid1ts,
  };
}

/**
 * Builds a clean UTF-8 (no BOM) `.env` export block ready for `rusty-nimji`.
 */
export function buildEnvBlock({ cookies, atToken, fSid, blParam }) {
  const lines = [
    `COOKIES=${shellQuote(cookies)}`,
    `AT_TOKEN=${shellQuote(atToken)}`,
    `F_SID=${shellQuote(fSid)}`,
  ];
  const cleanBl = normalizeEnvValue(blParam);
  if (cleanBl) {
    lines.push(`BL_PARAM=${shellQuote(cleanBl)}`);
  }
  return `${lines.join("\n")}\n`;
}
