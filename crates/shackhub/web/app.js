// SPDX-License-Identifier: GPL-3.0-or-later
// ShackHub web UI: no build step, no dependencies.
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
  if (!panels.only) location.hash = name;
  if (name === "profile" && !$("#prof-text").value) loadProfileText();
  if (name === "profile") loadPorts();
  if (name === "state") renderState();
  if (name === "commands") renderCommands();
  if (name === "devices") loadDevicePorts();
  if (name === "settings") { loadServer(); loadUsers(); fromProfile(); }
  panels.shown(name === "panels");
}

// ---------------------------------------------------------------- api
async function api(method, path, body, text = false) {
  const opt = { method, headers: {} };
  if (body !== undefined) {
    opt.body = text ? body : JSON.stringify(body);
    opt.headers["Content-Type"] = text ? "text/plain" : "application/json";
  }
  // Relative to the page, so it also works behind a reverse proxy on a
  // subpath (https://example.org/shackhub/).
  const r = await fetch(path.replace(/^\//, ""), opt);
  const ct = r.headers.get("content-type") || "";
  const data = ct.includes("json") ? await r.json() : await r.text();
  if (r.status === 401 && !path.startsWith("/api/login") && !path.startsWith("/api/me")) showLogin();
  return { ok: r.ok, status: r.status, data };
}

// ---------------------------------------------------------------- login
app.me = { auth: false, user: null, role: "admin", tx: true };
async function checkLogin() {
  const r = await api("GET", "/api/me");
  if (!r.ok) return false;
  app.me = r.data;
  document.body.dataset.role = r.data.role || "";
  const who = $("#who");
  if (r.data.auth && r.data.user) {
    who.classList.remove("hidden");
    $("#who-name").textContent = `${r.data.user} · ${r.data.role}${r.data.tx ? " · TX" : ""}`;
  } else who.classList.add("hidden");
  if (r.data.auth && !r.data.user) { showLogin(); return false; }
  $("#login").classList.add("hidden");
  panels.update();
  return true;
}
function showLogin() {
  document.body.dataset.role = "";
  $("#login").classList.remove("hidden");
  $("#login-user").focus();
}
$("#login-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const r = await api("POST", "/api/login", { user: $("#login-user").value, password: $("#login-pass").value });
  if (!r.ok) { setMsg($("#login-msg"), false, r.data.message || "login failed"); return; }
  $("#login-pass").value = "";
  if (await checkLogin()) { if (!app.ws || app.ws.readyState > 1) connect(); else location.reload(); }
});
$("#logout").addEventListener("click", async () => {
  await api("POST", "/api/logout");
  location.reload();
});

function setMsg(el, ok, text) {
  el.className = "msg " + (ok ? "ok" : "bad");
  el.textContent = text;
  if (ok) setTimeout(() => { if (el.textContent === text) el.textContent = ""; }, 5000);
}

// ---------------------------------------------------------------- websocket
function connect() {
  const url = new URL("api/ws", document.baseURI);
  url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(url);
  app.ws = ws;
  ws.onopen = () => setConn(true);
  ws.onclose = () => {
    setConn(false);
    panels.offline();
    // A login that ended (logout elsewhere, password changed) closes it too.
    setTimeout(async () => { if (await checkLogin()) connect(); }, 1500);
  };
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
      (ev.logs || []).forEach((l) => (typeof l === "string" ? miniLog(l) : miniLog(l.text, l.at)));
      renderStatus(); renderRadio(); renderMappings(); renderState(); updateKeyList(); fillEndpoints(); renderDevices(); fromProfile();
      renderSelector();
      panels.spots(ev.spots || [], true);
      panels.hello(ev.panels || {});
      break;
    case "panel":
      panels.show(ev.panel, ev.control, ev.show);
      break;
    case "spots":
      panels.spots(ev.spots);
      break;
    case "mic":
      panels.mic(ev);
      break;
    case "refused":
      panels.refused(ev.control, ev.message);
      break;
    case "state":
      app.state.set(ev.key, ev.value);
      if (/^radio\.[^.]+\.client_list$/.test(ev.key)) renderDevices();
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
      miniLog(ev.text, ev.at);
      break;
    case "traffic":
      monitorAdd("traffic", "", ev.text);
      break;
    case "status": {
      const before = app.status[ev.name];
      app.status[ev.name] = ev.status;
      renderStatus(); renderDevices();
      statusChanged(ev.name, before, ev.status);
      break;
    }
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
  renderDevices();
  renderSelector();
  panels.update();
}

// ---------------------------------------------------------------- overview
function renderStatus() {
  const ul = $("#status-list");
  const names = Object.keys(app.status).sort();
  if (!names.length) { ul.innerHTML = '<li class="muted">Nothing set up yet. Add your controller and radio in <a href="#devices">Devices</a>.</li>'; return; }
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
      .filter(([, e]) => ["tci", "rigctld", "kenwood", "icom", "rotctld", "antenna_genius", "antenna_switch", "logger", "dx_cluster", "wavelog"].includes(e.kind))
      .map(([n]) => n);
    const el = $("#radio-summary");
    if (!radios.length) { el.innerHTML = '<p class="muted">No radio endpoints.</p>'; return; }
    el.innerHTML = radios.map((r) => {
      const g = (k) => app.state.get(`radio.${r}.${k}`);
      if (app.profile.endpoints[r].kind === "antenna_genius") {
        const ant = (n) => n ? (g(`antenna.${n}`) || `#${n}`) : "–";
        const rows = ["a", "b"].filter((p) => g(`port.${p}.band`) !== undefined).map((p) => {
          const tags = [`<span class="tag">RX ${esc(ant(g(`port.${p}.rx`)))}</span>`, `<span class="tag">TX ${esc(ant(g(`port.${p}.tx`)))}</span>`];
          if (isOn(g(`port.${p}.tx_on`))) tags.push('<span class="tag tx">TX</span>');
          if (isOn(g(`port.${p}.inhibit`))) tags.push('<span class="tag tx">INHIBIT</span>');
          return `<div class="rname">${esc(r)} · port ${p.toUpperCase()}</div>
            <div class="freq">${esc(g(`port.${p}.band`) || "no band")}</div><div class="tags">${tags.join("")}</div>`;
        });
        return `<div class="radio">${rows.join("") || `<div class="rname">${esc(r)}</div><div class="muted">waiting for values…</div>`}</div>`;
      }
      if (app.profile.endpoints[r].kind === "antenna_switch") {
        const ep = app.profile.endpoints[r];
        const rows = ep.ports.map((radio, i) => {
          const at = g(`port.${i + 1}.at`);
          return `<span class="tag${at ? " on" : ""}">${esc(radio || `Port ${i + 1}`)}: ${esc(at === undefined ? "?" : ep.antennas[at - 1] || "none")}</span>`;
        });
        return `<div class="radio"><div class="rname">${esc(r)}</div><div class="tags">${rows.join("")}</div></div>`;
      }
      if (app.profile.endpoints[r].kind === "wavelog") {
        const ep = app.profile.endpoints[r];
        const accts = Object.keys(ep.accounts || {});
        const canSwitch = app.me.role !== "viewer";
        const rows = Object.keys(ep.radios || {}).map((rad) => {
          const on = String(g(`assign.${rad}`) ?? (ep.radios[rad].accounts || []).join(",")).split(",").filter(Boolean);
          const tags = accts.map((a) => {
            const ok = g(`account.${a}.ok`);
            const cls = on.includes(a) ? (ok === false ? " tx" : " on") : "";
            const title = on.includes(a) ? (ok === false ? "assigned, but Wavelog refused the last update" : "reports to this account") : "not assigned";
            return canSwitch
              ? `<button type="button" class="tag${cls}" title="${title}" data-wl="${esc(r)}" data-wl-radio="${esc(rad)}" data-wl-acct="${esc(a)}">${esc(a)}</button>`
              : `<span class="tag${cls}" title="${title}">${esc(a)}</span>`;
          });
          return `<div class="rname">${esc(rad)} → Wavelog</div><div class="tags">${tags.join("")}</div>`;
        });
        const q = g("qsy");
        return `<div class="radio"><div class="rname">${esc(r)} · Wavelog</div>${rows.join("")}
          ${q ? `<div class="muted" style="margin-top:4px">last QSY: ${esc(q)}</div>` : ""}</div>`;
      }
      if (app.profile.endpoints[r].kind === "logger") {
        const { listen, send_to } = app.profile.endpoints[r];
        if (send_to && listen === "off") return `<div class="radio"><div class="rname">${esc(r)} · logger</div><div class="muted">QSOs from panels go to ${esc(send_to)}</div></div>`;
        const tags = [`<span class="tag">${Number(g("qsos") || 0)} QSOs</span>`];
        const run = g("radio1.running");
        if (run !== undefined) tags.push(`<span class="tag${isOn(run) ? " on" : ""}">${isOn(run) ? "RUN" : "S&amp;P"}</span>`);
        if (g("rotor.az") !== undefined) tags.push(`<span class="tag">rotor ${Math.round(g("rotor.az"))}°</span>`);
        const call = g("entry.call") || g("last.call");
        const brg = g("entry.call") ? g("entry.bearing") : g("last.bearing");
        return `<div class="radio"><div class="rname">${esc(r)} · logger</div>
          <div class="freq">${call ? esc(call) + (brg !== undefined ? ` <span class="muted">${Math.round(brg)}°</span>` : "") : '<span class="muted">no QSO yet</span>'}</div><div class="tags">${tags.join("")}</div></div>`;
      }
      if (app.profile.endpoints[r].kind === "dx_cluster") {
        const call = g("last.call"), by = g("last.spotter"), text = g("last.comment");
        return `<div class="radio"><div class="rname">${esc(r)} · DX cluster</div>
          <div class="freq">${call ? `${esc(call)} <span class="muted">${fmtFreq(g("last.freq"))}</span>` : '<span class="muted">no spot yet</span>'}</div>
          ${call ? `<div class="muted">${esc([by && "de " + by, text].filter(Boolean).join(": "))}</div>` : ""}</div>`;
      }
      if (app.profile.endpoints[r].kind === "rotctld") {
        const az = g("rot.az"), el = g("rot.el"), taz = g("rot.target.az");
        const deg = (v) => v === undefined ? "–" : `${Math.round(v)}°`;
        const tags = [];
        if (isOn(g("rot.moving"))) tags.push(`<span class="tag on">turning to ${deg(taz)}</span>`);
        if (el !== undefined && Math.round(el) !== 0) tags.push(`<span class="tag">El ${deg(el)}</span>`);
        return `<div class="radio"><div class="rname">${esc(r)} · rotator</div>
          <div class="freq">${az === undefined ? '<span class="muted">waiting for values…</span>' : `Az ${deg(az)}`}</div><div class="tags">${tags.join("")}</div></div>`;
      }
      const rx = ["rx1", "rx2"].filter((x) => g(`${x}.vfo.a.freq`) !== undefined);
      const rows = rx.map((x) => {
        const tags = [];
        const mode = g(`${x}.mode`);
        if (mode !== undefined) tags.push(`<span class="tag">${esc(mode)}</span>`);
        for (const [k, label] of [["mute", "MUTE"], ["nr", "NR"], ["nb", "NB"], ["anf", "ANF"], ["rit", "RIT"], ["split", "SPLIT"]]) {
          if (isOn(g(`${x}.${k}`))) tags.push(`<span class="tag on">${label}</span>`);
        }
        const sel = app.profile?.selectors?.radio && app.state.get("var.radio") === r ? ' <span class="tag sel">selected</span>' : "";
        return `<div class="rname">${esc(r)} · ${x.toUpperCase()}${sel}</div>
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

function clockTime(ms) {
  return new Date(ms ?? Date.now()).toLocaleTimeString([], { hour12: false });
}

function miniLog(text, at) {
  const el = $("#log-mini");
  const d = document.createElement("div");
  const t = document.createElement("span");
  t.className = "t";
  t.textContent = clockTime(at);
  d.append(t, document.createTextNode(text));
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
  panels.state(key);
  if (key.startsWith("var.") && app.profile?.selectors?.[key.slice(4)]) { renderRadio(); renderSelector(); }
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
  // Keys of the selected radio, when there is a radio selector.
  const selRadios = app.profile?.selectors?.radio || [];
  for (const c of app.catalog?.keys || []) {
    if (!selRadios.length || c.key.includes("<")) continue;
    if (!selRadios.some((r) => c.kinds.includes(app.profile?.endpoints?.[r]?.kind))) continue;
    const k = `radio.$radio.${c.key}`;
    if (!keys.has(k)) keys.set(k, "selected radio: " + c.desc);
  }
  $("#key-list").innerHTML = [...keys].sort(([a], [b]) => a.localeCompare(b))
    .map(([k, d]) => `<option value="${esc(k)}" label="${esc(d)}">`).join("");
}

// ---------------------------------------------------------------- command reference
app.catalog = null;
fetch("commands.json").then((r) => r.json()).then((c) => {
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
  if (kind === "rotctld") {
    const head = t.replace(/^\+/, "").split(/\s/)[0];
    return (app.catalog.rotctld || []).find((c) => c.cmd.split(" ")[0] === head);
  }
  if (kind === "icom") {
    const hex = t.toUpperCase().replace(/[^0-9A-F]/g, "");
    // longest catalog prefix (command + sub-command) that matches
    return (app.catalog.icom || [])
      .map((c) => [c, c.cmd.split("/")[0].toUpperCase().replace(/[^0-9A-F]/g, "")])
      .filter(([, p]) => p && hex.startsWith(p.slice(0, Math.min(p.length, 4))))
      .sort((a, b) => b[1].length - a[1].length)[0]?.[0] || null;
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
  if (kind === "icom") return (app.catalog.icom || []).map((c) => [c.cmd, c.desc]);
  if (kind === "rotctld") return (app.catalog.rotctld || []).map((c) => [c.cmd, c.desc]);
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
  keys: "Keys are what set, toggle, step and cycle actions change: radio.<endpoint>.<key>, e.g. radio.thetis.rx1.nr. ShackHub translates them for TCI, CAT or rigctld, and feedback can watch them.",
  tci: "Raw TCI commands for a \"Send a raw command\" action on a TCI endpoint. rx is the receiver (0 = RX1), channel the VFO (0 = A); switches are true/false.",
  cat: "Raw CAT commands for a \"Send a raw command\" action on a kenwood endpoint with dialect zz (Thetis) or ts2000. n = one digit; a command with no digits is a plain action. From the Thetis source.",
  yaesu: "Raw CAT commands for a \"Send a raw command\" action on a kenwood endpoint with dialect yaesu (FTX-1 and other new-CAT Yaesu radios). From the FTX-1 command list of Hamlib.",
  rigctld: "Raw Hamlib rigctld commands for a \"Send a raw command\" action on a rigctld endpoint.",
  rotctld: "Raw Hamlib rotctld commands for a \"Send a raw command\" action on a rotctld (rotator) endpoint. Usually the keys rot.target.az, rot.stop and rot.park are all you need.",
  icom: "Raw Icom CI-V commands for a \"Send a raw command\" action on an icom endpoint, written in hex: command, sub-command, data (e.g. 14 01 01 28). ShackHub adds FE FE, the addresses and FD. nn = one BCD byte.",
};
function commandRows(kind) {
  return {
    keys: app.catalog.keys.map((c) => [c.key, c.desc, [c.values, c.kinds.join(", ")].filter(Boolean).join(" · ")]),
    tci: app.catalog.tci.map((c) => [c.usage, c.desc, ""]),
    yaesu: app.catalog.cat.filter((c) => c.dialect === "yaesu").map((c) => [c.usage || c.read, c.desc, [c.values, c.read && c.usage !== c.read ? `read: ${c.read}` : ""].filter(Boolean).join(" · ")]),
    cat: app.catalog.cat.filter((c) => c.dialect !== "yaesu").map((c) => [c.usage || c.read, c.desc, [c.values, c.read && c.usage !== c.read ? `read: ${c.read}` : "", c.dialect === "ts2000" ? "TS-2000" : ""].filter(Boolean).join(" · ")]),
    rigctld: app.catalog.rigctld.map((c) => [c.cmd, c.desc, c.read ? `read: ${c.read}` : ""]),
    icom: (app.catalog.icom || []).map((c) => [c.cmd, c.desc, [c.values, c.read ? `read: ${c.read}` : ""].filter(Boolean).join(" · ")]),
    rotctld: (app.catalog.rotctld || []).map((c) => [c.cmd, c.desc, c.read ? `read: ${c.read}` : ""]),
  }[kind];
}
function renderCommands() {
  const kind = $("#cmd-kind").value;
  const q = $("#cmd-filter").value.trim().toLowerCase();
  $("#cmd-intro").textContent = CMD_INTRO[kind];
  if (!app.catalog) { $("#cmd-body").innerHTML = '<tr><td colspan="3" class="muted">Loading…</td></tr>'; return; }
  const hit = (r) => !q || r.join(" ").toLowerCase().includes(q);
  const rows = commandRows(kind).filter(hit);
  if (rows.length) {
    $("#cmd-body").innerHTML = rows.map(([c, d, v]) =>
      `<tr data-copy="${esc(c)}"><td>${esc(c)}</td><td>${esc(d)}</td><td class="vals">${esc(v)}</td></tr>`).join("");
    return;
  }
  // Nothing in this list: point to the lists that do have it.
  const others = [...$("#cmd-kind").options].filter((o) => o.value !== kind)
    .map((o) => [o, commandRows(o.value).filter(hit).length]).filter(([, n]) => n > 0);
  $("#cmd-body").innerHTML = '<tr><td colspan="3" class="muted">Nothing found in this list.'
    + others.map(([o, n]) => ` <button type="button" class="link" data-kind="${esc(o.value)}">${n} in ${esc(o.textContent)}</button>`).join("")
    + '</td></tr>';
}
$("#cmd-body").addEventListener("click", (e) => {
  const other = e.target.closest("button[data-kind]");
  if (other) { $("#cmd-kind").value = other.dataset.kind; renderCommands(); return; }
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
    : i.control ? i.control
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
    if (!c.encoding) return "turning"; // web panel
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
    case "macro": return toggleHttp(v) ? `toggle ${v[0].toggle}, HTTP ${v[1].http_request.method || "POST"} ${v[1].http_request.endpoint}${v[1].http_request.path}` : `macro (${v.length} actions)`;
    case "script": return "script";
    case "layer": return `layer → ${v.set}`;
    case "select": return `${v?.name || "radio"} → ${v?.to || "next"}`;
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
  if (L.preset === "select") { f.action.value = "select"; f.kind.value = "button"; }
  if (g.kind === "absolute" && g.input.pitch_bend) f.curve.value = "log";
  const what = g.input.note !== undefined ? `note ${g.input.note}` : g.input.cc !== undefined ? `CC ${g.input.cc}` : g.input.pitch_bend ? `fader ${g.channel}` : "control";
  f.name.value = `${g.input.surface} ${what}`;
  if (L.preset === "select") f.name.value = "Switch radio";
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
  fillSelectors();
}

// Selector names and their choices for the "Switch radio" action.
function fillSelectors() {
  const f = form.elements, sels = app.profile?.selectors || {};
  const cur = f.selector.value, curTo = f.select_to.value;
  const names = Object.keys(sels);
  f.selector.innerHTML = (names.length ? names : ["radio"]).map((n) => `<option>${esc(n)}</option>`).join("");
  if (cur && names.includes(cur)) f.selector.value = cur;
  const choices = sels[f.selector.value] || [];
  f.select_to.innerHTML = opts([["next", "next radio (each press)"], ["prev", "previous radio"], ...choices.map((c) => [c, c])], curTo || "next");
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
  if (act === "select") fillSelectors();
  const led = kind === "button" && (act === "toggle" || act === "set" || act === "select" || (act === "http_request" && f.http_toggle.value.trim())) && g && (g.input.note !== undefined || g.input.cc !== undefined);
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
      if (f.follow_step.checked) action.step.min_from = STEP_KEY;
      break;
    }
    case "cycle": action = { cycle: { key, values: f.values.value.split(",").map((s) => s.trim()).filter(Boolean) } }; break;
    case "raw": action = { raw: { endpoint: f.endpoint.value, command: f.command.value } }; break;
    case "mqtt_publish": action = { mqtt_publish: { endpoint: f.endpoint.value, topic: f.topic.value, payload: f.payload.value } };
      if (f.retain.checked) action.mqtt_publish.retain = true; break;
    case "http_request": {
      const req = { endpoint: f.endpoint.value, method: f.method.value, path: f.path.value };
      if (f.body.value) req.body = f.body.value;
      const sw = f.http_toggle.value.trim();
      action = sw ? { macro: [{ toggle: sw }, { http_request: req }] } : { http_request: req };
      break;
    }
    case "layer": action = { layer: { set: f.layer.value } }; break;
    case "select": action = { select: { name: f.selector.value || "radio", to: f.select_to.value || "next" } }; break;
  }
  const mapping = { name: f.name.value.trim(), input, control, action };
  let feedback = null;
  if (app.learning?.editing) {
    if (app.learning.when) mapping.when = app.learning.when;
    return { mapping, feedback };
  }
  const fbLed = !$("[data-fb=led]", form).classList.contains("hidden") && f.fb_led.checked;
  const fbFader = !$("[data-fb=fader]", form).classList.contains("hidden") && f.fb_fader.checked;
  if (fbLed && act === "select") {
    // The LED shows which radio is active: lit for the chosen one, or, on a
    // "next" button, for every radio but the first.
    const name = action.select.name, to = action.select.to;
    const first = (app.profile?.selectors?.[name] || [])[0];
    const led = g.input.note !== undefined ? { note: g.input.note } : { cc: g.input.cc };
    led.on_when = ["next", "prev"].includes(to) ? `var.${name} != ${first ?? "-"}` : `var.${name} == ${to}`;
    feedback = { key: `var.${name}`, output: { surface: g.input.surface, led } };
    if (input.channel) feedback.output.channel = input.channel;
  } else if (fbLed) {
    const key = act === "http_request" ? f.http_toggle.value.trim() : f.key.value.trim();
    const led = g.input.note !== undefined ? { note: g.input.note } : { cc: g.input.cc };
    // A button that sets one value (e.g. NR level 2) lights only while the
    // key has that value.
    const v = act === "set" ? f.value.value.trim() : "";
    if (v && !v.startsWith("{") && !v.startsWith("=")) led.on_when = `${key} == ${v}`;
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

// [toggle, http_request]: the form's "HTTP request" with "Switch first".
function toggleHttp(list) {
  return Array.isArray(list) && list.length === 2 && typeof list[0].toggle === "string" && list[1].http_request ? list : null;
}

// Can the form show this mapping without losing anything?
function formable(m) {
  const c = m.control || {}, a = m.action || {};
  if (m.input?.control) return false; // web panel
  if (c.kind === "button" && ((c.on && c.on !== "press") || (c.long_ms && c.long_ms !== 500))) return false;
  if (c.kind === "absolute") {
    if (c.invert || (c.takeover && c.takeover !== "jump")) return false;
    const cv = c.curve || "linear";
    if (cv !== "linear" && !(cv.log && cv.log.range_db === 60)) return false;
  }
  if (c.kind === "relative" && typeof c.encoding === "object" && !c.encoding.inc_dec && !c.encoding.absolute_delta) return false;
  const [k, v] = Object.entries(a)[0] || [];
  if (k === "macro" && !toggleHttp(v)) return false;
  if (k === "script") return false;
  if (k === "step") {
    if (typeof v.base !== "number" || v.mode_key || v.snap) return false;
    if (v.min_from && v.min_from !== STEP_KEY) return false;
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
  // Show the feedback that belongs to this control: it moves along when
  // the key changes (the server does that on save).
  const th = toggleHttp(m.action.macro);
  const key = th ? th[0].toggle : Object.values(m.action)[0]?.key ?? (typeof Object.values(m.action)[0] === "string" ? Object.values(m.action)[0] : null);
  const surfaces = [].concat(i.surface);
  const fbs = (app.profile?.feedback || []).filter((fb) =>
    key && fb.key === key && [].concat(fb.output.surface).some((s) => surfaces.includes(s)));
  const what = (o) => o.led ? "LED" : o.fader ? "fader" : o.bar ? "bar" : o.meter ? "meter" : o.display ? `display ${o.display}` : "feedback";
  $("#learn-detected").innerHTML = `${esc(inputLabel(i))}` + (fbs.length
    ? `<div class="muted small">Feedback: ${fbs.map((fb) => `${esc(what(fb.output))} shows <code>${esc(fb.key)}</code>`).join(", ")}. It follows when you change the key.</div>`
    : "");
  form.reset();
  fillEndpoints();
  const f = form.elements, c = m.control;
  let [k, v] = Object.entries(m.action)[0];
  if (th) { k = "http_request"; v = th[1].http_request; f.http_toggle.value = th[0].toggle; }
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
      f.accel.checked = !!v.acceleration; f.follow_step.checked = !!v.min_from; break;
    case "cycle": f.key.value = v.key; f.values.value = v.values.join(", "); break;
    case "raw": f.endpoint.value = v.endpoint; f.command.value = v.command; break;
    case "mqtt_publish": f.endpoint.value = v.endpoint; f.topic.value = v.topic; f.payload.value = v.payload; f.retain.checked = !!v.retain; break;
    case "http_request": f.endpoint.value = v.endpoint; f.method.value = v.method || "POST"; f.path.value = v.path; f.body.value = v.body ?? ""; break;
    case "layer": f.layer.value = v.set; break;
    case "select":
      fillSelectors(); f.selector.value = v?.name || "radio";
      fillSelectors(); f.select_to.value = v?.to || "next"; break;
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

// ---------------------------------------------------------------- devices
const dev = { midi: { inputs: [], outputs: [] }, serial: [], sound: [], speakers: [], editing: null, starters: null, pendingStarter: null };

const SURFACE_PROFILES = [
  ["", "Generic MIDI controller"],
  ["xtouch-one", "Behringer X-Touch One"],
  ["xtouch-universal", "Behringer X-Touch (Universal), Mackie mode"],
  ["xtouch-mini", "Behringer X-Touch Mini"],
  ["mackie", "Mackie Control device (Platform M+, …)"],
  ["presonus-faderport", "PreSonus FaderPort"],
  ["akai-apc-mini", "Akai APC mini mk2"],
  ["akai-midimix", "Akai MIDImix"],
  ["arturia-beatstep", "Arturia BeatStep"],
  ["hercules-djcontrol", "Hercules DJControl"],
  ["novation-launch-control-xl", "Novation Launch Control XL"],
  ["novation-launchpad-mini-mk3", "Novation Launchpad Mini MK3"],
];
// Known controllers, recognised by their MIDI port name: the examples'
// port names first (longest first, so "X-Touch One" wins over "X-Touch").
function guessProfile(port) {
  const p = port.toLowerCase();
  const known = (dev.starters || [])
    .filter((t) => t.port && t.device)
    .sort((a, b) => b.port.length - a.port.length)
    .find((t) => p.includes(t.port.toLowerCase()));
  if (known) return known.device;
  if (p.includes("x-touch one") || p.includes("x-touch-one")) return "xtouch-one";
  if (p.includes("x-touch mini")) return "xtouch-mini";
  if (p.includes("x-touch") || p.includes("xtouch")) return "xtouch-universal";
  if (p.includes("mackie") || p.includes("mcu")) return "mackie";
  return "";
}
function profileLabel(v) {
  const f = SURFACE_PROFILES.find(([k]) => k === (v || ""));
  return f ? f[1] : v;
}
// Ready-made mappings that fit a configured controller.
function startersFor(c) {
  if (!c) return [];
  const dev_ = c.kind === "streamdeck" ? "streamdeck" : c.profile || "";
  return (dev.starters || []).filter((t) => {
    if (dev_) return t.device === dev_;
    if (c.kind !== "midi" || !t.port) return false;
    const a = c.port.toLowerCase(), b = t.port.toLowerCase();
    return a.includes(b) || b.includes(a);
  });
}
const RADIO_TYPES = {
  tci: { label: "TCI (Thetis, ExpertSDR, AetherSDR, …)", kind: "tci" },
  zz: { label: "Thetis / PowerSDR CAT (ZZ commands)", kind: "kenwood", dialect: "zz", port: 13013, baud: 115200 },
  yaesu: { label: "Yaesu CAT (FTX-1, FTDX10, FT-710, FT-991A, …)", kind: "kenwood", dialect: "yaesu", port: 4533, baud: 38400 },
  ts2000: { label: "Kenwood CAT (TS-2000 and compatible)", kind: "kenwood", dialect: "ts2000", port: 4533, baud: 9600 },
  icom: { label: "Icom CI-V (IC-7300, IC-705, IC-9700, IC-7610, …)", kind: "icom", port: 4533, baud: 115200, serial: true },
  rigctld: { label: "Hamlib rigctld (any radio Hamlib supports)", kind: "rigctld" },
  rotctld: { label: "Hamlib rotctld (antenna rotator)", kind: "rotctld", name: "rotator" },
  antenna_switch: { label: "Antenna switch over MQTT or HTTP (4x4 and others)", kind: "antenna_switch", name: "antennas" },
  antenna_genius: { label: "4O3A Antenna Genius (antenna switch)", kind: "antenna_genius", name: "antennas" },
  logger: { label: "N1MM Logger+, DXLog.net, Log4OM and others (UDP)", kind: "logger", name: "logger" },
  dx_cluster: { label: "DX cluster (spots in the spectrum)", kind: "dx_cluster", name: "dxcluster" },
  wavelog: { label: "Wavelog (radio status, QSY and logging)", kind: "wavelog", name: "wavelog" },
  mqtt: { label: "MQTT broker", kind: "mqtt", name: "mqtt" },
  http: { label: "HTTP service", kind: "http", name: "http" },
  rigctld_server: { label: "CAT proxy: serve rigctld to WSJT-X, Log4OM, fldigi, …", kind: "rigctld_server", name: "cat_proxy" },
};
const RADIO_KINDS = ["tci", "rigctld", "kenwood", "icom"];
// The tuning step chosen with a panel's "Step size" control.
const STEP_KEY = "var.step";

// The first port from 4532 no other CAT proxy or local rigctld uses.
function proxyPort(name) {
  const used = new Set(Object.entries(app.profile?.endpoints || {})
    .filter(([n]) => n !== name)
    .map(([, e]) => (/:(\d+)$/.exec(e.kind === "rigctld_server" ? e.listen || ":4532" : e.kind === "rigctld" ? e.address || "" : "") || [])[1])
    .filter(Boolean));
  let p = 4532;
  while (used.has(String(p))) p++;
  return String(p);
}
function proxyRadioOptions(self, current) {
  const eps = app.profile?.endpoints || {};
  const radios = Object.entries(eps).filter(([n, e]) => n !== self && RADIO_KINDS.includes(e.kind)).map(([n]) => [n, n]);
  const sels = Object.keys(app.profile?.selectors || {}).map((s) => ["$" + s, `the radio selector “${s}” picks`]);
  const all = radios.concat(sels);
  if (current && !all.some(([v]) => v === current)) all.unshift([current, current]);
  return all.length ? opts(all, current) : '<option value="">add a radio first</option>';
}
const BAUDS = [4800, 9600, 19200, 38400, 57600, 115200];

function slug(s) {
  return (s.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "") || "device").slice(0, 24);
}
function freeName(base) {
  const used = new Set([...Object.keys(app.profile?.surfaces || {}), ...Object.keys(app.profile?.endpoints || {})]);
  let n = base, i = 2;
  while (used.has(n)) n = `${base}_${i++}`;
  return n;
}

async function loadDevicePorts() {
  if (!dev.starters) {
    const st = await api("GET", "/api/starters");
    dev.starters = st.ok ? st.data.starters : [];
  }
  const [m, s, a] = await Promise.all([api("GET", "/api/midi/ports"), api("GET", "/api/serial/ports"), api("GET", "/api/sound-devices")]);
  if (a.ok) { dev.sound = a.data.inputs || []; dev.speakers = a.data.outputs || []; }
  if (m.ok) dev.midi = m.data;
  if (s.ok) dev.serial = s.data.ports || [];
  $("#midi-in-list").innerHTML = (dev.midi.inputs || []).map((p) => `<option value="${esc(p)}">`).join("");
  $("#midi-out-list").innerHTML = (dev.midi.outputs || []).map((p) => `<option value="${esc(p)}">`).join("");
  renderDevices();
}

function surfaceSummary(c) {
  if (!c) return ["", ""];
  switch (c.kind) {
    case "midi":
      return [profileLabel(c.profile), `MIDI port “${c.port}”` + (c.output_port ? `, out “${c.output_port}”` : "")];
    case "xctl":
      return [(c.profile ? profileLabel(c.profile) : "X-Touch") + " over Ethernet", `${c.address}, UDP ${c.port || 10111}`];
    case "streamdeck":
      return ["Stream Deck", c.serial ? `serial ${c.serial}` : "first one found"];
    case "web":
      return ["Web panel", `${c.title ? c.title + ", " : ""}${Object.keys(c.controls || {}).length} controls`];
  }
  return [c.kind, ""];
}
function radioType(c) {
  if (c.kind === "kenwood") return c.dialect || "ts2000";
  return c.kind;
}
function endpointSummary(c, name) {
  const t = RADIO_TYPES[radioType(c)];
  const label = t ? t.label.replace(/ \(.*\)$/, "") : c.kind;
  switch (c.kind) {
    case "tci": return [label, c.url];
    case "rigctld": return [label, c.address];
    case "rotctld": return [label, c.address];
    case "antenna_genius": return [label, c.address];
    case "antenna_switch": return [`Antenna switch ${(c.ports || []).length}x${(c.antennas || []).length}`, c.url];
    case "wavelog": return [label, `${c.url} · ${Object.keys(c.accounts || {}).length} account(s), ${Object.keys(c.radios || {}).length} radio(s)`];
    case "logger": return [label, [[].concat(c.listen || ["0.0.0.0:12060", "0.0.0.0:12040"]).filter((l) => l !== "off").join(", "), c.send_to && `QSOs to ${c.send_to}`, c.my_locator].filter(Boolean).join(", ")];
    case "dx_cluster": return [label, `${c.address} as ${c.call}${c.send_spots ? ", spots may be sent" : ""}`];
    case "kenwood": return [label, c.address || (c.serial ? `${c.serial.port} @ ${c.serial.baud} baud` : "")];
    case "icom": return [label, (c.address || (c.serial ? `${c.serial.port} @ ${c.serial.baud} baud` : "")) + `, CI-V ${c.civ_address || "94"}`];
    case "mqtt": return [label, c.url];
    case "http": return [label, c.base_url];
    case "rigctld_server": {
      const who = name ? app.state.get(`radio.${name}.client_list`) : "";
      return [label, `${c.listen || "127.0.0.1:4532"} → ${c.radio}${c.allow_ptt ? ", PTT allowed" : ""}${(c.allow || []).length ? ", only " + c.allow.join(", ") : ""}` +
        (name ? ` · clients: ${who || "none"}` : "")];
    }
  }
  return [label, ""];
}

function devRow(name, kind, summary, extra = "") {
  const st = app.status[name];
  const [what, where] = summary;
  const off = (app.profile?.disabled || []).includes(name);
  const up = st?.up && !off;
  const why = off ? "Switched off: not connected, its mappings do nothing" : st?.detail || "not started yet";
  const toggle = `<button class="small" data-act="${off ? "on" : "off"}" title="${off ? "Connect to it again" : "Stop using it, keep its settings and mappings"}">${off ? "Switch on" : "Switch off"}</button>`;
  return `<div class="dev${off ? " off" : ""}" data-name="${esc(name)}" data-kind="${kind}">
    <span class="dot ${up ? "up" : st && !off ? "" : "idle"}"></span>
    <div><div class="title">${esc(name)}<span class="kind">${esc(what || "")}</span></div>
      <div class="what">${esc(where || "")}</div></div>
    <div class="btns">${extra}${toggle}<button class="small" data-act="edit">Edit</button><button class="small danger" data-act="remove">Remove</button></div>
    <div class="why ${up || off ? "" : !st ? "" : /^waiting/i.test(why) ? "wait" : "bad"}">${up ? esc(/^(connected|ready|listening)/i.test(st.detail || "") ? st.detail[0].toUpperCase() + st.detail.slice(1) : "Connected") : esc(why)}${!up && !off && st?.since && st.detail !== "starting" ? ` <span class="muted">· ${new Date(st.since).toLocaleTimeString()}</span>` : ""}</div>
  </div>`;
}

function renderDevices() {
  const sf = app.profile?.surfaces || {}, ep = app.profile?.endpoints || {};
  const sNames = Object.keys(sf).sort(), eNames = Object.keys(ep).sort();
  $("#dev-surfaces").innerHTML = sNames.length
    ? sNames.map((n) => devRow(n, "surface", surfaceSummary(sf[n]),
        startersFor(sf[n]).length ? '<button class="small" data-act="starter" title="Add ready-made mappings for this controller">Presets</button>' : "")).join("")
    : '<div class="empty">No controller yet. Plug one in and pick it below, or use “Add controller”.</div>';
  $("#dev-endpoints").innerHTML = eNames.length
    ? eNames.map((n) => devRow(n, "endpoint", endpointSummary(ep[n], n))).join("")
    : '<div class="empty">No radio yet. Use “Add radio or service”.</div>';
  // Ports that no surface or endpoint uses yet.
  const patterns = Object.values(sf).filter((c) => c.kind === "midi").map((c) => c.port.toLowerCase());
  const freeMidi = (dev.midi.inputs || []).filter((p) => !patterns.some((q) => p.toLowerCase().includes(q)));
  const usedSerial = new Set(Object.values(ep).map((c) => c.serial?.port).filter(Boolean));
  // macOS lists each port twice (/dev/cu.* and /dev/tty.*): keep cu.*.
  // Linux lists legacy /dev/ttyS* ports that are rarely wired.
  const names = new Set(dev.serial.map((p) => p.port));
  const freeSerial = dev.serial.filter((p) => !usedSerial.has(p.port)
    && !usedSerial.has(p.port.replace("/dev/cu.", "/dev/tty."))
    && !(p.port.startsWith("/dev/tty.") && names.has(p.port.replace("/dev/tty.", "/dev/cu.")))
    && !(/^\/dev\/ttyS\d+$/.test(p.port) && !p.description)
    && !/bluetooth|debug-console|wlan/i.test(p.port + p.description));
  const rows = [
    ...freeMidi.map((p) => {
      const g = guessProfile(p);
      const label = g ? profileLabel(g) : "MIDI controller";
      return `<div class="dev"><span class="dot idle"></span>
        <div><div class="title">${esc(p)}<span class="kind">${esc(label)}</span></div><div class="what">MIDI input</div></div>
        <div class="btns"><button class="small primary" data-add-midi="${esc(p)}">Add</button></div></div>`;
    }),
    ...freeSerial.map((p) => `<div class="dev"><span class="dot idle"></span>
        <div><div class="title">${esc(p.port)}<span class="kind">${esc(p.description || "serial port")}</span></div><div class="what">serial port</div></div>
        <div class="btns"><button class="small" data-add-serial="${esc(p.port)}">Add as radio</button></div></div>`),
  ];
  $("#dev-detected").innerHTML = rows.length ? rows.join("")
    : '<div class="empty">Nothing new found. A controller on USB appears here when it is plugged in and switched on; an X-Touch on Ethernet is added with “Add controller”.</div>';
}

// ---- forms
function opts(list, sel) {
  return list.map(([v, l]) => `<option value="${esc(v)}"${String(v) === String(sel) ? " selected" : ""}>${esc(l)}</option>`).join("");
}

// The "Active" switch of a device form; off = `enabled: false`.
function activeField(name) {
  const off = !!name && (app.profile?.disabled || []).includes(name);
  return `<label class="check active-switch"><input type="checkbox" name="enabled" ${off ? "" : "checked"}>
    Active: ShackHub connects to it and its mappings work</label>`;
}

function openSurfaceForm(name, cfg) {
  const editing = !!name && !!app.profile?.surfaces?.[name];
  dev.editing = { section: "surfaces", name: editing ? name : null, base: cfg || {} };
  const c = cfg || {};
  const kind = c.kind || "midi";
  const f = $("#dev-form");
  f.innerHTML = `<h2>${editing ? "Edit controller" : "Add controller"}</h2>
    <div class="form-grid">
      <label>Connection
        <select name="kind">${opts([["midi", "USB / MIDI"], ["xctl", "X-Touch over Ethernet (Xctl)"], ["streamdeck", "Elgato Stream Deck (USB)"]], kind)}</select></label>
      <label>Name <input name="name" required pattern="[A-Za-z0-9_\\-]+" value="${esc(name || freeName("controller"))}" ${editing ? "readonly" : ""}></label>
      <label data-k="midi xctl">Device
        <select name="profile">${opts(SURFACE_PROFILES, c.profile || "")}</select></label>
      <label data-k="midi">MIDI input port (part of the name is enough)
        <input name="port" list="midi-in-list" value="${esc(c.port || "")}"></label>
      <label data-k="midi">MIDI output port, for LEDs and displays (empty: same as input)
        <input name="output_port" list="midi-out-list" value="${esc(c.output_port || "")}"></label>
      <label data-k="xctl">IP address of the X-Touch
        <input name="address" value="${esc(c.address || "")}" placeholder="192.168.1.50"></label>
      <label data-k="xctl">UDP port on this computer
        <input name="xport" type="number" value="${esc(c.port || 10111)}"></label>
      <p class="note" data-k="xctl" id="xctl-note">On the X-Touch, choose <b>Xctl</b> mode and set its host (DST) address to this computer.</p>
      <label data-k="streamdeck">Serial number (empty: the first one found)
        <input name="serial" value="${esc(c.serial || "")}"></label>
      <label data-k="streamdeck">Brightness %
        <input name="brightness" type="number" min="0" max="100" value="${esc(c.brightness ?? 70)}"></label>
    </div>
    ${activeField(editing ? name : null)}
    <div class="actions" style="margin-top:14px">
      <button type="submit" class="primary">Save</button>
      <button type="button" data-act="cancel">Cancel</button>
      <span class="msg"></span>
    </div>`;
  const sync = () => {
    const k = f.kind.value;
    $$("[data-k]", f).forEach((el) => el.classList.toggle("hidden", !el.dataset.k.split(" ").includes(k)));
  };
  f.kind.onchange = sync;
  f.port.oninput = () => { const g = guessProfile(f.port.value); if (g && !editing) f.profile.value = g; };
  f.address.oninput = debounce(xctlNote, 400);
  sync(); xctlNote();
  f.classList.remove("hidden");
  f.scrollIntoView({ behavior: "smooth", block: "nearest" });
}

async function xctlNote() {
  const f = $("#dev-form"), note = $("#xctl-note");
  if (!note || !f.address) return;
  const ip = f.address.value.trim();
  if (!/^[0-9.]+$|:/.test(ip)) return;
  const r = await api("GET", "/api/host?to=" + encodeURIComponent(ip));
  if (r.ok && r.data.address)
    note.innerHTML = `On the X-Touch, choose <b>Xctl</b> mode and set its host (DST) address to <b>${esc(r.data.address)}</b>.`;
}

function surfaceFromForm(f) {
  const base = { ...(dev.editing?.base || {}) };
  const k = f.kind.value;
  if (base.kind !== k) for (const key of Object.keys(base)) delete base[key];
  const c = { ...base, kind: k };
  const val = (n) => f[n].value.trim();
  if (k === "midi") {
    c.port = val("port"); c.output_port = val("output_port") || null; c.profile = val("profile") || null;
  } else if (k === "xctl") {
    c.address = val("address"); c.port = Number(val("xport")) || null; c.profile = val("profile") || null;
  } else {
    c.serial = val("serial") || null; c.brightness = Number(val("brightness"));
  }
  return c;
}

function openRadioForm(name, cfg) {
  const editing = !!name && !!app.profile?.endpoints?.[name];
  dev.editing = { section: "endpoints", name: editing ? name : null, base: cfg || {} };
  const c = cfg || {};
  const type = c.kind ? radioType(c) : "tci";
  const conn = c.serial || (!c.kind && type === "icom") ? "serial" : "net";
  const f = $("#dev-form");
  const serialOpts = dev.serial.map((p) => [p.port, p.description ? `${p.port} (${p.description})` : p.port]);
  if (c.serial && !dev.serial.some((p) => p.port === c.serial.port)) serialOpts.unshift([c.serial.port, c.serial.port + " (not found now)"]);
  const soundOpts = (all, now) => opts([["", "None"], ...all.map((d) => [d.device, d.name]),
    ...(now && !all.some((d) => d.device === now) ? [[now, now + " (not found now)"]] : [])], now || "");
  f.innerHTML = `<h2>${editing ? "Edit radio or service" : "Add radio or service"}</h2>
    <div class="form-grid">
      <label>Type <select name="type">${opts(Object.entries(RADIO_TYPES).map(([k, t]) => [k, t.label]), type)}</select></label>
      <label>Name <input name="name" required pattern="[A-Za-z0-9_\\-]+" value="${esc(name || freeName("radio"))}" ${editing ? "readonly" : ""}></label>
      <label data-t="zz yaesu ts2000 icom">Connection
        <select name="conn">${opts([["net", "Network (TCP)"], ["serial", "Serial / USB port"]], conn)}</select></label>
      <label data-t="tci">TCI address
        <input name="url" value="${esc(c.url || "ws://127.0.0.1:50001")}" placeholder="ws://127.0.0.1:50001"></label>
      <label data-t="rigctld rotctld antenna_genius zz yaesu ts2000 icom" data-c="net">Address (host:port)
        <input name="address" value="${esc(c.address || "")}"></label>
      <label data-t="zz yaesu ts2000 icom" data-c="serial">Serial port
        <select name="sport">${serialOpts.length ? opts(serialOpts, c.serial?.port) : '<option value="">no serial port found</option>'}</select></label>
      <label data-t="zz yaesu ts2000 icom" data-c="serial">Baud rate
        <select name="baud">${opts(BAUDS.map((b) => [b, b]), c.serial?.baud || "")}</select></label>
      <label data-t="rigctld zz yaesu ts2000 icom">Receive audio: the radio's sound device on this computer (optional)
        <select name="audio">${soundOpts(dev.sound, c.audio)}</select></label>
      <label data-t="rigctld zz yaesu ts2000 icom">Transmit audio: the sound device the browser's microphone goes to (optional)
        <select name="audio_out">${soundOpts(dev.speakers, c.audio_out)}</select></label>
      <label data-t="icom">CI-V address (hex)
        <select name="civ">${opts([["94", "94 – IC-7300"], ["A4", "A4 – IC-705"], ["A2", "A2 – IC-9700"], ["98", "98 – IC-7610"], ["AC", "AC – IC-905"], ["88", "88 – IC-7100"], ["A6", "A6 – IC-7300MK2 / other"]].concat(c.civ_address && !["94","A4","A2","98","AC","88","A6"].includes(c.civ_address.toUpperCase()) ? [[c.civ_address, c.civ_address]] : []), (c.civ_address || "94").toUpperCase())}</select></label>
      <label data-t="icom">Full power (W)
        <input name="max_power" type="number" min="1" max="2000" value="${esc(c.max_power_w || 100)}"></label>
      <label data-t="logger">Listen on (UDP, comma separated; off: only send QSOs)
        <input name="listen" value="${esc([].concat(c.listen || ["0.0.0.0:12060", "0.0.0.0:12040"]).join(", "))}"></label>
      <label data-t="logger">My locator (for bearings, optional)
        <input name="my_locator" value="${esc(c.my_locator || "")}" placeholder="JN58td" pattern="[A-Ra-r]{2}[0-9]{2}([A-Xa-x]{2}([0-9]{2})?)?"></label>
      <label data-t="logger">Send QSOs from a panel to (address:port, optional)
        <input name="send_to" value="${esc(c.send_to || "")}" placeholder="127.0.0.1:2333" pattern="\\s*[^\\s]+:[0-9]{1,5}\\s*"></label>
      <label data-t="logger">Format of these QSOs
        <select name="send_as">${opts([["n1mm", "N1MM Logger+"], ["adif", "ADIF – Log4OM, HRD Logbook, DXLog.net"]], c.send_as || "n1mm")}</select></label>
      <label data-t="dx_cluster">Address (host:port)
        <input name="dx_address" value="${esc(c.kind === "dx_cluster" ? c.address : "")}" placeholder="cluster.example.org:7300"></label>
      <label data-t="dx_cluster">Your callsign for the login
        <input name="dx_call" value="${esc(c.kind === "dx_cluster" ? c.call : "")}" placeholder="DL1ABC-2" spellcheck="false" autocapitalize="characters"></label>
      <label data-t="dx_cluster">Password (optional)
        <input name="dx_password" type="password" autocomplete="new-password" value="${esc(c.kind === "dx_cluster" ? c.password || "" : "")}"></label>
      <label data-t="dx_cluster">Show spots for (minutes)
        <input name="dx_age" type="number" min="1" max="1440" value="${esc(c.max_age_min || 30)}"></label>
      <label data-t="dx_cluster">Commands after the login, one per line (optional)
        <textarea name="dx_commands" rows="2" spellcheck="false">${esc((c.kind === "dx_cluster" && c.commands || ["sh/dx 50"]).join("\n"))}</textarea></label>
      <label data-t="dx_cluster" class="check"><input type="checkbox" name="dx_send" ${c.send_spots ? "checked" : ""}> Spots may be sent here from a panel, to the whole world under this callsign</label>
      <label data-t="wavelog">Wavelog address
        <input name="wl_url" value="${esc(c.kind === "wavelog" ? c.url : "https://")}" placeholder="https://log.example.org"></label>
      <label data-t="wavelog">Accounts, one per line: <code>name = API key</code> (wl2_… for API v2)
        <textarea name="wl_accounts" rows="3" spellcheck="false" placeholder="dl1abc = wl2_…">${esc(Object.entries(c.accounts || {}).map(([n, a]) => `${n} = ${a.token}`).join("\n"))}</textarea></label>
      <div data-t="wavelog" class="wl-radios">${wavelogRadioRows(name, c)}</div>
      <details data-t="wavelog" class="wl-adv" ${c.cat_url || c.qsy_secret || (c.qsy_listen && !/^127\.0\.0\.1:/.test(c.qsy_listen)) ? "open" : ""}>
        <summary>QSY, advanced: only when ShackHub runs on another computer than your browser</summary>
        <div class="wl-adv-grid">
        <p class="note">Like WaveLogGate, ShackHub waits for clicks on spots at <code>127.0.0.1:${esc(qsyPort(name, c))}</code>; that works as it is when Wavelog is open in a browser on this computer. Each Wavelog entry gets its own port.</p>
        <label>Listen on (host:port, or off) <input name="qsy_listen" value="${esc(c.qsy_listen || "127.0.0.1:" + qsyPort(name, c))}"></label>
        <label>Address Wavelog's page calls <input name="cat_url" value="${esc(c.cat_url || "")}" placeholder="empty = http://127.0.0.1:${esc(qsyPort(name, c))}; else e.g. http://192.168.1.50:${esc(qsyPort(name, c))}"></label>
        <label>Secret (needed when listening on 0.0.0.0) <input name="qsy_secret" value="${esc(c.qsy_secret || "")}" pattern="[A-Za-z0-9_\-]*"></label>
        </div>
      </details>
      <label data-t="wavelog" class="check"><input type="checkbox" name="insecure" ${c.insecure ? "checked" : ""}> Accept a self-signed certificate</label>
      <label data-t="rigctld_server">Radio
        <select name="pradio">${proxyRadioOptions(name, c.radio)}</select></label>
      <label data-t="rigctld_server">Listen on (host:port)
        <input name="plisten" value="${esc(c.listen || "127.0.0.1:" + proxyPort(name))}"></label>
      <label data-t="rigctld_server">Allowed clients (optional, comma separated)
        <input name="pallow" value="${esc((c.allow || []).join(", "))}" placeholder="192.168.1.0/24, 10.0.0.5"></label>
      <label data-t="rigctld_server" class="check"><input type="checkbox" name="pptt" ${c.allow_ptt ? "checked" : ""}> Clients may transmit (PTT), within the safety rules</label>
      <p class="note" data-t="rigctld_server">In WSJT-X, Log4OM, fldigi and others pick <b>Hamlib NET rigctl</b> and enter this address (127.0.0.1:4532 is their default). They then share the radio with your controllers: ShackHub answers from what it already knows and sends their changes through the same safety rules. With <code>$selector</code> they follow the radio that selector picks. PTT stays off unless you tick it; a client that keyed the radio releases it when it disconnects. With <code>safety: { interlock: true }</code> in the profile, only one radio transmits at a time. To reach it from other computers, listen on <code>0.0.0.0:port</code> and list the allowed clients.</p>
      ${antennaSwitchFields(name, c.kind === "antenna_switch" ? c : null)}
      <label data-t="mqtt">Broker URL
        <input name="murl" value="${esc(c.kind === "mqtt" ? c.url : "mqtt://127.0.0.1:1883")}"></label>
      <label data-t="mqtt">User name (optional) <input name="username" value="${esc(c.username || "")}"></label>
      <label data-t="mqtt">Password (optional) <input name="password" type="password" value="${esc(c.password || "")}"></label>
      <label data-t="http">Base URL
        <input name="base_url" value="${esc(c.base_url || "http://127.0.0.1:8080")}"></label>
      <label data-t="http">User name (optional) <input name="husername" value="${esc(c.kind === "http" ? c.username || "" : "")}"></label>
      <label data-t="http">Password (optional) <input name="hpassword" type="password" autocomplete="new-password" value="${esc(c.kind === "http" ? c.password || "" : "")}"></label>
      <label data-t="http">Headers (optional, one per line)
        <textarea name="hheaders" rows="2" placeholder="Authorization: Bearer abc123&#10;Content-Type: application/x-www-form-urlencoded">${esc(c.kind === "http" ? Object.entries(c.headers || {}).map(([k, v]) => `${k}: ${v}`).join("\n") : "")}</textarea></label>
      <label data-t="http">Read values (optional, one per line: name path [json pointer] [every ms])
        <textarea name="hpoll" rows="2" placeholder="temperature /api/status /temp 2000&#10;licht3 /item.json?path=Keller.Licht3 /0/value">${esc(c.kind === "http" ? (c.poll || []).map((p) => [p.name, p.path, p.json || "", p.interval_ms && p.interval_ms !== 2000 ? p.interval_ms : ""].filter(Boolean).join(" ")).join("\n") : "")}</textarea></label>
      <p class="note" data-t="http">A token goes in a header, e.g. <code>Authorization: Bearer …</code>. Read values appear as <code>http.&lt;name&gt;.&lt;value name&gt;</code>. Buttons send requests with the <b>HTTP request</b> action in a mapping.</p>
      <p class="note" data-t="zz">In Thetis: Setup → CAT Control → enable TCP/IP CAT and use its port here.</p>
      <p class="note" data-t="yaesu">Radio menu: CAT RATE must match the baud rate. Over the network: address and port of the CAT server, e.g. the ESP32 bridge on port 4533.</p>
      <p class="note" data-t="icom">Radio menu (Set → Connectors → CI-V): the CI-V address and the baud rate must match; turn <b>CI-V Transceive</b> on so dial changes show at once. Over the network: a TCP bridge that passes CI-V bytes through (e.g. ser2net), not the Icom LAN/RS-BA1 protocol.</p>
      <p class="note" data-t="rigctld">Start Hamlib first, e.g. <code>rigctld -m &lt;model&gt; -r &lt;port&gt;</code>; it listens on port 4532.</p>
      <p class="note" data-t="rotctld">Start Hamlib first, e.g. <code>rotctld -m &lt;model&gt; -r &lt;port&gt;</code>; it listens on port 4533. Map a knob or the jog wheel to <code>rot.target.az</code>, buttons to <code>rot.stop</code> or <code>rot.park</code>, and show <code>rot.az</code> on a display.</p>
      <p class="note" data-t="antenna_genius">The Antenna Genius listens on port 9007. To switch antennas with the band, add a sync rule from the radio's <code>rx1.band</code> to this switch's <code>port.a.band</code> in the profile (see Commands → keys); the Antenna Genius then picks the antennas you set up for that band.</p>
      <p class="note" data-t="logger">In N1MM+: Config → Configure Ports… → Broadcast Data: tick Radio, Contacts and Lookup and add this computer's address with port 12060; for the rotor, run N1MM Rotor with this computer on port 12040. To turn the antenna to the station being logged, add a sync rule from this endpoint's <code>rotor.az</code> (or <code>entry.bearing</code>) to the rotator's <code>rot.target.az</code>.</p>
      <p class="note" data-t="logger">To log from a panel (control <b>Log QSO</b>), enter where the program listens, usually port 2333. N1MM+: Configure Ports… → WSJT/JTDX Setup, enable the UDP settings with port 2333. Log4OM: an inbound UDP connection of type ADIF on port 2333. HRD Logbook: QSO Forwarding, receive WSJT-X QSOs on port 2333. The program does not confirm a QSO, so check that the first one arrives.</p>
      <p class="note" data-t="dx_cluster">Any telnet DX cluster (DXSpider, CC Cluster, AR-Cluster) or the Reverse Beacon Network. Its spots appear in the <b>Spectrum</b> of your panels; click one to tune to it. A cluster takes each callsign only once: if your logger is logged in there too, add a number here, such as <code>DL1ABC-2</code>. <code>sh/dx 50</code> fetches the latest spots at the start; filters go here too, in the cluster's own words. To send spots, tick the box above and add the control <b>Send spot</b> to a panel. The Reverse Beacon Network takes none.</p>
      <p class="note" data-t="wavelog">Create the API key in Wavelog under your account → API keys: a v1 key needs <b>read+write</b>, a v2 key (wl2_…) needs the <b>radio:write</b> scope, and to log QSOs from a panel also <b>qso:write</b>, <b>station:read</b> and <b>lookup:read</b>. Each radio shows up in Wavelog under its name. For QSY (clicking a spot tunes the radio), Wavelog's page in your browser calls <code>&lt;QSY address&gt;/&lt;radio&gt;</code>: with a v1 key ShackHub registers it itself; with a v2 key enter it in Wavelog's radio settings (shown as <code>cat_url</code> in the Commands state view). Which radio reports to which account can be switched on the Overview.</p>
      <p class="note" data-t="tci">In Thetis: Setup → Network → enable the TCI server (default port 50001).</p>
    </div>
    <div class="test hidden"></div>
    ${activeField(editing ? name : null)}
    <div class="actions" style="margin-top:14px">
      <button type="button" data-act="test">Test connection</button>
      <button type="submit" class="primary">Save</button>
      <button type="button" data-act="cancel">Cancel</button>
      <span class="msg"></span>
    </div>`;
  const sync = (changedType) => {
    const t = f.type.value;
    if (changedType && !editing && RADIO_TYPES[t].serial) f.conn.value = "serial";
    // Only CAT radios have the Connection choice; everything else is on
    // the network, whatever that hidden choice was left at.
    const cn = f.conn.closest("label").dataset.t.split(" ").includes(t) ? f.conn.value : "net";
    $$("[data-t]", f).forEach((el) => {
      const show = el.dataset.t.split(" ").includes(t) && (!el.dataset.c || el.dataset.c === cn);
      el.classList.toggle("hidden", !show);
    });
    const rt = RADIO_TYPES[t];
    // A suggested name follows the type, unless the user typed one.
    if (changedType && !editing && f.name.dataset.auto !== "no") {
      f.name.value = freeName(rt.name || "radio");
    }
    if (changedType && !editing) {
      if (t === "rigctld") f.address.value = "127.0.0.1:4532";
      else if (t === "rotctld") f.address.value = "127.0.0.1:4533";
      else if (t === "antenna_genius") f.address.value = "192.168.1.39:9007";
      else if (t === "rigctld_server") f.plisten.value = "127.0.0.1:" + proxyPort(name);
      else if (rt.port) f.address.value = `127.0.0.1:${rt.port}`;
      if (rt.baud) f.baud.value = rt.baud;
    }
    $(".test", f).classList.add("hidden");
  };
  antennaSwitchEvents(f);
  f.type.onchange = () => sync(true);
  f.conn.onchange = () => sync(false);
  f.name.oninput = () => { f.name.dataset.auto = "no"; };
  if (!editing) { sync(true); } else sync(false);
  if (!f.baud.value) f.baud.value = RADIO_TYPES[type]?.baud || 38400;
  f.classList.remove("hidden");
  f.scrollIntoView({ behavior: "smooth", block: "nearest" });
}

// An antenna switch: what to send, and which radio is on which port.
const SWITCH_TALK = {
  mqtt: { url: "mqtt://192.168.1.10:1883", set: "shack/antenna/{port}/set", payload: "", state: "shack/antenna/{port}/state", json: "" },
  http: { url: "http://192.168.1.50", set: "/set?port={port}&antenna={antenna}", payload: "", state: "/status", json: "/ports/{port}" },
};
const switchTalk = (url) => /^https?:/i.test(url) ? "http" : "mqtt";
function antennaSwitchFields(name, cfg) {
  const c = cfg || { ...SWITCH_TALK.mqtt, antennas: [1, 2, 3, 4].map((n) => `Antenna ${n}`) };
  const T = 'data-t="antenna_switch"';
  return `<label ${T}>MQTT broker, or web address of the switch
        <input name="as_url" value="${esc(c.url)}" pattern="(mqtt|https?)://.+" title="mqtt://… or http://…" spellcheck="false"></label>
      <label ${T}>User name (optional) <input name="as_user" value="${esc(c.username || "")}"></label>
      <label ${T}>Password (optional) <input name="as_password" type="password" autocomplete="new-password" value="${esc(c.password || "")}"></label>
      <div ${T} class="switch-sides">
        <fieldset><legend>Transceivers</legend>
          <label class="count">Number of transceivers <input name="as_count" type="number" min="1" max="16" value="${cfg ? c.ports.length : 4}"></label>
          <div id="as-ports" data-values="${esc(JSON.stringify(cfg ? c.ports : switchRadios(name)))}"></div></fieldset>
        <fieldset><legend>Antennas</legend>
          <label class="count">Number of antennas <input name="as_ants" type="number" min="1" max="32" value="${c.antennas.length}"></label>
          <div id="as-antennas" data-values="${esc(JSON.stringify(c.antennas))}"></div></fieldset>
        <p class="note">Any transceiver can go to any antenna, one at a time. ShackHub never switches a transceiver that is transmitting, and keeps its PTT off while it switches.</p>
      </div>
      <label ${T}><span>Command: <span data-talk="mqtt">topic</span><span data-talk="http">path</span></span>
        <input name="as_set" value="${esc(c.set)}" spellcheck="false"></label>
      <label ${T}><span data-talk="mqtt">Message (empty = the antenna's number)</span><span data-talk="http">Body (optional; sends a POST, else GET)</span>
        <input name="as_payload" value="${esc(c.payload || "")}" spellcheck="false"></label>
      <label ${T}><span>Reports its position on: <span data-talk="mqtt">topic</span><span data-talk="http">path</span> (optional)</span>
        <input name="as_state" value="${esc(c.state || "")}" spellcheck="false"></label>
      <label ${T}>If the report is JSON: where the antenna is in it
        <input name="as_json" value="${esc(c.json || "")}" placeholder="/ports/{port}" pattern="/.*" title="starts with /" spellcheck="false"></label>
      <label ${T} class="check"><input type="checkbox" name="as_shared" ${c.shared ? "checked" : ""}> Several radios may use one antenna (receive splitter)</label>
      <p class="note" ${T}>In these, <code>{port}</code> becomes the number of the port (from 1), <code>{antenna}</code> the number of the antenna (from 1, 0 = none) and <code>{name}</code> its name (<code>off</code> = none). Reports may be a number or a name. Without a report ShackHub takes a switch as done once the command is out. Then add the switch to a panel: <b>Panels → Edit</b>.</p>`;
}
const switchRadios = (self) => Object.entries(app.profile?.endpoints || {}).filter(([n, e]) => n !== self && RADIO_KINDS.includes(e.kind)).map(([n]) => n);
function antennaSwitchEvents(f) {
  const box = $("#as-ports", f), radios = switchRadios(null);
  const choices = [...radios, ...Object.keys(app.profile?.selectors || {}).filter((s) => app.profile.selectors[s].every((x) => radios.includes(x))).map((s) => "$" + s)];
  // One field for each port of a side. What was entered comes back when the
  // number goes down and up again.
  const side = (count, box, field) => {
    const values = JSON.parse(box.dataset.values);
    const draw = () => {
      $$("select, input", box).forEach((el, i) => { values[i] = el.value; });
      const n = Math.min(+count.max, Math.max(1, Number(count.value) || 1));
      box.innerHTML = Array.from({ length: n }, (_, i) => `<label class="port"><b>${i + 1}</b> ${field(i, values[i])}</label>`).join("");
    };
    count.oninput = draw;
    draw();
  };
  side(f.as_count, box, (i, radio = "") => {
    const all = [...new Set([...choices, radio].filter(Boolean))].map((x) => [x, x]);
    return `<select name="as_port" aria-label="Transceiver ${i + 1}">${opts([["", "other, not in ShackHub"], ...all], radio)}</select>`;
  });
  side(f.as_ants, $("#as-antennas", f), (i, antenna) =>
    `<input name="as_antenna" required aria-label="Antenna ${i + 1}" value="${esc(antenna ?? `Antenna ${i + 1}`)}">`);
  let talk = switchTalk(f.as_url.value);
  const words = () => {
    const now = switchTalk(f.as_url.value);
    // Examples follow, what the user typed stays.
    if (now !== talk) for (const k of ["set", "payload", "state", "json"]) {
      const field = f["as_" + k];
      if (field.value === SWITCH_TALK[talk][k]) field.value = SWITCH_TALK[now][k];
    }
    talk = now;
    $$("[data-talk]", f).forEach((el) => el.classList.toggle("hidden", el.dataset.talk !== now));
  };
  f.as_url.oninput = words;
  words();
}

/// One row per radio endpoint: the accounts it reports to, its name in
/// Wavelog and an optional power formula.
// The QSY port of a Wavelog entry: its own, else the first one from 54321
// that no other Wavelog entry uses.
function qsyPort(name, c) {
  const own = /:(\d+)$/.exec(c?.qsy_listen || "");
  if (own) return own[1];
  const used = new Set(Object.entries(app.profile?.endpoints || {})
    .filter(([n, e]) => n !== name && e.kind === "wavelog" && e.qsy_listen !== "off")
    .map(([, e]) => (/:(\d+)$/.exec(e.qsy_listen || "127.0.0.1:54321") || [])[1]));
  let p = 54321;
  while (used.has(String(p))) p++;
  return String(p);
}

function wavelogRadioRows(self, c) {
  const radios = Object.entries(app.profile?.endpoints || {})
    .filter(([n, e]) => n !== self && RADIO_KINDS.includes(e.kind))
    .map(([n]) => n);
  if (!radios.length) return '<p class="muted">Add a radio first; it can then report to Wavelog.</p>';
  return `<div class="muted" style="margin-bottom:4px">Radios: the accounts each one reports to (comma separated, empty = not reported)</div>` +
    radios.map((r) => {
      const rc = (c.radios || {})[r] || {};
      return `<div class="form-grid" data-wl-row="${esc(r)}" style="grid-template-columns: 8em 1fr 1fr 1fr; align-items:end">
        <b>${esc(r)}</b>
        <label>Accounts <input name="wl_acc" value="${esc((rc.accounts || []).join(", "))}"></label>
        <label>Name in Wavelog <input name="wl_name" value="${esc(rc.name || "")}" placeholder="${esc(r)}"></label>
        <label>Power (W, formula) <input name="wl_power" value="${esc(rc.power || "")}" placeholder="= {radio.${esc(r)}.tx.power}"></label>
      </div>`;
    }).join("");
}

// A value name from a poll path: the last query value or path segment.
function pollName(path) {
  const [p, q] = path.split("?");
  const last = (q ? q.split("&").pop().split("=").pop() : p.split("/").filter(Boolean).pop()) || "value";
  return decodeURIComponent(last).replace(/[^A-Za-z0-9_]+/g, "_").replace(/^_+|_+$/g, "").toLowerCase() || "value";
}

function endpointFromForm(f) {
  const t = f.type.value, rt = RADIO_TYPES[t];
  const base = { ...(dev.editing?.base || {}) };
  if (base.kind !== rt.kind) for (const key of Object.keys(base)) delete base[key];
  const c = { ...base, kind: rt.kind };
  if (["rigctld", "kenwood", "icom"].includes(rt.kind)) Object.assign(c, { audio: f.audio.value || undefined, audio_out: f.audio_out.value || undefined });
  const val = (n) => f[n].value.trim();
  switch (t) {
    case "tci": c.url = val("url"); break;
    case "rigctld": c.address = val("address"); break;
    case "rotctld": c.address = val("address"); break;
    case "antenna_genius": c.address = val("address"); break;
    case "antenna_switch": {
      const some = (n) => val(n) || undefined;
      Object.assign(c, { url: val("as_url"), username: some("as_user"), password: f.as_password.value || undefined,
        antennas: $$("[name=as_antenna]", f).map((x) => x.value.trim()), ports: $$("[name=as_port]", f).map((s) => s.value),
        set: val("as_set"), payload: some("as_payload"), state: some("as_state"), json: some("as_json"), shared: f.as_shared.checked || undefined });
      break;
    }
    case "logger": {
      const l = val("listen").split(/[\s,]+/).filter(Boolean);
      c.send_to = val("send_to") || undefined; c.send_as = c.send_to && f.send_as.value !== "n1mm" ? f.send_as.value : undefined;
      c.listen = l.length === 1 ? l[0] : l; c.my_locator = val("my_locator") || null; break;
    }
    case "dx_cluster":
      c.address = val("dx_address"); c.call = val("dx_call").toUpperCase(); c.password = f.dx_password.value || undefined;
      c.max_age_min = Number(f.dx_age.value) || 30; c.send_spots = f.dx_send.checked || undefined;
      c.commands = f.dx_commands.value.split("\n").map((x) => x.trim()).filter(Boolean);
      break;
    case "wavelog": {
      c.url = val("wl_url");
      c.accounts = {};
      for (const line of f.wl_accounts.value.split("\n")) {
        const m = line.match(/^\s*([^=\s,]+)\s*=\s*(\S+)\s*$/);
        if (m) c.accounts[m[1]] = { token: m[2] };
      }
      c.radios = {};
      $$("[data-wl-row]", f).forEach((row) => {
        const accts = $("input[name=wl_acc]", row).value.split(/[\s,]+/).filter(Boolean);
        const nm = $("input[name=wl_name]", row).value.trim();
        const pw = $("input[name=wl_power]", row).value.trim();
        if (!accts.length && !nm && !pw) return;
        const base = (dev.editing?.base?.radios || {})[row.dataset.wlRow] || {};
        c.radios[row.dataset.wlRow] = { ...base, accounts: accts, name: nm || null, power: pw || null };
      });
      c.qsy_listen = val("qsy_listen") || "127.0.0.1:" + qsyPort(f.name?.value.trim(), {});
      c.cat_url = val("cat_url") || null;
      c.qsy_secret = val("qsy_secret") || null;
      c.insecure = f.insecure.checked;
      break;
    }
    case "rigctld_server":
      c.radio = f.pradio.value; c.listen = val("plisten"); c.allow_ptt = f.pptt.checked;
      c.allow = val("pallow").split(/[\s,]+/).filter(Boolean);
      if (!c.allow.length) delete c.allow;
      break;
    case "mqtt": c.url = val("murl"); c.username = val("username") || null; c.password = f.password.value || null; break;
    case "http": {
      c.base_url = val("base_url"); c.username = val("husername") || null; c.password = f.hpassword.value || null;
      c.headers = {};
      for (const line of f.hheaders.value.split("\n")) {
        const i = line.indexOf(":");
        if (i > 0) c.headers[line.slice(0, i).trim()] = line.slice(i + 1).trim();
      }
      c.poll = f.hpoll.value.split("\n").map((l) => l.trim().split(/\s+/)).filter((w) => w.length >= 2 && w[0]).map((w) => {
        // A line that starts with the path has no name: make one from it.
        if (w[0].startsWith("/") || /^https?:/.test(w[0])) w.unshift(pollName(w[0]));
        const p = { name: w[0], path: w[1] };
        for (const x of w.slice(2)) { if (/^\d+$/.test(x)) p.interval_ms = Number(x); else p.json = x; }
        return p;
      });
      break;
    }
    case "icom":
      c.civ_address = f.civ.value; c.max_power_w = Number(f.max_power.value) || 100;
      if (f.conn.value === "serial") { c.serial = { port: f.sport.value, baud: Number(f.baud.value) }; c.address = null; }
      else { c.address = val("address"); c.serial = null; }
      break;
    default:
      c.dialect = rt.dialect;
      if (f.conn.value === "serial") { c.serial = { port: f.sport.value, baud: Number(f.baud.value) }; c.address = null; }
      else { c.address = val("address"); c.serial = null; }
  }
  return c;
}

async function testEndpoint() {
  const f = $("#dev-form"), out = $(".test", f);
  out.className = "test"; out.textContent = "Connecting…";
  const r = await api("POST", "/api/endpoints/test", endpointFromForm(f));
  const d = r.ok ? r.data : { ok: false, detail: "the bridge did not answer" };
  out.className = "test " + (d.ok ? "ok" : "bad");
  out.innerHTML = (d.ok ? "✓ " : "✗ ") + esc(d.detail) + (d.freq ? `<span class="freq">${esc(fmtFreq(d.freq))} Hz</span>` : "");
}

$("#dev-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = e.target, msg = $(".msg", f);
  if (!f.reportValidity()) return;
  const section = dev.editing.section;
  const name = f.elements.name.value.trim();
  const body = section === "surfaces" ? surfaceFromForm(f) : endpointFromForm(f);
  body.enabled = f.elements.enabled.checked;
  msg.className = "msg"; msg.textContent = "Saving…";
  const r = await api("PUT", `/api/${section}/${encodeURIComponent(name)}`, body);
  if (r.ok && r.data.ok) {
    f.classList.add("hidden");
    const isNew = !dev.editing.name;
    setMsg($("#dev-msg"), true, `Saved “${name}”. ${section === "surfaces" ? "It connects as soon as the device is there." : "Connecting…"}`);
    await refreshProfile();
    if (section === "surfaces" && isNew && startersFor(body).length) openStarterForm(name);
    else if (section === "endpoints" && dev.pendingStarter) openStarterForm(dev.pendingStarter, name);
  } else {
    setMsg(msg, false, r.data?.message || r.data || "not saved");
  }
});
$("#dev-form").addEventListener("click", (e) => {
  const act = e.target.dataset?.act;
  if (act === "cancel") $("#dev-form").classList.add("hidden");
  if (act === "test") testEndpoint();
  if (act === "apply-starter") applyStarter();
  if (act === "add-radio") openRadioForm(null, null);
  if (act === "cancel") dev.pendingStarter = null;
});

$("#tab-devices").addEventListener("click", async (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  if (b.dataset.addMidi !== undefined) {
    const p = b.dataset.addMidi, g = guessProfile(p);
    const base = g === "xtouch-one" ? "xtouch_one" : g ? "xtouch" : slug(p);
    openSurfaceForm(null, { kind: "midi", port: p, profile: g || null });
    $("#dev-form").elements.name.value = freeName(base);
    return;
  }
  if (b.dataset.addSerial !== undefined) {
    openRadioForm(null, null);
    const f = $("#dev-form");
    f.type.value = "yaesu"; f.type.onchange(); f.conn.value = "serial"; f.conn.onchange();
    f.sport.value = b.dataset.addSerial;
    return;
  }
  const row = b.closest(".dev[data-name]");
  if (!row) return;
  const name = row.dataset.name, kind = row.dataset.kind;
  if (b.dataset.act === "starter") { openStarterForm(name); return; }
  if (b.dataset.act === "on" || b.dataset.act === "off") {
    const r = await api("PUT", `/api/devices/${encodeURIComponent(name)}/enabled`, b.dataset.act === "on");
    setMsg($("#dev-msg"), r.ok && r.data.ok, r.data?.message || "not changed");
    if (r.ok) refreshProfile();
    return;
  }
  if (b.dataset.act === "edit") {
    if (app.profile.surfaces?.[name]?.kind === "web") {
      showTab("panels");
      panels.select(name);
      panelEditor.open(name);
    } else if (kind === "surface") openSurfaceForm(name, app.profile.surfaces[name]);
    else openRadioForm(name, app.profile.endpoints[name]);
  } else if (b.dataset.act === "remove") {
    if (!confirm(`Remove “${name}” from the profile? A copy of the old file is kept as .yaml.bak.`)) return;
    const web = app.profile.surfaces?.[name]?.kind === "web"; // with its mappings
    const r = await api("DELETE", `/api/${web ? "panels" : kind === "surface" ? "surfaces" : "endpoints"}/${encodeURIComponent(name)}`);
    setMsg($("#dev-msg"), r.ok && r.data.ok, r.data?.message || "not removed");
    if (r.ok) refreshProfile();
  }
});
$("#dev-add-ctl").onclick = () => { openSurfaceForm(null, null); };
$("#dev-add-radio").onclick = () => { openRadioForm(null, null); };
$("#dev-refresh").onclick = loadDevicePorts;
// Plugged-in controllers appear without a click.
setInterval(() => {
  if ($("#tab-devices").classList.contains("active") && !document.hidden) loadDevicePorts();
}, 3000);

function openStarterForm(surface, preferEndpoint) {
  const c = app.profile?.surfaces?.[surface];
  const list = startersFor(c);
  const eps = Object.keys(app.profile?.endpoints || {}).sort();
  const f = $("#dev-form");
  dev.editing = { section: "starter", name: surface };
  const note = (t) => t?.notes ? `<div class="preview"><b>Before you start</b>\n${esc(t.notes)}</div>` : "";
  if (!eps.length) {
    dev.pendingStarter = surface;
    f.innerHTML = `<h2>Ready-made mappings for ${esc(surface)}</h2>
      <p>There are ready-made mappings for this controller. They need a radio: add yours first, they are offered again right after.</p>
      ${note(list[0])}
      <div class="actions"><button type="button" class="primary" data-act="add-radio">Add radio</button>
      <button type="button" data-act="cancel">Later</button></div>`;
    f.classList.remove("hidden");
    return;
  }
  dev.pendingStarter = null;
  const ep = preferEndpoint && eps.includes(preferEndpoint) ? preferEndpoint : eps[0];
  // Templates made for the same kind of radio first.
  const rank = (t, e) => {
    const cfg = app.profile.endpoints[e] || {};
    return t.endpoint_kind === cfg.kind ? (t.dialect && t.dialect !== cfg.dialect ? 1 : 0) : 2;
  };
  const fill = () => {
    const e = f.endpoint.value;
    const sorted = [...list].sort((a, b) => rank(a, e) - rank(b, e));
    f.template.innerHTML = opts(sorted.map((t) => [t.id, `${t.title} (${t.mappings} mappings)`]), sorted[0]?.id);
    showNotes();
  };
  const showNotes = () => {
    const t = list.find((x) => x.id === f.template.value);
    $("#starter-notes").innerHTML = note(t) || '<p class="note">No setup notes.</p>';
  };
  f.innerHTML = `<h2>Ready-made mappings for ${esc(surface)}</h2>
    <p class="muted small">Adds a complete set of mappings and LED/display feedback for this controller to your profile. You can change or remove each one in the Mappings tab later.</p>
    <div class="form-grid">
      <label>Radio <select name="endpoint">${opts(eps.map((e) => [e, e]), ep)}</select></label>
      <label>Mappings <select name="template"></select></label>
    </div>
    <div id="starter-notes"></div>
    <div class="actions" style="margin-top:14px">
      <button type="button" class="primary" data-act="apply-starter">Add mappings</button>
      <button type="button" data-act="cancel">No thanks</button>
      <span class="msg"></span>
    </div>`;
  f.endpoint.onchange = fill;
  f.template.onchange = showNotes;
  fill();
  f.classList.remove("hidden");
  f.scrollIntoView({ behavior: "smooth", block: "nearest" });
}

async function applyStarter() {
  const f = $("#dev-form"), msg = $(".msg", f);
  msg.className = "msg"; msg.textContent = "Adding…";
  const r = await api("POST", `/api/starters/${encodeURIComponent(f.template.value)}`,
    { surface: dev.editing.name, endpoint: f.endpoint.value });
  if (r.ok && r.data.ok) {
    f.classList.add("hidden");
    setMsg($("#dev-msg"), true, r.data.message[0].toUpperCase() + r.data.message.slice(1) + ". See the Mappings tab.");
    refreshProfile();
  } else setMsg(msg, false, r.data?.message || "not added");
}

function debounce(fn, ms) { let t; return (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); }; }

// ---- connect / drop notices
function toast(cls, title, detail) {
  const box = $("#toasts");
  const d = document.createElement("div");
  d.className = "toast " + cls;
  d.innerHTML = `${esc(title)}${detail ? `<span class="small">${esc(detail)}</span>` : ""}`;
  box.append(d);
  while (box.children.length > 4) box.firstChild.remove();
  setTimeout(() => d.remove(), cls === "down" ? 9000 : 4000);
}
function statusChanged(name, before, after) {
  if (!before || before.up === after.up) return;
  if (after.up) toast("up", `${name} connected`);
  else toast("down", `${name} is not connected`, after.detail);
  // a controller plugged in or out: update the list of ports
  if (after.kind === "surface" && $("#tab-devices").classList.contains("active")) loadDevicePorts();
}

// ---------------------------------------------------------------- radio selector

function renderSelector() {
  const body = $("#sel-body");
  if (!body || !app.profile) return;
  const eps = app.profile.endpoints || {};
  const radios = Object.keys(eps).filter((n) => RADIO_KINDS.includes(eps[n].kind)).sort();
  const list = app.profile.selectors?.radio || [];
  if (radios.length < 2 && !list.length) {
    body.innerHTML = '<div class="empty">Add a second radio under “Radios and services” to switch the controls between radios.</div>';
    return;
  }
  const active = app.state.get("var.radio");
  // Radios in the selector first, in their order, then the others.
  const order = [...list, ...radios.filter((r) => !list.includes(r))];
  const fixed = fixedRadioUses(list);
  body.innerHTML = `
    ${list.length ? `<div class="sel-radios"><span class="muted">Active radio:</span>
      ${list.map((r) => `<button class="small${r === active ? " active" : ""}" data-sel-pick="${esc(r)}">${esc(r)}</button>`).join("")}</div>` : ""}
    <div class="sel-list">${order.map((r, i) => `<label><input type="checkbox" data-sel-radio="${esc(r)}"${list.includes(r) ? " checked" : ""}>
      ${esc(r)} <span class="muted small">${esc(endpointSummary(eps[r] || { kind: "?" })[0])}${i === 0 && list.includes(r) ? " · active at start" : ""}</span>
      ${i > 0 ? `<button type="button" class="small" data-sel-up="${esc(r)}" title="Move up">▲</button>` : ""}</label>`).join("")}</div>
    <div class="actions">
      <button class="primary small" data-sel="save">${list.length ? "Save radios" : "Use these radios"}</button>
      ${list.length ? '<button class="small" data-sel="learn">Learn the switch button</button>' : ""}
      ${list.length && fixed ? `<button class="small" data-sel="follow" title="radio.NAME.… becomes radio.$radio.… in mappings and feedback">Let ${fixed} mapping${fixed > 1 ? "s" : ""} follow the selection</button>` : ""}
      ${list.length ? '<button class="small danger" data-sel="remove">Remove selector</button>' : ""}
    </div>`;
  body.dataset.order = JSON.stringify(order);
}

// Mappings and feedback rules that name one of these radios directly.
function fixedRadioUses(list) {
  if (!list.length) return 0;
  const re = new RegExp(`radio\\.(${list.map((r) => r.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|")})\\.`);
  const all = [...(app.profile.mappings || []), ...(app.profile.feedback || [])];
  return all.filter((x) => re.test(JSON.stringify(x))).length;
}

// Rewrite `radio.<name>.` to `radio.$radio.` in the mappings and feedback
// sections of the profile text (endpoints and the rest stay as they are).
function followSelection(text, list) {
  const re = new RegExp(`radio\\.(${list.map((r) => r.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|")})\\.`, "g");
  let section = "";
  return text.split("\n").map((l) => {
    const top = l.match(/^([A-Za-z_][\w-]*)\s*:/);
    if (top) section = top[1];
    return section === "mappings" || section === "feedback" ? l.replace(re, "radio.$$radio.") : l;
  }).join("\n");
}

$("#radio-summary").addEventListener("click", async (e) => {
  const b = e.target.closest("button[data-wl]");
  if (!b) return;
  const { wl, wlRadio, wlAcct } = b.dataset;
  const ep = app.profile?.endpoints?.[wl] || {};
  const cur = String(app.state.get(`radio.${wl}.assign.${wlRadio}`) ?? (ep.radios?.[wlRadio]?.accounts || []).join(","))
    .split(",").filter(Boolean);
  const next = cur.includes(wlAcct) ? cur.filter((a) => a !== wlAcct) : [...cur, wlAcct];
  await api("PUT", "/api/state/" + encodeURIComponent(`radio.${wl}.assign.${wlRadio}`), next.join(","));
});

$("#sel-card").addEventListener("click", async (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  const msg = $("#sel-msg");
  const body = $("#sel-body");
  if (b.dataset.selPick) {
    const r = await api("PUT", "/api/state/var.radio", b.dataset.selPick);
    if (!r.ok) setMsg(msg, false, "could not switch");
    return;
  }
  if (b.dataset.selUp) {
    e.preventDefault();
    const order = JSON.parse(body.dataset.order || "[]");
    const i = order.indexOf(b.dataset.selUp);
    if (i > 0) [order[i - 1], order[i]] = [order[i], order[i - 1]];
    const checked = new Set($$("[data-sel-radio]", body).filter((c) => c.checked).map((c) => c.dataset.selRadio));
    const sel = app.profile.selectors || (app.profile.selectors = {});
    sel.radio = order.filter((r) => checked.has(r));
    renderSelector();
    setMsg(msg, true, "Order changed; press “Save radios” to keep it.");
    return;
  }
  const list = JSON.parse(body.dataset.order || "[]")
    .filter((r) => $$("[data-sel-radio]", body).some((c) => c.checked && c.dataset.selRadio === r));
  switch (b.dataset.sel) {
    case "save": {
      if (list.length < 2) { setMsg(msg, false, "Tick at least two radios."); return; }
      const r = await api("PUT", "/api/selectors/radio", list);
      setMsg(msg, r.ok && r.data.ok, r.data?.message || "not saved");
      if (r.ok) refreshProfile();
      break;
    }
    case "remove": {
      const r = await api("DELETE", "/api/selectors/radio");
      setMsg(msg, r.ok && r.data.ok, r.data?.ok ? "Selector removed." : r.data?.message || "not removed");
      if (r.ok) refreshProfile();
      break;
    }
    case "follow": {
      const t = await api("GET", "/api/profile/yaml", undefined, true);
      if (!t.ok) { setMsg(msg, false, String(t.data)); return; }
      const next = followSelection(t.data, app.profile.selectors?.radio || []);
      if (next === t.data) { setMsg(msg, true, "Nothing to change."); return; }
      const r = await api("PUT", "/api/profile/yaml", next, true);
      setMsg(msg, r.ok && r.data?.ok !== false, r.data?.message || "Mappings now follow the selected radio.");
      if (r.ok) refreshProfile();
      break;
    }
    case "learn":
      showTab("mappings");
      startLearn();
      app.learning.preset = "select";
      break;
  }
});

if (panels.only) showTab("panels");
else if (location.hash.length > 1) showTab(location.hash.slice(1));
window.addEventListener("hashchange", () => {
  const t = location.hash.slice(1);
  if (t && $("#tab-" + t) && !$("#tab-" + t).classList.contains("active")) showTab(t);
});
checkLogin().then((ok) => { if (ok) connect(); });

// --- Web UI address ------------------------------------------------------
const SRV_CHOICES = [
  ["local", "This computer only", (port) => `127.0.0.1:${port}`],
  ["lan", "Whole network (other computers, tablets, phones)", (port) => `0.0.0.0:${port}`],
  ["custom", "Custom address", null],
];

function splitAddr(addr) {
  const port = addr.split(":").pop() || "8737";
  return { host: addr.slice(0, addr.length - port.length - 1), port };
}

async function loadServer() {
  const r = await api("GET", "/api/server");
  if (!r.ok) return;
  const d = r.data, inUse = d.in_use;
  const { host } = splitAddr(inUse);
  const kind = host === "127.0.0.1" || host === "[::1]" ? "local"
    : host === "0.0.0.0" || host === "[::]" ? "lan" : "custom";
  const open = kind !== "local";
  $("#srv-body").innerHTML = `
    <p>Listening on <code>${esc(inUse)}</code>${open && d.lan_url ? ` — open it from other devices at <a href="${esc(d.lan_url)}">${esc(d.lan_url)}</a>` : ""}.</p>
    <div class="srv-choices">${SRV_CHOICES.map(([k, label]) =>
      `<label><input type="radio" name="srv-kind" value="${k}" ${k === kind ? "checked" : ""}> ${esc(label)}</label>`).join("")}
    </div>
    <label>Address <input id="srv-addr" value="${esc(inUse)}" placeholder="0.0.0.0:8737" size="22"></label>
    <button id="srv-save" class="primary">Save and switch</button>
    <p class="muted small">${app.me.auth ? "Accounts are set up: everyone has to log in (see Accounts below)." : "There is no login yet: anyone who can reach this address can operate the radio, including PTT. Add an account below before you open it to the network."} For HTTPS put a reverse proxy in front (also on a subpath, see the README). The setting is saved in the profile (<code>server: { listen: … }</code>) and used from now on.${d.flag ? ` The bridge was started with <code>--listen ${esc(d.flag)}</code>, which wins at the next start.` : ""}</p>`;
  document.querySelectorAll("input[name=srv-kind]").forEach((el) => el.addEventListener("change", () => {
    const c = SRV_CHOICES.find(([k]) => k === el.value);
    const p = splitAddr($("#srv-addr").value).port.replace(/\D/g, "") || "8737";
    if (c[2]) $("#srv-addr").value = c[2](p);
    else $("#srv-addr").focus();
  }));
  $("#srv-save").addEventListener("click", saveServer);
}

$("#region").addEventListener("change", async () => {
  const r = await api("PUT", "/api/region", Number($("#region").value));
  setMsg($("#region-msg"), r.ok && r.data.ok, r.ok && r.data.ok ? "Saved" : r.data.message || r.data);
  refreshProfile();
});

async function saveQrz(username, password) {
  const m = $("#qrz-msg");
  setMsg(m, true, username ? "Asking QRZ.com…" : "Removing…");
  const r = await api("PUT", "/api/qrz", { username, password });
  const ok = r.ok && r.data.ok;
  setMsg(m, ok, r.data?.message || r.data || "No answer from ShackHub");
  if (ok) await refreshProfile();
  if (ok) drawQrz();
}
$("#qrz-form").addEventListener("submit", (e) => {
  e.preventDefault();
  const f = e.target, user = f.username.value.trim();
  if (!user) return setMsg($("#qrz-msg"), false, "Enter the user name");
  saveQrz(user, f.password.value);
});
$("#qrz-remove").addEventListener("click", () => saveQrz("", ""));
function drawQrz() {
  const f = $("#qrz-form"), q = app.profile?.qrz;
  f.username.value = q?.username || "";
  f.password.value = "";
  f.password.placeholder = q ? "unchanged" : "";
  $("#qrz-remove").classList.toggle("hidden", !q);
}

// The settings that are in the profile, once it is here.
function fromProfile() {
  $("#region").value = app.profile?.iaru_region || 1;
  if (!$("#qrz-form").contains(document.activeElement)) drawQrz();
  drawPorts();
}
// Antenna switch ports and their radios: those of the profile, and those on
// panels, which are changed there.
function drawPorts() {
  const p = app.profile || {}, eps = p.endpoints || {}, body = $("#ports-body");
  const own = Object.entries(p.antenna_ports || {});
  const radios = Object.keys(eps).filter((n) => RADIO_KINDS.includes(eps[n].kind));
  const choices = [...radios, ...Object.keys(p.selectors || {}).filter((s) => p.selectors[s].every((x) => radios.includes(x))).map((s) => "$" + s)];
  const genius = Object.keys(eps).filter((n) => eps[n].kind === "antenna_genius")
    .flatMap((g) => ["a", "b"].map((x) => [`radio.${g}.port.${x}.ant`, `Antenna Genius ${g}, port ${x.toUpperCase()}`]));
  const line = (name, r, buttons) => `<div class="dev"><span class="dot up"></span><div><b>${esc(name)}</b> <span class="muted">${esc(r.radio)} · <code>${esc(r.key)}</code>${r.shows ? ` · reports on <code>${esc(r.shows)}</code>` : ""}</span></div><div class="dev-actions">${buttons}</div></div>`;
  const switchKey = (k) => /^radio\.[^.]+\.port\.\d+\.ant$/.test(k);
  const panelRows = Object.entries(p.surfaces || {}).filter(([, s]) => s.kind === "web").flatMap(([n, s]) =>
    Object.values(s.controls || {}).flatMap((c) => (c.rows || []).filter((r) => r.radio && !switchKey(r.key)).map((r) => line(r.name, r, `<span class="muted small">on panel ${esc(s.title || n)}</span>`))));
  // Those of an antenna switch in Devices come with it.
  const builtIn = Object.entries(eps).filter(([, e]) => e.kind === "antenna_switch").flatMap(([n, e]) =>
    e.ports.map((radio, i) => radio && line(`${n}, port ${i + 1}`, { radio, key: `radio.${n}.port.${i + 1}.ant` }, `<span class="muted small">set in Devices</span>`)).filter(Boolean));
  panelRows.push(...builtIn);
  body.innerHTML = `${own.length || panelRows.length ? `<div class="dev-list">${own.map(([n, r]) => line(n, r, `<button data-port-edit="${esc(n)}">Edit</button><button data-port-del="${esc(n)}">Remove</button>`)).join("")}${panelRows.join("")}</div>` : ""}
    ${choices.length ? `<form id="port-form" class="form-grid" autocomplete="off">
      <label>Port <input name="name" required placeholder="e.g. 4x4 port 1"></label>
      <label>Radio <select name="radio">${choices.map((c) => `<option>${esc(c)}</option>`).join("")}</select></label>
      <label>Switched by <input name="key" required list="port-keys" placeholder="e.g. var.antenna_1" spellcheck="false"></label>
      <label>Reports its antenna on <input name="shows" list="key-list" placeholder="optional" spellcheck="false"></label>
      <datalist id="port-keys">${genius.map(([k, t]) => `<option value="${esc(k)}">${esc(t)}</option>`).join("")}</datalist>
      <div class="actions"><button type="submit" class="primary">Save port</button></div>
    </form>` : `<p class="muted">Add a radio in Devices first.</p>`}`;
  const done = async (r) => {
    const ok = r.ok && r.data.ok;
    setMsg($("#ports-msg"), ok, ok ? "Saved" : r.data.message || r.data);
    if (ok) { await refreshProfile(); drawPorts(); }
  };
  const url = (n) => "/api/antenna-ports/" + encodeURIComponent(n);
  const f = $("#port-form");
  f?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const shows = f.shows.value.trim();
    done(await api("PUT", url(f.name.value.trim()), { radio: f.radio.value, key: f.key.value.trim(), ...(shows ? { shows } : {}) }));
  });
  body.querySelectorAll("[data-port-edit]").forEach((b) => b.addEventListener("click", () => {
    const [n, r] = own.find(([x]) => x === b.dataset.portEdit);
    f.name.value = n; f.radio.value = r.radio; f.key.value = r.key; f.shows.value = r.shows || "";
    f.key.focus();
  }));
  body.querySelectorAll("[data-port-del]").forEach((b) => b.addEventListener("click", async () => done(await api("DELETE", url(b.dataset.portDel)))));
}

async function saveServer() {
  const addr = $("#srv-addr").value.trim();
  const r = await api("PUT", "/api/server", { listen: addr });
  setMsg($("#srv-msg"), r.ok && r.data.ok, r.data.message || r.data);
  if (!(r.ok && r.data.ok)) return;
  // The server moves in a moment; go to the new address if this page
  // would not be served there any more.
  const { host, port } = splitAddr(addr);
  const anyHost = host === "0.0.0.0" || host === "[::]";
  const here = location.hostname;
  const loopback = here === "localhost" || here === "127.0.0.1" || here === "[::1]";
  // Behind a reverse proxy the page stays where it is: the proxy has to be
  // pointed at the new address.
  const proxied = location.protocol === "https:" || location.pathname !== "/";
  const stillHere = proxied || port === (location.port || "80")
    && (anyHost || host === here || (loopback && (host === "127.0.0.1" || host === "[::1]")));
  setTimeout(() => {
    if (stillHere) loadServer();
    else location.href = `${location.protocol}//${anyHost ? here : host}:${port}/`;
  }, 1500);
}

// ---------------------------------------------------------------- accounts
async function loadUsers() {
  const body = $("#users-body");
  if (app.me.role !== "admin") { $("#users-card").classList.add("hidden"); return; }
  $("#users-card").classList.remove("hidden");
  const r = await api("GET", "/api/users");
  if (!r.ok) { body.textContent = r.data.message || r.data; return; }
  const users = r.data;
  const rows = users.map((u) => `<div class="dev"><span class="dot ${u.role === "admin" ? "up" : ""}"></span>
      <div><b>${esc(u.name)}</b> <span class="muted">${esc(u.role)}${u.tx ? " · may transmit" : ""}${app.me.user === u.name ? " · you" : ""}</span></div>
      <div class="dev-actions"><button data-user-edit="${esc(u.name)}">Edit</button><button data-user-del="${esc(u.name)}">Remove</button></div></div>`).join("");
  body.innerHTML = `${users.length ? `<div class="dev-list">${rows}</div>` : `<p class="note">No accounts: the web UI is open to everyone who can reach it. The first account you add must be an admin; after that everyone logs in.</p>`}
    <form id="user-form" class="form-grid" autocomplete="off">
      <label>Name <input name="name" required pattern="[A-Za-z0-9._\\-]+" placeholder="e.g. dl1abc"></label>
      <label>Role <select name="role">
        <option value="viewer">Viewer: watch only</option>
        <option value="operator" ${users.length ? "selected" : ""}>Operator: operate the radios</option>
        <option value="admin" ${users.length ? "" : "selected"}>Admin: everything, incl. setup</option></select></label>
      <label><input type="checkbox" name="tx" ${users.length ? "" : "checked"}> May transmit (PTT, tune)</label>
      <label>Password <input name="password" type="password" autocomplete="new-password" placeholder="at least 8 characters"></label>
      <div class="actions"><button type="submit" class="primary">Save account</button></div>
    </form>`;
  const f = $("#user-form");
  f.addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = f.name.value.trim();
    const r = await api("PUT", "/api/users/" + encodeURIComponent(name),
      { role: f.role.value, tx: f.tx.checked, password: f.password.value || null });
    setMsg($("#users-msg"), r.ok && r.data.ok, r.data.message || r.data);
    if (r.ok && r.data.ok) { f.password.value = ""; await checkLogin(); loadUsers(); loadServer(); }
  });
  body.querySelectorAll("[data-user-edit]").forEach((b) => b.addEventListener("click", () => {
    const u = users.find((x) => x.name === b.dataset.userEdit);
    f.name.value = u.name; f.role.value = u.role; f.tx.checked = u.tx;
    f.password.placeholder = "leave empty to keep the password";
    f.password.focus();
  }));
  body.querySelectorAll("[data-user-del]").forEach((b) => b.addEventListener("click", async () => {
    const r = await api("DELETE", "/api/users/" + encodeURIComponent(b.dataset.userDel));
    setMsg($("#users-msg"), r.ok && r.data.ok, r.data.message || r.data);
    if (r.ok && r.data.ok) { await checkLogin(); loadUsers(); loadServer(); }
  }));
}
