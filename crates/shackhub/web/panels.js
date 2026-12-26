// SPDX-License-Identifier: GPL-3.0-or-later
// Panels tab: web panels with buttons, faders and displays. Loaded before
// app.js; uses its `app`, `$` and `fmtFreq`.
"use strict";

const panels = (() => {
  const ALIVE_MS = 500; // the bridge lets go after 2 s of silence
  const SEND_MS = 40; // at most this often while dragging
  let shows = {}; // panel -> control -> what the bridge says
  let name = null; // panel on screen
  let drawn = ""; // layout and rights on screen
  let visible = false;
  let online = false;
  let noteTimer = 0;
  const views = new Map(); // control -> { el, show(s) }
  const held = new Map(); // control -> function that lets go

  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  };

  // ---------------------------------------------------------- the profile
  function all() {
    const p = app.profile || {};
    const off = new Set(p.disabled || []);
    const out = {};
    for (const [n, s] of Object.entries(p.surfaces || {})) {
      if (s.kind === "web" && !off.has(n)) out[n] = { surface: s, mappings: p.mappings || [] };
    }
    const own = p.builtin_panel;
    if (own) out[own.name] = { surface: own.surface, mappings: own.mappings, builtin: true };
    return out;
  }
  function mapped(panel, control) {
    const of = (v, x) => (Array.isArray(v) ? v.includes(x) : v === x);
    return panel.mappings.filter((m) => of(m.input.surface, name) && m.input.control === control);
  }
  const transmits = (maps) => /\.tx\.(ptt|tune)"/.test(JSON.stringify(maps.map((m) => m.action ?? m)));

  // ---------------------------------------------------------- to the bridge
  function send(msg) {
    if (app.ws && app.ws.readyState === 1) app.ws.send(JSON.stringify(msg));
  }
  const input = (control, what) => send({ t: "panel", panel: name, control, ...what });
  function letGo() {
    for (const release of [...held.values()]) release();
  }
  const onScreen = () => visible && !document.hidden;
  setInterval(() => { if (onScreen() && online) send({ t: "alive" }); }, ALIVE_MS);
  document.addEventListener("visibilitychange", () => { if (document.hidden) letGo(); });
  window.addEventListener("pagehide", letGo);
  window.addEventListener("blur", letGo);

  // ---------------------------------------------------------- numbers
  function sUnits(dbm) {
    if (dbm > -72) return `S9+${Math.round(dbm + 73)}`;
    return `S${Math.max(0, Math.min(9, Math.round((dbm + 127) / 6)))}`;
  }
  function number(c, value) {
    if (typeof value !== "number") return value === undefined || value === null ? "–" : String(value);
    if (c.unit === "dBm" && c.type === "meter") return sUnits(value);
    const [lo, hi] = c.range || [0, 1];
    if (!c.range && !c.unit) return Math.round(value * 100) + " %";
    const digits = Math.abs(hi - lo) <= 10 ? 1 : 0;
    return value.toFixed(digits) + (c.unit ? " " + c.unit : "");
  }

  // ---------------------------------------------------------- controls
  function button(id, c, ctx) {
    const e = el("button", "pc pc-button");
    e.type = "button";
    const label = el("span", "pc-label", c.label ?? id);
    const text = el("span", "pc-text");
    e.append(label, text);
    if (c.type === "switch") e.classList.add("pc-switch");
    const release = () => {
      if (!held.delete(id)) return;
      e.classList.remove("down");
      input(id, { press: false });
    };
    const press = () => {
      if (held.has(id)) return;
      held.set(id, release);
      e.classList.add("down");
      input(id, { press: true });
    };
    if (ctx.enabled) {
      e.addEventListener("pointerdown", (ev) => {
        if (ev.button !== 0) return;
        e.setPointerCapture(ev.pointerId);
        press();
      });
      for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) e.addEventListener(t, release);
      // Keyboard: a short press. Not for transmitting, where a key press
      // that lands on the wrong button would key the radio.
      e.addEventListener("click", (ev) => { if (ev.detail === 0 && !ctx.tx) { press(); release(); } });
    }
    e.addEventListener("contextmenu", (ev) => ev.preventDefault());
    return {
      el: e,
      show(s) {
        // A button with a state has it in its color; on/off need no words.
        const plain = typeof s.value === "boolean" && /^(on|off|true|false)$/i.test(s.text ?? "");
        text.textContent = s.text === undefined || plain ? "" : s.text;
        e.classList.toggle("on", !!s.on && (typeof s.value === "boolean" || c.type === "switch"));
        e.classList.toggle("blink", !!s.blink);
      },
    };
  }

  // Fader and knob: dragging moves from where it is, so that touching one
  // by accident changes nothing.
  function slider(id, c, ctx) {
    const knob = c.type === "knob";
    const relative = ctx.maps.some((m) => m.control && m.control.kind === "relative");
    const upright = knob || c.size?.[1] > (c.size?.[0] ?? 1);
    const e = el("div", `pc pc-${c.type}${upright && !knob ? " upright" : ""}`);
    const value = el("span", "pc-value", "–");
    const track = el("div", "pc-track");
    track.append(el("i"));
    const head = el("div", "pc-head");
    head.append(el("span", "pc-label", c.label ?? id), value);
    e.append(head, track);
    let last = {}, pos, sent = 0, timer = 0, hold = 0, drag = null, wheel = 0;
    const draw = (p) => { if (p !== undefined) e.style.setProperty("--pos", p); };
    const fromBridge = () => {
      pos = last.pos;
      draw(pos ?? 0);
      e.classList.toggle("unknown", pos === undefined && !relative);
      value.textContent = last.text && typeof last.value !== "number" ? last.text
        : c.range || c.unit ? number(c, last.value)
          : pos === undefined ? "–" : Math.round(pos * 100) + " %";
    };
    const flush = () => { timer = 0; sent = Date.now(); input(id, { value: pos }); };
    const move = (p) => {
      pos = Math.max(0, Math.min(1, p));
      draw(pos);
      const [lo, hi] = c.range || [0, 1];
      value.textContent = c.range ? number(c, lo + pos * (hi - lo)) : Math.round(pos * 100) + " %";
      // The radio's answers to the last moves must not pull it back.
      clearTimeout(hold);
      hold = setTimeout(() => { hold = 0; if (!drag) fromBridge(); }, 700);
      if (!timer) timer = setTimeout(flush, Math.max(0, SEND_MS - (Date.now() - sent)));
    };
    const turn = (n) => (relative ? input(id, { turn: n }) : move((pos ?? 0) + n * 0.02));
    if (ctx.enabled) {
      track.tabIndex = 0;
      track.setAttribute("role", "slider");
      track.setAttribute("aria-label", c.label ?? id);
      track.addEventListener("pointerdown", (ev) => {
        if (ev.button !== 0) return;
        track.setPointerCapture(ev.pointerId);
        drag = { at: upright ? -ev.clientY : ev.clientX, pos: pos ?? 0, steps: 0 };
      });
      track.addEventListener("pointermove", (ev) => {
        if (!drag) return;
        const d = (upright ? -ev.clientY : ev.clientX) - drag.at;
        if (relative) {
          const steps = Math.trunc(d / 8);
          if (steps !== drag.steps) { input(id, { turn: steps - drag.steps }); drag.steps = steps; }
          return;
        }
        if (Math.abs(d) < 3 && !drag.moved) return;
        drag.moved = true;
        const length = knob ? 200 : upright ? track.clientHeight : track.clientWidth;
        move(drag.pos + d / Math.max(60, length));
      });
      for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) {
        track.addEventListener(t, () => { drag = null; if (!hold) fromBridge(); });
      }
      e.addEventListener("wheel", (ev) => {
        ev.preventDefault();
        wheel -= ev.deltaY;
        const n = Math.trunc(wheel / 40);
        if (n) { wheel -= n * 40; turn(Math.max(-3, Math.min(3, n))); }
      }, { passive: false });
      track.addEventListener("keydown", (ev) => {
        const n = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[ev.key];
        if (n) { ev.preventDefault(); turn(n); }
      });
    }
    return { el: e, show(s) { last = s; if (!drag && !hold) fromBridge(); } };
  }

  function meter(id, c) {
    const e = el("div", "pc pc-meter");
    const value = el("span", "pc-value", "–");
    const head = el("div", "pc-head");
    head.append(el("span", "pc-label", c.label ?? id), value);
    const track = el("div", "pc-track");
    track.append(el("i"));
    e.append(head, track);
    return {
      el: e,
      show(s) {
        e.style.setProperty("--pos", s.pos ?? 0);
        value.textContent = number(c, s.value);
      },
    };
  }

  function frequency(id, c, ctx) {
    const e = el("div", "pc pc-frequency");
    const digits = el("div", "pc-digits", "–");
    e.append(digits);
    let wheel = 0;
    if (ctx.enabled && ctx.maps.length) {
      const keys = el("div", "pc-keys");
      for (const [sign, by, what] of [["−", -1, "Down"], ["+", 1, "Up"]]) {
        const b = el("button", "", sign);
        b.type = "button";
        b.setAttribute("aria-label", what);
        let timer = 0;
        const stop = () => { clearTimeout(timer); timer = 0; };
        const step = (wait) => { input(id, { turn: by }); timer = setTimeout(() => step(110), wait); };
        b.addEventListener("pointerdown", (ev) => {
          if (ev.button !== 0) return;
          b.setPointerCapture(ev.pointerId);
          stop();
          step(450);
        });
        for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) b.addEventListener(t, stop);
        b.addEventListener("click", (ev) => { if (ev.detail === 0) input(id, { turn: by }); });
        b.addEventListener("contextmenu", (ev) => ev.preventDefault());
        keys.append(b);
      }
      e.append(keys);
      e.addEventListener("wheel", (ev) => {
        ev.preventDefault();
        wheel -= ev.deltaY;
        const n = Math.trunc(wheel / 40);
        if (n) { wheel -= n * 40; input(id, { turn: Math.max(-10, Math.min(10, n)) }); }
      }, { passive: false });
    }
    return {
      el: e,
      show(s) { digits.textContent = typeof s.value === "number" ? fmtFreq(s.value) : "–"; },
    };
  }

  function display(id, c) {
    const e = el("div", "pc pc-display");
    if (c.label) e.append(el("span", "pc-label", c.label));
    const text = el("span", "pc-text", "–");
    e.append(text);
    return { el: e, show(s) { text.textContent = s.text ?? "–"; } };
  }

  function led(id, c) {
    const e = el("div", "pc pc-led");
    e.append(el("i"), el("span", "pc-label", c.label ?? id));
    return {
      el: e,
      show(s) { e.classList.toggle("on", !!s.on); e.classList.toggle("blink", !!s.blink); },
    };
  }

  const KINDS = { button, switch: button, knob: slider, fader: slider, meter, frequency, display, led };

  // ---------------------------------------------------------- drawing
  function rights(maps) {
    const me = app.me || {};
    const tx = transmits(maps);
    if (!me.auth) return { tx, enabled: false, why: "Panels need a login" };
    if (me.role !== "operator" && me.role !== "admin") return { tx, enabled: false, why: "Your account may only watch" };
    if (tx && !me.tx) return { tx, enabled: false, why: "Your account may not transmit" };
    return { tx, enabled: true };
  }
  function note() {
    const me = app.me || {};
    const n = $("#panel-note");
    clearTimeout(noteTimer);
    n.classList.remove("bad");
    n.textContent = "";
    if (name && !me.auth) {
      n.append("To use the controls, add an account first: everyone who operates a radio in the browser logs in. ");
      const a = el("a", "", "Open Settings → Accounts");
      a.href = "#settings";
      n.append(a);
    } else if (name && me.role === "viewer") n.textContent = "Your account may only watch.";
    n.classList.toggle("hidden", !n.textContent);
  }
  function apply(id) {
    const v = views.get(id);
    if (!v) return;
    const s = (shows[name] || {})[id] || {};
    const color = s.color || v.color;
    // As a property value, so a color from the profile can't be markup.
    if (color) v.el.style.setProperty("--c", color); else v.el.style.removeProperty("--c");
    v.show(s);
  }
  function draw() {
    const list = all();
    const names = Object.keys(list);
    if (!list[name]) { letGo(); name = names[0] ?? null; }
    const me = app.me || {};
    const key = JSON.stringify([name, list[name], names, me.auth, me.role, me.tx]);
    if (key === drawn) { for (const id of views.keys()) apply(id); return; }
    letGo();
    drawn = key;
    views.clear();
    const bar = $("#panel-names");
    bar.textContent = "";
    bar.classList.toggle("hidden", names.length < 2);
    for (const n of names) {
      const b = el("button", n === name ? "primary" : "", list[n].surface.title || n);
      b.addEventListener("click", () => { letGo(); name = n; draw(); });
      bar.append(b);
    }
    const box = $("#panel");
    box.textContent = "";
    note();
    if (!name) {
      const e = el("p", "muted", "There is no radio yet. Once one is set up, its panel appears here. ");
      const a = el("a", "admin-only", "Add a radio in Devices");
      a.href = "#devices";
      e.append(a);
      box.style.removeProperty("--cols");
      box.append(e);
      return;
    }
    const panel = list[name];
    box.style.setProperty("--cols", panel.surface.grid?.columns ?? 12);
    for (const [id, c] of Object.entries(panel.surface.controls || {})) {
      const maps = mapped(panel, id);
      const ctx = { maps, ...rights(maps) };
      const v = KINDS[c.type](id, c, ctx);
      v.color = c.color;
      const [x, y] = c.at, [w, h] = c.size || [1, 1];
      v.el.style.gridArea = `${y + 1} / ${x + 1} / span ${h} / span ${w}`;
      v.el.dataset.control = id;
      if (!ctx.enabled && ["button", "switch", "knob", "fader"].includes(c.type)) {
        v.el.classList.add("locked");
        v.el.title = ctx.why;
        if (v.el.tagName === "BUTTON") v.el.disabled = true;
      }
      box.append(v.el);
      views.set(id, v);
      apply(id);
    }
  }

  return {
    hello(p) { shows = p; online = true; $("#panel").classList.remove("offline"); draw(); },
    update() { if (online) draw(); },
    show(panel, control, s) {
      (shows[panel] ||= {})[control] = s;
      if (panel === name) apply(control);
    },
    refused(control, message) {
      const n = $("#panel-note");
      n.textContent = message;
      n.classList.add("bad");
      n.classList.remove("hidden");
      clearTimeout(noteTimer);
      noteTimer = setTimeout(note, 5000);
    },
    // Without a connection nothing on the panel is true any more. The
    // bridge has let go of everything by itself.
    offline() { online = false; letGo(); $("#panel").classList.add("offline"); },
    shown(on) { if (visible && !on) letGo(); visible = on; },
  };
})();
