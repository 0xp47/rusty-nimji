/* global URL, TextDecoder, URLSearchParams */

import { GEMINI_URLS } from "../shared/constants.js";
import { normalizeEnvValue } from "../shared/env.js";

/**
 * Extracts `f.sid`, `bl`, and POST `at` token from intercepted Gemini `StreamGenerate`
 * or `batchexecute` requests (supports both Chrome `formData` and raw body bytes).
 */
export function parseGeminiRpcRequest(details) {
  try {
    const url = new URL(details.url);
    const pathname = url.pathname || "";
    const isStreamGenerate = pathname.includes(GEMINI_URLS.streamGeneratePathMatch);
    const isBatchexecute = pathname.includes(GEMINI_URLS.batchexecutePathMatch);
    if (!isStreamGenerate && !isBatchexecute) return null;

    const fSid = normalizeEnvValue(url.searchParams.get("f.sid") || "");
    const blParam = normalizeEnvValue(url.searchParams.get("bl") || "");
    let atToken = "";

    const formData = details.requestBody?.formData;
    if (formData && Array.isArray(formData.at) && formData.at.length > 0) {
      atToken = normalizeEnvValue(formData.at[0]);
    }

    if (!atToken && Array.isArray(details.requestBody?.raw)) {
      for (const item of details.requestBody.raw) {
        if (!item?.bytes) continue;
        try {
          const decoded = new TextDecoder("utf-8").decode(item.bytes);
          const params = new URLSearchParams(decoded);
          const at = params.get("at");
          if (at) {
            atToken = normalizeEnvValue(at);
            break;
          }
        } catch {
          /* skip non-UTF8 buffer segment */
        }
      }
    }

    return {
      atToken,
      fSid,
      blParam,
      lastUrl: details.url,
      lastCapturedAt: Date.now(),
    };
  } catch {
    return null;
  }
}
