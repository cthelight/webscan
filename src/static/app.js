/* WebScan dashboard — vanilla JS, no dependencies. Polls the API every 1.5s. */

const $ = (sel) => document.querySelector(sel);

let configLoaded = false;
let refreshing = false;
let lastConfig = null; // snapshot of the saved config, for the sensor chips

/* Sensors that describe the physical device state (vs. its configured settings). */
const HW_SENSORS = ["scan", "page-loaded", "cover-open", "power-save"];

/* Device-reported options that WebScan overrides on every scan with the
   saved config value — the chips show the effective value next to them. */
const OVERRIDDEN = {
  resolution: ["scan", "resolution"],
  mode: ["scan", "mode"],
  source: ["scan", "source"],
};

// ---------------------------------------------------------------- helpers

function escapeHtml(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
  }[c]));
}
function escapeAttr(s) { return escapeHtml(s); }

function fmtTime(iso) {
  if (!iso) return "—";
  try {
    return new Date(iso).toLocaleTimeString();
  } catch {
    return iso;
  }
}

function absTime(iso) {
  const d = new Date(iso);
  return isNaN(d.getTime()) ? String(iso) : d.toLocaleString();
}

function relTime(iso) {
  if (!iso) return "—";
  const d = new Date(iso);
  if (isNaN(d.getTime())) return String(iso);
  const secs = (Date.now() - d.getTime()) / 1000;
  if (secs < 45) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86400) return `${Math.floor(secs / 3600)}h ago`;
  return d.toLocaleDateString();
}

function duration(startIso, endIso) {
  if (!startIso) return "—";
  const end = endIso ? new Date(endIso) : new Date();
  const secs = Math.max(0, Math.round((end - new Date(startIso)) / 1000));
  if (!Number.isFinite(secs)) return "—";
  if (secs < 60) return `${secs}s`;
  return `${Math.floor(secs / 60)}m ${secs % 60}s`;
}

// ---------------------------------------------------------------- rendering

function renderStatus(s) {
  // Header pill
  $("#mock-badge").hidden = !s.mock;
  const busy = !!s.device_busy;
  const online = !!s.scanner_online;
  $("#scanner-dot").className = "dot " + (busy ? "dot-busy" : online ? "dot-on" : "dot-off");
  $("#scanner-label").textContent = busy
    ? "scanning…"
    : online
      ? "scanner online"
      : s.mock
        ? "virtual scanner"
        : "no scanner";

  // Scanner card — say what the state *means*, not just the state.
  $("#card-device").textContent = s.device || "not detected";
  $("#card-device-sub").textContent = busy
    ? "scan in progress — button watching paused"
    : online
      ? "ready — press the button on the scanner"
      : s.mock
        ? "virtual scanner"
        : "offline — reconnecting automatically";

  // Button card
  const btn = s.button || {};
  let buttonVal;
  if (!btn.enabled) buttonVal = "disabled";
  else if (!btn.watcher_active) buttonVal = "watcher off";
  else if (!online && !s.mock) buttonVal = "waiting…";
  else if (btn.last_pressed === true) buttonVal = "pressed!";
  else buttonVal = "watching";
  $("#card-button").textContent = buttonVal;
  $("#card-button-sub").textContent = btn.enabled
    ? `sensor “${btn.option}” · last press ${fmtTime(btn.last_press_at)}`
    : "enable it in ⚙ Settings";

  // Feeder card
  const sensors = s.sensors || {};
  const loaded = sensors["page-loaded"];
  const coverOpen = sensors["cover-open"] === "yes";
  $("#card-paper").textContent =
    loaded === "yes" ? "paper loaded" : loaded === "no" ? "empty" : "unknown";
  const paperSub = $("#card-paper-sub");
  paperSub.textContent = coverOpen
    ? "⚠ cover is open — close it before scanning"
    : `updated ${fmtTime(s.sensors_updated_at)}`;
  paperSub.classList.toggle("sub-err", coverOpen);

  // Jobs card (the sub-line is finalized in renderJobs, which has the list)
  const j = s.jobs || {};
  $("#card-jobs").textContent = String((j.done || 0) + (j.empty || 0) + (j.failed || 0));

  renderSensors(s);
  updateBanner(s);

  const od = $("#output-dir-display");
  if (od) od.textContent = s.output_dir || "—";

  // Show simulate button only in mock mode
  $("#btn-simulate").hidden = !s.mock;
}

function renderSensors(s) {
  const hw = $("#sensors-hw");
  const dev = $("#sensors-dev");
  hw.innerHTML = "";
  dev.innerHTML = "";
  const entries = Object.entries(s.sensors || {}).sort();
  for (const [name, value] of entries) {
    let cls = value === "yes" ? "yes" : value === "no" ? "no" : "";
    // An open cover is an alarm, not a neutral "yes".
    if (name === "cover-open" && value === "yes") cls = "err";
    const span = document.createElement("span");
    const override = OVERRIDDEN[name] && lastConfig?.[OVERRIDDEN[name][0]]?.[OVERRIDDEN[name][1]];
    if (override !== undefined && override !== null && String(override) !== String(value)) {
      // WebScan will scan with the configured value, not the device default:
      // show the device value struck through and the effective one in accent.
      cls += " over";
      span.title = `WebScan scans with “${override}” from ⚙ Settings, not the “${value}” the device reports.`;
      span.innerHTML =
        `${escapeHtml(name)} <s>${escapeHtml(value)}</s> <span class="use">→ ${escapeHtml(override)}</span>`;
    } else {
      span.innerHTML = `${escapeHtml(name)} <b>${escapeHtml(value)}</b>`;
    }
    span.className = "sensor " + cls;
    (HW_SENSORS.includes(name) ? hw : dev).appendChild(span);
  }
  if (!hw.children.length) hw.innerHTML = '<span class="muted">none reported</span>';
  if (!dev.children.length) dev.innerHTML = '<span class="muted">none reported</span>';
  $("#sensors-updated").textContent = fmtTime(s.sensors_updated_at);
}

function updateBanner(s) {
  const b = $("#banner");
  const counts = s.jobs || {};
  let cls = "";
  let html = "";
  if (!s.mock && !s.scanner_online) {
    cls = "banner-warn";
    html = "⚠️ <span><b>No scanner detected.</b> Check the USB cable — WebScan keeps looking and reconnects automatically, no restart needed.</span>";
  } else if ((s.sensors || {})["cover-open"] === "yes") {
    cls = "banner-err";
    html = "⚠️ <span><b>The scanner cover is open.</b> Close it before scanning.</span>";
  } else if (s.device_busy || (counts.scanning || 0) > 0) {
    cls = "banner-info";
    html = "⏳ <span><b>Scanning in progress…</b> the PDF will appear in the job list when it's ready.</span>";
  }
  if (!cls) {
    b.hidden = true;
    return;
  }
  b.hidden = false;
  b.className = "banner " + cls;
  b.innerHTML = html; // static strings only — nothing from the server is interpolated
}

function renderJobs(data) {
  const body = $("#jobs-body");
  const jobs = data.jobs || [];
  const c = data.counts || {};

  // Jobs card sub-line: live activity, settled breakdown, and the last result.
  const parts = [];
  if (c.queued) parts.push(`${c.queued} queued`);
  if (c.scanning) parts.push(`${c.scanning} running`);
  if (c.done) parts.push(`${c.done} done`);
  if (c.empty) parts.push(`${c.empty} empty`);
  if (c.failed) parts.push(`${c.failed} failed`);
  const lastDone = jobs.find((j) => j.status === "done");
  if (lastDone) {
    parts.push(`last: ${lastDone.page_count}p ${relTime(lastDone.finished_at || lastDone.created_at)}`);
  }
  $("#card-jobs-sub").textContent = parts.join(" · ") || "no jobs yet";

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
      <td title="${escapeAttr(absTime(job.created_at))}">${escapeHtml(relTime(job.created_at))}</td>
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

/* Reflect the device's own resolution limits — parsed from its `scanimage
   -A` output by the server — in the form: bounds, step and an honest hint.
   Falls back to generic bounds when the scanner is offline or reports no
   numeric range. */
function applyResolutionConstraints(data) {
  const input = document.querySelector('input[name="scan.resolution"]');
  if (!input) return;
  const hint = input.closest("label")?.querySelector(".hint");
  const c = data?.constraints?.resolution;
  const hasRange = c && c.min != null && c.max != null;
  input.min = String(hasRange ? c.min : 50);
  input.max = String(hasRange ? c.max : 1200);
  input.step = String(hasRange && c.step != null ? c.step : 1);
  if (!hint) return;
  if (!hasRange) {
    hint.textContent =
      "Any whole number your scanner accepts — typically 75–600. 300 is ideal for documents; 600 for small print. Higher means bigger PDFs.";
    return;
  }
  const unit = c.unit ? " " + c.unit : "";
  const stepNote = c.step != null && c.step !== 1 ? ` (in steps of ${c.step})` : "";
  hint.textContent =
    `Your scanner accepts ${c.min}–${c.max}${unit}${stepNote}. 300 is ideal for documents; higher means bigger PDFs.`;
}

/* Set a form field from a config value, preserving values a <select>
   doesn't know about (setting .value to a non-matching string would
   silently blank the field per HTML spec, and the next save would then
   wipe the config). */
function setField(el, value) {
  if (el.type === "checkbox") {
    el.checked = !!value;
    return;
  }
  const s = value === null || value === undefined ? "" : String(value);
  if (el.tagName === "SELECT") {
    const has = Array.from(el.options).some((o) => o.value === s);
    if (!has) {
      if (s === "") return; // no empty option and nothing to set: leave alone
      const opt = document.createElement("option");
      opt.value = s;
      opt.textContent = `${s} (current)`;
      el.appendChild(opt);
    }
  }
  el.value = s;
}

/* Options WebScan already passes explicitly — the picker skips them in
   favour of the dedicated form fields. */
const FORM_COVERED = ["resolution", "mode", "source", "page-width", "page-height"];

let deviceOpts = null; // { options, constraints, read_only } for the arg picker

/* Fill the extra-args picker with every option the scanner reports that the
   form doesn't already cover and the backend doesn't mark read-only
   (`[hardware]` sensors like page-loaded are not settable). */
async function populateOptionPicker() {
  const sel = $("#picker-option");
  const val = $("#picker-value");
  const add = $("#picker-add");
  try {
    deviceOpts = await apiFetch("/api/scanners/options");
  } catch (e) {
    deviceOpts = null;
    sel.innerHTML = "";
    const off = document.createElement("option");
    off.value = "";
    off.textContent = "Scanner offline — options unavailable";
    sel.appendChild(off);
    val.disabled = true;
    add.disabled = true;
    return;
  }
  const ro = new Set(deviceOpts.read_only || []);
  const names = Object.keys(deviceOpts.options || {})
    .filter((n) => !ro.has(n) && !FORM_COVERED.includes(n))
    .sort();
  sel.innerHTML = "";
  const ph = document.createElement("option");
  ph.value = "";
  ph.textContent = names.length
    ? `Pick a device option (${names.length} available)…`
    : "No extra options reported";
  sel.appendChild(ph);
  for (const n of names) {
    const o = document.createElement("option");
    o.value = n;
    const cur = (deviceOpts.options || {})[n];
    o.textContent = cur !== undefined ? `${n} = ${cur}` : n;
    sel.appendChild(o);
  }
  val.disabled = false;
  add.disabled = false;
  onPickerOptionChange();
}

/* Show the picked option's current value; use a number input with the
   device's own min/max/step when it reports a numeric range. */
function onPickerOptionChange() {
  const sel = $("#picker-option");
  const val = $("#picker-value");
  const name = sel.value;
  if (!name || !deviceOpts) {
    return;
  }
  const c = (deviceOpts.constraints || {})[name];
  if (c && c.min != null && c.max != null) {
    val.type = "number";
    val.min = String(c.min);
    val.max = String(c.max);
    val.step = String(c.step != null ? c.step : 1);
  } else {
    val.type = "text";
    val.min = "";
    val.max = "";
    val.step = "";
  }
  const cur = (deviceOpts.options || {})[name];
  val.value = cur !== undefined ? String(cur) : "";
  val.placeholder = cur !== undefined ? `current: ${cur}` : "value";
}

/* Append (or, for the same option, replace) `--name=value` in the
   extra-args field. Nothing is applied until the form is saved. */
function addPickedArg() {
  const name = $("#picker-option").value;
  if (!name) return;
  const val = $("#picker-value");
  const value = val.value.trim();
  if (value === "") {
    flashSettingsMsg("enter a value first", true);
    return;
  }
  const field = document.querySelector('input[name="scan.extra_args"]');
  if (!field) return;
  const parts = field.value
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .filter((p) => !p.startsWith(`--${name}=`)); // one entry per option
  parts.push(`--${name}=${value}`);
  field.value = parts.join(", ");
  setFormDirty(true); // programmatic value set fires no input event
  flashSettingsMsg(`added --${name}=${value} — Save to apply`, false);
}

function flashSettingsMsg(text, isErr) {
  const msg = $("#settings-msg");
  msg.textContent = text;
  msg.className = "msg " + (isErr ? "msg-err" : "msg-ok");
  clearTimeout(flashSettingsMsg._t);
  flashSettingsMsg._t = setTimeout(() => {
    msg.textContent = "";
    msg.className = "msg";
  }, 4000);
}

async function loadSettings() {
  let cfg, scanners, optInfo;
  try {
    [cfg, scanners, optInfo] = await Promise.all([
      apiFetch("/api/config"),
      apiFetch("/api/scanners"),
      // Best effort: fails while no scanner is attached; the form then
      // keeps its generic bounds and hint.
      apiFetch("/api/scanners/options").catch(() => null),
    ]);
  } catch (e) {
    console.warn("could not load settings", e);
    return false;
  }
  lastConfig = cfg;
  applyResolutionConstraints(optInfo);

  // Populate the device picker: auto-detect + every device the system sees.
  const sel = $("#device-select");
  sel.innerHTML = "";
  const auto = document.createElement("option");
  auto.value = "";
  auto.textContent = "Auto-detect (first scanner)";
  sel.appendChild(auto);
  for (const d of scanners.devices || []) {
    const o = document.createElement("option");
    o.value = d.id;
    o.textContent = `${d.description}`;
    o.title = d.id;
    sel.appendChild(o);
  }

  const form = $("#settings-form");
  for (const el of form.elements) {
    if (!el.name) continue;
    const [section, key] = el.name.split(".");
    let value = cfg[section]?.[key];
    if (value === undefined) continue;
    if (el.dataset.csv !== undefined && Array.isArray(value)) {
      value = value.join(", ");
    }
    setField(el, value);
  }
  return true;
}

async function saveSettings(ev) {
  ev.preventDefault();
  const form = $("#settings-form");
  const patch = {};
  const OMIT = Symbol("omit");
  for (const el of form.elements) {
    if (!el.name || el.disabled) continue;
    const [section, key] = el.name.split(".");
    patch[section] = patch[section] || {};
    let value;
    if (el.type === "checkbox") {
      value = el.checked;
    } else if (el.type === "number") {
      if (el.value.trim() === "") {
        // Optional numeric fields (max pages, page size) clear to null;
        // required ones are simply not sent when blank.
        value = el.dataset.optional !== undefined ? null : OMIT;
      } else {
        value = Number(el.value);
      }
    } else if (el.dataset.csv !== undefined) {
      value = el.value.split(",").map((s) => s.trim()).filter(Boolean);
    } else {
      value = el.value;
    }
    if (value !== OMIT) patch[section][key] = value;
  }
  const msg = $("#settings-msg");
  try {
    await apiFetch("/api/config", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    });
    msg.textContent = "saved ✓ applies to the next scan";
    msg.className = "msg msg-ok";
    loadSettings(); // refresh the snapshot so sensor chips show new effective values
    refreshEnvExport(); // …and keep the export box in sync with what was just saved
  } catch (e) {
    msg.textContent = "save failed: " + e.message;
    msg.className = "msg msg-err";
  }
  setTimeout(() => {
    msg.textContent = "";
    msg.className = "msg";
  }, 4000);
}

/* Fill the export box with the current saved settings rendered as
   WEBSCAN_* env lines (the server diffs them against the built-in
   defaults). Refreshed when the modal opens and after every save. */
async function refreshEnvExport() {
  const ta = $("#env-export");
  if (!ta) return;
  try {
    const d = await apiFetch("/api/config/env");
    ta.value = d.script;
    setFormDirty(false); // the box now mirrors the saved state again
  } catch (e) {
    ta.value = "# could not load export: " + e.message;
  }
}

/* The export box always reflects *saved* settings. Once the user edits the
   form it goes stale — flag that visibly, because a silently outdated box
   reads as "the export doesn't include my changes". Cleared by a successful
   refresh (modal open / after save). */
function setFormDirty(dirty) {
  const note = $("#env-stale");
  if (note) note.hidden = !dirty;
}

/* Copy the export block. navigator.clipboard needs a secure context and the
   LAN-served UI usually isn't one, so fall back to select + execCommand. */
async function copyEnvExport() {
  const ta = $("#env-export");
  const text = ta.value || "";
  if (!text || text.startsWith("#")) {
    flashSettingsMsg("nothing to copy — every setting is at its default", true);
    return;
  }
  let ok = false;
  if (navigator.clipboard && navigator.clipboard.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch {}
  }
  if (!ok) {
    ta.focus();
    ta.select();
    ta.setSelectionRange(0, text.length);
    try {
      ok = document.execCommand("copy");
    } catch {}
  }
  flashSettingsMsg(
    ok ? "copied ✓ — paste into your compose file or --env-file"
       : "copy failed — select the text and copy manually",
    !ok
  );
}

// ---------------------------------------------------------------- actions

/* "Reset to defaults": fill the form with the server's startup baseline —
   built-in defaults plus whatever the operator set via --set /
   WEBSCAN_DEFAULTS / WEBSCAN_*. Nothing is applied until Save, like every
   other edit in this modal; Cancel/Close discards. */
async function resetToDefaults() {
  let d;
  try {
    d = await apiFetch("/api/config/defaults");
  } catch (e) {
    flashSettingsMsg("could not load defaults: " + e.message, true);
    return;
  }
  const form = $("#settings-form");
  for (const el of form.elements) {
    // Startup-only fields (disabled) keep showing the values the running
    // server actually uses — they can't be changed from here anyway.
    if (!el.name || el.disabled) continue;
    const [section, key] = el.name.split(".");
    let value = d.config?.[section]?.[key];
    if (value === undefined) continue;
    if (el.dataset.csv !== undefined && Array.isArray(value)) {
      value = value.join(", ");
    }
    setField(el, value);
  }
  const note = d.overridden?.length
    ? ` (set by operator: ${d.overridden.join(", ")})`
    : "";
  setFormDirty(true); // the filled form differs from the saved state until Save
  flashSettingsMsg(`defaults loaded${note} — press Save to apply`, false);
}

async function scanNow() {
  const msg = $("#action-msg");
  try {
    const r = await apiFetch("/api/scan", { method: "POST" });
    msg.textContent = `job ${r.job_id} queued`;
    msg.className = "msg msg-ok";
  } catch (e) {
    msg.textContent = `scan failed: ${e.message}`;
    msg.className = "msg msg-err";
  }
  setTimeout(() => {
    msg.textContent = "";
    msg.className = "msg";
  }, 4000);
  refresh();
}

async function simulateButton() {
  const msg = $("#action-msg");
  try {
    await apiFetch("/api/simulate-button", { method: "POST" });
    msg.textContent = "button press simulated — watcher will pick it up";
    msg.className = "msg msg-ok";
  } catch (e) {
    msg.textContent = `simulate failed: ${e.message}`;
    msg.className = "msg msg-err";
  }
  setTimeout(() => {
    msg.textContent = "";
    msg.className = "msg";
  }, 4000);
}

// ---------------------------------------------------------------- wiring

$("#btn-scan").addEventListener("click", scanNow);
$("#btn-simulate").addEventListener("click", simulateButton);
$("#btn-reset-defaults").addEventListener("click", resetToDefaults);
$("#btn-copy-env").addEventListener("click", copyEnvExport);
$("#settings-form").addEventListener("submit", saveSettings);
// Any user edit (typing, picking, checkbox) makes the env-var export box
// stale until the next save — flag it. Programmatic fills (loadSettings,
// resetToDefaults, the picker) don't fire these events; those paths call
// setFormDirty explicitly.
for (const evt of ["input", "change"]) {
  $("#settings-form").addEventListener(evt, () => setFormDirty(true));
}

// ---------------------------------------------------------------- settings modal

const overlay = $("#settings-overlay");
let settingsOpener = null; // element to return focus to when the modal closes

function openSettings(opener) {
  settingsOpener = opener || document.activeElement;
  overlay.hidden = false;
  document.body.classList.add("modal-open");
  $("#btn-settings-close").focus();
  populateOptionPicker(); // refresh the extra-args picker from the live device
  loadSettings(); // form shows the *saved* state; edits from a previous open are discarded (close = cancel)
  refreshEnvExport(); // …and the env-var export box
}

function closeSettings() {
  overlay.hidden = true;
  document.body.classList.remove("modal-open");
  if (settingsOpener && typeof settingsOpener.focus === "function") settingsOpener.focus();
  settingsOpener = null;
}

// Both the header button and the how-it-works link open the modal.
document.querySelectorAll(".open-settings").forEach((b) =>
  b.addEventListener("click", () => openSettings(b)));
$("#btn-settings-close").addEventListener("click", closeSettings);

// Extra-args picker wiring.
$("#picker-option").addEventListener("change", onPickerOptionChange);
$("#picker-add").addEventListener("click", addPickedArg);
// Enter inside the picker must not submit the settings form; in the value
// field it means "add".
for (const el of [$("#picker-option"), $("#picker-value")]) {
  el.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (el.id === "picker-value") addPickedArg();
    }
  });
}

// Backdrop click closes — but only when the press *starts* on the backdrop,
// so a text selection dragged out of the modal doesn't dismiss it.
overlay.addEventListener("mousedown", (e) => {
  if (e.target === overlay) closeSettings();
});

document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && !overlay.hidden) closeSettings();
});

// Keep Tab cycling inside the dialog while it is open.
overlay.addEventListener("keydown", (e) => {
  if (e.key !== "Tab" || overlay.hidden) return;
  const items = Array.from(
    overlay.querySelectorAll(
      'button, input, select, textarea, [tabindex]:not([tabindex="-1"])')
  ).filter((el) => !el.disabled);
  if (!items.length) return;
  const first = items[0];
  const last = items[items.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
});

refresh();
setInterval(refresh, 1500);
