// SPDX-License-Identifier: GPL-3.0-or-later
// Panel editor: arrange controls on the grid of a web panel and choose what
// they do. Works on a copy (`doc`) and saves panel, mappings and feedback in
// one step. Mappings it does not understand are kept as they are.
"use strict";

const panelEditor = (() => {
  let doc = null; // { surface, mappings, feedback, selectors }
  let was = null; // what the file said when editing began, null = new panel
  let name = "";
  let selected = null;
  let undo = [], changing = "";
  let shown = {}; // control -> what it shows now, saved or not
  let other = null; // control whose key is typed by hand
  let views = new Map(); // control -> { box, view }

  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  };
  const button = (text, run, cls = "") => {
    const b = el("button", cls, text);
    b.type = "button";
    b.addEventListener("click", run);
    return b;
  };
  const copy = (x) => JSON.parse(JSON.stringify(x));
  const slug = (s) => s.toLowerCase().normalize("NFKD").replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "");
  const free = (base, taken) => {
    let n = base, i = 2;
    while (taken.includes(n)) n = `${base}_${i++}`;
    return n;
  };
  let screen = ""; // "" = computer, "tablet" or "phone": which arrangement is edited
  const cols = () => (screen ? doc.surface.layouts[screen].columns : doc.surface.grid?.columns ?? 12);
  const controls = () => (doc.surface.controls ||= {});
  // Where the controls are on the screen being edited: { id: { at, size } }.
  const spots = () => (screen ? (doc.surface.layouts[screen].controls ||= {}) : controls());
  const mapOf = (id) => doc.mappings.filter((m) => m.input.control === id);
  const showOf = (id) => doc.feedback.filter((f) => f.output.control === id);

  // ---------------------------------------------------------- the radio
  function endpointsOf(...kinds) {
    const p = app.profile || {}, off = new Set(p.disabled || []);
    return Object.keys(p.endpoints || {}).filter((n) => kinds.includes(p.endpoints[n].kind) && !off.has(n));
  }
  const radios = () => endpointsOf(...RADIO_KINDS);
  // The selector that switches radios: of the profile, or one the panel brings.
  function radioSelector() {
    const all = { ...(app.profile?.selectors || {}), ...(doc.selectors || {}) };
    const kinds = radios();
    if (all.radio?.length > 1) return "radio";
    return Object.keys(all).find((s) => all[s].length > 1 && all[s].every((x) => kinds.includes(x)));
  }
  const choicesOf = (s) => [...((app.profile?.selectors || {})[s] || (doc.selectors || {})[s] || [])];
  function radio() {
    const s = radioSelector();
    return "radio." + (s ? "$" + s : radios()[0] || "radio");
  }
  const logVolume = () => {
    const e = app.profile?.endpoints || {};
    return radios().length > 0 && radios().every((r) => e[r].kind === "tci");
  };

  // ---------------------------------------------------------- the palette
  // map: [control, action], show: { key | text, output extras }
  function palette() {
    const R = radio();
    const curve = logVolume() ? { log: { range_db: 60 } } : undefined;
    const button = { kind: "button" }, choice = { kind: "choice" };
    const mode = `${R}.rx1.mode`, freq = `${R}.rx1.vfo.a.freq`;
    const ready = [
      ["Frequency", { type: "frequency", size: [6, 2] }, [{ kind: "relative" }, { step: { key: freq, mode_key: mode, base: { default: 100, CW: 10, AM: 1000, FM: 2500 }, snap: true } }], { key: freq }],
      ["Step size", { type: "selector", size: [6, 1], label: "Step", choices: ["0", "10", "100", "500", "1000", "10000"], names: ["Auto", "10 Hz", "100 Hz", "500 Hz", "1 kHz", "10 kHz"] }, [choice, { set: { key: STEP_KEY } }], { key: STEP_KEY }],
      ["PTT (hold)", { type: "button", size: [2, 2], label: "PTT", color: "#d92d2d" }, [button, { set: { key: `${R}.tx.ptt`, value: "{pressed}" } }], { key: `${R}.tx.ptt` }],
      ["Tune (on/off)", { type: "button", size: [2, 1], label: "TUNE", color: "#d92d2d" }, [button, { toggle: `${R}.tx.tune` }], { key: `${R}.tx.tune` }],
      ["Bands", { type: "selector", size: [12, 1], label: "Band", choices: ["160m", "80m", "60m", "40m", "30m", "20m", "17m", "15m", "12m", "10m", "6m"], names: ["160", "80", "60", "40", "30", "20", "17", "15", "12", "10", "6"] }, [choice, { set: { key: `${R}.rx1.band` } }], { key: `${R}.rx1.band` }],
      ["Modes", { type: "selector", size: [6, 1], label: "Mode", choices: ["LSB", "USB", "CWU", "AM", "DIGU"], names: ["LSB", "USB", "CW", "AM", "DIG"] }, [choice, { set: { key: mode } }], { key: mode }],
      ["Band map", { type: "band_map", size: [12, 2], label: "Band" }, [choice, { set: { key: freq } }], { key: freq }],
      ["Memories", { type: "memories", size: [6, 4], label: "Memories" }, [choice, { set: { key: `${R}.rx1.memory` } }], { key: `${R}.rx1.memory` }],
      ["Mode, next", { type: "button", size: [2, 2], label: "Mode" }, [button, { cycle: { key: mode, values: ["LSB", "USB", "CWU", "AM", "DIGU"] } }], { key: mode }],
      ["One mode", { type: "button", size: [1, 1], label: "USB" }, [button, { set: { key: mode, value: "USB" } }], { text: "", led: { on_when: `${mode} == USB` } }],
      ["Go to frequency", { type: "button", size: [2, 1], label: "40 m" }, [button, { set: { key: freq, value: "7100000" } }], { text: "", led: { on_when: `${R}.rx1.band == 40m` } }],
      ["Volume", { type: "fader", size: [6, 1], label: "Volume" }, [{ kind: "absolute", curve }, { set: { key: `${R}.volume` } }], { key: `${R}.volume`, fader: curve && { curve } }],
      ["Drive", { type: "fader", size: [6, 1], label: "Drive", unit: "%", range: [0, 100] }, [{ kind: "absolute", range: [0, 100] }, { set: { key: `${R}.tx.drive` } }], { key: `${R}.tx.drive` }],
      ["S meter", { type: "analog_meter", size: [4, 3], label: "S", unit: "dBm", range: [-127, -33], warn: -73 }, null, { key: `${R}.rx1.meter.s` }],
      ["Power meter", { type: "analog_meter", size: [4, 3], label: "Power", unit: "W", range: [0, 100] }, null, { key: `${R}.tx.meter.power` }],
      ["SWR", { type: "meter", size: [3, 1], label: "SWR", range: [1, 3], warn: 2 }, null, { key: `${R}.tx.meter.swr` }],
      ["Band", { type: "display", size: [2, 1], label: "Band" }, null, { key: `${R}.rx1.band` }],
    ];
    if (radioSelector() || radios().length > 1) {
      ready.push(["Radios", { type: "selector", size: [4, 1], label: "Radio", choices: [] }, [choice, { select: { name: "", to: "{value}" } }], { key: "" }]);
      ready.push(["Next radio", { type: "button", size: [2, 1], label: "Radio" }, [button, { select: { name: "", to: "next" } }], { key: "" }]);
    }
    if (!radios().length) ready.length = 0;
    // Only TCI brings the signal itself.
    const scopes = endpointsOf("tci");
    const all = scopes.length && radios().every((r) => scopes.includes(r));
    for (const r of all ? [R] : scopes.map((r) => "radio." + r)) {
      const more = all || scopes.length < 2 ? "" : ` ${r.slice(6)}`, key = `${r}.rx1.vfo.a.freq`;
      ready.push(["Spectrum" + more, { type: "spectrum", size: [12, 5], label: "Spectrum" + more }, [choice, { set: { key } }], { key }]);
    }
    // Radios with sound: over TCI, or with a sound device chosen for them.
    const heard = radios().filter((r) => app.profile.endpoints[r].kind === "tci" || app.profile.endpoints[r].audio);
    const every = heard.length === radios().length;
    for (const r of every && heard.length ? [R] : heard.map((r) => "radio." + r)) {
      const more = every || heard.length < 2 ? "" : ` ${r.slice(6)}`;
      ready.push(["Receive audio" + more, { type: "audio", size: [3, 1], label: "Audio" + more }, null, { key: `${r}.rx1.vfo.a.freq` }]);
    }
    // Radios that take the browser's microphone.
    const talks = radios().filter((r) => app.profile.endpoints[r].kind === "tci" || app.profile.endpoints[r].audio_out);
    const each = talks.length === radios().length;
    for (const r of each && talks.length ? [R] : talks.map((r) => "radio." + r)) {
      const more = each || talks.length < 2 ? "" : ` ${r.slice(6)}`;
      ready.push(["Microphone" + more, { type: "microphone", size: [3, 1], label: "Microphone" + more }, null, { key: `${r}.tx.ptt` }]);
    }
    // Radios that report to Wavelog can log there too; other logging programs
    // take QSOs from any radio.
    const programs = endpointsOf("logger").some((l) => app.profile.endpoints[l].send_to);
    const logged = radios().filter((r) => programs || endpointsOf("wavelog").some((w) => app.profile.endpoints[w].radios?.[r]));
    const whole = logged.length === radios().length;
    for (const r of whole && logged.length ? [R] : logged.map((r) => "radio." + r)) {
      const more = whole || logged.length < 2 ? "" : ` ${r.slice(6)}`;
      ready.push(["Log QSO" + more, { type: "log_qso", size: [6, 5], label: "Log QSO" + more }, null, { key: `${r}.rx1.vfo.a.freq` }]);
    }
    if (endpointsOf("dx_cluster").some((d) => app.profile.endpoints[d].send_spots)) ready.push(["Send spot", { type: "send_spot", size: [4, 4], label: "Send spot" }, null, { key: `${R}.rx1.vfo.a.freq` }]);
    const rotators = endpointsOf("rotctld");
    for (const r of rotators) {
      const more = rotators.length > 1 ? ` ${r}` : "", K = `radio.${r}.rot`;
      ready.push(["Rotator" + more, { type: "rotator", size: [4, 4], label: "Rotator" + more }, [choice, { set: { key: `${K}.target.heading` } }], { key: `${K}.heading` }]);
      ready.push(["Elevation" + more, { type: "fader", size: [4, 1], label: "Elevation" + more, unit: "°", range: [0, 90] }, [{ kind: "absolute", range: [0, 90] }, { set: { key: `${K}.target.el` } }], { key: `${K}.el` }]);
      ready.push(["Park rotator" + more, { type: "button", size: [2, 1], label: "Park" + more }, [button, { set: { key: `${K}.park`, value: "true" } }], { text: "" }]);
    }
    // Rows: [radio, key, where the switch reports, endpoint of the radio]
    const matrix = (title, rows, more = {}) => ["" + title, { type: "antenna_switch", size: [6, Math.max(3, rows.length + 1)], label: "Antennas", choices: ["1", "2", "3", "4"],
      names: ["Antenna 1", "Antenna 2", "Antenna 3", "Antenna 4"], rows, ...more }];
    for (const g of endpointsOf("antenna_genius")) {
      const names = [...app.state].map(([k, v]) => [k.match(/^radio\.([^.]+)\.antenna\.(\d+)$/), v]).filter(([m]) => m?.[1] === g)
        .map(([m, v]) => [+m[2], String(v)]).sort(([a], [b]) => a - b);
      ready.push(matrix(endpointsOf("antenna_genius").length > 1 ? `Antenna Genius ${g}` : "Antenna Genius",
        ["a", "b"].map((p, i) => ({ name: radios()[i] || `Port ${p.toUpperCase()}`, key: `radio.${g}.port.${p}.ant`, shows: `radio.${g}.port.${p}.tx`, ...(radios()[i] ? { radio: radios()[i] } : {}) })),
        { off: "0", ...(names.length ? { choices: names.map(([n]) => String(n)), names: names.map(([, v]) => v) } : {}) }));
    }
    for (const n of endpointsOf("antenna_switch")) {
      const s = app.profile.endpoints[n], K = `radio.${n}.port`;
      ready.push(matrix(endpointsOf("antenna_switch").length > 1 ? `Antenna switch ${n}` : "Antenna switch",
        s.ports.map((r, i) => ({ name: r.replace("$", "") || `Port ${i + 1}`, key: `${K}.${i + 1}.ant`, shows: `${K}.${i + 1}.at`, ...(r ? { radio: r } : {}) })),
        { off: "0", choices: s.antennas.map((_, i) => String(i + 1)), names: s.antennas, ...(s.shared ? { shared: true } : {}) }));
    }
    const rigs = radios().slice(0, 4);
    const plain = [
      matrix(endpointsOf("antenna_switch").length ? "Other antenna switch" : "Antenna switch", rigs.length ? rigs.map((r) => ({ name: r, key: `var.antenna_${slug(r)}`, radio: r })) : [1, 2].map((n) => ({ name: `Radio ${n}`, key: `var.antenna_${n}` }))),
      ["Button", { type: "button", size: [2, 1], label: "Button" }],
      ["Switch", { type: "switch", size: [2, 1], label: "Switch" }],
      ["Selector", { type: "selector", size: [4, 1], label: "Selector", choices: ["1", "2", "3"] }],
      ["Knob", { type: "knob", size: [2, 2], label: "Knob" }],
      ["Fader", { type: "fader", size: [4, 1], label: "Fader" }],
      ["Display", { type: "display", size: [2, 1], label: "Display" }],
      ["LED", { type: "led", size: [2, 1], label: "LED" }],
      ["Bar meter", { type: "meter", size: [3, 1], label: "Meter" }],
      ["Analog meter", { type: "analog_meter", size: [4, 3], label: "Meter" }],
    ];
    return { ready, plain };
  }

  // ---------------------------------------------------------- changes
  // Changes with the same `what` in a row (typing, dragging) undo together.
  function change(what, run) {
    if (what !== changing) {
      undo.push(JSON.stringify([doc, selected, screen]));
      if (undo.length > 100) undo.shift();
    }
    changing = what;
    run();
    bar();
    preview(80);
  }
  function back() {
    if (!undo.length) return;
    [doc, selected, screen] = JSON.parse(undo.pop());
    changing = "";
    drawAll();
    preview(0);
  }
  const overlaps = (id, [x, y], [w, h]) => Object.entries(spots()).some(([o, c]) => {
    const [cw, ch] = c.size || [1, 1];
    return o !== id && x < c.at[0] + cw && c.at[0] < x + w && y < c.at[1] + ch && c.at[1] < y + h;
  });
  // Put a control into the first free spot: always on the computer's
  // arrangement, and also on the one being edited.
  function settle(id, c) {
    const here = screen;
    screen = "";
    c.size = [Math.min(c.size[0], cols()), c.size[1]];
    controls()[id] = { ...c, at: room(c.size) };
    screen = here;
    if (here) show(id, c.size);
  }
  function show(id, size) {
    size = [Math.min(size[0], cols()), size[1]];
    spots()[id] = { at: room(size), size };
  }
  function room(size) {
    for (let y = 0; ; y++) for (let x = 0; x + size[0] <= cols(); x++) if (!overlaps(null, [x, y], size)) return [x, y];
  }
  const input = (id) => ({ surface: name, control: id });
  function setMap(id, control, action) {
    doc.mappings = doc.mappings.filter((m) => m.input.control !== id);
    if (action) doc.mappings.push({ name: `${name} ${id}`, input: input(id), control: copy(control), action });
  }
  function setShow(id, show) {
    doc.feedback = doc.feedback.filter((f) => f.output.control !== id);
    if (!show) return;
    const { key, text, ...more } = copy(show);
    doc.feedback.push({ ...(text !== undefined ? { text } : { key }), output: { ...input(id), ...more } });
  }
  // The frequency display of a panel uses the step chosen on it.
  const setsStep = (m) => m.action?.set?.key === STEP_KEY || m.action?.cycle?.key === STEP_KEY;
  const tunes = (m) => /\.vfo\.\w+\.freq$/.test(m.action?.step?.key || "") ? [m.action.step] : [];
  function followStep() {
    if (!doc.mappings.some(setsStep)) return;
    for (const s of doc.mappings.flatMap(tunes)) s.min_from ??= STEP_KEY;
  }
  function unfollowStep() {
    if (doc.mappings.some(setsStep)) return;
    for (const s of doc.mappings.flatMap(tunes)) if (s.min_from === STEP_KEY) delete s.min_from;
  }
  function insert([title, c, map, show]) {
    change("add" + Date.now(), () => {
      c = copy(c);
      const id = free(slug(c.label || title) || "control", Object.keys(controls()));
      settle(id, c);
      if (map) {
        map = copy(map);
        if (map[1].select) {
          let s = radioSelector();
          if (!s) {
            s = free("radio", Object.keys(app.profile?.selectors || {}));
            (doc.selectors ||= {})[s] = radios();
          }
          map[1].select.name = s;
          if (c.type === "selector") controls()[id].choices = choicesOf(s);
          show = { key: "var." + s };
        }
        setMap(id, map[0], map[1]);
        followStep();
      }
      if (show) setShow(id, show);
      selected = id;
    });
    drawAll();
    views.get(selected).box.scrollIntoView({ block: "nearest" });
  }
  function removeControl(id) {
    change("remove" + id, () => {
      if (screen) { delete spots()[id]; selected = null; return; }
      delete controls()[id];
      for (const l of Object.values(doc.surface.layouts || {})) delete l.controls?.[id];
      const step = mapOf(id).some(setsStep);
      setMap(id);
      setShow(id);
      if (step) unfollowStep();
      selected = null;
    });
    drawAll();
  }
  // A control with what it does and shows, to put it elsewhere.
  const take = (id) => copy({ id, control: { ...controls()[id], size: spots()[id]?.size }, mappings: mapOf(id), feedback: showOf(id),
    selectors: { ...(app.profile?.selectors || {}), ...(doc.selectors || {}) } });
  function put(t) {
    change("copy" + Date.now(), () => {
      const c = copy(t.control), n = free(t.id.replace(/_\d+$/, ""), Object.keys(controls()));
      c.size ||= [1, 1];
      settle(n, c);
      for (const m of copy(t.mappings)) doc.mappings.push({ ...m, name: `${name} ${n}`, input: { ...m.input, ...input(n) } });
      followStep();
      for (const f of copy(t.feedback)) doc.feedback.push({ ...f, output: { ...f.output, ...input(n) } });
      // From a panel whose radio switch was never saved.
      const uses = JSON.stringify([t.mappings, t.feedback]);
      const known = { ...(app.profile?.selectors || {}), ...(doc.selectors || {}) };
      for (const [s, list] of Object.entries(t.selectors)) {
        if (!known[s] && (uses.includes("$" + s) || uses.includes("var." + s))) (doc.selectors ||= {})[s] = list;
      }
      selected = n;
    });
    drawAll();
    views.get(selected).box.focus();
  }
  const duplicate = (id) => put(take(id));

  // Ctrl or Cmd with C, X, V and Z. The copied control is kept in the
  // browser, so it can be pasted into another panel too.
  const CLIP = "shackhub-control";
  function shortcut(ev) {
    if (!doc || !(ev.ctrlKey || ev.metaKey) || ev.shiftKey || ev.altKey) return;
    if (!$("#tab-panels").classList.contains("active")) return;
    // Text fields and selected text keep their own copy and paste.
    if (ev.target.closest?.("input, select, textarea")) return;
    const key = ev.key.toLowerCase();
    if ("cx".includes(key) && (selected === null || String(getSelection()))) return;
    if (key === "c" || key === "x") {
      localStorage.setItem(CLIP, JSON.stringify(take(selected)));
      if (key === "x") removeControl(selected);
    } else if (key === "v") {
      const t = localStorage.getItem(CLIP);
      if (!t) return;
      put(JSON.parse(t));
    } else if (key === "z") {
      back();
      views.get(selected)?.box.focus();
    } else return;
    ev.preventDefault();
  }
  document.addEventListener("keydown", shortcut);

  // ---------------------------------------------------------- live values
  // The bridge says what the controls show, also those not saved yet.
  let previewTimer = 0;
  function preview(wait = 400) {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(async () => {
      const mine = doc;
      if (!mine) return;
      if (!document.hidden && $("#tab-panels").classList.contains("active")) {
        const r = await api("POST", "/api/panel-preview/" + encodeURIComponent(name), mine).catch(() => null);
        if (doc !== mine) { if (doc) preview(); return; }
        if (r?.ok) {
          shown = r.data;
          for (const [id, { view }] of views) view.show(shown[id] || {});
          hint();
        }
      }
      preview();
    }, wait);
  }
  // What meters, displays and LEDs can show, with a fitting scale.
  function sources() {
    const R = radio();
    if (!radios().length) return [];
    return [
      ["S meter", `${R}.rx1.meter.s`, { unit: "dBm", range: [-127, -33], warn: -73 }, "{K:int} dBm"],
      ["Power", `${R}.tx.meter.power`, { unit: "W", range: [0, 100] }, "{K:int} W"],
      ["SWR", `${R}.tx.meter.swr`, { range: [1, 3], warn: 2 }, "{K:1}"],
      ["Volume", `${R}.volume`, {}],
      ["Drive", `${R}.tx.drive`, { unit: "%", range: [0, 100] }, "{K:int} %"],
      ["Frequency", `${R}.rx1.vfo.a.freq`],
      ["Mode", `${R}.rx1.mode`],
      ["Band", `${R}.rx1.band`],
      ["Transmitting", `${R}.tx.ptt`],
      ["Tuning", `${R}.tx.tune`],
    ].map(([title, key, scale, tpl]) => ({ title, key, scale, text: tpl?.replace("K", key) }));
  }
  function sourcesFor(type) {
    const all = sources();
    if (type === "led") return all.slice(8);
    if (type.endsWith("meter")) return all.slice(0, 5);
    return all.slice(0, 8).filter((x) => x.title !== "Volume");
  }
  // The rule of a source on a control: meters need the number, displays
  // want it with its unit.
  const ruleOf = (type, src) => (type === "display" && src.text ? { text: src.text } : { key: src.key });
  const sourceOf = (type, f) => sourcesFor(type).find((x) => f && (f.key === x.key || (type === "display" && x.text && f.text === x.text)));
  function fitScale(c, src) {
    for (const k of ["unit", "range", "warn"]) delete c[k];
    Object.assign(c, copy(src.scale));
  }
  function hint() {
    const h = $("#pe-hint");
    if (!h || !controls()[selected]) return;
    const f = showOf(selected)[0], s = shown[selected] || {};
    const empty = f?.key ? s.value === undefined : f?.text ? s.text === undefined || s.text.includes("--") : false;
    h.textContent = empty ? "No value yet. Is the radio connected, and does it send this?" : "";
  }

  // ---------------------------------------------------------- the grid
  function place(id) {
    const { box } = views.get(id), c = spots()[id], [x, y] = c.at, [w, h] = c.size || [1, 1];
    box.style.gridArea = `${y + 1} / ${x + 1} / span ${h} / span ${w}`;
  }
  function drawControl(id) {
    const c = controls()[id];
    const box = views.get(id)?.box ?? el("div", "pe-box");
    box.textContent = "";
    const view = panels.build(id, { ...c, size: spots()[id].size }, mapOf(id), showOf(id), screen, cols());
    view.el.inert = true;
    if (c.color) view.el.style.setProperty("--c", c.color);
    view.show(shown[id] || {});
    const grip = el("span", "pe-grip");
    box.append(view.el, grip);
    box.dataset.edit = id;
    box.classList.toggle("selected", id === selected);
    if (!views.has(id)) {
      box.tabIndex = 0;
      box.setAttribute("aria-label", c.label || id);
      drag(box, id);
    }
    views.set(id, { box, view });
    place(id);
    return box;
  }
  function drawGrid() {
    const grid = $("#panel");
    grid.textContent = "";
    views = new Map();
    grid.style.setProperty("--cols", cols());
    grid.classList.add("editing");
    for (const id of Object.keys(spots())) grid.append(drawControl(id));
    const end = el("div", "pe-end"); // room to drag into
    end.style.gridRow = bottom() + 3;
    end.style.gridColumn = "1";
    grid.append(end);
  }
  const bottom = () => Math.max(0, ...Object.values(spots()).map((c) => c.at[1] + (c.size?.[1] ?? 1)));

  const hit = (a, b) => a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3];
  const around = (list) => {
    const x = Math.min(...list.map((r) => r[0])), y = Math.min(...list.map((r) => r[1]));
    return [x, y, Math.max(...list.map((r) => r[0] + r[2])) - x, Math.max(...list.map((r) => r[1] + r[3])) - y];
  };
  // `id` goes to `me`, and the controls there go together to the nearest free
  // spot between their place and the one `id` left. Null if they don't fit.
  function swap(was, id, me) {
    const rest = Object.keys(was).filter((o) => o !== id), away = rest.filter((o) => hit(me, was[o]));
    if (!away.length) return null;
    const fixed = [me, ...rest.filter((o) => !away.includes(o)).map((o) => was[o])];
    const group = around(away.map((o) => was[o])), all = around([was[id], group]);
    let best = null;
    for (let y = all[1]; y <= all[1] + all[3] - group[3]; y++) {
      for (let x = all[0]; x <= all[0] + all[2] - group[2]; x++) {
        const dx = x - group[0], dy = y - group[1], far = Math.abs(dx) + Math.abs(dy);
        if (best && best.far <= far) continue;
        const moved = away.map((o) => [was[o][0] + dx, was[o][1] + dy, was[o][2], was[o][3]]);
        if (!moved.some((r) => fixed.some((f) => hit(r, f)))) best = { far, moved };
      }
    }
    return best && { ...was, [id]: me, ...Object.fromEntries(away.map((o, n) => [o, best.moved[n]])) };
  }
  // Where every control goes when `id` takes the place `at`: the ones in its
  // way swap places with it if they fit there, else they move down.
  // `was` is the layout before the move: { id: [x, y, w, h] }.
  function arrange(was, id, at, size) {
    const me = [...at, ...size], rest = Object.keys(was).filter((o) => o !== id);
    const away = rest.filter((o) => hit(me, was[o]));
    if (!away.length) return { ...was, [id]: me };
    if (String(size) === String(was[id].slice(2))) {
      // Roughly on the other one is enough: try the places close by too.
      const group = around(away.map((o) => was[o])), near = [];
      const rx = Math.floor(Math.max(size[0], group[2]) / 2), ry = Math.floor(Math.max(size[1], group[3]) / 2);
      for (let dy = -ry; dy <= ry; dy++) for (let dx = -rx; dx <= rx; dx++) near.push([dx, dy]);
      near.sort((a, b) => Math.abs(a[0]) + Math.abs(a[1]) - Math.abs(b[0]) - Math.abs(b[1]));
      for (const [dx, dy] of near) {
        const x = at[0] + dx, y = at[1] + dy;
        const r = x >= 0 && y >= 0 && x + size[0] <= cols() && swap(was, id, [x, y, ...size]);
        if (r) return r;
      }
    }
    const out = { [id]: me };
    for (const o of rest.sort((a, b) => was[a][1] - was[b][1] || was[a][0] - was[b][0])) {
      const r = [...was[o]];
      for (let f; (f = Object.values(out).find((x) => hit(r, x)));) r[1] = f[1] + f[3];
      out[o] = r;
    }
    return out;
  }
  const layout = () => Object.fromEntries(Object.entries(spots()).map(([o, c]) => [o, [...c.at, ...(c.size || [1, 1])]]));
  // The layout before the move that is going on, so that controls it only
  // passes over return to their place.
  let before = null;
  function moveTo(id, at, size, what) {
    size = [Math.max(1, Math.min(cols(), size[0])), Math.max(1, Math.min(20, size[1]))];
    at = [Math.max(0, Math.min(cols() - size[0], at[0])), Math.max(0, Math.min(99, at[1]))];
    const now = layout();
    if (what !== changing || before?.what !== what) before = { what, was: now };
    const next = arrange(before.was, id, at, size);
    if (Object.values(next).some((r) => r[1] > 99)) return false;
    const moved = Object.keys(next).filter((o) => String(next[o]) !== String(now[o]));
    if (!moved.length) return true;
    change(what, () => {
      for (const o of moved) {
        const [x, y, w, h] = next[o], c = spots()[o];
        c.at = [x, y];
        if (o === id) c.size = [w, h];
      }
    });
    moved.forEach(place);
    return true;
  }
  function drag(box, id) {
    let from = null;
    const cell = () => {
      const g = $("#panel"), s = getComputedStyle(g), gap = parseFloat(s.columnGap) || 0;
      return [(g.clientWidth + gap) / cols(), parseFloat(s.gridAutoRows) + gap];
    };
    box.addEventListener("pointerdown", (ev) => {
      if (ev.button !== 0) return;
      if (selected !== id) select(id);
      const c = spots()[id];
      from = { x: ev.clientX, y: ev.clientY, at: c.at, size: c.size || [1, 1], resize: ev.target.classList.contains("pe-grip"), what: "drag" + Date.now() };
      box.setPointerCapture(ev.pointerId);
    });
    box.addEventListener("pointermove", (ev) => {
      if (!from) return;
      const [cw, ch] = cell();
      const dx = Math.round((ev.clientX - from.x) / cw), dy = Math.round((ev.clientY - from.y) / ch);
      const plus = ([a, b]) => [a + dx, b + dy];
      const ok = from.resize
        ? moveTo(id, from.at, [Math.min(plus(from.size)[0], cols() - from.at[0]), plus(from.size)[1]], from.what)
        : moveTo(id, plus(from.at), from.size, from.what);
      box.classList.toggle("blocked", !ok);
    });
    for (const t of ["pointerup", "pointercancel"]) {
      box.addEventListener(t, () => {
        if (!from) return;
        from = null;
        box.classList.remove("blocked");
        $("#panel .pe-end").style.gridRow = bottom() + 3;
      });
    }
    box.addEventListener("focus", () => { if (selected !== id) select(id); });
    box.addEventListener("keydown", (ev) => {
      const d = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[ev.key];
      const c = spots()[id], size = c.size || [1, 1];
      if (d) {
        ev.preventDefault();
        if (ev.shiftKey) moveTo(id, c.at, [Math.min(size[0] + d[0], cols() - c.at[0]), size[1] + d[1]], "keys" + id);
        else moveTo(id, [c.at[0] + d[0], c.at[1] + d[1]], size, "keys" + id);
      } else if (ev.key === "Delete") { ev.preventDefault(); removeControl(id); }
    });
  }
  function select(id) {
    if (id !== null && !spots()[id]) { screen = ""; drawAll(); }
    if (selected !== null) views.get(selected)?.box.classList.remove("selected");
    selected = id;
    changing = "";
    if (id !== null) views.get(id).box.classList.add("selected");
    sheet();
  }

  // ---------------------------------------------------------- the side sheet
  const DOES = {
    hold: "On while held", toggle: "Switch on / off", set: "Set a value", cycle: "Next of a list",
    select: "Switch radios", choose: "Set what is chosen", value: "Set by position", step: "Turn up / down", own: "Written in the profile",
  };
  const POSSIBLE = {
    button: ["hold", "toggle", "set", "cycle", "select"], switch: ["toggle"], fader: ["value"],
    selector: ["choose", "select"], knob: ["value", "step"], frequency: ["step"],
    band_map: ["choose"], spectrum: ["choose"], memories: ["choose"], rotator: ["choose"],
  };
  function doing(id) {
    const maps = mapOf(id);
    if (!maps.length) return "";
    const a = maps[0].action, kind = maps[0].control.kind;
    if (maps.length > 1 || Object.keys(a).length !== 1) return "own";
    if (kind === "choice") return a.select ? "select" : a.set && [undefined, null, "{value}"].includes(a.set.value) ? "choose" : "own";
    if (a.set) return kind === "absolute" ? (a.set.value === undefined ? "value" : "own") : a.set.value === "{pressed}" ? "hold" : "set";
    return ["toggle", "cycle", "select", "step"].find((k) => a[k] !== undefined) || "own";
  }
  function setDoing(id, does) {
    const old = mapOf(id)[0], key = keyOf(id) || "", c = controls()[id];
    const choice = { kind: "choice" }, radios = radioSelector() || "radio";
    const button = { kind: "button" };
    const [control, action] = {
      hold: [button, { set: { key, value: "{pressed}" } }],
      toggle: [button, { toggle: key }],
      set: [button, { set: { key, value: "1" } }],
      cycle: [button, { cycle: { key, values: [] } }],
      choose: [choice, { set: { key } }],
      select: c.type === "selector" ? [choice, { select: { name: radios, to: "{value}" } }] : [button, { select: { name: radios, to: "next" } }],
      value: [{ kind: "absolute", ...(controls()[id].range ? { range: controls()[id].range } : {}) }, { set: { key } }],
      step: [{ kind: "relative" }, { step: { key, base: 1 } }],
    }[does] || [];
    setMap(id, control, action);
    if (action && old?.when) mapOf(id)[0].when = old.when;
    if (does === "select") {
      setShow(id, { key: "var." + radios });
      if (c.type === "selector") { c.choices = choicesOf(radios); delete c.names; }
    }
  }
  function keyOf(id) {
    const a = mapOf(id)[0]?.action;
    if (!a) return undefined;
    return typeof a.toggle === "string" ? a.toggle : (a.set || a.cycle || a.step)?.key;
  }
  function setKey(id, key) {
    const old = keyOf(id), a = mapOf(id)[0].action;
    if (a.toggle !== undefined) a.toggle = key; else (a.set || a.cycle || a.step).key = key;
    // The control shows what it changes, unless told otherwise.
    const f = showOf(id);
    if (!f.length) setShow(id, { key });
    else if (f.length === 1 && f[0].key === old) f[0].key = key;
  }
  function field(label, make, hint) {
    const l = el("label", "", label);
    l.append(make);
    if (hint) l.append(el("small", "muted", hint));
    return l;
  }
  function text(value, on, { list, ...attrs } = {}) {
    const i = el("input");
    Object.assign(i, attrs); // the type first: it decides which values fit
    i.value = value ?? "";
    if (list) i.setAttribute("list", list);
    i.addEventListener("input", () => on(i.value));
    return i;
  }
  // Draw the sheet again once the focus has moved on, and keep it there.
  function resheet() {
    setTimeout(() => {
      const all = () => [...$("#panel-sheet").querySelectorAll("input, select, button")];
      const i = all().indexOf(document.activeElement);
      if (doc) sheet();
      if (i >= 0) all()[i]?.focus();
    });
  }
  function sheet() {
    const s = $("#panel-sheet");
    s.textContent = "";
    if (selected === null || !spots()[selected]) { drawPalette(s); return; }
    const id = selected, c = controls()[id];
    const edit = (what, run) => change(`${what} ${id}`, () => { run(); drawControl(id); });
    const setOr = (o, k, v) => { if (v === undefined || v === "") delete o[k]; else o[k] = v; };
    const head = el("div", "pe-head");
    head.append(el("b", "", c.type.replace("_", " ")), button("Done", () => select(null)));
    s.append(head);
    s.append(field("Label", text(c.label, (v) => edit("label", () => setOr(c, "label", v)))));

    const color = text(/^#[0-9a-f]{6}$/i.test(c.color || "") ? c.color : "#f0a330", (v) => edit("color", () => { c.color = v; }), { type: "color" });
    const colors = field("Color", color);
    if (c.color) colors.append(button("Default color", () => { edit("nocolor", () => { delete c.color; }); sheet(); }, "small"));
    s.append(colors);

    const choiceField = (title, hint) => {
      if ([...(c.choices || []), ...(c.names || [])].some((x) => /[,=]/.test(x))) return;
      const now = (c.choices || []).map((v, i) => ((c.names?.[i] ?? v) === v ? v : `${v} = ${c.names[i]}`)).join(", ");
      s.append(field(title, text(now, (v) => edit("choices", () => {
        const list = v.split(",").map((x) => x.split("=").map((y) => y.trim())).filter(([x]) => x);
        c.choices = list.map(([x]) => x);
        c.names = list.map(([x, n]) => n || x);
        if (String(c.names) === String(c.choices)) delete c.names;
      }), { spellcheck: false }), hint));
    };
    if (c.type === "antenna_switch") {
      choiceField("Antennas", "What the switch calls it = its name, with commas: 1 = Beam, 2 = Dipole");
      c.rows.forEach((r, n) => {
        const box = el("fieldset", "pe-rig");
        box.append(el("legend", "", `Radio ${n + 1}`));
        box.append(field("Name", text(r.name, (v) => edit("rig" + n, () => { r.name = v; }))));
        const pick = el("select");
        for (const [v, t] of [["", "None"], ...radios().map((x) => [x, x]), ...(radioSelector() ? [["$" + radioSelector(), "The selected radio"]] : [])]) {
          const o = el("option", "", t);
          o.value = v;
          pick.append(o);
        }
        pick.value = r.radio || "";
        pick.addEventListener("change", () => edit("radio" + n, () => setOr(r, "radio", pick.value)));
        box.append(field("Don't switch while this transmits", pick));
        box.append(field("Key that takes the antenna", text(r.key, (v) => edit("rigkey" + n, () => { r.key = v.trim(); }), { list: "key-list", spellcheck: false }), "A var.… can be sent on over MQTT or HTTP by an automation"));
        box.append(field("Key that reports it (optional)", text(r.shows, (v) => edit("rigshows" + n, () => setOr(r, "shows", v.trim())), { list: "key-list", spellcheck: false })));
        if (c.rows.length > 1) box.append(button("Remove radio", () => { edit("rigout", () => c.rows.splice(n, 1)); sheet(); }, "small"));
        s.append(box);
      });
      s.append(button("Add a radio", () => { edit("rigin" + c.rows.length, () => {
        const used = c.rows.map((x) => x.key);
        const k = free("var.antenna_" + (c.rows.length + 1), used);
        c.rows.push({ name: `Radio ${c.rows.length + 1}`, key: k });
      }); sheet(); }, "small"));
      s.append(field("Value for no antenna (optional)", text(c.off, (v) => edit("off", () => setOr(c, "off", v.trim())), { spellcheck: false }), "Then a click on the connected antenna disconnects it"));
      const sh = el("input");
      sh.type = "checkbox";
      sh.checked = !!c.shared;
      sh.addEventListener("change", () => edit("shared", () => setOr(c, "shared", sh.checked || undefined)));
      const l = el("label", "pe-check");
      l.append(sh, " Several radios may use the same antenna");
      s.append(l);
    }

    if (c.type === "audio" || c.type === "microphone") {
      const pick = el("select");
      for (const [v, t] of [["", "Automatic"], ["opus", "Opus, little data"], ["full", "Uncompressed"]]) {
        const o = el("option", "", t);
        o.value = v;
        pick.append(o);
      }
      pick.value = c.codec || "";
      pick.addEventListener("change", () => edit("codec", () => setOr(c, "codec", pick.value || undefined)));
      s.append(field("Sound", pick, "Automatic: Opus over the network if the browser has it, uncompressed on this computer"));
    }

    if (c.type === "spectrum") {
      const m = el("input");
      m.type = "checkbox";
      m.checked = !!c.mirror;
      m.addEventListener("change", () => edit("mirror", () => setOr(c, "mirror", m.checked || undefined)));
      const l = el("label", "pe-check");
      l.append(m, " Swap left and right, if the signals appear on the wrong side");
      s.append(l);
      const d = el("input"), dl = el("label", "pe-check");
      d.type = "checkbox";
      d.checked = !c.hide_spots;
      d.addEventListener("change", () => edit("hide_spots", () => setOr(c, "hide_spots", !d.checked || undefined)));
      dl.append(d, " Show spots, if there is a DX cluster under Devices");
      s.append(dl);
    }

    if (POSSIBLE[c.type]) {
      const does = doing(id);
      const pick = el("select");
      const list = [...POSSIBLE[c.type]];
      if (!radioSelector() && does !== "select") list.splice(list.indexOf("select") >>> 0, 1);
      for (const [v, t] of [["", "Nothing yet"], ...list.map((d) => [d, DOES[d]]), ...(does === "own" ? [["own", DOES.own]] : [])]) {
        const o = el("option", "", t);
        o.value = v;
        pick.append(o);
      }
      pick.value = does;
      pick.addEventListener("change", () => { edit("does", () => setDoing(id, pick.value)); sheet(); });
      s.append(field("When used", pick, does === "own" ? "This mapping has more than the editor shows. It stays as it is; change it in the Profile tab." : ""));
      const a = mapOf(id)[0]?.action, m = mapOf(id)[0];
      if (!["", "own", "select"].includes(does)) {
        const k = text(keyOf(id), (v) => edit("key", () => { setKey(id, v.trim()); }), { list: "key-list", placeholder: "radio.….volume", spellcheck: false });
        k.addEventListener("change", resheet);
        s.append(field("What it changes", k, "A key from the State or Commands tab"));
      }
      if (c.type === "selector") choiceField("Choices", "With commas. To write something else on a choice: CWU = CW");
      if (does === "set") s.append(field("Value", text(a.set.value, (v) => edit("value", () => { a.set.value = v.trim(); }), { spellcheck: false })));
      if (does === "cycle") s.append(field("Values", text(a.cycle.values.join(", "), (v) => edit("values", () => { a.cycle.values = v.split(",").map((x) => x.trim()).filter(Boolean); }), { spellcheck: false }), "In order, with commas"));
      if (does === "step" && typeof a.step.base !== "object") s.append(field("Step", text(a.step.base, (v) => edit("step", () => { a.step.base = Number(v) || 1; }), { type: "number", step: "any" })));
      if (does === "value") {
        const sel = el("select");
        for (const [v, t] of [["linear", "Even"], ["log", "Volume (even for the ear)"]]) { const o = el("option", "", t); o.value = v; sel.append(o); }
        const log = m.control.curve && m.control.curve !== "linear";
        sel.value = log ? "log" : "linear";
        sel.addEventListener("change", () => edit("curve", () => {
          const f = showOf(id)[0];
          if (sel.value === "log") {
            m.control.curve = { log: { range_db: 60 } };
            if (f) f.output.fader = { ...(f.output.fader || {}), curve: m.control.curve };
          } else {
            delete m.control.curve;
            if (f?.output.fader) { delete f.output.fader.curve; if (!Object.keys(f.output.fader).length) delete f.output.fader; }
          }
        }));
        s.append(field("Scale", sel));
      }
    }

    const keyField = (title, prop, help) => {
      const k = text(c[prop], () => {}, { placeholder: "Press a key", readOnly: true });
      k.addEventListener("keydown", (ev) => {
        if (["Tab", "Shift", "Control", "Alt", "Meta", "AltGraph"].includes(ev.key) || ev.ctrlKey || ev.altKey || ev.metaKey) return;
        ev.preventDefault();
        const key = ["Backspace", "Delete", "Escape"].includes(ev.key) ? "" : ev.key === " " ? "space" : ev.key.toLowerCase();
        k.value = key;
        edit(prop, () => setOr(c, prop, key));
      });
      s.append(field(title, k, help));
    };
    if (["button", "switch"].includes(c.type)) {
      const tx = /\.tx\.(ptt|tune)"/.test(JSON.stringify(mapOf(id)));
      keyField("Key on the keyboard", "hotkey", "Click here and press it; Delete clears it." + (tx ? " It transmits like the button, from anywhere on the panel." : ""));
    }
    if (STEPPED.includes(c.type)) {
      const list = c.type === "selector";
      keyField(list ? "Key for the next choice" : "Key for up", "key_up", "Click here and press it; Delete clears it.");
      keyField(list ? "Key for the previous choice" : "Key for down", "key_down", list ? "" : "Hold a key to keep going.");
    }

    const shows = showOf(id), f = shows[0];
    if (c.type === "antenna_switch") {
      // Shows what its rows report.
    } else if (shows.length > 1 || f?.when) {
      s.append(el("p", "note", "What it shows is set by rules in the Profile tab. They stay as they are."));
    } else {
      const ask = ["meter", "analog_meter", "display", "led"].includes(c.type);
      const src = ask && sourceOf(c.type, f), what = c.type === "led" ? "On while" : "What it shows";
      const typed = !ask || other === id || (!!f && !src);
      if (ask) {
        const pick = el("select");
        for (const [v, t] of [["", "Choose…"], ...sourcesFor(c.type).map((x) => [x.key, x.title]), ["*", c.type === "led" ? "Something else…" : "Another value…"]]) {
          const o = el("option", "", t);
          o.value = v;
          pick.append(o);
        }
        pick.value = src && !typed ? src.key : typed ? "*" : "";
        pick.addEventListener("change", () => {
          other = pick.value === "*" ? id : null;
          const to = sourcesFor(c.type).find((x) => x.key === pick.value);
          if (to || !pick.value) {
            edit("source", () => {
              setShow(id, to ? ruleOf(c.type, to) : null);
              if (to && c.type.endsWith("meter")) fitScale(c, to);
              if (to && ["Meter", "Display", "LED", ...sourcesFor(c.type).map((x) => x.title)].includes(c.label)) c.label = to.title;
            });
          }
          sheet();
        });
        const l = field(what, pick), h = el("small", "muted");
        h.id = "pe-hint";
        l.append(h);
        s.append(l);
      }
      const now = f ? f.key ?? f.text ?? "" : "";
      const set = (v) => edit("shows", () => {
        const more = { ...(f?.output || {}) };
        delete more.surface; delete more.control;
        const lit = !!more.led?.on_when;
        const tpl = v.includes("{") || (v === "" && lit);
        setShow(id, v === "" && !lit ? null : { ...(tpl ? { text: v } : { key: v.trim() }), ...more });
      });
      // Refreshing the sheet on leaving the field keeps `f` up to date.
      const i = text(now, set, { list: "key-list", spellcheck: false, placeholder: c.type === "display" ? "key, or text with {key}" : "key" });
      i.addEventListener("change", resheet);
      if (typed) s.append(field(c.type === "audio" ? "Which receiver it plays" : ["microphone", "log_qso", "send_spot"].includes(c.type) ? "Which radio it is for" : ask ? "Key" : what, i, c.type === "audio" ? "Any key of that receiver, like radio.….rx1.vfo.a.freq" : ["microphone", "log_qso", "send_spot"].includes(c.type) ? "Any key of that radio, like radio.….tx.ptt" : c.type === "display" ? "For example: {radio.….rx1.band} {radio.….rx1.mode}" : ask ? "A key from the State or Commands tab" : ""));
      if (["led", "button"].includes(c.type)) {
        const lit = text(f?.output.led?.on_when, (v) => edit("lit", () => {
          let g = showOf(id)[0];
          if (!g) { setShow(id, { text: "" }); g = showOf(id)[0]; }
          if (v.trim()) g.output.led = { ...(g.output.led || {}), on_when: v.trim() };
          else { delete g.output.led; if (g.key === undefined && g.text === "") setShow(id, null); }
        }), { spellcheck: false, placeholder: "radio.….rx1.band == 40m" });
        lit.addEventListener("change", resheet);
        if (typed) s.append(field(c.type === "led" ? "Or: on when" : "Lit when (optional)", lit));
      }
    }

    if (["fader", "knob", "meter", "analog_meter"].includes(c.type) && doing(id) !== "own") {
      const row = el("div", "pe-row");
      const range = c.range || [0, 1];
      const setRange = (n, v) => edit("range", () => {
        const r = [...(c.range || [0, 1])];
        if (v === "" || isNaN(v)) return;
        r[n] = Number(v);
        const plain = r[0] === 0 && r[1] === 1;
        setOr(c, "range", plain ? undefined : r);
        const m = mapOf(id)[0];
        if (m?.control.kind === "absolute") setOr(m.control, "range", plain ? undefined : r);
      });
      row.append(field("From", text(range[0], (v) => setRange(0, v), { type: "number", step: "any" })),
        field("To", text(range[1], (v) => setRange(1, v), { type: "number", step: "any" })),
        field("Unit", text(c.unit, (v) => edit("unit", () => setOr(c, "unit", v.trim())), { placeholder: "W" })));
      if (c.type.endsWith("meter")) row.append(field("Red from", text(c.warn, (v) => edit("warn", () => setOr(c, "warn", v === "" ? undefined : Number(v))), { type: "number", step: "any" })));
      s.append(row);
    }
    const foot = el("div", "actions");
    hint();
    foot.append(button("Duplicate", () => duplicate(id)), button(screen ? "Not on this screen" : "Remove", () => removeControl(id), screen ? "" : "danger"));
    s.append(foot);
  }
  // What a control is found by: its name, its kind, what it is about, and
  // other words people may use.
  const ALSO = {
    spectrum: "waterfall panorama dx cluster spots", band_map: "band plan", audio: "sound listen speaker receive", microphone: "mic transmit audio sound talk",
    memories: "memory channels stored", rotator: "antenna compass azimuth", antenna_switch: "matrix", analog_meter: "needle s-meter swr power",
    meter: "bar s-meter swr power", frequency: "vfo tune dial mhz", selector: "choice list", knob: "dial encoder", fader: "slider", led: "light lamp", display: "text",
    log_qso: "wavelog logbook n1mm contact", send_spot: "dx cluster",
  };
  const wordsOf = ([title, c, map, show]) => {
    const keys = [...Object.values(map?.[1] || {}).map((v) => (typeof v === "string" ? v : v?.key)), show?.key];
    return [title, c.type.replace(/_/g, " "), ALSO[c.type], c.label, ...(c.choices || []), ...keys.map((k) => k?.replace(/^radio\.[^.]+\./, ""))]
      .filter(Boolean).join(" ").toLowerCase();
  };
  function drawPalette(s) {
    const { ready, plain } = palette();
    const away = Object.keys(controls()).filter((id) => !spots()[id]);
    if (away.length) {
      s.append(el("b", "", `Not on the ${screen} yet`));
      const box = el("div", "pe-palette");
      for (const id of away) box.append(button(controls()[id].label || id, () => {
        change("show" + id, () => { show(id, sizeOn(screen, controls()[id].size || [1, 1])); selected = id; });
        drawAll();
      }));
      s.append(box);
    }
    s.append(el("b", "", "Add a control"));
    const search = el("input", "pe-search"), none = el("p", "muted hidden", "No control fits. Try another word, or choose an empty one.");
    Object.assign(search, { type: "search", placeholder: "Search controls", autocomplete: "off", spellcheck: false });
    search.setAttribute("aria-label", "Search controls");
    s.append(search, none);
    const groups = [["Ready to use", ready], ["Empty, you choose what it does", plain]].filter(([, list]) => list.length).map(([title, list]) => {
      const head = el("p", "note", title), box = el("div", "pe-palette");
      const items = list.map((item) => {
        const b = button(item[0], () => insert(item));
        box.append(b);
        return { b, item, words: wordsOf(item) };
      });
      s.append(head, box);
      return { head, box, items };
    });
    let first = null;
    const filter = () => {
      const parts = search.value.toLowerCase().split(/\s+/).filter(Boolean);
      first = null;
      for (const g of groups) {
        let some = false;
        for (const { b, item, words } of g.items) {
          const fits = parts.every((p) => words.includes(p));
          b.classList.toggle("hidden", !fits);
          if (fits) { some = true; first ??= item; }
        }
        g.head.classList.toggle("hidden", !some);
        g.box.classList.toggle("hidden", !some);
      }
      none.classList.toggle("hidden", !!first);
    };
    search.addEventListener("input", filter);
    search.addEventListener("keydown", (ev) => {
      ev.stopPropagation(); // not for the panel
      if (ev.key === "Escape") { search.value = ""; filter(); }
      if (ev.key === "Enter" && search.value.trim() && first) { ev.preventDefault(); insert(first); }
    });
    s.append(el("p", "note", "Drag a control to move it, also onto another one to take its place, and its corner to resize it. Click one to change what it does. Keyboard: arrow keys move, Shift and arrow keys resize, Delete removes, Ctrl or ⌘ with C, X, V and Z copy, cut, paste and undo."));
  }

  // ---------------------------------------------------------- the screens
  const COLUMNS = { phone: 6, tablet: 12 };
  // A phone has half the columns, so controls get wider there.
  function sizeOn(kind, [w, h]) {
    if (kind !== "phone") return [w, h];
    const part = w / (doc.surface.grid?.columns ?? 12);
    return [part > 1 / 3 ? 6 : part > 1 / 6 ? 3 : 2, h];
  }
  function own(kind) {
    change("screen" + kind, () => {
      (doc.surface.layouts ||= {})[kind] = { columns: COLUMNS[kind], controls: {} };
      screen = kind;
      // In reading order.
      const list = Object.entries(controls()).sort(([, a], [, b]) => a.at[1] - b.at[1] || a.at[0] - b.at[0]);
      for (const [id, c] of list) show(id, sizeOn(kind, c.size || [1, 1]));
    });
  }
  function screens() {
    const box = el("span", "pe-screens");
    box.setAttribute("role", "group");
    box.setAttribute("aria-label", "Screen");
    for (const [kind, title] of [["", "Computer"], ["tablet", "Tablet"], ["phone", "Phone"]]) {
      const b = button(title, () => {
        if (kind === screen) return;
        changing = "";
        if (kind && !doc.surface.layouts?.[kind]) own(kind);
        screen = kind;
        drawAll();
      }, kind === screen ? "active" : "");
      b.setAttribute("aria-pressed", kind === screen);
      box.append(b);
    }
    if (screen) box.append(button("Same as computer", () => {
      change("same" + Date.now(), () => {
        delete doc.surface.layouts[screen];
        if (!Object.keys(doc.surface.layouts).length) delete doc.surface.layouts;
        screen = "";
      });
      drawAll();
    }));
    return box;
  }

  // ---------------------------------------------------------- the toolbar
  function bar() {
    const b = $("#panel-names");
    const active = document.activeElement?.dataset?.bar;
    if (b.dataset.editing && active === "title") { $("#panel-undo").disabled = !undo.length; return; }
    b.textContent = "";
    b.dataset.editing = "1";
    b.classList.remove("hidden");
    const title = text(doc.surface.title, (v) => change("title", () => { if (v) doc.surface.title = v; else delete doc.surface.title; }), { placeholder: "Name of the panel" });
    title.dataset.bar = "title";
    title.setAttribute("aria-label", "Name of the panel");
    const undoB = button("Undo", back);
    undoB.id = "panel-undo";
    undoB.disabled = !undo.length;
    b.append(title, button("Save", save, "primary"), undoB, button("Cancel", () => close()), screens());
    $("#panel").dataset.screen = screen;
    if (was) {
      const del = button("Delete panel", () => {
        if (del.dataset.sure) { remove(); return; }
        del.dataset.sure = "1";
        del.textContent = "Really delete?";
        setTimeout(() => { delete del.dataset.sure; del.textContent = "Delete panel"; }, 4000);
      }, "danger");
      b.append(del);
    }
    const msg = el("span", "msg");
    msg.id = "panel-msg";
    b.append(msg);
  }
  const say = (ok, t) => setMsg($("#panel-msg"), ok, t);

  function drawAll() {
    if (screen && !doc.surface.layouts?.[screen]) screen = "";
    if (selected !== null && !spots()[selected]) selected = null;
    if (document.activeElement?.dataset?.bar) document.activeElement.blur();
    bar();
    drawGrid();
    sheet();
  }
  // `like`: the panel that shows the same until the first answer.
  function begin(n, d, from, like = n) {
    name = n;
    other = null;
    screen = "";
    doc = d;
    was = from;
    selected = null;
    undo = [];
    changing = "";
    shown = Object.fromEntries(Object.keys(controls()).map((id) => [id, panels.last(like, id)]));
    panels.edit({ show() {} }); // values come from `preview`
    preview(0);
    $("#tab-panels").classList.add("editing");
    drawAll();
  }
  function close(show) {
    doc = null;
    delete $("#panel").dataset.screen;
    clearTimeout(previewTimer);
    views.clear();
    delete $("#panel-names").dataset.editing;
    $("#panel").classList.remove("editing");
    $("#panel-sheet").textContent = "";
    $("#tab-panels").classList.remove("editing");
    panels.editDone(show);
  }

  // ---------------------------------------------------------- load and save
  const taken = () => [...Object.keys(app.profile?.surfaces || {}), ...Object.keys(app.profile?.endpoints || {})];
  // The ready-made panel under a name of its own.
  async function fromTemplate(n, title) {
    const r = await api("GET", "/api/panel-template");
    if (!r.ok || !r.data) return null;
    const d = r.data;
    d.surface.title = title;
    for (const m of d.mappings) { m.input.surface = n; m.name = `${n} ${m.input.control}`; }
    for (const f of d.feedback) f.output.surface = n;
    // A selector the panel brings along gets a plain name.
    const own = Object.keys(d.selectors || {})[0];
    if (!own) return d;
    const s = free("radio", Object.keys(app.profile?.selectors || {}));
    const swap = (x) => typeof x === "string" ? x.replaceAll("$" + own, "$" + s).replaceAll("var." + own, "var." + s)
      : Array.isArray(x) ? x.map(swap)
        : x && typeof x === "object" ? Object.fromEntries(Object.entries(x).map(([k, v]) => [k, swap(v)])) : x;
    const out = swap(d);
    out.selectors = { [s]: d.selectors[own] };
    for (const m of out.mappings) if (m.action.select?.name === own) m.action.select.name = s;
    return out;
  }
  const EMPTY = (title) => ({ surface: { kind: "web", title, grid: { columns: 12 }, controls: {} }, mappings: [], feedback: [] });

  async function open(n, builtin) {
    if (doc) return;
    if (builtin) {
      const own = free("transceiver", taken());
      const d = await fromTemplate(own, "Transceiver");
      if (d) begin(own, d, null, n);
      return;
    }
    const r = await api("GET", "/api/panels/" + encodeURIComponent(n));
    if (!r.ok) { toast("down", "Cannot edit this panel", r.data?.message || "It is not in the profile file."); return; }
    begin(n, r.data, copy(r.data));
  }
  function create() {
    if (doc) return;
    const b = $("#panel-names");
    if ($("#panel-new")) { $("#panel-new").remove(); return; }
    const box = el("span", "panel-tools");
    box.id = "panel-new";
    const count = panels.names().length;
    const start = async (ready) => {
      const title = ready ? "Transceiver" : `Panel ${count + 1}`;
      const n = free(ready ? "transceiver" : slug(title), taken());
      const d = ready ? await fromTemplate(n, title) : EMPTY(title);
      if (d) begin(n, d, null);
    };
    if (radios().length) box.append(button("Start from the transceiver panel", () => start(true)));
    box.append(button("Start empty", () => start(false)));
    b.append(box);
  }
  const STEPPED = ["frequency", "knob", "fader", "selector"]; // have keys for up and down
  const keysOf = (c) => [c.hotkey, c.key_up, c.key_down].filter(Boolean).map((k) => k.toLowerCase());
  function problem() {
    for (const [id, c] of Object.entries(controls())) {
      const what = `“${c.label || id}”`, does = doing(id), bad = (t) => { select(id); return `${what}: ${t}`; };
      if (!["", "own", "select"].includes(does) && !keyOf(id)) return bad("choose what it changes");
      if (c.type === "selector" && !(c.choices || []).length) return bad("list the choices");
      if (c.type === "antenna_switch") {
        if (!(c.choices || []).length) return bad("list the antennas");
        const twice = c.choices.find((x, i) => c.choices.indexOf(x) !== i || x === c.off);
        if (twice !== undefined) return bad(`the value ${twice} is there twice`);
        if (c.rows.some((r) => !r.key)) return bad("each radio needs a key that takes the antenna");
        if (new Set(c.rows.map((r) => r.key)).size < c.rows.length) return bad("each radio needs its own key");
      }
      const mine = keysOf(c), others = Object.entries(controls()).filter(([o]) => o !== id).flatMap(([, x]) => keysOf(x));
      const again = mine.find((k, i) => mine.indexOf(k) !== i || others.includes(k));
      if (again) return bad(`the key ${again} is used twice`);
      if (does === "cycle" && !mapOf(id)[0].action.cycle.values.length) return bad("list the values");
      if (["meter", "analog_meter", "display", "led"].includes(c.type) && !showOf(id).some((f) => f.key || f.text || f.output.led?.on_when)) return bad("choose what it shows");
      if (POSSIBLE[c.type] && does === "" && !showOf(id).length) return bad("choose what it does");
      if (c.range && c.range[0] === c.range[1]) return bad("From and To must differ");
    }
    return "";
  }
  async function save() {
    const p = problem();
    if (p) { say(false, p); return; }
    // Rules that show nothing are only leftovers of the form.
    doc.feedback = doc.feedback.filter((f) => f.key || f.text || f.output.led);
    const n = name;
    const r = await api("PUT", "/api/panels/" + encodeURIComponent(n), { panel: doc, was });
    if (!r.ok) { say(false, r.data?.message || String(r.data)); return; }
    await refreshProfile();
    close(n);
    toast("up", "Panel saved");
  }
  async function remove() {
    const r = await api("DELETE", "/api/panels/" + encodeURIComponent(name));
    if (!r.ok) { say(false, r.data?.message || String(r.data)); return; }
    await refreshProfile();
    close();
    toast("up", "Panel deleted");
  }
  window.addEventListener("beforeunload", (ev) => { if (doc && undo.length) ev.preventDefault(); });

  return { open, create };
})();
