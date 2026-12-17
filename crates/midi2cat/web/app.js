// SPDX-License-Identifier: GPL-3.0-or-later
// Midi2CAT web UI: no build step, no dependencies.
"use strict";

const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

const app = {
  state: new Map(),
  status: {},
  profile: null,
  ws: null,
  learning: null,
  paused: false,
};

// ---------------------------------------------------------------- tabs
$$("#tabs button").forEach((b) =>
  b.addEventListener("click", () => showTab(b.dataset.tab))
);
function showTab(name) {
  $$("#tabs button").forEach((b) => b.classList.toggle("active", b.dataset.tab === name));
  $$(".tab").forEach((t) => t.classList.toggle("active", t.id === "tab-" + name));
  location.hash = name;
  if (name === "profile" && !$("#prof-text").value) loadProfileText();
  if (name === "profile") loadPorts();
  if (name === "state") renderState();
  if (name === "commands") renderCommands();
}

// ---------------------------------------------------------------- api
async function api(method, path, body, text = false) {
  const opt = { method, headers: {} };
  if (body !== undefined) {
    opt.body = text ? body : JSON.stringify(body);
    opt.headers["Content-Type"] = text ? "text/plain" : "application/json";
  }
  const r = await fetch(path, opt);
  const ct = r.headers.get("content-type") || "";
  const data = ct.includes("json") ? await r.json() : await r.text();
  return { ok: r.ok, status: r.status, data };
}

function setMsg(el, ok, text) {
  el.className = "msg " + (ok ? "ok" : "bad");
  el.textContent = text;
  if (ok) setTimeout(() => { if (el.textContent === text) el.textContent = ""; }, 5000);
}

// ---------------------------------------------------------------- websocket
function connect() {
  const ws = new WebSocket((location.protocol === "https:" ? "wss://" : "ws://") + location.host + "/api/ws");
  app.ws = ws;
  ws.onopen = () => setConn(true);
  ws.onclose = () => { setConn(false); setTimeout(connect, 1500); };
  ws.onmessage = (e) => {
    let ev;
    try { ev = JSON.parse(e.data); } catch { return; }
    onEvent(ev);
  };
}
function setConn(up) {
  const c = $("#conn");
  c.className = "pill " + (up ? "up" : "down");
  c.textContent = up ? "live" : "offline";
}

function onEvent(ev) {
  switch (ev.t) {
    case "hello":
      $("#version").textContent = "v" + ev.version;
      $("#profile-path").textContent = ev.path;
      app.state = new Map(Object.entries(ev.state || {}));
      app.status = ev.status || {};
      app.profile = ev.profile;
      $("#log-mini").innerHTML = "";
      (ev.logs || []).forEach((l) => miniLog(l, ""));
      renderStatus(); renderRadio(); renderMappings(); renderState(); updateKeyList(); fillEndpoints();
      break;
    case "state":
      app.state.set(ev.key, ev.value);
      monitorAdd("state", "", `${ev.key} = ${fmt(ev.value)}`);
      stateChanged(ev.key, ev.value);
      break;
    case "midi":
      if (ev.dir === "in") {
        monitorAdd("midi-in", ev.surface, ev.text);
        if (app.learning) learnMidi(ev);
        flashMapping(ev);
      } else {
        monitorAdd("midi-out", ev.surface, ev.text);
      }
      break;
    case "log":
      monitorAdd("log", "", ev.text);
      miniLog(ev.text);
      break;
    case "traffic":
      monitorAdd("traffic", "", ev.text);
      break;
    case "status":
      app.status[ev.name] = ev.status;
      renderStatus();
      break;
    case "profile":
      miniLog(ev.message);
      if (ev.ok) {
        refreshProfile();
        // Show the new file in the editor unless it has unsaved edits.
        if (profText.value && !profText.dataset.dirty) loadProfileText();
      }
      break;
    case "lagged":
      monitorAdd("log", "", `(${ev.skipped} events skipped)`);
      break;
  }
}

async function refreshProfile() {
  const r = await api("GET", "/api/profile");
  if (r.ok) { app.profile = r.data; renderMappings(); updateKeyList(); fillEndpoints(); renderRadio(); }
  const s = await api("GET", "/api/status");
  if (s.ok) { app.status = s.data; renderStatus(); }
}

// ---------------------------------------------------------------- overview
function renderStatus() {
  const ul = $("#status-list");
  const names = Object.keys(app.status).sort();
  if (!names.length) { ul.innerHTML = '<li class="muted">Nothing configured.</li>'; return; }
  ul.innerHTML = names.map((n) => {
    const s = app.status[n];
    return `<li><span class="dot ${s.up ? "up" : ""}"></span><span class="name">${esc(n)}</span>
      <span class="kind">${esc(s.kind)}</span><span class="detail" title="${esc(s.detail)}">${esc(s.detail)}</span></li>`;
  }).join("");
}

function fmtFreq(hz) {
  const n = Math.round(Number(hz));
  if (!isFinite(n)) return String(hz);
  const s = String(n).padStart(4, "0");
  return s.replace(/\B(?=(\d{3})+(?!\d))/g, ".");
}
const isOn = (v) => v === true || v === "ON" || v === 1;

let radioTimer = null;
function renderRadio() {
  // Throttle, not debounce: meters update constantly, and a debounce that
  // restarts on every event would hold back the frequency display.
  if (radioTimer) return;
  radioTimer = setTimeout(() => {
    radioTimer = null;
    const radios = Object.entries(app.profile?.endpoints || {})
      .filter(([, e]) => ["tci", "rigctld", "kenwood"].includes(e.kind))
      .map(([n]) => n);
    const el = $("#radio-summary");
    if (!radios.length) { el.innerHTML = '<p class="muted">No radio endpoints.</p>'; return; }
    el.innerHTML = radios.map((r) => {
      const g = (k) => app.state.get(`radio.${r}.${k}`);
      const rx = ["rx1", "rx2"].filter((x) => g(`${x}.vfo.a.freq`) !== undefined);
      const rows = rx.map((x) => {
        const tags = [];
        const mode = g(`${x}.mode`);
        if (mode !== undefined) tags.push(`<span class="tag">${esc(mode)}</span>`);
        for (const [k, label] of [["mute", "MUTE"], ["nr", "NR"], ["nb", "NB"], ["anf", "ANF"], ["rit", "RIT"], ["split", "SPLIT"]]) {
          if (isOn(g(`${x}.${k}`))) tags.push(`<span class="tag on">${label}</span>`);
        }
        return `<div class="rname">${esc(r)} · ${x.toUpperCase()}</div>
          <div class="freq">${fmtFreq(g(`${x}.vfo.a.freq`))}</div><div class="tags">${tags.join("")}</div>`;
      });
      const tx = [];
      if (isOn(g("tx.ptt")) || isOn(g("rx1.tx"))) tx.push('<span class="tag tx">TX</span>');
      if (isOn(g("tx.tune"))) tx.push('<span class="tag tx">TUNE</span>');
      const drive = g("tx.drive");
      if (drive !== undefined) tx.push(`<span class="tag">Drive ${Math.round(drive)} %</span>`);
      if (!rows.length) rows.push(`<div class="rname">${esc(r)}</div><div class="muted">waiting for values…</div>`);
      return `<div class="radio">${rows.join("")}<div class="tags">${tx.join("")}</div></div>`;
    }).join("");
  }, 60);
}

function miniLog(text, time = new Date().toLocaleTimeString()) {
  const el = $("#log-mini");
  const d = document.createElement("div");
  d.textContent = time ? `${time}  ${text}` : text;
  el.prepend(d);
  while (el.childNodes.length > 100) el.lastChild.remove();
}

// ---------------------------------------------------------------- monitor
const monEl = $("#monitor");
const monKinds = new Set($$("#tab-monitor input[data-kind]").filter((c) => c.checked).map((c) => c.dataset.kind));
$$("#tab-monitor input[data-kind]").forEach((c) =>
  c.addEventListener("change", () => {
    c.checked ? monKinds.add(c.dataset.kind) : monKinds.delete(c.dataset.kind);
  })
);
$("#mon-pause").onclick = (e) => { app.paused = !app.paused; e.target.textContent = app.paused ? "Resume" : "Pause"; };
$("#mon-clear").onclick = () => { monEl.innerHTML = ""; };
const monLabels = { "midi-in": "MIDI in", "midi-out": "MIDI out", state: "state", traffic: "protocol", log: "message" };

function monitorAdd(kind, source, text) {
  if (app.paused || !monKinds.has(kind)) return;
  const f = $("#mon-filter").value.trim().toLowerCase();
  if (f && !(`${source} ${text}`.toLowerCase().includes(f))) return;
  const stick = monEl.scrollTop + monEl.clientHeight >= monEl.scrollHeight - 20;
  const row = document.createElement("div");
  row.className = "row k-" + kind;
  const t = new Date();
  const ts = t.toLocaleTimeString([], { hour12: false }) + "." + String(t.getMilliseconds()).padStart(3, "0");
  row.innerHTML = `<span class="t">${ts}</span><span class="k">${monLabels[kind]}</span><span class="src">${esc(source)}</span><span>${esc(text)}</span>`;
  monEl.append(row);
  while (monEl.childNodes.length > 3000) monEl.firstChild.remove();
  if (stick) monEl.scrollTop = monEl.scrollHeight;
}

// ---------------------------------------------------------------- state
const fmt = (v) => (typeof v === "boolean" ? (v ? "ON" : "OFF") : typeof v === "number" ? String(Math.round(v * 1000) / 1000) : String(v));
$("#state-filter").addEventListener("input", renderState);

function renderState() {
  const f = $("#state-filter").value.trim().toLowerCase();
  const keys = [...app.state.keys()].filter((k) => !f || k.toLowerCase().includes(f)).sort();
  $("#state-body").innerHTML = keys.map((k) =>
    `<tr data-key="${esc(k)}"><td>${esc(k)}</td><td class="val">${esc(fmt(app.state.get(k)))}</td></tr>`
  ).join("") || '<tr><td colspan="2" class="muted">No values yet.</td></tr>';
}

let stateTimer = null;
function stateChanged(key, value) {
  if ($("#tab-state").classList.contains("active")) {
    const row = $(`#state-body tr[data-key="${CSS.escape(key)}"] td.val`);
    if (row && !row.querySelector("input")) row.textContent = fmt(value);
    else if (!row) { clearTimeout(stateTimer); stateTimer = setTimeout(renderState, 200); }
  }
  if (key.startsWith("radio.")) renderRadio();
  if (!keyListSet.has(key)) { keyListSet.add(key); clearTimeout(keyTimer); keyTimer = setTimeout(updateKeyList, 500); }
}

$("#state-body").addEventListener("click", (e) => {
  const td = e.target.closest("td.val");
  if (!td || td.querySelector("input")) return;
  const key = td.parentElement.dataset.key;
  const cur = app.state.get(key);
  const input = document.createElement("input");
  input.value = typeof cur === "boolean" ? (cur ? "true" : "false") : String(cur);
  td.textContent = "";
  td.append(input);
  input.focus();
  input.select();
  const done = async (save) => {
    if (save) {
      let v = input.value.trim();
      let val = v === "true" ? true : v === "false" ? false : v !== "" && !isNaN(Number(v)) ? Number(v) : v;
      await api("PUT", "/api/state/" + encodeURIComponent(key), val);
    }
    td.textContent = fmt(app.state.get(key));
  };
  input.addEventListener("keydown", (k) => {
    if (k.key === "Enter") done(true);
    if (k.key === "Escape") done(false);
  });
  input.addEventListener("blur", () => done(false));
});

// key suggestions for forms
const keyListSet = new Set();
let keyTimer = null;
function updateKeyList() {
  for (const k of app.state.keys()) keyListSet.add(k);
  for (const m of app.profile?.mappings || []) {
    const a = m.action, k = a?.set?.key || a?.step?.key || a?.toggle || a?.cycle?.key;
    if (k) keyListSet.add(k);
  }
  const keys = new Map([...keyListSet].map((k) => [k, keyInfo(k)?.desc || ""]));
  for (const [ep, e] of Object.entries(app.profile?.endpoints || {})) {
    for (const c of app.catalog?.keys || []) {
      if (c.key.includes("<") || !c.kinds.includes(e.kind)) continue;
      const k = `radio.${ep}.${c.key}`;
      if (!keys.has(k)) keys.set(k, c.desc);
    }
  }
  $("#key-list").innerHTML = [...keys].sort(([a], [b]) => a.localeCompare(b))
    .map(([k, d]) => `<option value="${esc(k)}" label="${esc(d)}">`).join("");
}

// ---------------------------------------------------------------- command reference
app.catalog = null;
fetch("/commands.json").then((r) => r.json()).then((c) => {
  app.catalog = c;
  updateKeyList();
  if ($("#tab-commands").classList.contains("active")) renderCommands();
}).catch(() => {});

/// Catalog entry for a state key such as radio.thetis.rx2.vfo.b.freq.
function keyInfo(full) {
  if (!app.catalog) return null;
  let k = full.replace(/^radio\.[^.]+\./, "");
  const find = (x) => app.catalog.keys.find((c) => c.key === x);
  if (k.startsWith("tci.")) return find("tci.<command>");
  if (k.startsWith("cat.")) return find("cat.<COMMAND>");
  return find(k) || find(k.replace(/^rx\d+\./, "rx1.")) ||
    find(k.replace(/^rx\d+\./, "rx1.").replace(/\.vfo\.[ab]\./, ".vfo.a."));
}

function endpointKind(ep) { return app.profile?.endpoints?.[ep]?.kind; }
/// CAT dialects whose commands an endpoint understands.
function catDialects(ep) {
  const d = app.profile?.endpoints?.[ep]?.dialect || "ts2000";
  return d === "zz" ? ["zz", "ts2000"] : [d];
}

/// Catalog entry for a raw command, by the endpoint's protocol.
function commandInfo(kind, text, ep) {
  if (!app.catalog || !text) return null;
  const t = text.trim();
  if (kind === "tci") {
    const name = t.split(/[:;]/)[0].toLowerCase();
    return app.catalog.tci.find((c) => c.cmd === name);
  }
  if (kind === "kenwood") {
    const up = t.toUpperCase();
    const code = up.startsWith("ZZ") ? up.slice(0, 4) : up.slice(0, 2);
    const ds = catDialects(ep);
    return app.catalog.cat.find((c) => c.cmd === code && ds.includes(c.dialect));
  }
  if (kind === "rigctld") {
    const head = t.replace(/^\+/, "").split(/\s/)[0];
    return app.catalog.rigctld.find((c) => c.cmd.split(" ")[0] === head);
  }
  return null;
}

function commandsFor(kind, ep) {
  if (!app.catalog) return [];
  if (kind === "tci") return app.catalog.tci.map((c) => [c.usage, c.desc]);
  if (kind === "kenwood") {
    const ds = catDialects(ep);
    return app.catalog.cat.filter((c) => ds.includes(c.dialect)).map((c) => [c.usage || c.read, c.desc]);
  }
  if (kind === "rigctld") return app.catalog.rigctld.map((c) => [c.cmd, c.desc]);
  return [];
}

let cmdListKind = null;
function updateHints() {
  const f = form.elements;
  const ki = f.key.value ? keyInfo(f.key.value) : null;
  $("#key-hint").innerHTML = ki ? `${esc(ki.desc)}${ki.values ? ` · <b>${esc(ki.values)}</b>` : ""}` :
    f.key.value ? "" : 'Start typing for suggestions, or see the <a href="#commands">Commands</a> tab.';
  const kind = endpointKind(f.endpoint.value);
  const listId = kind + ":" + catDialects(f.endpoint.value).join();
  if (listId !== cmdListKind) {
    cmdListKind = listId;
    $("#cmd-list").innerHTML = commandsFor(kind, f.endpoint.value)
      .map(([v, d]) => `<option value="${esc(v)}" label="${esc(d)}">`).join("");
  }
  const ci = commandInfo(kind, f.command.value, f.endpoint.value);
  const usage = ci ? (ci.usage || ci.cmd || "") : "";
  $("#cmd-hint").innerHTML = ci
    ? `${esc(ci.desc)}${usage ? ` · <code>${esc(usage)}</code>` : ""}${ci.values ? ` · <b>${esc(ci.values)}</b>` : ""}`
    : f.command.value ? "Unknown command for this endpoint (it is sent anyway)."
    : 'Start typing for suggestions, or see the <a href="#commands">Commands</a> tab.';
}

$("#cmd-filter").addEventListener("input", renderCommands);
$("#cmd-kind").addEventListener("change", renderCommands);
const CMD_INTRO = {
  keys: "Keys are what set, toggle, step and cycle actions change: radio.<endpoint>.<key>, e.g. radio.thetis.rx1.nr. Midi2CAT translates them for TCI, CAT or rigctld, and feedback can watch them.",
  tci: "Raw TCI commands for a \"Send a raw command\" action on a TCI endpoint. rx is the receiver (0 = RX1), channel the VFO (0 = A); switches are true/false.",
  cat: "Raw CAT commands for a \"Send a raw command\" action on a kenwood endpoint with dialect zz (Thetis) or ts2000. n = one digit; a command with no digits is a plain action. From the Thetis source.",
  yaesu: "Raw CAT commands for a \"Send a raw command\" action on a kenwood endpoint with dialect yaesu (FTX-1 and other new-CAT Yaesu radios). From the FTX-1 command list of Hamlib.",
  rigctld: "Raw Hamlib rigctld commands for a \"Send a raw command\" action on a rigctld endpoint.",
};
function renderCommands() {
  const kind = $("#cmd-kind").value;
  const q = $("#cmd-filter").value.trim().toLowerCase();
  $("#cmd-intro").textContent = CMD_INTRO[kind];
  if (!app.catalog) { $("#cmd-body").innerHTML = '<tr><td colspan="3" class="muted">Loading…</td></tr>'; return; }
  const rows = {
    keys: app.catalog.keys.map((c) => [c.key, c.desc, [c.values, c.kinds.join(", ")].filter(Boolean).join(" · ")]),
    tci: app.catalog.tci.map((c) => [c.usage, c.desc, ""]),
    yaesu: app.catalog.cat.filter((c) => c.dialect === "yaesu").map((c) => [c.usage || c.read, c.desc, [c.values, c.read && c.usage !== c.read ? `read: ${c.read}` : ""].filter(Boolean).join(" · ")]),
    cat: app.catalog.cat.filter((c) => c.dialect !== "yaesu").map((c) => [c.usage || c.read, c.desc, [c.values, c.read && c.usage !== c.read ? `read: ${c.read}` : "", c.dialect === "ts2000" ? "TS-2000" : ""].filter(Boolean).join(" · ")]),
    rigctld: app.catalog.rigctld.map((c) => [c.cmd, c.desc, c.read ? `read: ${c.read}` : ""]),
  }[kind].filter((r) => !q || r.join(" ").toLowerCase().includes(q));
  $("#cmd-body").innerHTML = rows.map(([c, d, v]) =>
    `<tr data-copy="${esc(c)}"><td>${esc(c)}</td><td>${esc(d)}</td><td class="vals">${esc(v)}</td></tr>`).join("")
    || '<tr><td colspan="3" class="muted">Nothing found.</td></tr>';
}
$("#cmd-body").addEventListener("click", (e) => {
  const tr = e.target.closest("tr[data-copy]");
  if (!tr) return;
  navigator.clipboard?.writeText(tr.dataset.copy).then(() => {
    tr.classList.add("flash"); setTimeout(() => tr.classList.remove("flash"), 400);
  }).catch(() => {});
});

// ---------------------------------------------------------------- mappings
$("#map-filter").addEventListener("input", renderMappings);

function inputLabel(i) {
  if (!i) return "";
  const what = i.note !== undefined && i.note !== null ? `note ${i.note}`
    : i.cc !== undefined && i.cc !== null ? `CC ${i.cc}`
    : i.pitch_bend ? "pitch bend"
    : i.program !== undefined && i.program !== null ? `program ${i.program}` : "?";
  return `${[].concat(i.surface).join(" + ")} · ${what}${i.channel ? ` · ch ${i.channel}` : ""}`;
}
function controlLabel(c) {
  if (!c) return "";
  if (c.kind === "button") return `button, ${c.mode || "momentary"}${c.on && c.on !== "press" ? `, on ${c.on}` : ""}`;
  if (c.kind === "absolute") {
    const curve = typeof c.curve === "string" ? c.curve : Object.keys(c.curve || { linear: 1 })[0];
    return `absolute, ${curve}${c.range ? ` ${c.range[0]}…${c.range[1]}` : ""}`;
  }
  if (c.kind === "relative") {
    const e = typeof c.encoding === "string" ? c.encoding : Object.keys(c.encoding)[0];
    return `relative, ${e}`;
  }
  return c.kind;
}
function actionLabel(a) {
  if (!a) return "";
  const [k, v] = Object.entries(a)[0] || [];
  switch (k) {
    case "set": return `set ${v.key}${v.value !== undefined && v.value !== null ? ` = ${v.value}` : ""}`;
    case "step": return `step ${v.key}`;
    case "toggle": return `toggle ${v}`;
    case "cycle": return `cycle ${v.key}: ${v.values.join(", ")}`;
    case "raw": return `raw → ${v.endpoint}: ${v.command}`;
    case "mqtt_publish": return `MQTT → ${v.endpoint}: ${v.topic}`;
    case "http_request": return `HTTP ${v.method} ${v.endpoint}${v.path}`;
    case "macro": return `macro (${v.length} actions)`;
    case "script": return "script";
    case "layer": return `layer → ${v.set}`;
    default: return k || "";
  }
}

function renderMappings() {
  const f = $("#map-filter").value.trim().toLowerCase();
  const maps = (app.profile?.mappings || []).map((m, i) => ({ m, i }));
  const rows = maps.filter(({ m }) => {
    if (!f) return true;
    return [m.name, inputLabel(m.input), actionLabel(m.action)].join(" ").toLowerCase().includes(f);
  }).map(({ m, i }) => {
    const btn = m.name && m.control?.kind === "button"
      ? `<button class="small trig" data-name="${esc(m.name)}" title="Press and hold to test">Press</button>` : "";
    const edit = m.name ? `<button class="small edit" data-name="${esc(m.name)}">Edit</button>` : "";
    const del = m.name ? `<button class="small danger del" data-name="${esc(m.name)}">Delete</button>` : "";
    return `<tr data-i="${i}"><td>${esc(m.name || "(unnamed)")}${m.when ? `<div class="muted small">when ${esc(m.when)}</div>` : ""}</td>
      <td class="code">${esc(inputLabel(m.input))}</td><td>${esc(controlLabel(m.control))}</td>
      <td class="code">${esc(actionLabel(m.action))}</td><td class="btns">${btn} ${edit} ${del}</td></tr>`;
  });
  $("#map-body").innerHTML = rows.join("") || '<tr><td colspan="5" class="muted">No mappings. Use “Learn new mapping” to add one.</td></tr>';
}

$("#map-body").addEventListener("pointerdown", (e) => {
  const b = e.target.closest("button.trig");
  if (!b) return;
  const name = encodeURIComponent(b.dataset.name);
  api("POST", `/api/mappings/${name}?pressed=true`);
  const up = () => { api("POST", `/api/mappings/${name}?pressed=false`); window.removeEventListener("pointerup", up); };
  window.addEventListener("pointerup", up);
});
$("#map-body").addEventListener("click", (e) => {
  const b = e.target.closest("button.edit");
  if (b) editMapping(b.dataset.name);
});
$("#map-body").addEventListener("click", async (e) => {
  const b = e.target.closest("button.del");
  if (!b) return;
  if (!confirm(`Delete the mapping “${b.dataset.name}” from the profile?`)) return;
  const r = await api("DELETE", "/api/mappings/" + encodeURIComponent(b.dataset.name));
  if (!r.ok) alert(r.data.message || r.data);
});

function matches(input, ev) {
  if (!input || ![].concat(input.surface).includes(ev.surface)) return false;
  const m = ev.msg;
  if (input.channel && input.channel !== m.channel) return false;
  if (input.note !== undefined && input.note !== null) return (m.kind === "note_on" || m.kind === "note_off") && m.note === input.note;
  if (input.cc !== undefined && input.cc !== null) return m.kind === "cc" && m.cc === input.cc;
  if (input.pitch_bend) return m.kind === "pitch_bend";
  return false;
}
function flashMapping(ev) {
  if (!$("#tab-mappings").classList.contains("active")) return;
  (app.profile?.mappings || []).forEach((m, i) => {
    if (!matches(m.input, ev)) return;
    const tr = $(`#map-body tr[data-i="${i}"]`);
    if (!tr) return;
    tr.classList.add("flash");
    clearTimeout(tr._t);
    tr._t = setTimeout(() => tr.classList.remove("flash"), 400);
  });
}

// ---------------------------------------------------------------- MIDI-learn
const form = $("#learn-form");
$("#learn-start").onclick = startLearn;
$("#learn-cancel").onclick = stopLearn;
$("#learn-close").onclick = stopLearn;
$("#learn-again").onclick = startLearn;

function startLearn(e) {
  const editing = e && e.target && e.target.id === "learn-again" ? app.learning?.editing : null;
  const keepForm = !!editing;
  $("#learn").classList.remove("hidden");
  $("#learn-wait").classList.remove("hidden");
  form.classList.add("hidden");
  $("#learn-msg").textContent = "";
  app.learning = { first: null, events: [], timer: null, editing, keepForm };
  setFormMode();
}

function setFormMode() {
  const editing = app.learning?.editing;
  $("#learn-form h2").textContent = editing ? `Edit mapping “${editing}”` : "New mapping";
  $("#learn-form button[type=submit]").textContent = editing ? "Save changes" : "Save mapping";
  $("#learn-again").textContent = editing ? "Learn another control" : "Learn again";
  $("#learn-fb").classList.toggle("hidden", !!editing);
}
function stopLearn() {
  if (app.learning?.timer) clearTimeout(app.learning.timer);
  app.learning = null;
  $("#learn").classList.add("hidden");
}

function controlId(ev) {
  const m = ev.msg;
  if (m.kind === "note_on" || m.kind === "note_off") return `${ev.surface}/n/${m.channel}/${m.note}`;
  if (m.kind === "cc") return `${ev.surface}/c/${m.channel}/${m.cc}`;
  if (m.kind === "pitch_bend") return `${ev.surface}/p/${m.channel}`;
  if (m.kind === "program") return `${ev.surface}/g/${m.channel}`;
  return null;
}

function learnMidi(ev) {
  const L = app.learning;
  const id = controlId(ev);
  if (!id) return;
  // While the form is open, ignore everything. Before: collect the first
  // control for a moment to see how it behaves.
  if (!form.classList.contains("hidden")) return;
  if (!L.first) {
    // Ignore touch notes of motor faders (Mackie: 104..112) as the first event
    // when a fader message follows right away.
    L.first = id;
    L.events = [];
  }
  if (id !== L.first) {
    // A fader touch note first, then the fader itself: prefer the fader.
    const firstIsNote = L.first.includes("/n/");
    if (firstIsNote && (ev.msg.kind === "pitch_bend" || ev.msg.kind === "cc") && L.events.length <= 2) {
      L.first = id;
      L.events = [];
    } else return;
  }
  L.events.push(ev);
  clearTimeout(L.timer);
  L.timer = setTimeout(learnDone, 700);
}

function guess(events) {
  const ev = events[0];
  const m = ev.msg;
  const input = { surface: ev.surface };
  let kind = "button", encoding = "sign_magnitude", up = 65, down = 1, desc = "";
  if (m.kind === "note_on" || m.kind === "note_off") {
    input.note = m.note;
    desc = `note <b>${m.note}</b> on channel ${m.channel}`;
  } else if (m.kind === "pitch_bend") {
    input.pitch_bend = true;
    input.channel = m.channel;
    kind = "absolute";
    desc = `pitch bend (fader) on channel <b>${m.channel}</b>`;
  } else if (m.kind === "program") {
    input.program = m.program;
    desc = `program change ${m.program}`;
  } else if (m.kind === "cc") {
    input.cc = m.cc;
    const vals = events.map((e) => e.msg.value);
    const set = [...new Set(vals)];
    desc = `CC <b>${m.cc}</b> on channel ${m.channel}, values ${set.slice(0, 8).join(", ")}${set.length > 8 ? " …" : ""}`;
    const v0 = vals[0];
    const nearEdges = vals.every((v) => v <= 15 || (v >= 57 && v <= 71) || v >= 113);
    if (set.every((v) => v === 0 || v === 127) || (set.length <= 2 && set.includes(0) && !nearEdges)) {
      kind = "button";
    } else if (nearEdges && set.length <= 8) {
      kind = "relative";
      if (v0 >= 1 && v0 <= 63) encoding = vals.some((v) => v > 100) ? "twos_complement" : "sign_magnitude";
      else if (set.length <= 2) { encoding = "inc_dec"; up = v0; down = set.find((v) => v !== v0) ?? (v0 === 65 ? 1 : 63); }
      else if (v0 >= 64 && v0 <= 71) encoding = "binary_offset";
      else encoding = "twos_complement";
    } else {
      kind = "absolute";
    }
  }
  return { input, kind, encoding, up, down, desc, channel: m.channel };
}

function learnDone() {
  const L = app.learning;
  if (!L || !L.events.length) return;
  const g = guess(L.events);
  L.guess = g;
  $("#learn-wait").classList.add("hidden");
  form.classList.remove("hidden");
  $("#learn-detected").innerHTML = `${esc(g.input.surface)}: ${g.desc}`;
  const f = form.elements;
  if (L.keepForm) {
    // Editing: only the control changes, the rest of the form stays.
    f.match_channel.checked = !!g.input.channel;
    updateForm();
    return;
  }
  form.reset();
  f.kind.value = g.kind;
  f.encoding.value = g.encoding;
  f.up.value = g.up;
  f.down.value = g.down;
  f.match_channel.checked = !!g.input.channel;
  f.action.value = g.kind === "button" ? "toggle" : g.kind === "relative" ? "step" : "set";
  if (g.kind === "absolute" && g.input.pitch_bend) f.curve.value = "log";
  const what = g.input.note !== undefined ? `note ${g.input.note}` : g.input.cc !== undefined ? `CC ${g.input.cc}` : g.input.pitch_bend ? `fader ${g.channel}` : "control";
  f.name.value = `${g.input.surface} ${what}`;
  fillEndpoints();
  updateForm();
  f.name.focus();
  f.name.select();
}

function fillEndpoints() {
  const sel = form.elements.endpoint;
  const cur = sel.value;
  sel.innerHTML = Object.keys(app.profile?.endpoints || {}).map((n) => `<option>${esc(n)}</option>`).join("");
  if (cur) sel.value = cur;
}

form.addEventListener("input", updateForm);
form.addEventListener("change", updateForm);

function updateForm() {
  const f = form.elements;
  const kind = f.kind.value, act = f.action.value;
  $$("[data-for]", form).forEach((el) => {
    const w = el.dataset.for;
    el.classList.toggle("hidden", w === "inc_dec" ? !(kind === "relative" && f.encoding.value === "inc_dec") : w !== kind);
  });
  $$("[data-act]", form).forEach((el) => el.classList.toggle("hidden", !el.dataset.act.split(" ").includes(act)));
  const g = app.learning?.guess;
  const led = kind === "button" && (act === "toggle" || act === "set") && g && (g.input.note !== undefined || g.input.cc !== undefined);
  const fader = kind === "absolute" && act === "set" && g?.input.pitch_bend;
  $("[data-fb=led]", form).classList.toggle("hidden", !led);
  $("[data-fb=fader]", form).classList.toggle("hidden", !fader);
  $("[data-fb=none]", form).classList.toggle("hidden", led || fader);
  updateHints();
  const built = buildMapping();
  $("#learn-preview").textContent = built.error ? built.error : toYaml(built.mapping) + (built.feedback ? "\nfeedback:\n" + toYaml(built.feedback) : "");
}

function num(v) { return v === "" || v === undefined ? undefined : Number(v); }

function buildMapping() {
  const f = form.elements, g = app.learning?.guess;
  if (!g) return { error: "" };
  const input = { ...g.input };
  if (f.match_channel.checked) input.channel = g.channel; else delete input.channel;
  if (input.pitch_bend && !f.match_channel.checked) input.channel = g.channel; // faders are told apart by channel
  let control;
  if (f.kind.value === "button") control = { kind: "button", mode: f.mode.value };
  else if (f.kind.value === "absolute") {
    control = { kind: "absolute" };
    if (f.curve.value === "log") control.curve = { log: { range_db: 60 } };
    const lo = num(f.range_min.value), hi = num(f.range_max.value);
    if (lo !== undefined || hi !== undefined) control.range = [lo ?? 0, hi ?? 1];
  } else {
    const e = f.encoding.value;
    control = { kind: "relative", encoding: e === "inc_dec" ? { inc_dec: { up: Number(f.up.value), down: Number(f.down.value) } }
      : e === "absolute_delta" ? { absolute_delta: { wrap: true } } : e };
  }
  const key = f.key.value.trim();
  const act = f.action.value;
  const needKey = ["set", "toggle", "step", "cycle"].includes(act);
  if (needKey && !key) return { error: "Enter the key to control, e.g. radio.thetis.rx1.vfo.a.freq" };
  let action;
  switch (act) {
    case "set": action = { set: { key } }; if (f.value.value.trim()) action.set.value = f.value.value.trim(); break;
    case "toggle": action = { toggle: key }; break;
    case "step": {
      action = { step: { key, base: num(f.step.value) ?? 1 } };
      if (num(f.min.value) !== undefined) action.step.min = num(f.min.value);
      if (num(f.max.value) !== undefined) action.step.max = num(f.max.value);
      if (f.accel.checked) action.step.acceleration = {};
      break;
    }
    case "cycle": action = { cycle: { key, values: f.values.value.split(",").map((s) => s.trim()).filter(Boolean) } }; break;
    case "raw": action = { raw: { endpoint: f.endpoint.value, command: f.command.value } }; break;
    case "mqtt_publish": action = { mqtt_publish: { endpoint: f.endpoint.value, topic: f.topic.value, payload: f.payload.value } };
      if (f.retain.checked) action.mqtt_publish.retain = true; break;
    case "http_request": action = { http_request: { endpoint: f.endpoint.value, method: f.method.value, path: f.path.value } };
      if (f.body.value) action.http_request.body = f.body.value; break;
    case "layer": action = { layer: { set: f.layer.value } }; break;
  }
  const mapping = { name: f.name.value.trim(), input, control, action };
  let feedback = null;
  if (app.learning?.editing) {
    if (app.learning.when) mapping.when = app.learning.when;
    return { mapping, feedback };
  }
  const fbLed = !$("[data-fb=led]", form).classList.contains("hidden") && f.fb_led.checked;
  const fbFader = !$("[data-fb=fader]", form).classList.contains("hidden") && f.fb_fader.checked;
  if (fbLed) {
    const led = g.input.note !== undefined ? { note: g.input.note } : { cc: g.input.cc };
    // A button that sets one value (e.g. NR level 2) lights only while the
    // key has that value.
    const v = act === "set" ? f.value.value.trim() : "";
    if (v && !v.startsWith("{")) led.on_when = `${key} == ${v}`;
    feedback = { key, output: { surface: g.input.surface, led } };
    if (input.channel) feedback.output.channel = input.channel;
  } else if (fbFader) {
    const fader = {};
    if (control.curve) fader.curve = control.curve;
    if (control.range) fader.range = control.range;
    feedback = { key, output: { surface: g.input.surface, channel: g.channel, fader } };
  }
  return { mapping, feedback };
}

// Small YAML-ish preview (the server writes the real thing).
function flow(v) {
  if (Array.isArray(v)) return `[${v.map(flow).join(", ")}]`;
  if (v && typeof v === "object" && !Object.keys(v).length) return "{}";
  if (v && typeof v === "object") return `{ ${Object.entries(v).map(([k, x]) => `${k}: ${flow(x)}`).join(", ")} }`;
  if (typeof v === "string") return /^[A-Za-z_][\w .\/-]*$/.test(v) && !/^(true|false|yes|no|on|off|null)$/i.test(v) ? v : JSON.stringify(v);
  return String(v);
}
function toYaml(o) {
  return Object.entries(o).map(([k, v], i) => `${i ? "    " : "  - "}${k}: ${flow(v)}`).join("\n");
}

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const built = buildMapping();
  const msg = $("#learn-msg");
  if (built.error) { setMsg(msg, false, built.error); return; }
  if (!built.mapping.name) { setMsg(msg, false, "Give the mapping a name."); return; }
  const editing = app.learning?.editing;
  if ((app.profile?.mappings || []).some((m) => m.name === built.mapping.name && m.name !== editing)) {
    setMsg(msg, false, "A mapping with this name exists already."); return;
  }
  let r = editing
    ? await api("PUT", "/api/mappings/" + encodeURIComponent(editing), built.mapping)
    : await api("POST", "/api/mappings", built.mapping);
  if (!r.ok) { setMsg(msg, false, r.data.message || String(r.data)); return; }
  if (built.feedback) {
    const r2 = await api("POST", "/api/feedback", built.feedback);
    if (!r2.ok) { setMsg(msg, false, "Mapping saved, feedback not: " + (r2.data.message || r2.data)); return; }
  }
  stopLearn();
  miniLog(`${editing ? "changed" : "added"} mapping “${built.mapping.name}”`);
});

// ---------------------------------------------------------------- edit
const ACCEL_DEFAULT = { slow: 4, fast: 16, curve: 1.5, smoothing_ms: 120, hold_ms: 200 };
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

// Can the form show this mapping without losing anything?
function formable(m) {
  const c = m.control || {}, a = m.action || {};
  if (c.kind === "button" && ((c.on && c.on !== "press") || (c.long_ms && c.long_ms !== 500))) return false;
  if (c.kind === "absolute") {
    if (c.invert || (c.takeover && c.takeover !== "jump")) return false;
    const cv = c.curve || "linear";
    if (cv !== "linear" && !(cv.log && cv.log.range_db === 60)) return false;
  }
  if (c.kind === "relative" && typeof c.encoding === "object" && !c.encoding.inc_dec && !c.encoding.absolute_delta) return false;
  const [k, v] = Object.entries(a)[0] || [];
  if (["macro", "script"].includes(k)) return false;
  if (k === "step") {
    if (typeof v.base !== "number" || v.mode_key || v.snap) return false;
    if (v.acceleration && !same(v.acceleration, ACCEL_DEFAULT) && Object.keys(v.acceleration).length) return false;
  }
  return true;
}

function editMapping(name) {
  const m = (app.profile?.mappings || []).find((x) => x.name === name);
  if (!m) return;
  if (!formable(m)) { openInProfile(name); return; }
  const i = m.input;
  const first = [].concat(i.surface)[0];
  const g = { input: { ...i }, kind: m.control.kind, channel: i.channel || 1, desc: esc(inputLabel(i)) };
  for (const k of Object.keys(g.input)) {
    if (g.input[k] === null || g.input[k] === false) delete g.input[k];
  }
  app.learning = { first: null, events: [], timer: null, guess: g, editing: name, keepForm: false, when: m.when };
  $("#learn").classList.remove("hidden");
  $("#learn-wait").classList.add("hidden");
  form.classList.remove("hidden");
  $("#learn-msg").textContent = "";
  setFormMode();
  $("#learn-detected").innerHTML = `${esc(inputLabel(i))}`;
  form.reset();
  fillEndpoints();
  const f = form.elements, c = m.control, [k, v] = Object.entries(m.action)[0];
  f.name.value = m.name;
  f.match_channel.checked = !!i.channel;
  f.kind.value = c.kind;
  if (c.kind === "button") f.mode.value = c.mode || "momentary";
  if (c.kind === "absolute") {
    f.curve.value = c.curve && c.curve.log ? "log" : "linear";
    if (c.range) { f.range_min.value = c.range[0]; f.range_max.value = c.range[1]; }
  }
  if (c.kind === "relative") {
    const e = c.encoding;
    if (typeof e === "string") f.encoding.value = e;
    else if (e.inc_dec) { f.encoding.value = "inc_dec"; f.up.value = e.inc_dec.up; f.down.value = e.inc_dec.down; }
    else f.encoding.value = "absolute_delta";
  }
  f.action.value = k;
  switch (k) {
    case "set": f.key.value = v.key; f.value.value = v.value ?? ""; break;
    case "toggle": f.key.value = v; break;
    case "step":
      f.key.value = v.key; f.step.value = v.base;
      f.min.value = v.min ?? ""; f.max.value = v.max ?? "";
      f.accel.checked = !!v.acceleration; break;
    case "cycle": f.key.value = v.key; f.values.value = v.values.join(", "); break;
    case "raw": f.endpoint.value = v.endpoint; f.command.value = v.command; break;
    case "mqtt_publish": f.endpoint.value = v.endpoint; f.topic.value = v.topic; f.payload.value = v.payload; f.retain.checked = !!v.retain; break;
    case "http_request": f.endpoint.value = v.endpoint; f.method.value = v.method; f.path.value = v.path; f.body.value = v.body ?? ""; break;
    case "layer": f.layer.value = v.set; break;
  }
  updateForm();
  $("#learn").scrollIntoView({ behavior: "smooth", block: "start" });
  f.name.focus();
}

// Mappings the form cannot show: open the YAML at that mapping.
async function openInProfile(name) {
  showTab("profile");
  if (!profText.value || !profText.dataset.dirty) await loadProfileText();
  const lines = profText.value.split("\n");
  const idx = lines.findIndex((l) => {
    const m = l.trim().match(/^- name:\s*(.*?)\s*(#.*)?$/);
    return m && m[1].replace(/^["']|["']$/g, "") === name;
  });
  if (idx < 0) return;
  const start = lines.slice(0, idx).join("\n").length + (idx ? 1 : 0);
  profText.focus();
  profText.setSelectionRange(start, start + lines[idx].length);
  profText.scrollTop = Math.max(0, idx * 19.5 - 80);
  setMsg($("#prof-msg"), true, `“${name}” uses options the form cannot show; edit it here.`);
}

// ---------------------------------------------------------------- profile
const profText = $("#prof-text");
async function loadProfileText() {
  const r = await api("GET", "/api/profile/yaml");
  if (r.ok) { profText.value = r.data; profText.dataset.dirty = ""; }
  else setMsg($("#prof-msg"), false, String(r.data));
}
profText.addEventListener("input", () => { profText.dataset.dirty = "1"; });
profText.addEventListener("keydown", (e) => {
  if (e.key === "Tab") {
    e.preventDefault();
    const s = profText.selectionStart;
    profText.setRangeText("  ", s, profText.selectionEnd, "end");
    profText.dataset.dirty = "1";
  }
  if ((e.metaKey || e.ctrlKey) && e.key === "s") { e.preventDefault(); $("#prof-save").click(); }
});
$("#prof-check").onclick = async () => {
  const r = await api("POST", "/api/profile/check", profText.value, true);
  setMsg($("#prof-msg"), r.data.ok, r.data.message);
};
$("#prof-save").onclick = async () => {
  const r = await api("PUT", "/api/profile/yaml", profText.value, true);
  setMsg($("#prof-msg"), r.data.ok, r.data.message);
  if (r.data.ok) profText.dataset.dirty = "";
};
$("#prof-load").onclick = async () => {
  if (profText.dataset.dirty && !confirm("Discard your changes in the editor?")) return;
  await loadProfileText();
  setMsg($("#prof-msg"), true, "loaded");
};

async function loadPorts() {
  const r = await api("GET", "/api/midi/ports");
  if (!r.ok) return;
  const list = (h, ps) => `<div class="h">${h}</div>` + (ps.length ? ps.map((p) => `<div class="p" title="Click to copy">${esc(p)}</div>`).join("") : '<div class="muted">none</div>');
  $("#ports").innerHTML = list("Inputs", r.data.inputs || []) + list("Outputs", r.data.outputs || []);
}
$("#ports-refresh").onclick = loadPorts;
$("#ports").addEventListener("click", (e) => {
  const p = e.target.closest(".p");
  if (p && navigator.clipboard) navigator.clipboard.writeText(p.textContent);
});

if (location.hash.length > 1) showTab(location.hash.slice(1));
window.addEventListener("hashchange", () => {
  const t = location.hash.slice(1);
  if (t && $("#tab-" + t) && !$("#tab-" + t).classList.contains("active")) showTab(t);
});
connect();
