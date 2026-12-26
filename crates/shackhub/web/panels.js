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
  let editor = null; // the panel editor, while it uses the grid
  const views = new Map(); // control -> { el, show(s) }
  // Opened as /panel/<name>: this panel alone, without the rest of the page.
  const only = document.querySelector("base")
    ? decodeURIComponent(location.pathname.replace(/\/$/, "").split("/").pop()) : null;
  if (only) { name = only; document.body.classList.add("panel-only"); }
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
      if (s.kind === "web" && !off.has(n)) out[n] = { surface: s, mappings: p.mappings || [], feedback: p.feedback || [] };
    }
    const own = p.builtin_panel;
    if (own) out[own.name] = { surface: own.surface, mappings: own.mappings, feedback: own.feedback || [], builtin: true };
    return out;
  }
  function mapped(panel, control) {
    const of = (v, x) => (Array.isArray(v) ? v.includes(x) : v === x);
    return panel.mappings.filter((m) => of(m.input.surface, name) && m.input.control === control);
  }
  // A button with its own condition for the light, e.g. lit while on 40 m.
  const hasLight = (panel, control) => (panel.feedback || []).some((f) =>
    f.output.control === control && f.output.led && f.output.led.on_when);
  // The key a control sets, or else the one it shows.
  const keyShown = (maps, feedback, control) => maps[0]?.action?.set?.key
    ?? (feedback || []).find((f) => f.output.control === control && f.key)?.key ?? "";
  const transmits = (maps) => /\.tx\.(ptt|tune)"/.test(JSON.stringify(maps.map((m) => m.action ?? m)));

  // ---------------------------------------------------------- the screen
  function screenKind() {
    if (innerWidth <= 600) return "phone"; // held sideways it has room for the wide one
    return matchMedia("(pointer: coarse)").matches && Math.min(innerWidth, innerHeight) <= 1100 ? "tablet" : "";
  }
  // Where the controls go on a kind of screen: { columns, controls: { id: { at, size } } }.
  function layoutOf(surface, kind) {
    const l = surface.layouts || {};
    return l[kind] || { columns: surface.grid?.columns ?? 12, controls: surface.controls || {} };
  }
  // About how wide a column is, in pixels.
  const cellOf = (kind, columns) => ({ phone: 350, tablet: 740 }[kind] ?? 960) / columns;
  window.addEventListener("resize", () => { if (online) draw(); });

  const full = () => document.fullscreenElement || document.webkitFullscreenElement;
  function fullScreen() {
    const e = document.documentElement;
    if (full()) (document.exitFullscreen || document.webkitExitFullscreen).call(document);
    else (e.requestFullscreen || e.webkitRequestFullscreen).call(e);
  }
  const canFull = document.fullscreenEnabled || document.webkitFullscreenEnabled;
  for (const t of ["fullscreenchange", "webkitfullscreenchange"]) {
    document.addEventListener(t, () => {
      document.body.classList.toggle("panel-only", !!only || (!!full() && visible));
      document.body.classList.toggle("panel-full", !!full() && visible);
      stayOn();
    });
  }
  // Keep the screen of a panel that stands alone from going dark. Browsers
  // allow it only over HTTPS and on the computer itself.
  let awake = null;
  async function stayOn() {
    const want = !document.hidden && document.body.classList.contains("panel-only");
    if (want && !awake && navigator.wakeLock) {
      awake = await navigator.wakeLock.request("screen").catch(() => null);
      awake?.addEventListener("release", () => { awake = null; });
    } else if (!want) awake?.release();
  }
  document.addEventListener("visibilitychange", stayOn);
  stayOn();

  // ---------------------------------------------------------- to the bridge
  function send(msg) {
    if (app.ws && app.ws.readyState === 1) app.ws.send(JSON.stringify(msg));
  }
  const input = (control, what) => send({ t: "panel", panel: name, control, ...what });
  function letGo() {
    for (const release of [...held.values(), ...down.values()]) release();
    down.clear();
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
    if (c.unit === "dBm" && c.type.endsWith("meter")) return sUnits(value);
    const [lo, hi] = c.range || [0, 1];
    if (!c.range && !c.unit) return Math.round(value * 100) + " %";
    const digits = Math.abs(hi - lo) <= 10 ? 1 : 0;
    return value.toFixed(digits) + (c.unit ? " " + c.unit : "");
  }

  // Wheel travel to notches. Touchpads send many small moves; turning back
  // starts afresh, so the first notch the other way always counts.
  function onWheel(e, turn) {
    let travel = 0;
    e.addEventListener("wheel", (ev) => {
      ev.preventDefault();
      if (travel * -ev.deltaY < 0) travel = 0;
      travel -= ev.deltaY;
      const n = Math.trunc(travel / 40);
      if (n) { travel -= n * 40; turn(n, ev.target); }
    }, { passive: false });
  }

  // Keys that turn a control up and down; `repeat`: again while held.
  function stepKeys(c, ctx, turn, repeat = true) {
    // Never for transmitting: only a button lets go of it with the key.
    if (!ctx.enabled || ctx.tx) return [];
    return [[c.key_up, 1], [c.key_down, -1]].filter(([k]) => k).map(([k, by]) => {
      let timer = 0;
      const run = (wait) => { turn(by); if (repeat) timer = setTimeout(() => run(110), wait); };
      return { name: k.toLowerCase(), press: () => run(450), release: () => clearTimeout(timer) };
    });
  }
  const KEY_SIGNS = { arrowup: "↑", arrowdown: "↓", arrowleft: "←", arrowright: "→", pageup: "PgUp", pagedown: "PgDn" };
  function keyTag(c) {
    const keys = [c.hotkey, c.key_down, c.key_up].filter(Boolean).map((k) => KEY_SIGNS[k.toLowerCase()] ?? k);
    return keys.length ? [el("kbd", "pc-key", keys.join(" "))] : [];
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
    e.append(...keyTag(c));
    return {
      el: e,
      hotkeys: ctx.enabled && c.hotkey ? [{ name: c.hotkey.toLowerCase(), press, release }] : [],
      show(s) {
        // A button with a state has it in its color; on/off need no words.
        const plain = typeof s.value === "boolean" && /^(on|off|true|false)$/i.test(s.text ?? "");
        text.textContent = s.text === undefined || plain ? "" : s.text;
        e.classList.toggle("on", !!s.on && (ctx.light || typeof s.value === "boolean" || c.type === "switch"));
        e.classList.toggle("blink", !!s.blink);
      },
    };
  }

  // Fader and knob. A fader goes to where you click or tap; a knob, and a
  // fader you take by its handle, moves from where it is.
  const HANDLE = 12; // px, as in the stylesheet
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
    let last = {}, pos, sent = 0, timer = 0, hold = 0, drag = null;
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
        if (knob || relative) return;
        const box = track.getBoundingClientRect();
        const length = (upright ? box.height : box.width) - HANDLE;
        const at = (upright ? box.bottom - ev.clientY : ev.clientX - box.left) - HANDLE / 2;
        if (length <= 0 || (pos !== undefined && Math.abs(at - pos * length) <= HANDLE)) return;
        drag.moved = true;
        move(at / length);
        drag.pos = pos;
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
        const length = knob ? 200 : (upright ? track.clientHeight : track.clientWidth) - HANDLE;
        move(drag.pos + d / Math.max(60, length));
      });
      for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) {
        track.addEventListener(t, () => { drag = null; if (!hold) fromBridge(); });
      }
      onWheel(e, (n) => turn(Math.max(-3, Math.min(3, n))));
      track.addEventListener("keydown", (ev) => {
        const n = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[ev.key];
        if (n) { ev.preventDefault(); turn(n); }
      });
    }
    head.append(...keyTag(c));
    return { el: e, hotkeys: stepKeys(c, ctx, turn), show(s) { last = s; if (!drag && !hold) fromBridge(); } };
  }

  const warnOf = (c) => c.warn ?? (c.unit === "dBm" ? -73 : Infinity);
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
        e.classList.toggle("warn", s.value >= warnOf(c));
        value.textContent = number(c, s.value);
      },
    };
  }

  // [position 0..1, text] of the numbers on a scale, and the small marks.
  function scale(c) {
    const [lo, hi] = c.range || [0, 1];
    const at = (v) => (v - lo) / (hi - lo);
    const inside = ([p]) => p > -1e-6 && p < 1 + 1e-6;
    if (c.unit === "dBm") {
      const big = [1, 3, 5, 7, 9].map((s) => [at(-127 + 6 * s), String(s)]);
      for (const o of [20, 40, 60]) big.push([at(-73 + o), "+" + o]);
      const small = [2, 4, 6, 8].map((s) => [at(-127 + 6 * s)]);
      for (const o of [10, 30, 50]) small.push([at(-73 + o)]);
      return { big: big.filter(inside), small: small.filter(inside) };
    }
    const percent = !c.range && !c.unit;
    const [a, b] = lo < hi ? [lo, hi] : [hi, lo];
    const raw = (b - a) / 5, ten = 10 ** Math.floor(Math.log10(raw));
    const step = ten * [1, 2, 5, 10].find((k) => k * ten >= raw * 0.99);
    const big = [], small = [];
    for (let n = Math.ceil(a / step * 2 - 1e-6); n * step / 2 <= b + step * 1e-6; n++) {
      const v = n * step / 2;
      if (n % 2) small.push([at(v)]);
      else big.push([at(v), String(+(percent ? v * 100 : v).toPrecision(6))]);
    }
    return { big, small };
  }

  // A needle over a scale, like the meter of a radio.
  function analog(id, c) {
    const NS = "http://www.w3.org/2000/svg", SPAN = 96, R = 104, X = 110, Y = 126;
    const e = el("div", "pc pc-analog");
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "14 4 192 106");
    const add = (tag, attrs, text) => {
      const n = document.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
      if (text !== undefined) n.textContent = text;
      svg.append(n);
      return n;
    };
    const point = (p, r) => {
      const a = ((p - 0.5) * SPAN * Math.PI) / 180;
      return [X + r * Math.sin(a), Y - r * Math.cos(a)].map((n) => n.toFixed(1));
    };
    const arc = (p, q, cls) => add("path", { class: cls,
      d: `M${point(p, R - 16)}A${R - 16} ${R - 16} 0 0 1 ${point(q, R - 16)}` });
    const [lo, hi] = c.range || [0, 1];
    const w = Math.max(0, Math.min(1, (warnOf(c) - lo) / (hi - lo)));
    arc(0, w, "arc");
    if (w < 1) arc(w, 1, "arc red");
    const red = (p) => (p > w - 1e-6 && w < 1 ? " red" : "");
    const mark = (p, r) => {
      const [x1, y1] = point(p, R - 16), [x2, y2] = point(p, r);
      add("line", { class: "mark" + red(p), x1, y1, x2, y2 });
    };
    const { big, small } = scale(c);
    for (const [p] of small) mark(p, R - 11);
    for (const [p, t] of big) {
      mark(p, R - 7);
      const [x, y] = point(p, R + 4);
      add("text", { class: red(p).trim(), x, y }, t);
    }
    const needle = add("line", { class: "needle", x1: X, y1: Y, x2: X, y2: Y - R + 12 });
    needle.style.transformOrigin = `${X}px ${Y}px`;
    const value = el("span", "pc-value", "–");
    const foot = el("div", "pc-head");
    foot.append(el("span", "pc-label", c.label ?? id), value);
    e.append(svg, foot);
    return {
      el: e,
      show(s) {
        // Rests just below the scale.
        const p = s.pos === undefined ? -0.03 : s.pos;
        needle.style.transform = `rotate(${((p - 0.5) * SPAN).toFixed(2)}deg)`;
        value.textContent = number(c, s.value);
      },
    };
  }

  // Every digit tunes by its own place: wheel over it, or swipe it up and
  // down. A tap picks it for the + and − buttons and the arrow keys; without
  // a picked digit those use the step of the mode.
  function frequency(id, c, ctx) {
    const e = el("div", "pc pc-frequency");
    const digits = el("div", "pc-digits", "–");
    e.append(digits);
    const works = ctx.enabled && ctx.maps.length > 0;
    const places = works && ctx.maps.some((m) => m.action && m.action.step);
    let spans = [], picked = null, drag = null;
    const pick = (place) => {
      picked = place;
      for (const s of spans) s.classList.toggle("picked", +s.dataset.place === picked && picked !== null);
    };
    const step = (n) => input(id, picked === null ? { turn: n } : { add: n * picked });
    const placeOf = (t) => (places && t instanceof Element && t.closest("[data-place]") ? +t.dataset.place : null);
    // At least 10 MHz places, so there is a digit to tune up to.
    const layout = (n) => {
      digits.textContent = "";
      spans = [];
      for (let i = n - 1; i >= 0; i--) {
        const s = el("span");
        s.dataset.place = 10 ** i;
        spans.push(s);
        digits.append(s);
        if (i && i % 3 === 0) digits.append(el("em", "", "."));
      }
      digits.style.setProperty("--n", n + Math.floor((n - 1) / 3));
      pick(picked);
    };
    if (places) {
      e.classList.add("places");
      digits.tabIndex = 0;
      digits.setAttribute("role", "spinbutton");
      digits.setAttribute("aria-label", c.label ?? "Frequency");
      digits.title = "Wheel or swipe on a digit to tune it, click to pick it for + and −";
      digits.addEventListener("pointerdown", (ev) => {
        const place = placeOf(ev.target);
        if (ev.button !== 0 || place === null) return;
        digits.setPointerCapture(ev.pointerId);
        drag = { place, y: ev.clientY, steps: 0 };
      });
      digits.addEventListener("pointermove", (ev) => {
        if (!drag) return;
        const n = Math.trunc((drag.y - ev.clientY) / 18);
        if (n === drag.steps) return;
        input(id, { add: (n - drag.steps) * drag.place });
        drag.steps = n;
        drag.moved = true;
      });
      digits.addEventListener("pointerup", () => {
        if (drag && !drag.moved) pick(picked === drag.place ? null : drag.place);
        drag = null;
      });
      for (const t of ["pointercancel", "lostpointercapture"]) digits.addEventListener(t, () => { drag = null; });
      digits.addEventListener("keydown", (ev) => {
        const i = spans.findIndex((s) => +s.dataset.place === picked);
        if (ev.key === "ArrowUp") step(1);
        else if (ev.key === "ArrowDown") step(-1);
        else if (ev.key === "ArrowLeft") pick(+spans[i < 0 ? spans.length - 1 : Math.max(0, i - 1)].dataset.place);
        else if (ev.key === "ArrowRight") pick(+spans[i < 0 ? 0 : Math.min(spans.length - 1, i + 1)].dataset.place);
        else if (ev.key === "Escape") pick(null);
        else return;
        ev.preventDefault();
      });
    }
    if (works) {
      const keys = el("div", "pc-keys");
      for (const [sign, by, what] of [["−", -1, "Down"], ["+", 1, "Up"]]) {
        const b = el("button", "", sign);
        b.type = "button";
        b.setAttribute("aria-label", what);
        let timer = 0;
        const stop = () => { clearTimeout(timer); timer = 0; };
        const run = (wait) => { step(by); timer = setTimeout(() => run(110), wait); };
        b.addEventListener("pointerdown", (ev) => {
          if (ev.button !== 0) return;
          b.setPointerCapture(ev.pointerId);
          stop();
          run(450);
        });
        for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) b.addEventListener(t, stop);
        b.addEventListener("click", (ev) => { if (ev.detail === 0) step(by); });
        b.addEventListener("contextmenu", (ev) => ev.preventDefault());
        keys.append(b);
      }
      e.append(keys);
      onWheel(e, (n, target) => {
        const place = placeOf(target);
        if (place === null) step(Math.max(-10, Math.min(10, n)));
        else input(id, { add: Math.sign(n) * place });
      });
    }
    e.append(...keyTag(c));
    return {
      el: e,
      hotkeys: works ? stepKeys(c, ctx, step) : [],
      show(s) {
        if (typeof s.value !== "number") { digits.textContent = "–"; spans = []; return; }
        const hz = String(Math.max(0, Math.round(s.value)));
        const n = Math.max(8, hz.length);
        if (spans.length !== n) layout(n);
        const text = hz.padStart(n, "0");
        spans.forEach((d, i) => {
          if (d.textContent !== text[i]) d.textContent = text[i];
          d.classList.toggle("lead", i < n - hz.length);
        });
        digits.setAttribute("aria-valuenow", hz);
        digits.setAttribute("aria-valuetext", fmtFreq(s.value) + " Hz");
      },
    };
  }

  // One of several: a button for each choice, or a list where they don't fit.
  function selector(id, c, ctx) {
    const list = c.choices || [], names = list.map((v, i) => c.names?.[i] ?? v);
    const [w, h] = c.size || [1, 1], per = Math.max(1, Math.ceil(list.length / h));
    const longest = Math.max(1, ...names.map((n) => n.length));
    const e = el("div", "pc pc-selector");
    const label = el("span", "pc-label", c.label ?? id);
    const choose = (i) => input(id, { choose: list[i] });
    // Keys go round. Quick presses count on before the radio has answered.
    let now = -1, ahead = -1, timer = 0;
    const hotkeys = list.length ? stepKeys(c, ctx, (by) => {
      const from = ahead >= 0 ? ahead : now;
      ahead = from < 0 ? (by > 0 ? 0 : list.length - 1) : (from + by + list.length) % list.length;
      clearTimeout(timer);
      timer = setTimeout(() => { ahead = -1; }, 700);
      choose(ahead);
    }, false) : [];
    e.setAttribute("role", "group");
    e.setAttribute("aria-label", c.label ?? id);
    if (longest * 9 + 10 > (w * ctx.cell) / per) {
      const pick = el("select");
      pick.setAttribute("aria-label", c.label ?? id);
      names.forEach((n, i) => { const o = el("option", "", n); o.value = i; pick.append(o); });
      pick.disabled = !ctx.enabled;
      // Chosen with the mouse, the list must not keep the keyboard: the
      // panel's keys (PTT) would do nothing.
      let mouse = false;
      pick.addEventListener("pointerdown", () => { mouse = true; });
      pick.addEventListener("keydown", () => { mouse = false; });
      pick.addEventListener("change", () => { const i = pick.selectedIndex; pick.selectedIndex = now; choose(i); if (mouse) pick.blur(); });
      e.classList.add("listed");
      e.append(label, pick, ...keyTag(c));
      return { el: e, hotkeys, show(s) { now = s.choice ?? -1; pick.selectedIndex = now; } };
    }
    const box = el("div", "pc-choices");
    box.style.setProperty("--per", per);
    const all = names.map((n, i) => {
      const b = el("button", "", n);
      b.type = "button";
      b.disabled = !ctx.enabled;
      b.addEventListener("click", () => choose(i));
      box.append(b);
      return b;
    });
    e.title = c.label ?? id;
    if (w - per * 0.7 >= 1) e.append(label);
    e.append(box, ...keyTag(c));
    return {
      el: e,
      hotkeys,
      show(s) {
        now = s.choice ?? -1;
        all.forEach((b, i) => { b.classList.toggle("on", i === s.choice); b.setAttribute("aria-pressed", i === s.choice); });
      },
    };
  }

  // The band the radio is on, with its segments: click or tap to tune.
  const USES = { cw: "CW", digital: "Digital", all: "All modes", beacon: "Beacons", satellite: "Satellite", fm: "FM" };
  const mhz = (khz) => (khz / 1000).toFixed(khz % 1 ? 4 : 3);
  let plan = null; // IARU region -> { source, bands }
  fetch("bandplan.json").then((r) => r.json()).then((p) => { plan = p.regions; for (const id of views.keys()) apply(id); }).catch(() => {});
  function bandMap(id, c, ctx) {
    const e = el("div", "pc pc-bandmap");
    const label = el("span", "pc-label", c.label ?? id), value = el("span", "pc-value", "–");
    const head = el("div", "pc-head"), track = el("div", "pc-band"), marks = el("div", "pc-ticks");
    head.append(label, value);
    e.append(head, track, marks);
    const needle = el("b");
    const region = app.profile?.iaru_region || 1;
    let band = null, at; // { name, lo, hi, segments }; kHz
    const find = (khz) => {
      for (const [name, segments] of Object.entries(plan?.[region]?.bands || {})) {
        const lo = segments[0][0], hi = segments[segments.length - 1][1];
        if (khz >= lo && khz <= hi) return { name, lo, hi, segments };
      }
      return null;
    };
    const part = (khz) => ((khz - band.lo) / (band.hi - band.lo)) * 100;
    const useOf = (khz) => USES[band.segments.find(([a, b]) => khz >= a && khz < b)?.[2]] ?? "";
    const say = (khz) => {
      value.textContent = khz === undefined ? "–"
        : band ? `${mhz(khz)} MHz ${useOf(khz)}` : `outside the bands of IARU region ${region}`;
    };
    function lay() {
      track.textContent = "";
      marks.textContent = "";
      e.classList.toggle("unknown", !band);
      label.textContent = [c.label ?? id, band?.name.replace(/(c?m)$/, " $1")].filter(Boolean).join(" ");
      if (!band) return;
      for (const [a, b, use] of band.segments) {
        const room = ((part(b) - part(a)) / 100) * (c.size?.[0] ?? 1) * ctx.cell;
        const s = el("i", use, USES[use].length * 7 + 4 < room ? USES[use] : "");
        s.style.left = part(a) + "%";
        s.style.width = part(b) - part(a) + "%";
        s.title = `${mhz(a)}–${mhz(b)} MHz: ${USES[use]}`;
        track.append(s);
      }
      for (const [name, m] of Object.entries(app.profile?.memories || {})) {
        const khz = m.freq / 1000;
        if (khz < band.lo || khz > band.hi) continue;
        const s = el("u");
        s.style.left = part(khz) + "%";
        s.dataset.khz = khz;
        s.title = `${name}: ${mhz(khz)} MHz`;
        track.append(s);
      }
      track.append(needle);
      const span = band.hi - band.lo, raw = span / Math.max(2, ((c.size?.[0] ?? 1) * ctx.cell) / 80);
      const ten = 10 ** Math.floor(Math.log10(raw)), step = ten * [1, 2, 5, 10].find((k) => k * ten >= raw);
      for (let n = Math.ceil(band.lo / step - 1e-9); n * step <= band.hi + 1e-9; n++) {
        const t = el("span", "", String(+((n * step) / 1000).toFixed(4))), p = part(n * step);
        t.style.left = p + "%";
        if (p < 4) t.classList.add("first"); else if (p > 96) t.classList.add("last");
        marks.append(t);
      }
    }
    // The frequency under the pointer, as round as the pixels allow.
    const under = (ev) => {
      const spot = ev.target.closest?.("u");
      if (spot) return +spot.dataset.khz;
      const r = track.getBoundingClientRect(), per = (band.hi - band.lo) / r.width;
      const step = [0.01, 0.1, 0.5, 1, 5, 10, 50].find((s) => s >= per) ?? 100;
      const khz = band.lo + (ev.clientX - r.left) * per;
      return Math.max(band.lo, Math.min(band.hi, Math.round(khz / step) * step));
    };
    const tune = (khz) => input(id, { choose: String(Math.round(khz * 1000)) });
    if (ctx.enabled) {
      e.classList.add("works");
      track.tabIndex = 0;
      track.setAttribute("role", "slider");
      track.setAttribute("aria-label", (c.label ?? id) + ": tune within the band");
      track.addEventListener("pointermove", (ev) => { if (band && ev.pointerType === "mouse") say(under(ev)); });
      track.addEventListener("pointerleave", () => say(at));
      track.addEventListener("click", (ev) => { if (band) tune(under(ev)); });
      track.addEventListener("keydown", (ev) => {
        const n = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[ev.key];
        if (!n || !band) return;
        ev.preventDefault();
        tune(Math.max(band.lo, Math.min(band.hi, Math.round(at) + n)));
      });
    }
    return {
      el: e,
      show(s) {
        at = typeof s.value === "number" ? s.value / 1000 : undefined;
        const b = at === undefined ? null : find(at);
        if (b?.name !== band?.name || !track.firstChild) { band = b; lay(); }
        if (band) needle.style.left = part(at) + "%";
        track.setAttribute("aria-valuetext", at === undefined ? "" : mhz(at) + " MHz");
        if (!track.matches(":hover")) say(at);
      },
    };
  }

  // ---------------------------------------------------------- spectrum
  // Connections that bring rows, one per control. They outlast redrawing the
  // panel, but not looking away from it.
  const feeds = new Map(); // control -> { path, ws, seen, view, row, text }
  const spectra = new Set();
  function feed(id, path) {
    let f = feeds.get(id);
    if (f && f.path !== path) { f.ws.close(); f = null; }
    if (!f) {
      const url = new URL(path, document.baseURI);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      const ws = new WebSocket(url);
      ws.binaryType = "arraybuffer";
      const mine = f = { path, ws, ask() { if (ws.readyState === 1 && this.view) ws.send(this.view); } };
      ws.onopen = () => mine.ask();
      ws.onmessage = (e) => { if (typeof e.data === "string") mine.text?.(e.data); else mine.row?.(e.data); };
      // Tried again by the clock below, not at once.
      ws.onclose = () => setTimeout(() => { if (feeds.get(id) === mine) feeds.delete(id); }, 1500);
      feeds.set(id, f);
    }
    f.seen = Date.now();
    return f;
  }
  setInterval(() => {
    for (const s of spectra) {
      if (s.el.isConnected) s.drawn = true;
      else if (s.drawn) { spectra.delete(s); continue; }
      if (online && !document.hidden && s.el.offsetParent) s.tick();
    }
    for (const [id, f] of feeds) if (Date.now() - f.seen > 2500) { f.ws.close(); feeds.delete(id); }
  }, 500);

  // Spots from DX clusters, the latest last: one per cluster, call and band.
  const dx = new Map();
  let dxNews = 0;
  function spots(list, all) {
    if (all) dx.clear();
    for (const s of list) {
      const k = [s.cluster, s.call, s.band].join(" ");
      dx.delete(k);
      dx.set(k, { ...s, at: Date.now() - s.age * 1000 });
    }
    for (const k of dx.keys()) { if (dx.size <= 2000) break; dx.delete(k); }
    dxNews++;
  }
  // Those within a piece of the spectrum, the latest first and each call once.
  function spotted([a, b]) {
    const p = app.profile || {}, off = new Set(p.disabled || []), now = Date.now(), found = new Map();
    for (const [k, s] of dx) {
      const c = p.endpoints?.[s.cluster], life = (c?.max_age_min ?? 30) * 60000;
      if (c?.kind !== "dx_cluster" || off.has(s.cluster)) continue;
      if (now - s.at > life) { dx.delete(k); continue; }
      const had = found.get(s.call);
      if (s.hz >= a && s.hz <= b && !(had?.at > s.at)) found.set(s.call, { ...s, old: (now - s.at) / life });
    }
    return [...found.values()].sort((x, y) => y.at - x.at);
  }

  // The signals around the radio's frequency, and how they were. Click to
  // tune.
  const zooms = {}; // control -> span in Hz, 0 = everything
  function spectrum(id, c, ctx) {
    const works = ctx.enabled && ctx.maps.length > 0;
    const e = el("div", "pc pc-spectrum" + (works ? " works" : ""));
    const head = el("div", "pc-head"), value = el("span", "pc-value"), says = el("p", "pc-empty", "Waiting for the radio's signal");
    const zoomed = el("span", "pc-says"), tools = el("span", "pc-zoom");
    const box = el("div", "pc-scope"), line = el("canvas"), fall = el("canvas"), band = el("i"), needle = el("b"), marks = el("div", "pc-ticks"), heard = el("div", "pc-spots");
    // Left: everything the radio sends, right: 2 kHz.
    const slide = el("input");
    Object.assign(slide, { type: "range", min: 0, max: 100, step: 1, title: "Zoom" });
    slide.setAttribute("aria-label", "Zoom");
    slide.addEventListener("input", () => zoom(Number(slide.value)));
    slide.addEventListener("dblclick", () => { slide.value = 0; zoom(0); });
    tools.append(zoomed, el("span", "pc-says", "Zoom"), slide);
    head.append(el("span", "pc-label", c.label ?? id), value, tools);
    box.append(line, fall, band, needle, heard, says);
    e.append(head, box, marks);
    const key = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "");
    const rx = () => key().match(/^radio\.([^.]+)\.rx(\d)\./);
    const mhz = (hz, d) => (hz / 1e6).toFixed(d);
    let at, view = null, full = null, smooth = null, floor = null, top = null, hover = null, colors = null, from = "", center;

    const span = () => zooms[id] ?? 0;
    const NEAR = 2000;
    function zoom(v) {
      const all = full ? full[1] - full[0] : 192000;
      zooms[id] = v <= 0 || all <= NEAR ? 0 : all * (NEAR / all) ** (v / 100);
      center = at;
      ask();
    }
    // Keep the picture still while the frequency is well inside of it.
    function ask() {
      const f = feeds.get(id);
      if (!f) return;
      const w = span();
      if (at !== undefined && (center === undefined || Math.abs(at - center) > w * 0.4)) center = at;
      const bins = Math.max(16, Math.min(2048, Math.round(box.clientWidth * Math.min(devicePixelRatio || 1, 2))));
      const v = JSON.stringify({ center: center ?? 0, span: w, bins, mirror: !!c.mirror });
      if (v !== f.view) { f.view = v; f.ask(); }
    }
    // Colors of the waterfall, from the stylesheet: --fall-0 (nothing) to
    // --fall-4 (strong).
    function palette() {
      const s = getComputedStyle(e), g = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
      const run = g.createLinearGradient(0, 0, 256, 0);
      for (let i = 0; i < 5; i++) run.addColorStop(i / 4, s.getPropertyValue("--fall-" + i).trim() || ["#000", "#124", "#28c", "#fd4", "#f42"][i]);
      g.canvas.width = 256; g.canvas.height = 1;
      g.fillStyle = run;
      g.fillRect(0, 0, 256, 1);
      colors = new Uint32Array(g.getImageData(0, 0, 256, 1).data.buffer);
    }
    const part = (hz) => ((hz - view[0]) / (view[1] - view[0])) * 100;
    function marker() {
      const on = view && at !== undefined;
      needle.classList.toggle("hidden", !on || at < view[0] || at > view[1]);
      band.classList.toggle("hidden", !on);
      if (!on) return;
      needle.style.left = part(at) + "%";
      const r = rx(), lim = (k) => Number(app.state.get(`${r?.[0]}filter.${k}`));
      const a = Math.max(0, Math.min(100, part(at + lim("low")))), b = Math.max(0, Math.min(100, part(at + lim("high"))));
      band.classList.toggle("hidden", !(b > a));
      band.style.left = a + "%";
      band.style.width = b - a + "%";
    }
    function scale() {
      marks.textContent = "";
      if (!view) return;
      const w = view[1] - view[0], raw = w / Math.max(2, box.clientWidth / 90), ten = 10 ** Math.floor(Math.log10(raw));
      const step = ten * [1, 2, 5, 10].find((k) => k * ten >= raw), digits = Math.max(0, Math.min(6, 6 - Math.floor(Math.log10(step))));
      for (let hz = Math.ceil(view[0] / step) * step; hz <= view[1]; hz += step) {
        const t = el("span", "", mhz(hz, Math.max(2, digits))), p = part(hz);
        if (p < 4 || p > 96) continue;
        t.style.left = p + "%";
        marks.append(t);
      }
      zoomed.textContent = `${+(w / 1000).toFixed(1)} kHz`;
      const all = full ? full[1] - full[0] : w;
      slide.disabled = all <= NEAR;
      if (document.activeElement !== slide) slide.value = span() && all > NEAR ? Math.round(100 * Math.log(all / span()) / Math.log(all / NEAR)) : 0;
    }
    // Calls in as many rows as fit above the waterfall. Where there is no
    // room the latest win; the others are only a mark.
    let news = "";
    function calls() {
      if (c.hide_spots) return;
      const w = box.clientWidth, ROW = 16;
      const now = view ? [...view, w, line.clientHeight, dxNews, Date.now() / 10000 | 0].join() : "";
      if (now === news) return;
      news = now;
      heard.textContent = "";
      if (!view) return;
      const rows = Array.from({ length: Math.max(1, Math.floor((line.clientHeight - 6) / ROW)) }, () => []);
      for (const s of spotted(view).slice(0, 300)) {
        const x = (part(s.hz) / 100) * w, wide = s.call.length * 7.3 + 10, left = Math.max(0, Math.min(w - wide, x - wide / 2));
        const y = rows.findIndex((r) => r.every(([a, b]) => left > b + 2 || left + wide < a - 2));
        const m = el("u");
        m.style.left = x + "px";
        m.style.opacity = 1 - 0.6 * s.old;
        if (y < 0) { m.className = "bare"; m.spot = s; heard.append(m); continue; }
        rows[y].push([left, left + wide]);
        m.style.top = (y + 1) * ROW + "px";
        const t = el("span", "pc-spot", s.call);
        Object.assign(t.style, { left: left + "px", top: y * ROW + 1 + "px", width: wide + "px", opacity: m.style.opacity });
        t.spot = s;
        heard.append(m, t);
      }
    }
    const fits = (cv, w, h) => { if (cv.width === w && cv.height === h) return false; cv.width = w; cv.height = h; return true; };
    function row(data) {
      const [a, b, lo, hi] = new Float64Array(data, 0, 4), bins = new Uint8Array(data, 32), n = bins.length;
      full = [lo, hi];
      says.classList.add("hidden");
      const ratio = Math.min(devicePixelRatio || 1, 2), height = Math.max(1, Math.round(fall.clientHeight * ratio)), g = fall.getContext("2d");
      const moved = !view || view[0] !== a || view[1] !== b, fresh = fall.width !== n || fall.height !== height;
      if (moved || fresh) {
        // Take the past along to where it belongs now.
        const old = document.createElement("canvas"), was = view;
        if (was && fall.width && fall.height) { old.width = fall.width; old.height = fall.height; old.getContext("2d").drawImage(fall, 0, 0); }
        if (!fits(fall, n, height)) g.clearRect(0, 0, n, height);
        if (old.width && was) {
          const per = n / (b - a);
          g.drawImage(old, 0, 0, old.width, old.height, (was[0] - a) * per, 0, (was[1] - was[0]) * per, old.height);
        }
        view = [a, b];
        smooth = null;
        scale();
        marker();
        calls();
      }
      if (!smooth) smooth = Float32Array.from(bins);
      else for (let i = 0; i < n; i++) smooth[i] += (bins[i] - smooth[i]) * 0.4;
      // Noise in the dark, the strongest signals near the top; both slowly.
      const sorted = Uint8Array.from(bins).sort(), low = sorted[n * 0.3 | 0], high = Math.max(low + 55, sorted[n - 1] + 6);
      const first = floor === null;
      floor = first ? low : floor + (low - floor) * 0.05;
      top = first ? high : top + (high - top) * (high > top ? 0.3 : 0.02);
      if (!colors) palette();
      const down = Math.max(1, Math.round(ratio)), img = g.createImageData(n, down), px = new Uint32Array(img.data.buffer);
      for (let i = 0; i < n; i++) {
        const v = colors[Math.max(0, Math.min(255, ((bins[i] - floor + 2) / (top - floor) * 255) | 0))];
        for (let y = 0; y < down; y++) px[y * n + i] = v;
      }
      g.drawImage(fall, 0, 0, n, height - down, 0, down, n, height - down);
      g.putImageData(img, 0, 0);

      const h = Math.max(1, Math.round(line.clientHeight * ratio)), l = line.getContext("2d");
      if (!fits(line, n, h)) l.clearRect(0, 0, n, h);
      const y = (v) => h - 2 - Math.max(0, Math.min(1, (v - floor + 6) / (top - floor + 6))) * (h - 6);
      l.beginPath();
      for (let i = 0; i < n; i++) l.lineTo(i + 0.5, y(smooth[i]));
      l.strokeStyle = getComputedStyle(line).color;
      l.lineWidth = ratio;
      l.stroke();
      l.lineTo(n, h); l.lineTo(0, h);
      l.globalAlpha = 0.18; l.fillStyle = l.strokeStyle; l.fill(); l.globalAlpha = 1;
    }
    function text(t) {
      says.textContent = t;
      says.classList.toggle("hidden", !t);
      if (!t) return;
      view = full = smooth = floor = top = null;
      line.width = line.width; fall.width = fall.width;
      marker(); scale(); calls();
    }
    // The step chosen on this panel; none, or "Auto": 0.
    const chosen = () => (ctx.steps && Number(app.state.get(STEP_KEY))) || 0;
    // To the chosen step, or as round as the pixels allow.
    const under = (ev) => {
      if (ev.target.spot) return ev.target.spot.hz;
      const r = box.getBoundingClientRect(), per = (view[1] - view[0]) / r.width;
      const step = chosen() || ([10, 50, 100, 500, 1000, 5000].find((s) => s >= per) ?? 10000);
      return Math.round((view[0] + (ev.clientX - r.left) * per) / step) * step;
    };
    const say = (s) => {
      value.textContent = hover === null ? "" : `${s ? s.call + " " : ""}${mhz(hover, 5)} MHz`
        + (s ? ` · ${[s.text, s.by && "de " + s.by].filter(Boolean).join(" ")} · ${Math.round((Date.now() - s.at) / 60000)} min ago` : "");
    };
    box.addEventListener("pointermove", (ev) => { hover = view && ev.pointerType === "mouse" ? under(ev) : null; say(ev.target.spot); });
    box.addEventListener("pointerleave", () => { hover = null; say(); });
    if (works) {
      const tune = (hz) => input(id, { choose: String(Math.round(hz)) });
      box.addEventListener("click", (ev) => { if (view) tune(under(ev)); });
      box.tabIndex = 0;
      box.setAttribute("role", "slider");
      box.setAttribute("aria-label", (c.label ?? id) + ": tune with the arrow keys");
      box.addEventListener("keydown", (ev) => {
        const n = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[ev.key];
        if (ev.key === "+" || ev.key === "-") { ev.preventDefault(); zoom(ev.key === "+" ? -1 : 1); }
        if (!n || at === undefined) return;
        ev.preventDefault();
        const step = chosen() || 100;
        tune(Math.round(at / step + n) * step);
      });
    }
    const self = {
      el: e,
      show(s) {
        const was = at;
        at = typeof s.value === "number" ? s.value : undefined;
        if (at === was) return;
        box.setAttribute("aria-valuetext", at === undefined ? "" : mhz(at, 5) + " MHz");
        ask();
        marker();
      },
      watches: (k) => k.startsWith("var.") || k.includes(".filter."),
      again: marker,
      tick() {
        const r = rx();
        if (!r) return text("Choose which radio this shows");
        const path = `api/spectrum/${encodeURIComponent(r[1])}/${r[2]}`;
        if (from && from !== path) { center = undefined; text("Waiting for the radio's signal"); }
        from = path;
        const f = feed(id, path);
        f.row = row;
        f.text = text;
        ask();
        calls();
      },
    };
    spectra.add(self);
    return self;
  }

  // ---------------------------------------------------------- sound
  // Receive audio, one player per control. Unlike the spectrum it goes on
  // while you look at something else. AudioWorklet would need HTTPS, so
  // short buffers are lined up one after the other.
  const players = new Map(); // control -> player
  // Opus takes a tenth of the bandwidth. Browsers have it only over HTTPS;
  // on this computer itself there is no need to compress.
  const here = /^(localhost|127\.|\[::1\])/.test(location.hostname);
  const OPUS = { codec: "opus", sampleRate: 48000, numberOfChannels: 1 };
  async function opus(what, codec) {
    if (codec === "full" || (here && codec !== "opus")) return false;
    const can = !!window[what] && await window[what].isConfigSupported({ ...OPUS, bitrate: 24000 }).then((r) => !!r.supported, () => false);
    if (!can && codec === "opus") problem("This browser has no Opus here, so the sound is uncompressed. " + (isSecureContext ? "A newer browser may have it" : "It needs HTTPS"));
    return can;
  }
  const WAITING = "Waiting for the radio's sound";
  const loudness = {
    get(id) { try { return Number(localStorage.getItem("shackhub.audio." + name + "." + id) ?? 50); } catch { return 50; } },
    set(id, v) { try { localStorage.setItem("shackhub.audio." + name + "." + id, v); } catch { /* private mode */ } },
  };
  function player(id, source, codec, changed) {
    // Has to happen in the click, or the browser stays silent.
    const Context = window.AudioContext || window.webkitAudioContext;
    try { if (navigator.audioSession) navigator.audioSession.type = "playback"; } catch { /* only on Apple's */ }
    const tell = (t) => { const was = p.why; p.why = t; if (t !== was) changed(t); };
    const ctx = new Context({ latencyHint: "interactive" }), gain = ctx.createGain(), ear = ctx.createAnalyser();
    // The level bar shows what the radio sends, whatever the volume here.
    ear.fftSize = 2048;
    ear.connect(gain);
    gain.connect(ctx.destination);
    ctx.resume();
    let ws = null, path = "", timer = 0, over = false;
    let end = 0, lead = 0.12, calm = 0, slow = 0, phase = 0, last = 0;
    // The radio's clock is never quite this computer's: play a touch faster
    // or slower, so that the delay stays the same.
    let decoder = null, stamp = 0;
    function unpack(data) {
      const rate = new DataView(data).getUint32(0, true);
      if (rate) return play(rate, Float32Array.from(new Int16Array(data, 4), (v) => v / 32768));
      if (decoder?.state !== "configured") {
        decoder = new AudioDecoder({
          output(a) {
            const s = new Float32Array(a.numberOfFrames);
            a.copyTo(s, { planeIndex: 0, format: "f32-planar" });
            a.close();
            if (!over) play(a.sampleRate || OPUS.sampleRate, s);
          },
          error() { decoder = null; },
        });
        decoder.configure(OPUS);
      }
      decoder.decode(new EncodedAudioChunk({ type: "key", timestamp: stamp, data: new Uint8Array(data, 4) }));
      stamp += 20000;
    }
    function play(rate, s) {
      const sr = ctx.sampleRate;
      if (ctx.state !== "running") { end = 0; return; }
      const now = ctx.currentTime;
      let ahead = end - now;
      if (ahead < 0.005) { // ran dry: start again with a little more in hand
        if (end) { lead = Math.min(0.6, lead * 1.5); calm = now; }
        end = Math.ceil((now + lead) * sr) / sr;
        ahead = lead;
        slow = lead;
        phase = 0; last = 0;
      } else if (ahead > lead + 0.5) return; // far too much after a hiccup
      if (now - calm > 30 && lead > 0.12) { lead = Math.max(0.12, lead * 0.85); calm = now; }
      slow += (ahead - slow) * 0.05;
      const step = (rate / sr) * (1 + Math.max(-0.005, Math.min(0.005, (slow - lead) * 0.05)));
      const out = new Float32Array(Math.max(0, Math.ceil((s.length - phase) / step)));
      let n = 0;
      // `phase` counts from the last sample of the packet before.
      for (; phase < s.length; phase += step) {
        const i = Math.floor(phase), a = i ? s[i - 1] : last;
        out[n++] = a + (s[i] - a) * (phase - i);
      }
      phase -= s.length;
      last = s[s.length - 1];
      if (!n) return;
      const b = ctx.createBuffer(1, n, sr), src = ctx.createBufferSource();
      b.getChannelData(0).set(out.subarray(0, n));
      src.buffer = b;
      src.connect(ear);
      src.start(end);
      end = Math.round((end + n / sr) * sr) / sr;
    }
    async function connect() {
      clearTimeout(timer);
      if (over) return;
      if (ws) { ws.onclose = ws.onmessage = null; ws.close(); ws = null; }
      const to = source();
      path = to;
      if (!to) return tell("Choose which radio this plays");
      const url = new URL(to, document.baseURI);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      if (await opus("AudioDecoder", codec)) url.searchParams.set("codec", "opus");
      if (over || path !== to || ws) return;
      ws = new WebSocket(url);
      ws.binaryType = "arraybuffer";
      ws.onmessage = (e) => { if (typeof e.data === "string") tell(e.data); else unpack(e.data); };
      // Keep the reason if there was one.
      ws.onclose = () => { tell(p.why || "No connection to ShackHub"); timer = setTimeout(connect, 1500); };
    }
    const p = {
      why: WAITING, // why it is silent, if it is
      // 50 % is as the radio sends it; the ear wants a curve.
      volume(v, mute) { gain.gain.setTargetAtTime(mute ? 0 : (v / 50) ** 2, ctx.currentTime, 0.015); },
      check() { if (source() !== path) connect(); },
      stop() { over = true; clearTimeout(timer); clearInterval(meter); if (ws) { ws.onclose = ws.onmessage = null; ws.close(); } if (decoder?.state === "configured") decoder.close(); ctx.close(); players.delete(id); },
    };
    const wave = new Float32Array(ear.fftSize);
    let top = 0;
    const meter = setInterval(() => {
      if (ctx.state !== "running") return;
      ear.getFloatTimeDomainData(wave);
      top = wave.reduce((m, v) => Math.max(m, Math.abs(v)), top * 0.8);
      views.get(id)?.level?.(top);
    }, 50);
    players.set(id, p);
    connect();
  }
  const silence = (keep = () => false) => {
    for (const [id, p] of [...players]) if (!keep(id)) p.stop();
    if (mic && !keep(mic.id)) mic.stop();
  };

  // -50 dB to full scale.
  const bar = (i, top) => {
    i.style.width = Math.max(0, Math.min(100, 100 + 40 * Math.log10(top || 1e-9))) + "%";
    i.classList.toggle("over", top > 0.97);
  };

  function audio(id, c, ctx) {
    const e = el("div", "pc pc-audio"), b = el("button", "", "Listen"), info = el("span", "pc-value"), vol = el("input");
    const head = el("div", "pc-head"), row = el("div", "pc-sound"), side = el("div", "pc-gain"), level = el("i");
    b.type = "button";
    Object.assign(vol, { type: "range", min: 0, max: 100, step: 1 });
    vol.setAttribute("aria-label", (c.label ?? id) + ": volume in this browser");
    vol.title = "Volume in this browser";
    vol.value = loudness.get(id);
    head.append(el("span", "pc-label", c.label ?? id), info);
    side.append(vol, level);
    row.append(b, side);
    e.append(head, row);
    const rx = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\.rx(\d)\./);
    const source = () => { const r = rx(); return r ? `api/audio/${encodeURIComponent(r[1])}/${r[2]}` : ""; };
    // The receiver is silent then, or you would hear yourself.
    const sending = () => { const r = rx(); return !!r && ["ptt", "tune"].some((k) => app.state.get(`radio.${r[1]}.tx.${k}`) === true); };
    function draw() {
      const p = players.get(id), why = p?.why, tx = sending();
      p?.volume(Number(vol.value), tx);
      e.classList.toggle("on", !!p && !why);
      b.textContent = p ? "Stop" : "Listen";
      b.setAttribute("aria-pressed", !!p);
      info.textContent = !p ? "" : why ? "…" : tx ? "TX" : "On";
      info.title = why || "";
      if (!p || tx) bar(level, 0);
    }
    b.addEventListener("click", () => {
      if (editor) return;
      const p = players.get(id);
      // The control may have been drawn anew by the time it changes.
      if (p) p.stop(); else player(id, source, c.codec, (why) => views.get(id)?.changed?.(why));
      draw();
    });
    vol.addEventListener("input", () => { loudness.set(id, vol.value); draw(); });
    return {
      el: e,
      level(top) { bar(level, sending() ? 0 : top); },
      changed(why) { if (why && !why.startsWith("Waiting")) problem(why); draw(); },
      show() { players.get(id)?.check(); draw(); },
      watches: (k) => k.startsWith("var.") || /\.tx\.(ptt|tune)$/.test(k),
      again() { players.get(id)?.check(); draw(); },
    };
  }

  // ---------------------------------------------------------- microphone
  // One for the page. Its sound leaves the browser only while ShackHub says
  // that it is on air; in between go signs of life.
  let mic = null;
  const CUT = `registerProcessor("cut", class extends AudioWorkletProcessor {
    constructor() { super(); this.part = new Float32Array(960); this.n = this.phase = this.last = 0; }
    process([[one]]) {
      const len = one ? one.length : 128, step = sampleRate / 48000;
      for (let i = 0; i < len; i++) {
        const v = one ? one[i] : 0;
        for (; this.phase < 1; this.phase += step) {
          this.part[this.n++] = step === 1 ? v : this.last + (v - this.last) * this.phase;
          if (this.n === 960) { this.port.postMessage(this.part.slice()); this.n = 0; }
        }
        this.phase--;
        this.last = v;
      }
      return true;
    }
  })`; // 20 ms at 48 kHz, whatever the microphone has
  // How the microphone is processed. Kept in this browser: it belongs to the
  // microphone, not to the panel.
  const VOICE = { device: "", noise: true, bass: -3, middle: 0, treble: 5, compress: 40 };
  const voice = { ...VOICE };
  try { Object.assign(voice, JSON.parse(localStorage.getItem("shackhub.microphone") || "{}")); } catch { /* private mode, or damaged */ }
  // Level, low cut, three bands, compressor and a limiter against clipping.
  function shaper(ctx) {
    const filter = (type, hz, q = 0.7) => { const f = ctx.createBiquadFilter(); f.type = type; f.frequency.value = hz; f.Q.value = q; return f; };
    const level = ctx.createGain(), bass = filter("lowshelf", 300), middle = filter("peaking", 1000), treble = filter("highshelf", 1800);
    const squeeze = ctx.createDynamicsCompressor(), louder = ctx.createGain(), limit = ctx.createDynamicsCompressor();
    Object.entries({ knee: 10, attack: 0.004, release: 0.15 }).forEach(([k, v]) => { squeeze[k].value = v; });
    Object.entries({ threshold: -4, knee: 0, ratio: 20, attack: 0.001, release: 0.06 }).forEach(([k, v]) => { limit[k].value = v; });
    const all = [level, filter("highpass", 90), filter("highpass", 90), bass, middle, treble, squeeze, louder, limit];
    all.reduce((a, b) => a.connect(b));
    const set = (v) => {
      bass.gain.value = v.bass; middle.gain.value = v.middle; treble.gain.value = v.treble;
      squeeze.threshold.value = -10 - 0.3 * v.compress;
      squeeze.ratio.value = 1 + 0.07 * v.compress;
      louder.gain.value = 10 ** (0.003 * v.compress); // up to 6 dB
    };
    set(voice);
    return { level, in: level, out: limit, set };
  }
  const NO_MIC = {
    NotAllowedError: "The browser may not use the microphone. Allow it for this page, and in the computer's privacy settings",
    NotFoundError: "This device has no microphone",
    NotReadableError: "The microphone can't be opened. Does another program use it?",
  };
  async function microphoneOn(id, radio, codec, changed) {
    if (!navigator.mediaDevices?.getUserMedia) {
      return problem("Browsers allow the microphone only over HTTPS, or on the computer ShackHub runs on (http://localhost)");
    }
    const Context = window.AudioContext || window.webkitAudioContext;
    const ctx = new Context({ latencyHint: "interactive" }), shape = shaper(ctx);
    let stream = null, heard = false, quiet = 0, over = false, encoder = null, stamp = 0;
    let slow = 0;
    const m = mic = {
      id, radio: radio(), on: false, live: false, level: 0,
      volume(v) { shape.level.gain.value = (v / 50) ** 2; },
      shape: () => shape.set(voice),
      again() { m.stop(); return microphoneOn(id, radio, codec, changed); },
      // Hear yourself as the radio would, without transmitting.
      test: null,
      play(parts) {
        const b = ctx.createBuffer(1, parts.length * 960, 48000), s = ctx.createBufferSource();
        parts.forEach((p, i) => b.copyToChannel(p, 0, i * 960));
        s.buffer = b;
        s.connect(ctx.destination);
        s.start();
        return s;
      },
      check() {
        const to = radio();
        if (to === m.radio) return;
        Object.assign(m, { radio: to, on: false, live: false });
        if (!heard) return;
        if (to) send({ t: "mic", radio: to }); else m.stop();
      },
      stop(why) {
        if (over) return;
        over = true;
        mic = null;
        if (heard) send({ t: "mic" });
        clearTimeout(slow);
        stream?.getTracks().forEach((t) => { t.onended = null; t.stop(); });
        if (encoder?.state === "configured") encoder.close();
        ctx.close();
        if (why) problem(why);
        changed();
      },
    };
    changed();
    try {
      ctx.resume();
      const want = { echoCancellation: false, noiseSuppression: voice.noise, autoGainControl: false };
      if (voice.device) want.deviceId = { ideal: voice.device };
      const got = await navigator.mediaDevices.getUserMedia({ audio: want });
      if (over) return got.getTracks().forEach((t) => t.stop());
      stream = got;
      stream.getTracks().forEach((t) => { t.onended = () => m.stop("The microphone is gone"); });
      // The question for the permission, or the start of the microphone, can
      // put the audio on hold.
      const wake = () => { if (!over && ctx.state !== "running") ctx.resume().catch(() => {}); };
      ctx.onstatechange = wake;
      wake();
      slow = setTimeout(() => m.stop("The microphone delivers no sound. Try another one, or allow it in the computer's privacy settings"), 8000);
      const url = URL.createObjectURL(new Blob([CUT], { type: "text/javascript" }));
      await ctx.audioWorklet.addModule(url).finally(() => URL.revokeObjectURL(url));
      if (over) return;
      // Each message stands for itself, so a new transmission may start with
      // a fresh encoder.
      const post = (rate, bytes) => {
        const b = new Uint8Array(4 + bytes.byteLength);
        new DataView(b.buffer).setUint32(0, rate, true);
        b.set(new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength), 4);
        // A slow network: a gap is better than a late release of PTT.
        if (m.live && app.ws?.readyState === 1 && app.ws.bufferedAmount < 30000) app.ws.send(b);
      };
      const small = await opus("AudioEncoder", codec);
      if (over) return;
      const compress = () => {
        const e = new AudioEncoder({
          output(c) { if (e !== encoder) return; const b = new Uint8Array(c.byteLength); c.copyTo(b); post(0, b); },
          error() { if (e === encoder) encoder = null; },
        });
        e.configure({ ...OPUS, bitrate: 24000 });
        return e;
      };
      const cut = new AudioWorkletNode(ctx, "cut", { numberOfOutputs: 0, channelCount: 1, channelCountMode: "explicit" });
      ctx.createMediaStreamSource(stream).connect(shape.in);
      shape.out.connect(cut);
      cut.port.onmessage = ({ data }) => {
        if (over) return;
        // Only now is it really on: before, ShackHub would miss the sound
        // and switch it off again.
        if (!heard) {
          heard = true;
          clearTimeout(slow);
          if (m.radio) send({ t: "mic", radio: m.radio });
        }
        let top = 0;
        for (const v of data) top = Math.max(top, Math.abs(v));
        m.level = Math.max(top, m.level * 0.9);
        m.test?.(data);
        if (over) return;
        const ws = app.ws;
        if (!m.live && encoder) { if (encoder.state === "configured") encoder.close(); encoder = null; }
        if (ws?.readyState === 1 && m.live) {
          if (small) {
            encoder ||= compress();
            const a = new AudioData({ format: "f32-planar", sampleRate: 48000, numberOfFrames: data.length, numberOfChannels: 1, timestamp: stamp, data });
            stamp += 20000;
            encoder.encode(a);
            a.close();
          } else post(48000, Int16Array.from(data, (v) => Math.max(-1, Math.min(1, v)) * 32767));
        } else if (ws?.readyState === 1 && m.on && ++quiet % 10 === 0) ws.send(new ArrayBuffer(0));
        changed(true);
      };
    } catch (e) {
      m.stop(NO_MIC[e.name] || "The microphone does not work: " + e.message);
    }
  }

  // The settings of the microphone. `start` switches it on.
  function voiceSetup(start) {
    const d = el("dialog", "voice"), rows = el("div", "voice-rows"), foot = el("div", "voice-foot"), says = el("p", "muted");
    const keep = () => { try { localStorage.setItem("shackhub.microphone", JSON.stringify(voice)); } catch { /* private mode */ } };
    const line = (label, input, show) => { const l = el("label"); l.append(el("span", "", label), input, show || el("span")); rows.append(l); };
    const restart = () => { end(); if (mic && !mic.live) mic.again(); };
    const pick = el("select"), sliders = [];
    // Their names are known only once the microphone was allowed.
    const fill = () => navigator.mediaDevices?.enumerateDevices?.().then((all) => {
      pick.textContent = "";
      const list = all.filter((x) => x.kind === "audioinput" && x.deviceId && x.deviceId !== "default");
      for (const [v, t] of [["", "The browser's choice"], ...list.map((x) => [x.deviceId, x.label || "Microphone"])]) {
        const o = el("option", "", t);
        o.value = v;
        pick.append(o);
      }
      pick.value = list.some((x) => x.deviceId === voice.device) ? voice.device : "";
    });
    fill();
    pick.addEventListener("change", () => { voice.device = pick.value; keep(); restart(); });
    line("Microphone", pick);
    const noise = el("input");
    noise.type = "checkbox";
    noise.checked = voice.noise;
    noise.addEventListener("change", () => { voice.noise = noise.checked; keep(); restart(); });
    line("Noise reduction", noise);
    for (const [k, label, min, max, unit] of [["bass", "Bass", -12, 12, "dB"], ["middle", "Middle", -12, 12, "dB"], ["treble", "Treble", -12, 12, "dB"], ["compress", "Compressor", 0, 100, "%"]]) {
      const i = el("input"), v = el("span", "pc-says");
      Object.assign(i, { type: "range", min, max, step: 1 });
      const show = () => { i.value = voice[k]; v.textContent = `${unit === "dB" && voice[k] > 0 ? "+" : ""}${voice[k]} ${unit}`; };
      i.addEventListener("input", () => { voice[k] = Number(i.value); keep(); show(); mic?.shape(); });
      sliders.push(show);
      show();
      line(label, i, v);
    }
    let timer = 0, sound = null, mine = false, closed = false;
    const button = (text, run, cls = "") => { const b = el("button", cls, text); b.type = "button"; b.addEventListener("click", run); foot.append(b); return b; };
    const end = (text = "") => {
      clearTimeout(timer);
      try { sound?.stop(); } catch { /* over already */ }
      sound = null;
      if (mic) mic.test = null;
      if (mine) mic?.stop();
      mine = false;
      test.disabled = false;
      says.textContent = text;
    };
    const test = button("Test recording", async () => {
      if (mic?.live) { says.textContent = "Not while you transmit."; return; }
      test.disabled = true;
      if (!mic) { mine = true; says.textContent = "The microphone starts…"; await start(); }
      const m = mic, parts = [];
      if (!m || closed) return end("The microphone does not start.");
      fill();
      m.test = (part) => {
        if (m.live) return end("Stopped: you are on air.");
        if (!parts.length) says.textContent = "Speak now, for 5 seconds…";
        parts.push(part);
        if (parts.length < 250) return;
        m.test = () => { if (m.live) end("Stopped: you are on air."); };
        says.textContent = "This is how the radio gets it.";
        sound = m.play(parts);
        sound.onended = () => end();
      };
      timer = setTimeout(() => { if (!sound) end("The microphone delivers no sound."); }, 15000);
    }, "primary");
    button("Reset", () => {
      const again = voice.noise !== VOICE.noise || voice.device !== VOICE.device;
      Object.assign(voice, VOICE);
      keep();
      noise.checked = voice.noise;
      pick.value = "";
      sliders.forEach((s) => s());
      mic?.shape();
      if (again) restart();
    });
    button("Close", () => d.close());
    d.addEventListener("close", () => { closed = true; end(); d.remove(); });
    says.setAttribute("aria-live", "polite");
    d.append(el("h2", "", "Microphone sound"), rows, says, foot);
    document.body.append(d);
    d.showModal();
  }

  function microphone(id, c, ctx) {
    const e = el("div", "pc pc-audio pc-mic"), b = el("button", "", "Turn on"), info = el("span", "pc-value"), vol = el("input");
    const head = el("div", "pc-head"), row = el("div", "pc-sound"), side = el("div", "pc-gain"), level = el("i");
    b.type = "button";
    Object.assign(vol, { type: "range", min: 0, max: 100, step: 1 });
    vol.setAttribute("aria-label", (c.label ?? id) + ": level");
    vol.title = "Level of the microphone";
    vol.value = loudness.get("mic." + id);
    const setup = el("button", "pc-setup", "⚙");
    setup.type = "button";
    setup.title = "Sound: noise reduction, equalizer, compressor and test recording";
    setup.setAttribute("aria-label", setup.title);
    head.append(el("span", "pc-label", c.label ?? id), info);
    side.append(vol, level);
    row.append(b, side, setup);
    e.append(head, row);
    const radio = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\./)?.[1] ?? "";
    const mine = () => (mic?.id === id ? mic : null);
    function draw(justLevel) {
      const m = mine(), top = m?.level ?? 0;
      bar(level, top);
      if (justLevel) return;
      m?.volume(Number(vol.value));
      e.classList.toggle("on", !!m?.on);
      e.classList.toggle("live", !!m?.live);
      b.textContent = !m ? "Turn on" : m.on ? "Turn off" : "Cancel";
      b.setAttribute("aria-pressed", !!m);
      info.textContent = !m ? "" : m.live ? "On air" : m.on ? "Ready" : "Starting…";
    }
    function start() {
      mic?.stop();
      if (!radio()) return problem("Choose the radio for this microphone");
      return microphoneOn(id, radio, c.codec, (l) => views.get(id)?.changed?.(l));
    }
    b.addEventListener("click", () => {
      if (editor) return;
      const m = mine();
      if (m) m.stop(); else start();
    });
    setup.addEventListener("click", () => { if (!editor) voiceSetup(start); });
    vol.addEventListener("input", () => { loudness.set("mic." + id, vol.value); draw(); });
    draw();
    return {
      el: e,
      changed: draw,
      show() { mine()?.check(); draw(); },
      watches: (k) => k.startsWith("var."),
      again() { mine()?.check(); draw(); },
    };
  }

  // Send a spot to DX clusters: the call and comment typed here, the
  // frequency of the radio. `radio` and `more` are functions.
  const spotTo = () => Object.entries(app.profile?.endpoints || {})
    .filter(([n, x]) => x.kind === "dx_cluster" && x.send_spots && !(app.profile.disabled || []).includes(n)).map(([n]) => n);
  function spotForm(d, radio, enabled) {
    const e = el("form", "pc-spotting"), rows = el("div", "q-rows"), says = el("p", "pc-says"), line = el("code");
    const box = (cls, title, more) => {
      const l = el("label", cls, title), i = el("input");
      Object.assign(i, { type: "text", autocomplete: "off", spellcheck: false, disabled: !enabled, ...more });
      l.append(i);
      rows.append(l);
      return i;
    };
    const who = box("q-call", "Call", { maxLength: 20, enterKeyHint: "send", value: d.call ?? "" });
    const text = box("q-text", "Comment", { maxLength: 30, enterKeyHint: "send", value: d.text ?? "", placeholder: "CW up 2" });
    who.setAttribute("autocapitalize", "characters");
    const to = el("div", "q-also"), foot = el("div", "pc-actions"), send = el("button", "primary", "Send spot");
    send.disabled = !enabled;
    foot.append(send);
    rows.append(to);
    e.append(rows, line, says, foot);
    const tell = (t, bad = false) => { says.textContent = says.title = t; says.classList.toggle("bad", bad); };
    const call = () => who.value.trim().toUpperCase();
    const hz = () => Number(app.state.get(`radio.${radio()}.rx1.vfo.a.freq`)) || 0;
    const khz = (f) => (Math.round(f / 100) / 10).toFixed(1);
    let drawn = null, busy = false;
    function draw() {
      const all = spotTo();
      if (all.join() !== drawn) {
        drawn = all.join();
        to.replaceChildren(...all.map((n, i) => {
          const l = el("label"), b = el("input");
          Object.assign(b, { type: "checkbox", value: n, disabled: !enabled, checked: keep.get("spot." + n) ?? i === 0 });
          b.addEventListener("input", () => keep.set("spot." + n, b.checked));
          l.append(b, n);
          return l;
        }));
        if (!all.length) tell("No DX cluster takes spots yet: allow it under Devices", true);
      }
      // What goes out, before it does.
      line.textContent = hz() ? ["dx", khz(hz()), call() || "…", text.value.trim()].filter(Boolean).join(" ") : "The radio has not reported its frequency yet";
    }
    for (const [k, i] of [["call", who], ["text", text]]) i.addEventListener("input", () => { d[k] = i.value; tell(""); draw(); });
    e.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (editor || !enabled || busy) return;
      const list = [...to.querySelectorAll("input:checked")].map((b) => b.value), spot = { call: call(), hz: hz(), comment: text.value.trim() };
      if (!spot.call) { tell("Type a callsign first", true); return who.focus(); }
      if (!spot.hz) return tell("The radio has not reported its frequency yet", true);
      if (!list.length) return tell("Tick where the spot goes", true);
      busy = send.disabled = true;
      tell("Sending…");
      const out = await Promise.all(list.map(async (n) => {
        const r = await api("POST", "/api/spots/" + encodeURIComponent(n), spot).catch(() => null);
        if (!r?.ok) return [false, `${n}: not sent. ${r?.data?.message || "ShackHub does not answer"}`];
        return [true, r.data.confirmed ? `${n}: spotted` : `${n}: sent, ${r.data.answer ? "it says: " + r.data.answer : "but the cluster has not shown it yet"}`, r.data.confirmed];
      }));
      busy = send.disabled = false;
      tell(`${spot.call} ${khz(spot.hz)} · ${out.map((o) => o[1]).join(" · ")}`, out.some((o) => !o[0]));
      // Keep what was typed until every cluster has it.
      if (out.every((o) => o[2]) && call() === spot.call) { d.call = d.text = who.value = text.value = ""; draw(); }
    });
    draw();
    return { el: e, draw, who };
  }
  function sendSpot(id, c, ctx) {
    const e = el("div", "pc pc-qso"), head = el("div", "pc-head"), now = el("span", "pc-value"), key = `${name}/${id}`;
    const radio = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\./)?.[1] ?? "";
    const form = spotForm(drafts.get(key) || drafts.set(key, {}).get(key), radio, ctx.enabled);
    head.append(el("span", "pc-label", c.label ?? id), now);
    e.append(head, form.el);
    const draw = () => {
      const f = app.state.get(`radio.${radio()}.rx1.vfo.a.freq`);
      now.textContent = f ? fmtFreq(f) : "–";
      form.draw();
    };
    draw();
    return { el: e, show: draw, watches: (k) => k.startsWith("var.") || k.endsWith(".rx1.vfo.a.freq"), again: draw };
  }
  // The same from the QSO form.
  function spotDialog(call, radio) {
    const box = el("dialog", "voice qsos"), close = el("button", "", "Close"), form = spotForm({ call }, () => radio, true);
    close.type = "button";
    close.addEventListener("click", () => box.close());
    form.el.lastChild.append(close);
    const timer = setInterval(form.draw, 300); // the radio may be tuned meanwhile
    box.append(el("h2", "", "Send a spot"), form.el);
    box.addEventListener("close", () => { clearInterval(timer); box.remove(); });
    document.body.append(box);
    box.showModal();
    form.who.focus();
  }

  // Log a QSO to Wavelog. ShackHub takes frequency, band, power and time from
  // the radio and its own clock, and keeps the QSO until Wavelog has it.
  const QSO_MODES = ["SSB", "CW", "AM", "FM", "FT8", "FT4", "RTTY", "PSK31", "PSK63", "JS8", "OLIVIA", "SSTV", "C4FM", "DMR", "DSTAR", "FREEDV"];
  const drafts = new Map(); // what was typed, for when the panel is drawn anew
  const keep = {
    get(k) { try { return JSON.parse(localStorage.getItem("shackhub.qso." + k)); } catch { return null; } },
    set(k, v) { try { localStorage.setItem("shackhub.qso." + k, JSON.stringify(v)); } catch { /* private mode */ } },
  };
  // GERMANY, from Wavelog, as it is written.
  const country = (t) => t.toLowerCase().replace(/(^|[\s(\-.])(?!(?:of|and|the)\b)\p{L}/gu, (m) => m.toUpperCase());
  function logQso(id, c, ctx) {
    const e = el("form", "pc pc-qso"), says = el("p", "pc-says"), now = el("span", "pc-value");
    const head = el("div", "pc-head"), foot = el("div", "pc-actions");
    const key = `${name}/${id}`;
    const d = drafts.get(key) || drafts.set(key, { typed: {}, own: {} }).get(key);
    const resolve = (k) => k.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "");
    const radio = () => resolve(ctx.key).match(/^radio\.([^.]+)\./)?.[1] ?? "";
    const state = (k) => app.state.get(`radio.${radio()}.${k}`);
    // The Wavelog entries that know this radio.
    const logs = () => Object.entries(app.profile?.endpoints || {})
      .filter(([n, x]) => x.kind === "wavelog" && x.radios?.[radio()] && !(app.profile.disabled || []).includes(n));

    // Other logging programs that take QSOs, such as N1MM; for any radio.
    const others = () => Object.entries(app.profile?.endpoints || {})
      .filter(([n, x]) => x.kind === "logger" && x.send_to && !(app.profile.disabled || []).includes(n)).map(([n]) => n);

    const fields = {};
    const field = (k, title, input, more = {}) => {
      const l = el("label", "q-" + k, title);
      Object.assign(input, { disabled: !ctx.enabled, ...more });
      if (input.tagName === "INPUT") Object.assign(input, { autocomplete: "off", spellcheck: false, type: "text" });
      l.append(input);
      fields[k] = input;
      input.addEventListener("input", () => {
        d.own[k] = input.value !== "";
        d.typed[k] = input.value;
      });
      return l;
    };
    const mode = el("select"), place = el("select");
    const rows = el("div", "q-rows");
    rows.append(
      field("call", "Call", el("input"), { maxLength: 20, enterKeyHint: "send" }),
      field("rst_sent", "RST sent", el("input"), { maxLength: 10 }),
      field("rst_rcvd", "RST rcvd", el("input"), { maxLength: 10 }),
      field("mode", "Mode", mode),
      field("name", "Name", el("input"), { maxLength: 60 }),
      field("grid", "Locator", el("input"), { maxLength: 8 }),
      field("place", "Station location", place),
      field("comment", "Comment", el("input"), { maxLength: 200 }),
    );
    const also = el("div", "q-also"); // which of the other programs get it
    rows.append(also);
    fields.call.setAttribute("autocapitalize", "characters");
    const send = el("button", "primary", "Log QSO"), clear = el("button", "", "Clear"), late = el("button", "", "");
    clear.type = late.type = "button";
    send.disabled = clear.disabled = !ctx.enabled;
    late.disabled = !ctx.enabled;
    const open = el("a", "button", "Open Wavelog");
    open.target = "_blank";
    open.rel = "noopener";
    // For the call typed here, or the one just logged.
    const spot = el("button", "", "Spot");
    spot.type = "button";
    spot.title = "Send this station to a DX cluster";
    spot.disabled = !ctx.enabled;
    spot.addEventListener("click", () => { if (!editor) spotDialog(call() || d.last || "", radio()); });
    foot.append(send, clear, spot, open, late);
    head.append(el("span", "pc-label", c.label ?? id), now);
    e.append(head, rows, says, foot);
    const tell = (text, bad = false) => { says.textContent = says.title = text; says.classList.toggle("bad", bad); };

    // ------------------------------------------------ mode and reports
    const RADIO_MODES = { USB: "SSB", LSB: "SSB", SSB: "SSB", CW: "CW", CWU: "CW", CWL: "CW", CWR: "CW", "CW-R": "CW", "CW-U": "CW", "CW-L": "CW", AM: "AM", SAM: "AM", DSB: "AM", AMN: "AM",
      FM: "FM", NFM: "FM", FMN: "FM", WFM: "FM", RTTY: "RTTY", RTTYL: "RTTY", RTTYU: "RTTY", RTTYR: "RTTY", FSK: "RTTY", FSKR: "RTTY" };
    const ofRadio = () => RADIO_MODES[String(state("rx1.mode") ?? "").toUpperCase()] ?? "";
    const usual = (m) => (["CW", "RTTY", "PSK31", "PSK63"].includes(m) ? "599" : ["FT8", "FT4", "JS8", ""].includes(m) ? "" : "59");
    function modes() {
      const auto = ofRadio();
      if (mode.dataset.auto !== auto || !mode.options.length) {
        mode.dataset.auto = auto;
        const first = el("option", "", auto || "Choose…");
        first.value = "";
        mode.replaceChildren(first, ...QSO_MODES.filter((m) => m !== auto).map((m) => el("option", "", m)));
      }
      mode.value = d.typed.mode ?? "";
      if (mode.selectedIndex < 0) { d.typed.mode = ""; mode.value = ""; }
      const rst = usual(mode.value || auto);
      for (const k of ["rst_sent", "rst_rcvd"]) if (!d.own[k]) fields[k].value = rst;
    }
    mode.addEventListener("input", () => { modes(); look(false); });

    // ------------------------------------------------ station locations
    // All of them, of every account. The last list is kept: a QSO can be
    // logged while Wavelog is down.
    let loaded = "", reload = 0;
    const mark = (n, account, s) => JSON.stringify([n, account, s]);
    function places() {
      const groups = logs().flatMap(([n]) => (keep.get("places." + n) || []).map((p) => ({ n, ...p })));
      const all = [], many = groups.filter((g) => g.stations.length).length > 1;
      place.textContent = "";
      for (const g of groups) {
        if (!g.stations.length) continue;
        const to = many ? el("optgroup") : place;
        if (many) { to.label = logs().length > 1 ? `${g.account} (${g.n})` : g.account; place.append(to); }
        for (const s of g.stations) {
          const o = el("option", "", [s.call, s.name, s.grid].filter(Boolean).join(" · "));
          o.value = mark(g.n, g.account, s.id);
          all.push({ v: o.value, g, s });
          to.append(o);
        }
      }
      // The one chosen last for this radio, else the active one of an
      // account the radio reports to.
      const last = keep.get("place." + radio());
      const mine = all.filter(({ g }) => String(app.state.get(`radio.${g.n}.assign.${radio()}`) ?? "").split(",").includes(g.account));
      const pick = all.find((x) => x.v === last) ?? mine.find((x) => x.s.active) ?? mine[0] ?? all.find((x) => x.s.active) ?? all[0];
      if (pick) place.value = pick.v; else place.append(el("option", "", "None yet"));
      link();
    }
    async function load() {
      const names = logs().map(([n]) => n);
      loaded = `${radio()} ${names} ${others()}`;
      places();
      place.parentElement.classList.toggle("hidden", !names.length && others().length > 0);
      also.replaceChildren(...others().map((n) => {
        const l = el("label"), box = el("input");
        box.type = "checkbox";
        box.value = n;
        box.disabled = !ctx.enabled;
        box.checked = keep.get("send." + n) ?? true;
        box.addEventListener("input", () => keep.set("send." + n, box.checked));
        l.append(box, names.length ? `also to ${n}` : `to ${n}`);
        return l;
      }));
      if (!names.length && others().length && radio()) return;
      if (!names.length) return tell(radio() ? `“${radio()}” does not report to Wavelog yet: set it up under Devices` : "Choose the radio for this form", true);
      if (!ctx.enabled || editor) return;
      for (const n of names) {
        const r = await api("GET", `/api/qsos/${encodeURIComponent(n)}/stations`).catch(() => null);
        const old = keep.get("places." + n) || [];
        if (r?.ok) {
          // An account that can't be asked now keeps the locations known before.
          keep.set("places." + n, r.data.map((p) => ({ account: p.account,
            stations: p.stations.length ? p.stations : old.find((o) => o.account === p.account)?.stations ?? [] })));
        }
        const bad = r?.ok ? r.data.filter((p) => p.problem) : [];
        const same = bad.length > 1 && bad.length === r.data.length && bad.every((p) => p.problem === bad[0].problem);
        const why = same ? bad[0].problem : bad.length ? bad.map((p) => `${p.account}: ${p.problem}`).join(". ") : r?.ok ? "" : r?.data?.message;
        if (!why) continue;
        if (!call() && !d.sent) tell("Station locations: " + why, true);
        clearTimeout(reload);
        reload = setTimeout(() => { if (e.isConnected) load(); }, 60000);
      }
      places();
    }
    place.addEventListener("input", () => { keep.set("place." + radio(), place.value); link(); look(false); });
    const target = () => { try { const [endpoint, account, station] = JSON.parse(place.value); return { endpoint, account, station }; } catch { return null; } };

    // ------------------------------------------------ the other station
    const call = () => fields.call.value.trim().toUpperCase();
    const complete = (s) => /^[A-Z0-9/]{3,}$/.test(s) && /\d/.test(s) && /[A-Z]/.test(s);
    function link() {
      const url = app.profile?.endpoints?.[target()?.endpoint ?? logs()[0]?.[0]]?.url;
      open.classList.toggle("hidden", !/^https?:\/\//.test(url ?? ""));
      if (!url) return;
      const base = url.trim().replace(/\/+$/, "").replace(/\/index\.php$/, "") + "/index.php/";
      open.href = base + (call() ? "qso/log_qso?callsign=" + encodeURIComponent(call()) : "qso?manual=0");
    }
    let asked = 0, timer = 0;
    async function look(callbook) {
      clearTimeout(timer);
      const n = ++asked, t = target(), who = call();
      if (!complete(who) || editor || !ctx.enabled) return;
      if (!t) return callbook && askQrz(n, who, true);
      const q = new URLSearchParams({ account: t.account, radio: radio(), mode: mode.value, call: who, callbook });
      const r = await api("GET", `/api/qsos/${encodeURIComponent(t.endpoint)}/lookup?${q}`).catch(() => null);
      if (n !== asked || call() !== who || !e.isConnected) return;
      if (!r?.ok) {
        tell(r?.data?.message || "No answer from ShackHub", true);
        if (callbook) askQrz(n, who, false);
        return;
      }
      const k = r.data, band = String(state("rx1.band") ?? "");
      for (const f of ["name", "grid"]) if (!d.own[f] && k[f]) d.typed[f] = fields[f].value = k[f];
      if (callbook) askQrz(n, who, false);
      tell([country(k.country), k.continent, k.worked_band_mode ? `worked on ${band} in this mode` : k.worked_band ? `worked on ${band}, new in this mode`
        : k.worked ? `worked before, new on ${band || "this band"}` : "not worked yet", k.confirmed && "confirmed", k.country && !k.country_confirmed && "country not confirmed yet"].filter(Boolean).join(" · "));
    }
    // QRZ.com itself, for what Wavelog did not know or without Wavelog.
    async function askQrz(n, who, alone) {
      const open = ["name", "grid"].filter((f) => !fields[f].value.trim());
      if (!app.profile?.qrz || (!open.length && !alone)) return;
      const r = await api("GET", "/api/callbook?call=" + encodeURIComponent(who)).catch(() => null);
      if (n !== asked || call() !== who || !e.isConnected) return;
      if (!r?.ok) return tell([!alone && says.textContent, r?.data?.message || "No answer from ShackHub"].filter(Boolean).join(" · "), alone);
      for (const f of open) if (!d.own[f] && r.data[f]) d.typed[f] = fields[f].value = r.data[f];
      if (alone) tell(r.data.name || r.data.grid || r.data.country ? r.data.country : "Not found at QRZ.com");
    }
    fields.call.addEventListener("input", () => {
      d.has = []; // another QSO
      if (!call()) d.began = undefined; else d.began ??= performance.now();
      // What came from Wavelog belongs to the call before.
      for (const f of ["name", "grid"]) if (!d.own[f]) d.typed[f] = fields[f].value = "";
      asked++;
      tell("");
      link();
      clearTimeout(timer);
      timer = setTimeout(() => look(false), 500);
    });
    // The callbook only for a complete call: some have a daily limit.
    fields.call.addEventListener("change", () => look(true));

    // ------------------------------------------------ logging
    function empty() {
      const m = d.typed.mode;
      d.typed = m ? { mode: m } : {}; // the next QSO is in the same mode
      d.own = {};
      d.began = undefined;
      d.has = [];
      asked++;
      clearTimeout(timer);
      for (const [k, f] of Object.entries(fields)) if (f.tagName === "INPUT") f.value = d.typed[k] ?? "";
      modes();
      link();
      tell("");
    }
    clear.addEventListener("click", () => { empty(); fields.call.focus(); });
    e.addEventListener("keydown", (ev) => { if (ev.key === "Escape" && ctx.enabled) { ev.preventDefault(); empty(); } });
    e.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (editor || !ctx.enabled || send.disabled) return;
      const t = target();
      if (!complete(call())) { tell("Type a callsign first", true); return fields.call.focus(); }
      const to = [...also.querySelectorAll("input:checked")].map((b) => b.value);
      if (!t && logs().length) return tell("There is no station location to log to yet", true);
      if (!t && !to.length) return tell("Tick where the QSO goes", true);
      if (!mode.value && !ofRadio()) { tell("Choose the mode: the radio does not say which one it is", true); return mode.focus(); }
      send.disabled = true;
      clearTimeout(timer);
      asked++; // a late answer must not hide what is said here
      const v = (k) => fields[k].value.trim();
      const qso = { radio: radio(), call: call(), mode: mode.value,
        rst_sent: v("rst_sent"), rst_rcvd: v("rst_rcvd"), name: v("name"), grid: v("grid"), comment: v("comment") };
      const post = (endpoint, more) => api("POST", `/api/qsos/${encodeURIComponent(endpoint)}`,
        { ...qso, ...more, age_s: (performance.now() - (d.began ?? performance.now())) / 1000 }).catch(() => null);
      const why = (r) => r?.data?.message || "ShackHub does not answer";
      // The other programs first: they can't take a QSO later, Wavelog can.
      // One that has it does not get it again after another one failed.
      d.has ??= [];
      let r;
      for (const n of to) {
        if (d.has.includes(n)) continue;
        r = await post(n);
        if (!r?.ok) {
          send.disabled = false;
          return tell(`Not sent to ${n}: ${why(r)}. Log again, or untick ${n}.`, true);
        }
        d.has.push(n);
      }
      if (t) r = await post(t.endpoint, { account: t.account, station: t.station });
      send.disabled = false;
      if (t && !r?.ok) return tell("Not logged in Wavelog: " + why(r), true);
      d.last = qso.call;
      const sent = d.has, what = r ? `${r.data.call} on ${r.data.band} in ${r.data.mode}` : qso.call;
      empty();
      if (t) {
        d.sent = { id: r.data.id, what: sent.length ? `${what}, sent to ${sent.join(", ")}` : what };
        tell(`${d.sent.what}: saved, on its way to Wavelog`);
        follow();
      } else tell(`${what}: sent to ${sent.join(", ")}`);
      fields.call.focus();
    });
    // How the last QSO fares.
    async function follow() {
      const s = d.sent;
      if (!s) return;
      const r = await api("GET", "/api/qsos").catch(() => null);
      if (!r?.ok || d.sent !== s) return;
      const w = r.data.find((x) => x.id === s.id);
      const free = !call(); // or the line is about the next station by now
      if (!w) { d.sent = null; if (free) tell(`${s.what}: logged in Wavelog`); }
      else if (w.why && free) tell(`${s.what}: ${w.refused ? "refused. " : "saved, waiting. "}${w.why}`, w.refused);
    }
    late.addEventListener("click", () => { if (!editor) waitingQsos(); });

    function draw() {
      const f = state("rx1.vfo.a.freq"), m = state("rx1.mode");
      now.textContent = f ? [fmtFreq(f), m].filter(Boolean).join(" ") : "–";
      modes();
      const n = logs().reduce((sum, [l]) => sum + (Number(app.state.get(`radio.${l}.qso.waiting`)) || 0), 0);
      late.textContent = `${n} waiting`;
      late.classList.toggle("hidden", !n);
      spot.classList.toggle("hidden", !spotTo().length);
      if (`${radio()} ${logs().map(([l]) => l)} ${others()}` !== loaded) load();
    }
    for (const [k, f] of Object.entries(fields)) if (f.tagName === "INPUT" && d.typed[k]) f.value = d.typed[k];
    draw();
    if (d.sent) follow();
    return {
      el: e,
      show: draw,
      watches: (k) => k.startsWith("var.") || /^radio\.[^.]+\.(qso\.|rx1\.(mode|band|vfo\.a\.freq)$)/.test(k),
      again(k) { draw(); if (/\.qso\./.test(k ?? "")) follow(); },
    };
  }
  // QSOs that are not in Wavelog yet.
  function waitingQsos() {
    const box = el("dialog", "voice qsos"), list = el("div", "q-list"), foot = el("div", "voice-foot"), close = el("button", "", "Close");
    close.type = "button";
    close.addEventListener("click", () => box.close());
    foot.append(close);
    box.append(el("h2", "", "QSOs waiting for Wavelog"), list, foot);
    const act = async (method, w) => {
      const r = await api(method, "/api/qsos/waiting/" + encodeURIComponent(w.id));
      if (!r.ok) problem(r.data?.message || "That did not work.");
      fill();
    };
    async function fill() {
      const r = await api("GET", "/api/qsos").catch(() => null);
      if (!r?.ok) return list.replaceChildren(el("p", "bad", r?.data?.message || "No answer from ShackHub"));
      list.replaceChildren(...r.data.map((w) => {
        const row = el("div", "q-wait"), text = el("div"), again = el("button", "small", "Try again"), drop = el("button", "small danger", "Delete");
        text.append(el("b", "", w.call), ` ${w.band} ${w.mode} · ${w.time} UTC · ${w.account}`,
          el("small", w.refused ? "bad" : "muted", w.refused ? "Refused: " + w.why : w.why || "On its way"));
        again.addEventListener("click", () => act("POST", w));
        drop.addEventListener("click", () => {
          if (drop.dataset.sure) return act("DELETE", w);
          drop.dataset.sure = "1";
          drop.textContent = "Really delete?";
        });
        row.append(text, again, drop);
        return row;
      }));
      if (!r.data.length) list.append(el("p", "muted", "None: all QSOs are in Wavelog."));
    }
    fill();
    const timer = setInterval(() => { if (!list.querySelector("[data-sure]")) fill(); }, 3000);
    box.addEventListener("close", () => { clearInterval(timer); box.remove(); });
    document.body.append(box);
    box.showModal();
  }

  // Stored frequencies: click one to go there, store where the radio is.
  function memories(id, c, ctx) {
    const e = el("div", "pc pc-memories");
    const head = el("div", "pc-head"), list = el("div", "pc-list"), form = el("form", "hidden");
    head.append(el("span", "pc-label", c.label ?? id));
    e.append(head, list, form);
    const all = Object.entries(app.profile?.memories || {}).sort(([a, x], [b, y]) => x.freq - y.freq || a.localeCompare(b));
    const rows = new Map();
    // The receiver this control works, e.g. radio.sdr.rx1.
    const now = (k) => {
      const key = ctx.maps[0]?.action?.set?.key ?? "";
      const rx = key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").replace(/\.memory$/, "");
      return app.state.get(`${rx}.${k}`);
    };
    const here = () => {
      const freq = now("vfo.a.freq"), mode = now("mode"), filter = now("filter.width");
      return { freq, ...(mode ? { mode: String(mode) } : {}), ...(filter > 0 ? { filter } : {}) };
    };
    const small = (text, run, cls = "") => {
      const b = el("button", "small " + cls, text);
      b.type = "button";
      b.addEventListener("click", run);
      return b;
    };
    const close = () => { form.classList.add("hidden"); list.classList.remove("hidden"); };
    function ask(name) { // no name: store a new one
      const old = name === undefined ? null : app.profile.memories[name];
      const what = old || here();
      if (!what.freq) return problem("The radio has not reported its frequency yet.");
      const field = el("input");
      field.maxLength = 40;
      field.setAttribute("aria-label", "Name of the memory");
      field.value = name ?? [mhz(what.freq / 1000), what.mode].filter(Boolean).join(" ");
      const bad = el("small", "bad");
      const act = async (method, to, body) => {
        const r = await api(method, "/api/memories/" + encodeURIComponent(to), body);
        if (r.ok && r.data?.ok) { close(); refreshProfile(); } else bad.textContent = r.data?.message || "It could not be saved.";
      };
      const save = (m) => {
        const to = field.value.trim();
        if (!to) { bad.textContent = "Give it a name."; return; }
        act("PUT", to, { ...m, ...(old ? { was: name } : {}) });
      };
      form.onsubmit = (ev) => { ev.preventDefault(); save(what); };
      const ok = el("button", "small primary", old ? "Rename" : "Store");
      const line = el("div", "pc-actions");
      line.append(ok);
      if (old) {
        line.append(small("Replace with current", () => (now("vfo.a.freq") ? save(here()) : problem("The radio has not reported its frequency yet."))),
          small("Delete", () => act("DELETE", name), "danger"));
      }
      line.append(small("Cancel", close));
      form.replaceChildren(el("small", "muted", describe(what)), field, line, bad);
      form.classList.remove("hidden");
      list.classList.add("hidden");
      field.focus();
      field.select();
    }
    const describe = (m) => [fmtFreq(m.freq), m.mode, m.filter && `${m.filter} Hz wide`].filter(Boolean).join(" · ");
    if (ctx.enabled) head.append(small("Store", () => ask()));
    for (const [name, m] of all) {
      const row = el("div", "pc-memory"), go = el("button");
      go.type = "button";
      go.disabled = !ctx.enabled;
      go.title = describe(m);
      go.append(el("b", "", name), el("span", "", fmtFreq(m.freq)), el("em", "", m.mode ?? ""));
      go.addEventListener("click", () => input(id, { choose: name }));
      row.append(go);
      if (ctx.enabled) {
        const more = small("⋯", () => ask(name));
        more.setAttribute("aria-label", `Change ${name}`);
        row.append(more);
      }
      list.append(row);
      rows.set(name, row);
    }
    if (!all.length) list.append(el("p", "muted", ctx.enabled ? "Nothing stored yet. “Store” keeps the frequency, mode and filter of the radio." : "Nothing stored yet."));
    return {
      el: e,
      show(s) { for (const [n, row] of rows) row.classList.toggle("on", n === s.text); },
    };
  }
  // A compass: the needle is where the antenna points, the open mark where it
  // turns to. Click or drag to a direction and let go to turn there.
  function rotator(id, c, ctx) {
    const NS = "http://www.w3.org/2000/svg";
    const e = el("div", "pc pc-rotator" + (ctx.enabled && ctx.maps.length ? " works" : ""));
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "0 0 200 200");
    const add = (tag, attrs, text) => {
      const n = document.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
      if (text !== undefined) n.textContent = text;
      svg.append(n);
      return n;
    };
    const point = (deg, r) => {
      const a = (deg * Math.PI) / 180;
      return [100 + r * Math.sin(a), 100 - r * Math.cos(a)].map((n) => +n.toFixed(1));
    };
    add("circle", { class: "rose", cx: 100, cy: 100, r: 78 });
    const dead = add("path", { class: "dead", d: "" });
    for (let d = 0; d < 360; d += 10) {
      const [x1, y1] = point(d, 78), [x2, y2] = point(d, d % 30 ? 74 : 69);
      add("line", { class: "mark", x1, y1, x2, y2 });
    }
    for (const [i, t] of ["N", "E", "S", "W"].entries()) {
      const [x, y] = point(i * 90, 89);
      add("text", { x, y: y + 5 }, t);
    }
    const arrow = (cls, d) => { const n = add("path", { class: cls + " hidden", d }); n.style.transformOrigin = "100px 100px"; return n; };
    const target = arrow("target", "M100 24L92 38H108Z");
    const needle = arrow("needle", "M100 34L107 104H93Z");
    add("circle", { class: "hub", cx: 100, cy: 100, r: 9 });
    const aim = arrow("aim", "M100 100V26M93 37L100 24L107 37");
    const value = el("span", "pc-value", "–"), says = el("span", "pc-says");
    const head = el("div", "pc-head"), foot = el("div", "pc-head");
    head.append(el("span", "pc-label", c.label ?? id), value);
    const stop = el("button", "small", "Stop");
    stop.type = "button";
    stop.disabled = !(ctx.enabled && ctx.maps.length);
    stop.addEventListener("click", () => { cancel(); input(id, { choose: "stop" }); });
    foot.append(says, stop);
    e.append(head, svg, foot);

    // The rotator this control turns, e.g. radio.rotor.rot
    const base = () => (ctx.maps[0]?.action?.set?.key ?? "")
      .replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").replace(/\.target\.heading$/, "");
    const now = (k) => {
      const v = app.state.get(`${base()}.${k}`);
      return v === undefined || v === "" || !Number.isFinite(+v) ? undefined : +v;
    };
    const deg = (v) => `${Math.round(v) % 360}°`;
    const NAMES = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    const turn = (n, v) => {
      n.classList.toggle("hidden", v === undefined);
      if (v !== undefined) n.style.transform = `rotate(${v}deg)`;
    };
    // Where it can point: false within the gap between its two ends.
    const reaches = (h) => {
      const lo = now("min_az"), hi = now("max_az");
      return lo === undefined || hi === undefined || [-2, -1, 0, 1, 2].some((n) => h + 360 * n >= lo && h + 360 * n <= hi);
    };
    let heading, aimed = null;
    function paint() {
      const to = now("target.heading"), moving = isOn(app.state.get(`${base()}.moving`)), up = now("el");
      turn(needle, heading);
      const off = to === undefined || heading === undefined ? 0 : Math.abs(((to - heading + 540) % 360) - 180);
      turn(target, off > 2 ? to : undefined);
      turn(aim, aimed ?? undefined);
      value.textContent = heading === undefined ? "–" : `${deg(heading)} ${NAMES[Math.round(heading / 45) % 8]}`;
      says.textContent = aimed !== null ? (reaches(aimed) ? `Turn to ${deg(aimed)}` : `Can't reach ${deg(aimed)}`)
        : moving && off > 2 ? `Turning to ${deg(to)}` : moving ? "Turning" : up && Math.round(up) ? `Elevation ${Math.round(up)}°` : "";
      stop.classList.toggle("danger", moving);
      const lo = now("min_az"), hi = now("max_az");
      const gap = lo !== undefined && hi !== undefined && hi - lo < 359.5 && hi > lo;
      if (gap) {
        const [x1, y1] = point(hi, 78), [x2, y2] = point(lo, 78);
        dead.setAttribute("d", `M100 100L${x1} ${y1}A78 78 0 ${360 - (hi - lo) > 180 ? 1 : 0} 1 ${x2} ${y2}Z`);
      } else dead.setAttribute("d", "");
      svg.setAttribute("aria-valuenow", heading === undefined ? 0 : Math.round(heading) % 360);
      svg.setAttribute("aria-valuetext", [value.textContent, says.textContent].filter(Boolean).join(", "));
    }
    const cancel = () => { aimed = null; paint(); };
    const go = () => {
      const h = aimed;
      cancel();
      if (h === null) return;
      if (reaches(h)) input(id, { choose: String(h) }); else problem(`The rotator can't point to ${deg(h)}.`);
    };
    if (ctx.enabled && ctx.maps.length) {
      svg.setAttribute("role", "slider");
      svg.setAttribute("tabindex", "0");
      svg.setAttribute("aria-label", `${c.label ?? id}: arrow keys pick a direction, Enter turns there`);
      svg.setAttribute("aria-valuemin", 0);
      svg.setAttribute("aria-valuemax", 359);
      // The middle is no direction: letting go there turns nothing.
      const at = (ev) => {
        const r = svg.getBoundingClientRect(), size = Math.min(r.width, r.height);
        const x = ev.clientX - r.left - r.width / 2, y = ev.clientY - r.top - r.height / 2;
        const far = Math.hypot(x, y) / size;
        return far < 0.08 || far > 0.75 ? null : Math.round((Math.atan2(x, -y) * 180) / Math.PI + 360) % 360;
      };
      let finger = null;
      svg.addEventListener("pointerdown", (ev) => {
        if (ev.button || finger !== null) return;
        finger = ev.pointerId;
        svg.setPointerCapture(finger);
        aimed = at(ev);
        paint();
      });
      svg.addEventListener("pointermove", (ev) => { if (ev.pointerId === finger) { aimed = at(ev); paint(); } });
      svg.addEventListener("pointerup", (ev) => { if (ev.pointerId === finger) { finger = null; aimed = at(ev); go(); } });
      svg.addEventListener("pointercancel", (ev) => { if (ev.pointerId === finger) { finger = null; cancel(); } });
      svg.addEventListener("keydown", (ev) => {
        const by = { ArrowRight: 5, ArrowUp: 1, ArrowLeft: -5, ArrowDown: -1 }[ev.key];
        if (by) aimed = (Math.round(aimed ?? now("target.heading") ?? heading ?? 0) + by + 360) % 360;
        else if (ev.key === "Enter" && aimed !== null) { ev.preventDefault(); return go(); }
        else if (ev.key === "Escape" && aimed !== null) { finger = null; aimed = null; }
        else return;
        ev.preventDefault();
        paint();
      });
      svg.addEventListener("blur", () => { if (finger === null) cancel(); });
    }
    return {
      el: e,
      show(s) {
        heading = s.value === undefined || s.value === "" || !Number.isFinite(+s.value) ? undefined : +s.value;
        paint();
      },
      watches: (key) => key.startsWith(base() + "."),
      again: paint,
    };
  }
  // Radios against antennas: a click connects. The bridge refuses an antenna
  // that is in use and never switches under a transmitter; this shows it.
  function antennaSwitch(id, c, ctx) {
    const e = el("div", "pc pc-antennas"), grid = el("div", "pc-matrix");
    const ants = c.choices || [], rows = c.rows || [];
    const named = (i) => c.names?.[i] ?? ants[i];
    const key = (k) => k.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "");
    const same = (a, b) => a !== undefined && a !== "" && (String(a) === String(b) || Number(a) === Number(b));
    grid.style.setProperty("--ants", ants.length);
    const longest = Math.max(1, ...ants.map((_, i) => named(i).length));
    if (longest * 8 > ((c.size?.[0] ?? 1) * ctx.cell) / (ants.length + 1.1) - 6) grid.classList.add("tight");
    grid.setAttribute("role", "group");
    grid.setAttribute("aria-label", c.label ?? id);
    grid.append(el("span", "pc-label", c.label ?? id));
    ants.forEach((_, i) => { const h = el("span", "pc-ant", named(i)); h.title = named(i); grid.append(h); });
    const cells = rows.map((r, n) => {
      const head = el("span", "pc-rig", r.name);
      head.title = r.name;
      grid.append(head);
      const all = ants.map((a, i) => {
        const b = el("button");
        b.type = "button";
        b.addEventListener("click", () => {
          const on = b.classList.contains("on");
          if (!on) input(id, { choose: `${n}:${a}` });
          else if (c.off !== undefined) input(id, { choose: `${n}:` });
        });
        grid.append(b);
        return b;
      });
      return { head, all };
    });
    e.append(grid);
    function paint() {
      const at = rows.map((r) => {
        const v = r.shows ? app.state.get(key(r.shows)) : undefined;
        return v ?? app.state.get(key(r.key || ""));
      });
      rows.forEach((r, n) => {
        const { head, all } = cells[n];
        const tx = !!r.radio && ["ptt", "tune"].some((k) => isOn(app.state.get(key(`radio.${r.radio}.tx.${k}`))));
        head.classList.toggle("tx", tx);
        ants.forEach((a, i) => {
          const on = same(at[n], a), user = c.shared ? -1 : at.findIndex((v, m) => m !== n && same(v, a)), b = all[i];
          b.classList.toggle("on", on);
          b.classList.toggle("taken", !on && user >= 0);
          b.classList.toggle("held", !on && tx);
          b.disabled = !ctx.enabled || tx || (!on && user >= 0);
          b.setAttribute("aria-pressed", on);
          const why = tx ? `${r.name} is transmitting` : !on && user >= 0 ? `${named(i)} is in use by ${rows[user].name}` : `${r.name}: ${named(i)}`;
          b.title = why;
          b.setAttribute("aria-label", why);
        });
      });
    }
    const keys = () => rows.flatMap((r) => [r.key, r.shows, r.radio && `radio.${r.radio}.tx.ptt`, r.radio && `radio.${r.radio}.tx.tune`]).filter(Boolean).map(key);
    paint();
    return { el: e, show: paint, watches: (k) => k.startsWith("var.") || keys().includes(k), again: paint };
  }
  function problem(message) {
    const n = $("#panel-note");
    n.textContent = message;
    n.classList.add("bad");
    n.classList.remove("hidden");
    clearTimeout(noteTimer);
    noteTimer = setTimeout(note, 5000);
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

  const KINDS = { button, switch: button, knob: slider, fader: slider, meter, analog_meter: analog, frequency, selector, band_map: bandMap, spectrum, audio, microphone, log_qso: logQso, send_spot: sendSpot, memories, rotator, antenna_switch: antennaSwitch, display, led };

  // ---------------------------------------------------------- the keyboard
  // Controls can have keys of their own (`hotkey`, `key_up`, `key_down`).
  // They work while the panel is on screen and nothing is being typed.
  const down = new Map(); // physical key -> function that lets go
  window.addEventListener("keydown", (ev) => {
    if (ev.ctrlKey || ev.altKey || ev.metaKey) { // the release may never arrive
      for (const release of down.values()) release();
      down.clear();
      return;
    }
    if (ev.defaultPrevented || !onScreen() || !online || editor) return;
    if (ev.target.closest?.("input, select, textarea, [contenteditable]")) return;
    const name = ev.key === " " ? "space" : ev.key.toLowerCase();
    const k = [...views.values()].flatMap((v) => v.hotkeys || []).find((h) => h.name === name);
    if (!k) return;
    ev.preventDefault();
    if (ev.repeat || down.has(ev.code)) return;
    down.set(ev.code, k.release);
    k.press();
  });
  window.addEventListener("keyup", (ev) => {
    const release = down.get(ev.code);
    if (!release) return;
    ev.preventDefault(); // or the button with the focus would be clicked too
    down.delete(ev.code);
    release();
  });

  // ---------------------------------------------------------- drawing
  function rights(maps, type) {
    const me = app.me || {};
    const tx = type === "microphone" || transmits(maps);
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
  // The thin line above a panel that stands alone.
  function aloneBar(list) {
    const b = $("#panel-bar"), title = list[name]?.surface.title || name || "ShackHub";
    document.title = title;
    b.textContent = "";
    b.append(el("span", "", title));
    if (canFull) {
      const f = el("button", "small", "Full screen");
      f.addEventListener("click", fullScreen);
      b.append(f);
    }
    const a = el("a", "", "ShackHub");
    a.href = "./#panels";
    b.append(a);
  }
  function draw() {
    if (editor) return;
    const list = all();
    const names = Object.keys(list);
    if (!list[name] && !(only && names.length)) { letGo(); silence(); name = names[0] ?? null; }
    const me = app.me || {}, kind = screenKind();
    const key = JSON.stringify([name, kind, list[name]?.surface, list[name]?.mappings, list[name]?.feedback, app.profile?.memories, app.profile?.iaru_region, names, me.auth, me.role, me.tx]);
    if (key === drawn) { for (const id of views.keys()) apply(id); return; }
    letGo();
    drawn = key;
    views.clear();
    const bar = $("#panel-names");
    bar.textContent = "";
    const admin = me.role === "admin";
    bar.classList.toggle("hidden", !names.length && !admin);
    if (names.length > 1) for (const n of names) {
      const b = el("button", n === name ? "primary" : "", list[n].surface.title || n);
      b.addEventListener("click", () => { letGo(); if (n !== name) silence(); name = n; draw(); });
      bar.append(b);
    }
    const tools = el("span", "panel-tools");
    if (name && canFull) {
      const b = el("button", "", "Full screen");
      b.addEventListener("click", fullScreen);
      tools.append(b);
    }
    if (name) {
      const a = el("a", "button", "Open alone");
      a.href = "panel/" + encodeURIComponent(name);
      a.target = "_blank";
      a.title = "This panel without the rest of the page, to bookmark on a tablet or phone";
      tools.append(a);
    }
    bar.append(tools);
    if (admin) {
      if (name) {
        const b = el("button", "", "Edit");
        b.addEventListener("click", () => panelEditor.open(name, !!list[name].builtin));
        tools.append(b);
      }
      const b = el("button", "", "New panel");
      b.addEventListener("click", () => panelEditor.create());
      tools.append(b);
    }
    if (only) aloneBar(list);
    const box = $("#panel");
    box.textContent = "";
    note();
    if (!name) {
      const e = el("p", "muted", "There is no radio yet. Once one is set up, a panel for it appears here. ");
      const a = el("a", "admin-only", "Add a radio in Devices");
      a.href = "#devices";
      e.append(a);
      box.style.removeProperty("--cols");
      box.append(e);
      return;
    }
    const panel = list[name];
    if (!panel) { // an old bookmark
      const e = el("p", "muted", `There is no panel “${name}” any more. `);
      for (const n of names) {
        const a = el("a", "", list[n].surface.title || n);
        a.href = "panel/" + encodeURIComponent(n);
        e.append(a, " ");
      }
      box.style.setProperty("--cols", 1);
      box.append(e);
      return;
    }
    const layout = layoutOf(panel.surface, kind);
    const steps = Object.keys(panel.surface.controls || {}).some((id) => mapped(panel, id)
      .some((m) => m.action?.set?.key === STEP_KEY || m.action?.cycle?.key === STEP_KEY));
    box.style.setProperty("--cols", layout.columns);
    box.style.setProperty("--rows", Math.max(1, ...Object.values(layout.controls).map((p) => p.at[1] + (p.size?.[1] ?? 1))));
    for (const [id, c] of Object.entries(panel.surface.controls || {})) {
      const place = layout.controls[id];
      if (!place) continue; // not on this screen
      const maps = mapped(panel, id);
      const ctx = { maps, steps, light: hasLight(panel, id), key: keyShown(maps, panel.feedback, id), cell: cellOf(kind, layout.columns), ...rights(maps, c.type) };
      const v = KINDS[c.type](id, { ...c, size: place.size }, ctx);
      v.color = c.color;
      const [x, y] = place.at, [w, h] = place.size || [1, 1];
      v.el.style.gridArea = `${y + 1} / ${x + 1} / span ${h} / span ${w}`;
      v.el.dataset.control = id;
      if (!ctx.enabled && ["button", "switch", "knob", "fader", "selector", "band_map", "spectrum", "memories", "rotator", "antenna_switch", "microphone", "log_qso", "send_spot"].includes(c.type)) {
        v.el.classList.add("locked");
        v.el.title = ctx.why;
        if (c.type === "microphone") v.el.querySelectorAll("button, input").forEach((x) => { x.disabled = true; });
        if (v.el.tagName === "BUTTON") v.el.disabled = true;
      }
      box.append(v.el);
      views.set(id, v);
      apply(id);
    }
    silence((id) => views.get(id)?.changed);
  }

  return {
    hello(p) { shows = p; online = true; $("#panel").classList.remove("offline"); note(); draw(); },
    update() { dxNews++; if (online) draw(); },
    show(panel, control, s) {
      (shows[panel] ||= {})[control] = s;
      if (editor) editor.show(panel, control, s);
      else if (panel === name) apply(control);
    },
    // For controls that show more than one value.
    state(key) {
      for (const v of views.values()) if (v.watches?.(key)) v.again(key);
    },
    spots,
    mic(m) {
      if (!mic || m.radio !== mic.radio) return;
      if (!m.on) return mic.stop(m.message);
      Object.assign(mic, { on: true, live: m.live });
      if (m.message) problem(m.message);
      views.get(mic.id)?.changed?.();
    },
    refused(control, message) {
      if (editor) return;
      const n = $("#panel-note");
      n.textContent = message;
      n.classList.add("bad");
      n.classList.remove("hidden");
      clearTimeout(noteTimer);
      noteTimer = setTimeout(note, 5000);
    },
    // Without a connection nothing on the panel is true any more. The
    // bridge has let go of everything by itself.
    offline() { online = false;
      mic?.stop();
      letGo();
      $("#panel").classList.add("offline");
      if (only) { $("#panel-note").textContent = "No connection to ShackHub. Trying again…"; $("#panel-note").classList.remove("hidden"); }
    },
    // For the editor: draw a control that does nothing, and take over the grid.
    build(id, c, maps, feedback, kind, columns) {
      return KINDS[c.type](id, c, { maps, light: hasLight({ feedback }, id), key: keyShown(maps, feedback, id), cell: cellOf(kind, columns), enabled: true });
    },
    layoutOf,
    only,
    last: (panel, control) => (shows[panel] || {})[control] || {},
    names: () => Object.keys(all()),
    edit(e) { letGo(); silence(); editor = e; drawn = ""; views.clear(); clearTimeout(noteTimer); $("#panel-note").classList.add("hidden"); },
    editDone(show) { editor = null; if (show) name = show; draw(); },
    select(n) { if (!editor) { if (n !== name) silence(); name = n; draw(); } },
    shown(on) { if (visible && !on) { letGo(); mic?.stop(); } visible = on; },
  };
})();
