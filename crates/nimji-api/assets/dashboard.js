/* Rusty Nimji System Status Console — lightweight vanilla client */
(() => {
  "use strict";

  const POLL_INTERVAL_MS = 5000;
  let bootEpochMs = null;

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
    return `Booted ${d.toLocaleDateString([], { month: "short", day: "numeric" })}, ${formatShortClock(ms)}`;
  }

  function formatMs(val) {
    if (val === null || val === undefined || Number.isNaN(val)) return "—";
    if (val < 10) return `${Number(val).toFixed(1)} ms`;
    return `${Math.round(val)} ms`;
  }

  function buildFocusedServices(data) {
    const byId = Object.fromEntries((data.subsystems || []).map((s) => [s.id, s]));
    const { system, auth, storage, extension } = data;

    const gateway = byId.gateway;
    const gemini = byId.gemini_auth;
    const stream = byId.stream_engine;
    const bridge = byId.extension_bridge;
    const media = byId.media_pipeline;

    const rows = [];

    if (gateway) {
      rows.push({
        name: "HTTP Gateway",
        status: gateway.status,
        uptime_pct: gateway.uptime_pct,
        summary: `${data.traffic.total_requests.toLocaleString()} handled · ${data.traffic.requests_per_min}/min`,
        latency_ms: gateway.latency_ms,
        timeline: gateway.timeline,
      });
    }

    if (gemini) {
      const kaNote = system.keepalive_enabled
        ? `keepalive ${auth.keepalive_runs} run`
        : "keepalive off";
      const summary = auth.signed_in
        ? `Signed in · ${kaNote}`
        : auth.credentials_configured
          ? "Session expired · refresh cookies"
          : "Waiting for credentials";
      rows.push({
        name: "Gemini Web Session",
        status: gemini.status,
        uptime_pct: gemini.uptime_pct,
        summary,
        latency_ms: gemini.latency_ms,
        timeline: gemini.timeline,
      });
    }

    if (stream) {
      rows.push({
        name: "StreamGenerate & SSE",
        status: stream.status,
        uptime_pct: stream.uptime_pct,
        summary: stream.summary,
        latency_ms: stream.latency_ms,
        timeline: stream.timeline,
      });
    }

    if (bridge) {
      const envNote = system.allow_env_sync ? ".env sync on" : "memory sync";
      const summary = extension.connected
        ? `${extension.browser || "Browser"} v${extension.extension_version || "1.0.0"} · ${envNote}`
        : `Ready · ${envNote}`;
      rows.push({
        name: "Extension Auth Bridge",
        status: bridge.status,
        uptime_pct: bridge.uptime_pct,
        summary,
        latency_ms: bridge.latency_ms,
        timeline: bridge.timeline,
      });
    }

    if (media) {
      rows.push({
        name: "Sessions & Media",
        status: media.status,
        uptime_pct: media.uptime_pct,
        summary: `${storage.active_sessions} sessions · ${storage.total_images} images (${storage.total_image_mb.toFixed(2)} MB)`,
        latency_ms: media.latency_ms,
        timeline: media.timeline,
      });
    }

    return rows;
  }

  function renderSnapshot(data) {
    const { system, traffic, memory, storage, endpoints, events } = data;
    bootEpochMs = system.boot_time_ms;

    const brandTitle =
      system.service === "rusty-nimji" ? "Rusty Nimji" : system.service;
    $("brandName").textContent = brandTitle;
    $("envLabel").textContent = `${system.environment || "LOCAL"} Status`;
    $("footerVersion").textContent = `${brandTitle} v${system.version} · Rust Edition ${system.rust_edition}`;

    // Hero
    $("statusHero").className = `status-hero ${system.overall_status}`;
    $("statusIndicator").className = `status-indicator ${system.overall_status}`;
    $("overallLabel").textContent = system.overall_label;
    $("runtimeMeta").textContent = [
      `v${system.version}`,
      `Rust ${system.rust_edition}`,
      `${system.os} ${system.arch} (${system.cpu_cores} cores)`,
      `PID ${system.pid}`,
      system.bind_addr,
      system.api_key_required ? "API Key On" : "Open Local",
    ].join(" · ");
    $("lastUpdated").textContent = `Updated ${formatClock(data.generated_at_ms)}`;

    // 4 Metrics
    $("kpiUptime").textContent = formatDuration(system.uptime_secs);
    $("kpiBootTime").textContent = formatBootDate(system.boot_time_ms);

    $("kpiRequests").textContent = traffic.total_requests.toLocaleString();
    $("kpiTrafficSub").textContent =
      `${traffic.success_rate_pct.toFixed(1)}% ok · ${traffic.requests_per_min}/min · ${traffic.status_4xx + traffic.status_5xx} err`;

    $("kpiLatency").textContent = formatMs(traffic.avg_latency_ms);
    $("kpiLatencySub").textContent =
      `P50 ${formatMs(traffic.p50_latency_ms)} · P95 ${formatMs(traffic.p95_latency_ms)}`;

    $("kpiMemory").textContent = `${memory.rss_mb.toFixed(1)} MB RSS`;
    const pct = Math.min(100, Math.max(4, (memory.rss_mb / 128) * 100));
    $("kpiMemBar").style.width = `${pct.toFixed(1)}%`;
    $("kpiMemSub").textContent =
      `${storage.active_sessions} sessions · ${storage.total_images} images`;

    // Services
    renderServices(buildFocusedServices(data));

    // Active Endpoints
    renderEndpoints(endpoints);

    // Recent Activity
    renderEvents(events);
  }

  function renderServices(services) {
    const host = $("servicesList");
    host.innerHTML = services
      .map((svc) => {
        const uptimeClass = svc.uptime_pct >= 99 ? "" : "warn";
        const firstBar = svc.timeline[0];
        const barsHtml = svc.timeline
          .map(
            (bar) =>
              `<div class="t-bar ${bar.status}" data-sub="${escapeHtml(svc.name)}" data-ts="${bar.timestamp_ms}" data-status="${bar.status}" data-checks="${bar.checks}" data-errors="${bar.errors}" data-lat="${bar.avg_latency_ms}"></div>`,
          )
          .join("");
        const lat =
          svc.latency_ms !== null && svc.latency_ms !== undefined
            ? `<span class="service-latency">${formatMs(svc.latency_ms)}</span>`
            : "";

        return `
          <div class="service-row">
            <div class="service-top">
              <div class="service-left">
                <span class="svc-dot ${svc.status}" aria-hidden="true"></span>
                <span class="service-name">${escapeHtml(svc.name)}</span>
                <span class="service-uptime ${uptimeClass}">${svc.uptime_pct.toFixed(1)}%</span>
              </div>
              <div class="service-right">
                <span class="service-summary">${escapeHtml(svc.summary)}</span>
                ${lat}
              </div>
            </div>
            <div class="timeline-bars">${barsHtml}</div>
            <div class="timeline-axis">
              <span>${firstBar ? formatShortClock(firstBar.timestamp_ms) : "60m ago"}</span>
              <span>Now</span>
            </div>
          </div>
        `;
      })
      .join("");
  }

  function renderEndpoints(endpoints) {
    const tbody = $("endpointsBody");
    $("endpointSummary").textContent =
      endpoints && endpoints.length > 0 ? `${endpoints.length} routes hit` : "Since boot";

    if (!endpoints || endpoints.length === 0) {
      tbody.innerHTML =
        '<tr><td colspan="4" class="empty-row">No API requests recorded yet.</td></tr>';
      return;
    }

    tbody.innerHTML = endpoints
      .slice(0, 10)
      .map((ep) => {
        const stClass =
          ep.last_status >= 500
            ? "status-err"
            : ep.last_status >= 400
              ? "status-warn"
              : "status-ok";
        return `
          <tr>
            <td>
              <span class="endpoint-cell">
                <span class="method-code ${escapeHtml(ep.method)}">${escapeHtml(ep.method)}</span>
                <span>${escapeHtml(ep.path)}</span>
              </span>
            </td>
            <td class="num">${ep.hits.toLocaleString()}</td>
            <td class="num">${formatMs(ep.avg_latency_ms)}</td>
            <td class="num ${stClass}">${ep.last_status}</td>
          </tr>
        `;
      })
      .join("");
  }

  function renderEvents(events) {
    const container = $("eventsList");
    if (!events || events.length === 0) {
      container.innerHTML = '<div class="empty-row">Waiting for server events...</div>';
      return;
    }

    container.innerHTML = events
      .slice(0, 12)
      .map(
        (ev) => `
          <div class="activity-row">
            <span class="act-dot ${escapeHtml(ev.level)}" aria-hidden="true"></span>
            <span class="act-time">${formatClock(ev.timestamp_ms)}</span>
            <span class="act-msg" title="${escapeHtml(ev.message)}">${escapeHtml(ev.message)}</span>
            <span class="act-lat">${ev.latency_ms !== null && ev.latency_ms !== undefined ? formatMs(ev.latency_ms) : ""}</span>
          </div>
        `,
      )
      .join("");
  }

  async function fetchTelemetry(isPoll = true) {
    try {
      const res = await fetch(isPoll ? "/telemetry?poll=1" : "/telemetry", {
        cache: "no-store",
      });
      const json = await res.json();
      if (json?.ok && json.data) {
        renderSnapshot(json.data);
      }
    } catch {
      $("statusHero").className = "status-hero degraded";
      $("statusIndicator").className = "status-indicator degraded";
      $("overallLabel").textContent = "Server Unreachable";
    }
  }

  async function triggerProbe() {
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

  function setupInteractions() {
    $("refreshProbeBtn").addEventListener("click", () => void triggerProbe());

    const tooltip = $("barTooltip");
    $("servicesList").addEventListener("mousemove", (e) => {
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
      const detail =
        st === "empty"
          ? "No samples recorded"
          : `${st.toUpperCase()} · ${checks} checks · ${errs} err · ${formatMs(lat)}`;
      tooltip.innerHTML = `<strong>${escapeHtml(bar.dataset.sub)}</strong><br/>${formatShortClock(ts)}: ${escapeHtml(detail)}`;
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

    $("servicesList").addEventListener("mouseleave", () => {
      tooltip.classList.add("hidden");
    });
  }

  function init() {
    setupInteractions();
    void fetchTelemetry(false);

    window.setInterval(() => {
      if (bootEpochMs) {
        $("kpiUptime").textContent = formatDuration((Date.now() - bootEpochMs) / 1000);
      }
    }, 1000);

    window.setInterval(() => {
      void fetchTelemetry(true);
    }, POLL_INTERVAL_MS);
  }

  init();
})();
