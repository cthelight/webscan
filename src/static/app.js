/* WebScan dashboard — vanilla JS, no dependencies. Polls the API every 1.5s. */

const $ = (sel) => document.querySelector(sel);

let configLoaded = false;
let refreshing = false;

// ---------------------------------------------------------------- rendering

function fmtTime(iso) {
  if (!iso) return "—";
  try {
    return new Date(iso).toLocaleTimeString();
  } catch {
    return iso;
  }
}

function duration(startIso, endIso) {
  if (!startIso) return "—";
  const end = endIso ? new Date(endIso) : new Date();
  const secs = Math.max(0, Math.round((end - new Date(startIso)) / 1000));
  if (!Number.isFinite(secs)) return "—";
  if (secs < 60) return `${secs}s`;
  return `${Math.floor(secs / 60)}m ${secs % 60}s`;
}

function renderStatus(s) {
  // Header
  $("#mock-badge").hidden = !s.mock;
  const dot = $("#scanner-dot");
  dot.className = "dot " + (s.device_busy ? "dot-busy" : s.scanner_online ? "dot-on" : "dot-off");
  $("#scanner-label").textContent = s.device_busy
    ? "scanning…"
    : s.scanner_online
      ? "online"
      : "no scanner";

  // Scanner card
  $("#card-device").textContent = s.device || "not detected";
  $("#card-device-sub").textContent = s.mock
    ? "virtual scanner"
    : s.device_busy
      ? "busy"
      : "ready";

  // Button card
  const btn = s.button || {};
  let buttonVal = "—";
  if (!btn.enabled) buttonVal = "disabled";
  else if (!btn.watcher_active) buttonVal = "watcher off";
  else if (btn.last_pressed === true) buttonVal = "pressed!";
  else buttonVal = "watching";
  $("#card-button").textContent = buttonVal;
  $("#card-button-sub").textContent = btn.enabled
    ? `sensor “${btn.option}” · last press ${fmtTime(btn.last_press_at)}`
    : "enable in settings";

  // Feeder card
  const loaded = s.sensors ? s.sensors["page-loaded"] : undefined;
  $("#card-paper").textContent =
    loaded === "yes" ? "paper loaded" : loaded === "no" ? "empty" : "unknown";
  $("#card-paper-sub").textContent = s.sensors
    ? `updated ${fmtTime(s.sensors_updated_at)}`
    : "";

  // Jobs card
  const j = s.jobs || {};
  $("#card-jobs").textContent = String((j.done || 0) + (j.empty || 0) + (j.failed || 0));
  const parts = [];
  if (j.queued) parts.push(`${j.queued} queued`);
  if (j.scanning) parts.push(`${j.scanning} running`);
  if (j.failed) parts.push(`${j.failed} failed`);
  $("#card-jobs-sub").textContent = parts.length ? parts.join(" · ") : "all settled";

  // Sensors grid
  const sensorsEl = $("#sensors");
  if (s.sensors && Object.keys(s.sensors).length) {
    sensorsEl.innerHTML = "";
    for (const [name, value] of Object.entries(s.sensors).sort()) {
      const cls = value === "yes" ? "yes" : value === "no" ? "no" : "";
      const span = document.createElement("span");
      span.className = "sensor " + cls;
      span.innerHTML = `${escapeHtml(name)} <b>${escapeHtml(value)}</b>`;
      sensorsEl.appendChild(span);
    }
  } else {
    sensorsEl.innerHTML = '<span class="muted">no sensor data</span>';
  }

  $("#output-dir").textContent = s.output_dir || "—";

  // Show simulate button only in mock mode
  $("#btn-simulate").hidden = !s.mock;
}

function renderJobs(data) {
  const body = $("#jobs-body");
  const jobs = data.jobs || [];
  if (!jobs.length) {
    body.innerHTML =
      '<tr><td colspan="8" class="muted">No jobs yet. Load the feeder and press the scanner button — or use “Scan now”.</td></tr>';
    return;
  }
  body.innerHTML = "";
  for (const job of jobs) {
    const tr = document.createElement("tr");

    const triggerLabel =
      job.trigger === "button" ? "button" : job.trigger === "simulated" ? "simulated" : "manual";

    // Defensive: status is a server enum, but never interpolate anything
    // into innerHTML unescaped — sanitize the class, escape the text.
    const statusCls = String(job.status ?? "").replace(/[^a-z-]/gi, "");

    const dl =
      job.status === "done" && job.pdf_filename
        ? `<a class="dl" href="/api/jobs/${job.id}/pdf">⬇ ${escapeHtml(job.pdf_filename)}</a>`
        : "—";

    tr.innerHTML = `
      <td>${job.id}</td>
      <td>${triggerLabel}</td>
      <td><span class="status status-${statusCls}">${escapeHtml(job.status)}</span></td>
      <td>${job.page_count || 0}</td>
      <td>${duration(job.started_at, job.finished_at)}</td>
      <td>${escapeHtml(fmtTime(job.created_at))}</td>
      <td class="note" title="${escapeAttr(job.note || "")}">${escapeHtml(job.note || "")}</td>
      <td>
        ${dl}
        <button class="btn btn-sm btn-danger" data-del="${job.id}" title="delete job and PDF">✕</button>
      </td>`;
    body.appendChild(tr);
  }

  body.querySelectorAll("button[data-del]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const id = btn.dataset.del;
      if (!confirm(`Delete job ${id} and its PDF?`)) return;
      try {
        await apiFetch(`/api/jobs/${id}`, { method: "DELETE" });
        refresh();
      } catch (e) {
        alert("Delete failed: " + e.message);
      }
    });
  });
}

function escapeHtml(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
  }[c]));
}
function escapeAttr(s) { return escapeHtml(s); }

// ---------------------------------------------------------------- api

async function apiFetch(url, opts) {
  const res = await fetch(url, opts);
  if (!res.ok) {
    let msg = `${res.status} ${res.statusText}`;
    try {
      const body = await res.json();
      if (body.error) msg = body.error;
    } catch {}
    throw new Error(msg);
  }
  return res.json();
}

async function refresh() {
  // Skip overlapping polls (a slow response must not render after a newer
  // one) and don't waste requests while the tab is hidden — visibilitychange
  // triggers a refresh when it comes back.
  if (refreshing || document.hidden) return;
  refreshing = true;
  try {
    const [status, jobs] = await Promise.all([
      apiFetch("/api/status"),
      apiFetch("/api/jobs?limit=30"),
    ]);
    renderStatus(status);
    renderJobs(jobs);
    // Only mark the settings as loaded once they actually loaded, so a
    // transient failure doesn't leave the form empty forever.
    if (!configLoaded && (await loadSettings())) {
      configLoaded = true;
    }
  } catch (e) {
    $("#scanner-label").textContent = "server unreachable";
    $("#scanner-dot").className = "dot dot-off";
  } finally {
    refreshing = false;
  }
}

document.addEventListener("visibilitychange", () => {
  if (!document.hidden) refresh();
});

// ---------------------------------------------------------------- settings

async function loadSettings() {
  let cfg;
  try {
    cfg = await apiFetch("/api/config");
  } catch (e) {
    console.warn("could not load config", e);
    return false;
  }
  const form = $("#settings-form");
  for (const el of form.elements) {
    if (!el.name) continue;
    const [section, key] = el.name.split(".");
    const value = cfg[section]?.[key];
    if (value === undefined) continue;
    if (el.type === "checkbox") {
      el.checked = !!value;
    } else if (el.tagName === "SELECT" && value !== "" && el.value !== String(value)) {
      // The config holds a value this select doesn't know (e.g. a
      // backend-specific scan mode). Setting .value to a non-matching
      // string would silently blank the field per HTML spec — and the
      // next "Save settings" would then wipe the config. Surface the
      // current value as an extra option instead.
      const opt = document.createElement("option");
      opt.value = String(value);
      opt.textContent = `${value} (current)`;
      el.appendChild(opt);
      el.value = String(value);
    } else {
      el.value = value;
    }
  }
  return true;
}

async function saveSettings(ev) {
  ev.preventDefault();
  const form = $("#settings-form");
  const patch = {};
  for (const el of form.elements) {
    if (!el.name) continue;
    const [section, key] = el.name.split(".");
    patch[section] = patch[section] || {};
    let value;
    if (el.type === "checkbox") value = el.checked;
    else if (el.type === "number") value = el.value === "" ? null : Number(el.value);
    else value = el.value;
    if (value !== null) patch[section][key] = value;
  }
  const msg = $("#settings-msg");
  try {
    await apiFetch("/api/config", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    });
    msg.textContent = "saved ✓";
    msg.style.color = "var(--ok)";
  } catch (e) {
    msg.textContent = "save failed: " + e.message;
    msg.style.color = "var(--err)";
  }
  setTimeout(() => { msg.textContent = ""; }, 3000);
}

// ---------------------------------------------------------------- actions

async function scanNow() {
  const msg = $("#action-msg");
  try {
    const r = await apiFetch("/api/scan", { method: "POST" });
    msg.textContent = `job ${r.job_id} queued`;
  } catch (e) {
    msg.textContent = "scan failed: " + e.message;
  }
  setTimeout(() => { msg.textContent = ""; }, 4000);
  refresh();
}

async function simulateButton() {
  const msg = $("#action-msg");
  try {
    await apiFetch("/api/simulate-button", { method: "POST" });
    msg.textContent = "button press simulated — watcher will pick it up";
  } catch (e) {
    msg.textContent = "simulate failed: " + e.message;
  }
  setTimeout(() => { msg.textContent = ""; }, 4000);
}

// ---------------------------------------------------------------- wiring

$("#btn-scan").addEventListener("click", scanNow);
$("#btn-simulate").addEventListener("click", simulateButton);
$("#settings-form").addEventListener("submit", saveSettings);

// Settings collapse — keyboard accessible (role/tabindex/aria in the HTML).
const settingsToggle = $("#settings-toggle");
function toggleSettings() {
  const body = $("#settings-body");
  body.hidden = !body.hidden;
  settingsToggle.classList.toggle("open", !body.hidden);
  settingsToggle.setAttribute("aria-expanded", String(!body.hidden));
}
settingsToggle.addEventListener("click", toggleSettings);
settingsToggle.addEventListener("keydown", (e) => {
  if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    toggleSettings();
  }
});

refresh();
setInterval(refresh, 1500);
