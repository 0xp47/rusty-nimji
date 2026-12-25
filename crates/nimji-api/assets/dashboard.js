/* Rusty Nimji Operations Console — Vanilla ES2023 client (zero external dependencies) */
(() => {
  "use strict";

  const POLL_INTERVAL_MS = 5000;

  const ROUTE_CATALOG = [
    {
      method: "GET",
      path: "/health",
      desc: "Public server liveness probe",
      body: null,
    },
    {
      method: "GET",
      path: "/api/v1/auth/status",
      desc: "Verify whether active Gemini cookies are signed in",
      body: null,
    },
    {
      method: "POST",
      path: "/api/v1/auth/refresh",
      desc: "Run RotateCookies and refresh SNlM0e / FdrFJe tokens",
      body: null,
    },
    {
      method: "GET",
      path: "/api/v1/extension/status?probe=false",
      desc: "Inspect server flags and connected browser extension state",
      body: null,
    },
    {
      method: "POST",
      path: "/api/v1/extension/connect",
      desc: "Test extension bridge handshake",
      body: {
        extension_id: "console-probe",
        extension_version: "1.0.0",
        browser: "Browser",
        auto_sync: false,
        probe: false,
      },
    },
    {
      method: "POST",
      path: "/api/v1/chat",
      desc: "Send a multi-turn Gemini chat message",
      body: {
        session_id: "console-demo",
        prompt: "Reply with one concise sentence explaining why Rust has no garbage collector.",
        include_images: false,
      },
    },
    {
      method: "POST",
      path: "/api/v1/chat/stream",
      desc: "Real-time Server-Sent Events (SSE) token stream",
      stream: true,
      body: {
        session_id: "console-stream",
        prompt: "Count from 1 to 5 with one short word per number.",
        include_images: false,
      },
    },
    {
      method: "POST",
      path: "/api/v1/images/search",
      desc: "Search Google images and download to /images/searched/*",
      body: {
        query: "red panda snow",
        save_images: true,
      },
    },
    {
      method: "POST",
      path: "/api/v1/images/generate",
      desc: "Generate full-resolution (=s0) images via signed-in Gemini",
      body: {
        prompt: "a minimal ceramic coffee mug on a stone table, warm morning light",
      },
    },
    {
      method: "DELETE",
      path: "/api/v1/sessions/console-demo",
      desc: "Clear stored conversation handles for a session",
      body: null,
    },
  ];

  const WINDOW_CAPTIONS = {
    "1H": "Last 1 Hour (1 min / bar)",
    "24H": "Last 24 Hours (live rolling window)",
    "7D": "Last 7 Days (in-memory process window)",
    "30D": "Last 30 Days (in-memory process window)",
  };

  let latestSnapshot = null;
  let bootEpochMs = null;
  let selectedRouteIdx = 0;
  let selectedEventCat = "all";
  let selectedWindow = "1H";

  const $ = (id) => document.getElementById(id);

  function escapeHtml(value) {
    return String(value ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function formatDuration(totalSecs) {
    const secs = Math.max(0, Math.floor(totalSecs));
    const d = Math.floor(secs / 86400);
    const h = Math.floor((secs % 86400) / 3600);
    const m = Math.floor((secs % 3600) / 60);
    const s = secs % 60;
    if (d > 0) return `${d}d ${h}h ${m}m`;
    if (h > 0) return `${h}h ${m}m ${s}s`;
    if (m > 0) return `${m}m ${s}s`;
    return `${s}s`;
  }

  function formatClock(ms) {
    if (!ms) return "—";
    return new Date(ms).toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  }

  function formatShortClock(ms) {
    if (!ms) return "—";
    return new Date(ms).toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
    });
  }

  function formatBootDate(ms) {
    if (!ms) return "Booted —";
    const d = new Date(ms);
    return `Booted ${d.toLocaleDateString([], { month: "short", day: "numeric" })}, ${d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
  }

  function formatMs(val) {
    if (val === null || val === undefined || Number.isNaN(val)) return "—";
    if (val < 10) return `${Number(val).toFixed(1)} ms`;
    return `${Math.round(val)} ms`;
  }

  function statusSymbol(status) {
    if (status === "operational") return "✓";
    if (status === "standby") return "•";
    return "!";
  }

  function renderSnapshot(data) {
    latestSnapshot = data;
    const { system, traffic, memory, storage, auth, extension, subsystems, endpoints, events } = data;
    bootEpochMs = system.boot_time_ms;

    const displayBrand =
      system.service === "rusty-nimji" ? "Rusty Nimji API" : `${system.service} API`;
    $("brandName").textContent = displayBrand;
    $("envPill").textContent = system.environment || "LOCAL";

    // Banner
    const banner = $("statusBanner");
    banner.className = `status-banner ${system.overall_status}`;
    const pill = $("overallPill");
    pill.className = `status-pill ${system.overall_status}`;
    $("overallLabel").textContent = system.overall_label;

    $("metaVersion").textContent = `v${system.version}`;
    $("metaRust").textContent = `Rust Edition ${system.rust_edition} (Axum 0.8 · Reqwest 0.13)`;
    $("metaHost").textContent = `${system.os} (${system.arch}) · ${system.cpu_cores} cores`;
    $("metaPid").textContent = `PID ${system.pid}`;
    $("metaBind").textContent = system.bind_addr;
    $("lastUpdated").textContent = `Updated ${formatClock(data.generated_at_ms)}`;

    // KPI 1: Uptime
    $("kpiUptime").textContent = formatDuration(system.uptime_secs);
    $("kpiBootTime").textContent = formatBootDate(system.boot_time_ms);

    // KPI 2: HTTP Traffic
    $("kpiRequests").textContent = traffic.total_requests.toLocaleString();
    $("kpiSuccessRate").textContent = `${traffic.success_rate_pct.toFixed(1)}% ok`;
    $("kpiSuccessRate").className =
      traffic.success_rate_pct >= 99
        ? "kpi-state ok"
        : traffic.success_rate_pct >= 90
          ? "kpi-state warn"
          : "kpi-state err";
    $("kpiTrafficBreakdown").textContent =
      `${traffic.requests_per_min}/m · 2xx: ${traffic.status_2xx} · 4xx: ${traffic.status_4xx} · 5xx: ${traffic.status_5xx}`;

    // KPI 3: Gateway Latency
    $("kpiLatency").textContent = formatMs(traffic.avg_latency_ms);
    $("kpiP50Tag").textContent = `P50 ${formatMs(traffic.p50_latency_ms)}`;
    $("kpiLatencyPercentiles").textContent =
      `P95: ${formatMs(traffic.p95_latency_ms)} · P99: ${formatMs(traffic.p99_latency_ms)}`;

    // KPI 4: Process Memory
    $("kpiMemory").textContent = `${memory.rss_mb.toFixed(1)} MB RSS`;
    const pct = Math.min(100, Math.max(4, (memory.rss_mb / 128) * 100));
    $("kpiMemBar").style.width = `${pct.toFixed(1)}%`;
    $("kpiMemVirtual").textContent = `Private: ${memory.virtual_mb.toFixed(1)} MB · Zero GC`;

    // KPI 5: Gemini Session
    if (auth.signed_in) {
      $("kpiAuthBadge").textContent = "Signed in";
      $("kpiAuthBadge").className = "kpi-state ok";
      $("kpiAuthValue").textContent = "Verified";
      $("kpiAuthFoot").textContent = auth.bl_param || "gemini.google.com/app active";
    } else if (!auth.credentials_configured) {
      $("kpiAuthBadge").textContent = "Standby";
      $("kpiAuthBadge").className = "kpi-state warn";
      $("kpiAuthValue").textContent = "No creds";
      $("kpiAuthFoot").textContent = "Connect browser extension or set .env";
    } else {
      $("kpiAuthBadge").textContent = "Expired";
      $("kpiAuthBadge").className = "kpi-state err";
      $("kpiAuthValue").textContent = "Signed out";
      $("kpiAuthFoot").textContent = auth.reason || "Sync fresh cookies from extension";
    }

    // KPI 6: Extension Bridge
    if (extension.connected) {
      $("kpiExtBadge").textContent = "Connected";
      $("kpiExtBadge").className = "kpi-state ok";
      $("kpiExtValue").textContent = `${extension.browser || "Browser"} v${extension.extension_version || "1.0.0"}`;
      $("kpiExtFoot").textContent = extension.last_sync_at_ms
        ? `Last sync ${formatClock(extension.last_sync_at_ms)} · auto-sync ${extension.auto_sync ? "on" : "off"}`
        : `Connected ${formatClock(extension.last_connected_at_ms)}`;
    } else {
      $("kpiExtBadge").textContent = "Standby";
      $("kpiExtBadge").className = "kpi-state neutral";
      $("kpiExtValue").textContent = "Ready";
      $("kpiExtFoot").textContent = system.allow_env_sync
        ? "ALLOW_ENV_SYNC enabled for .env writes"
        : "In-memory hot-sync ready";
    }

    // KPI 7: Active Sessions
    $("kpiSessions").textContent = String(storage.active_sessions);
    $("kpiSessionMode").textContent = storage.session_persistence;
    $("kpiStreamsFoot").textContent = `${traffic.active_streams} active SSE streams`;

    // KPI 8: Media Pipeline
    $("kpiMediaCount").textContent = `${storage.total_images} files`;
    $("kpiMediaFoot").textContent =
      `${storage.generated_images} gen · ${storage.searched_images} search · ${storage.total_image_mb.toFixed(2)} MB`;

    renderSubsystems(subsystems);
    renderDetails(system, auth, extension);
    renderEndpoints(endpoints);
    renderEvents(events);

    $("rawTelemetryJson").textContent = JSON.stringify(data, null, 2);
  }

  function renderSubsystems(subsystems) {
    const host = $("subsystemsList");
    host.innerHTML = subsystems
      .map((sub) => {
        const uptimeClass = sub.uptime_pct >= 99 ? "" : "warn";
        const firstBar = sub.timeline[0];
        const barsHtml = sub.timeline
          .map(
            (bar, idx) =>
              `<div class="t-bar ${bar.status}" data-sub="${escapeHtml(sub.name)}" data-idx="${idx}" data-ts="${bar.timestamp_ms}" data-status="${bar.status}" data-checks="${bar.checks}" data-errors="${bar.errors}" data-lat="${bar.avg_latency_ms}"></div>`,
          )
          .join("");
        const latChip =
          sub.latency_ms !== null && sub.latency_ms !== undefined
            ? `<span class="latency-chip">${formatMs(sub.latency_ms)}</span>`
            : "";

        return `
          <article class="sub-card">
            <div class="sub-top">
              <div class="sub-left">
                <span class="sub-icon ${sub.status}" aria-hidden="true">${statusSymbol(sub.status)}</span>
                <div>
                  <div class="sub-title-row">
                    <span class="sub-name">${escapeHtml(sub.name)}</span>
                    <span class="sub-uptime ${uptimeClass}">· ${sub.uptime_pct.toFixed(1)}% uptime</span>
                  </div>
                  <p class="sub-desc">${escapeHtml(sub.description)}</p>
                </div>
              </div>
              <div class="sub-right">
                <span class="sub-summary">${escapeHtml(sub.summary)}</span>
                ${latChip}
              </div>
            </div>
            <div class="timeline-bars">${barsHtml}</div>
            <div class="timeline-axis">
              <span>${firstBar ? formatShortClock(firstBar.timestamp_ms) : "60m ago"}</span>
              <span>Today · Now</span>
            </div>
          </article>
        `;
      })
      .join("");
  }

  function renderDetails(system, auth, extension) {
    const geminiRows = [
      ["Session state", auth.signed_in ? "Signed in (full /draw & chat)" : auth.credentials_configured ? "Signed out / refresh needed" : "Unconfigured"],
      ["Active build (bl)", auth.bl_param || "Default build"],
      ["Last auth probe", auth.last_probe_at_ms ? `${formatClock(auth.last_probe_at_ms)} (${formatMs(auth.last_probe_latency_ms)})` : "Pending"],
      ["Keepalive schedule", system.keepalive_enabled ? `Every ${system.keepalive_interval_minutes} min` : "Disabled"],
      ["Keepalive cycles", `${auth.keepalive_runs} run · ${auth.keepalive_failures} failures`],
      ["Last keepalive latency", formatMs(auth.last_keepalive_latency_ms)],
    ];
    $("geminiKvList").innerHTML = geminiRows
      .map(([k, v]) => `<div class="kv-row"><dt>${escapeHtml(k)}</dt><dd>${escapeHtml(v)}</dd></div>`)
      .join("");

    const bridgeRows = [
      ["Bridge state", extension.connected ? "Connected" : "Standby (ready)"],
      ["Extension client", extension.connected ? `${extension.browser || "Chromium"} v${extension.extension_version || "1.0.0"}` : "None connected yet"],
      ["Auto-sync", extension.auto_sync ? "Enabled" : "Manual"],
      ["API key guard", system.api_key_required ? "Enforced (Bearer / X-API-Key)" : "Open (local dev)"],
      ["Server .env sync", system.allow_env_sync ? "ALLOW_ENV_SYNC=true" : "Disabled (memory-only)"],
      ["Max upload size", `${system.max_upload_mb} MB`],
    ];
    $("bridgeKvList").innerHTML = bridgeRows
      .map(([k, v]) => `<div class="kv-row"><dt>${escapeHtml(k)}</dt><dd>${escapeHtml(v)}</dd></div>`)
      .join("");
  }

  function renderEndpoints(endpoints) {
    const tbody = $("endpointsBody");
    if (!endpoints || endpoints.length === 0) {
      tbody.innerHTML = '<tr><td colspan="8" class="empty-cell">No requests recorded yet.</td></tr>';
      return;
    }
    tbody.innerHTML = endpoints
      .map(
        (ep) => `
          <tr>
            <td><span class="method-tag ${escapeHtml(ep.method)}">${escapeHtml(ep.method)}</span></td>
            <td><code>${escapeHtml(ep.path)}</code></td>
            <td class="num">${ep.hits.toLocaleString()}</td>
            <td class="num">${ep.ok_count.toLocaleString()}</td>
            <td class="num">${ep.err_count.toLocaleString()}</td>
            <td class="num">${formatMs(ep.avg_latency_ms)}</td>
            <td class="num">${ep.last_status}</td>
            <td class="num">${formatClock(ep.last_seen_ms)}</td>
          </tr>
        `,
      )
      .join("");
  }

  function renderEvents(events) {
    const container = $("eventsList");
    const filtered =
      selectedEventCat === "all"
        ? events
        : events.filter((ev) => ev.category === selectedEventCat);
    if (!filtered || filtered.length === 0) {
      container.innerHTML = '<div class="empty-cell">No matching events yet.</div>';
      return;
    }
    container.innerHTML = filtered
      .slice(0, 60)
      .map(
        (ev) => `
          <div class="event-row">
            <span class="event-time">${formatClock(ev.timestamp_ms)}</span>
            <span class="event-cat ${escapeHtml(ev.level)}">${escapeHtml(ev.category)}</span>
            <span class="event-msg" title="${escapeHtml(ev.message)}">${escapeHtml(ev.message)}</span>
            <span class="event-lat">${ev.latency_ms !== null && ev.latency_ms !== undefined ? formatMs(ev.latency_ms) : ""}</span>
          </div>
        `,
      )
      .join("");
  }

  function renderRouteCatalog() {
    const list = $("routeCatalog");
    list.innerHTML = ROUTE_CATALOG.map(
      (r, idx) => `
        <button type="button" class="route-item ${idx === selectedRouteIdx ? "active" : ""}" data-idx="${idx}">
          <div class="route-top">
            <span class="method-tag ${r.method}">${r.method}</span>
            <span class="route-path">${escapeHtml(r.path)}</span>
          </div>
          <span class="route-desc">${escapeHtml(r.desc)}</span>
        </button>
      `,
    ).join("");

    const active = ROUTE_CATALOG[selectedRouteIdx];
    const methodEl = $("testerMethod");
    methodEl.textContent = active.method;
    methodEl.className = `method-tag ${active.method}`;
    $("testerPath").value = active.path;

    const bodyWrap = $("testerBodyWrap");
    if (active.body) {
      bodyWrap.classList.remove("hidden");
      $("testerBody").value = JSON.stringify(active.body, null, 2);
    } else {
      bodyWrap.classList.add("hidden");
      $("testerBody").value = "";
    }
  }

  async function fetchTelemetry(isPoll = true) {
    try {
      const url = isPoll ? "/telemetry?poll=1" : "/telemetry";
      const res = await fetch(url, { cache: "no-store" });
      const json = await res.json();
      if (json?.ok && json.data) {
        renderSnapshot(json.data);
      }
    } catch {
      $("overallLabel").textContent = "Server Unreachable";
      $("statusBanner").className = "status-banner degraded";
      $("overallPill").className = "status-pill degraded";
    }
  }

  async function triggerLiveProbe() {
    const btn = $("refreshProbeBtn");
    btn.disabled = true;
    btn.textContent = "Probing...";
    try {
      const res = await fetch("/telemetry/probe", { method: "POST" });
      const json = await res.json();
      if (json?.ok && json.data) {
        renderSnapshot(json.data);
      }
    } finally {
      btn.disabled = false;
      btn.textContent = "Refresh Probe";
    }
  }

  async function sendTesterRequest() {
    const route = ROUTE_CATALOG[selectedRouteIdx];
    const path = $("testerPath").value.trim() || route.path;
    const apiKey = $("testerApiKey").value.trim();
    if (apiKey) {
      window.sessionStorage.setItem("rustyNimjiConsoleKey", apiKey);
    } else {
      window.sessionStorage.removeItem("rustyNimjiConsoleKey");
    }

    const headers = {};
    if (apiKey) headers.Authorization = `Bearer ${apiKey}`;

    const opts = { method: route.method, headers };
    if (route.body) {
      headers["Content-Type"] = "application/json";
      opts.body = $("testerBody").value;
    }

    const btn = $("testerSendBtn");
    const out = $("testerOutput");
    const meta = $("testerMeta");
    btn.disabled = true;
    meta.textContent = "Sending...";
    out.textContent = "";

    const t0 = performance.now();
    try {
      const res = await fetch(path, opts);
      const ctype = res.headers.get("content-type") || "";
      if (route.stream && ctype.includes("text/event-stream") && res.body) {
        meta.textContent = `HTTP ${res.status} · streaming...`;
        const reader = res.body.getReader();
        const decoder = new TextDecoder();
        let raw = "";
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          raw += decoder.decode(value, { stream: true });
          out.textContent = raw;
          out.scrollTop = out.scrollHeight;
        }
        const elapsed = performance.now() - t0;
        meta.textContent = `HTTP ${res.status} · SSE complete in ${formatMs(elapsed)}`;
      } else {
        const text = await res.text();
        const elapsed = performance.now() - t0;
        meta.textContent = `HTTP ${res.status} · ${formatMs(elapsed)}`;
        try {
          out.textContent = JSON.stringify(JSON.parse(text), null, 2);
        } catch {
          out.textContent = text;
        }
      }
      void fetchTelemetry(true);
    } catch (err) {
      meta.textContent = "Request failed";
      out.textContent = err instanceof Error ? err.message : String(err);
    } finally {
      btn.disabled = false;
    }
  }

  async function runHealthProbeView() {
    const btn = $("runHealthProbeBtn");
    const grid = $("probeResultsGrid");
    const raw = $("probeRawJson");
    btn.disabled = true;
    btn.textContent = "Running...";

    const apiKey = $("testerApiKey").value.trim();
    const authHeaders = apiKey ? { Authorization: `Bearer ${apiKey}` } : {};

    async function timed(label, url, init = {}) {
      const t0 = performance.now();
      try {
        const res = await fetch(url, init);
        const json = await res.json().catch(() => null);
        return {
          label,
          url,
          ok: res.ok,
          status: res.status,
          ms: performance.now() - t0,
          body: json,
        };
      } catch (err) {
        return {
          label,
          url,
          ok: false,
          status: 0,
          ms: performance.now() - t0,
          body: { error: String(err) },
        };
      }
    }

    const results = await Promise.all([
      timed("Gateway Health", "/health"),
      timed("Active Upstream Probe", "/telemetry/probe", { method: "POST" }),
      timed("Extension Bridge", "/api/v1/extension/status?probe=false", { headers: authHeaders }),
    ]);

    grid.innerHTML = results
      .map(
        (r) => `
          <div class="probe-tile">
            <strong>${escapeHtml(r.label)}</strong>
            <span>${escapeHtml(r.url)}</span>
            <span class="kpi-state ${r.ok ? "ok" : "err"}">HTTP ${r.status} · ${formatMs(r.ms)}</span>
          </div>
        `,
      )
      .join("");

    raw.textContent = JSON.stringify(results, null, 2);
    if (results[1]?.body?.ok && results[1].body.data) {
      renderSnapshot(results[1].body.data);
    }
    btn.disabled = false;
    btn.textContent = "Run Live Probe";
  }

  function setupEvents() {
    // Top view switcher
    document.querySelectorAll(".nav-tab").forEach((btn) => {
      btn.addEventListener("click", () => {
        const target = btn.dataset.view;
        document.querySelectorAll(".nav-tab").forEach((b) => {
          const active = b === btn;
          b.classList.toggle("active", active);
          b.setAttribute("aria-selected", String(active));
        });
        ["overview", "probe", "telemetry"].forEach((v) => {
          $(`view-${v}`).classList.toggle("hidden", v !== target);
        });
        if (target === "probe") void runHealthProbeView();
      });
    });

    // Time window segmented buttons
    $("windowSegmented").addEventListener("click", (e) => {
      const btn = e.target.closest(".seg-btn");
      if (!btn) return;
      selectedWindow = btn.dataset.window || "1H";
      $("windowSegmented")
        .querySelectorAll(".seg-btn")
        .forEach((b) => b.classList.toggle("active", b === btn));
      $("rangeCaption").textContent = WINDOW_CAPTIONS[selectedWindow] || WINDOW_CAPTIONS["1H"];
    });

    // Event category filter
    $("eventFilterSegmented").addEventListener("click", (e) => {
      const btn = e.target.closest(".seg-btn");
      if (!btn) return;
      selectedEventCat = btn.dataset.cat || "all";
      $("eventFilterSegmented")
        .querySelectorAll(".seg-btn")
        .forEach((b) => b.classList.toggle("active", b === btn));
      if (latestSnapshot) renderEvents(latestSnapshot.events);
    });

    // Section nav active highlight
    document.querySelectorAll(".sec-link").forEach((link) => {
      link.addEventListener("click", () => {
        document.querySelectorAll(".sec-link").forEach((l) => l.classList.remove("active"));
        link.classList.add("active");
      });
    });

    // Route catalog selection
    $("routeCatalog").addEventListener("click", (e) => {
      const item = e.target.closest(".route-item");
      if (!item) return;
      selectedRouteIdx = Number(item.dataset.idx) || 0;
      renderRouteCatalog();
    });

    // Buttons
    $("refreshProbeBtn").addEventListener("click", () => void triggerLiveProbe());
    $("testerSendBtn").addEventListener("click", () => void sendTesterRequest());
    $("runHealthProbeBtn").addEventListener("click", () => void runHealthProbeView());

    $("refreshAuthBtn").addEventListener("click", async () => {
      const btn = $("refreshAuthBtn");
      btn.disabled = true;
      btn.textContent = "Refreshing...";
      try {
        const apiKey = $("testerApiKey").value.trim();
        const headers = apiKey ? { Authorization: `Bearer ${apiKey}` } : {};
        await fetch("/api/v1/auth/refresh", { method: "POST", headers });
        await fetchTelemetry(true);
      } finally {
        btn.disabled = false;
        btn.textContent = "Rotate & Refresh Auth";
      }
    });

    $("copyTelemetryBtn").addEventListener("click", async () => {
      const txt = $("rawTelemetryJson").textContent || "";
      try {
        await navigator.clipboard.writeText(txt);
        $("copyTelemetryBtn").textContent = "Copied";
        setTimeout(() => {
          $("copyTelemetryBtn").textContent = "Copy JSON";
        }, 1400);
      } catch {
        /* ignore */
      }
    });

    $("downloadTelemetryBtn").addEventListener("click", () => {
      const txt = $("rawTelemetryJson").textContent || "{}";
      const blob = new Blob([txt], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `rusty-nimji-telemetry-${Date.now()}.json`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
    });

    // Timeline bar hover tooltip
    const tooltip = $("barTooltip");
    $("subsystemsList").addEventListener("mousemove", (e) => {
      const bar = e.target.closest(".t-bar");
      if (!bar) {
        tooltip.classList.add("hidden");
        return;
      }
      const ts = Number(bar.dataset.ts);
      const st = bar.dataset.status;
      const checks = Number(bar.dataset.checks);
      const errs = Number(bar.dataset.errors);
      const lat = Number(bar.dataset.lat);
      const label =
        st === "empty"
          ? "No samples recorded"
          : `${st.toUpperCase()} · ${checks} checks · ${errs} errors · ${formatMs(lat)}`;
      tooltip.innerHTML = `<strong>${escapeHtml(bar.dataset.sub)}</strong><br/>${formatShortClock(ts)}: ${escapeHtml(label)}`;
      tooltip.classList.remove("hidden");
      const tw = tooltip.offsetWidth || 240;
      const th = tooltip.offsetHeight || 48;
      const x =
        e.clientX + 14 + tw > window.innerWidth - 12
          ? Math.max(12, e.clientX - tw - 14)
          : e.clientX + 14;
      const y =
        e.clientY + 14 + th > window.innerHeight - 12
          ? Math.max(12, e.clientY - th - 14)
          : e.clientY + 14;
      tooltip.style.left = `${x}px`;
      tooltip.style.top = `${y}px`;
    });

    $("subsystemsList").addEventListener("mouseleave", () => {
      tooltip.classList.add("hidden");
    });
  }

  function init() {
    const savedKey = window.sessionStorage.getItem("rustyNimjiConsoleKey");
    if (savedKey) $("testerApiKey").value = savedKey;

    renderRouteCatalog();
    setupEvents();
    void fetchTelemetry(false);

    // Smooth 1s uptime counter tick between 5s telemetry polls
    window.setInterval(() => {
      if (bootEpochMs) {
        const elapsed = (Date.now() - bootEpochMs) / 1000;
        $("kpiUptime").textContent = formatDuration(elapsed);
      }
    }, 1000);

    window.setInterval(() => {
      void fetchTelemetry(true);
    }, POLL_INTERVAL_MS);
  }

  init();
})();
