// The atlas page: loads `/api/atlas`, applies the SSE `atlas` deltas that
// `app.js` hands over, and draws the map. Settings (level, grouping, pins,
// collapsed groups) live in localStorage.

import { GROUP_BY, LAYERS, LAYER_GROUPS, LEVELS, applyDelta, build, layerOf } from "./graph.js";
import { bounds, layout } from "./layout.js";
import { Canvas, curvePoint, edgeCurve, palette } from "./canvas.js";
import { attach, hit } from "./select.js";
import { pickVm, render as inspect } from "./inspect.js";
import * as logs from "./logs.js";
import { run as query } from "./query.js";
import { CHANGE_AGAINST, LABEL_FIELDS, OVERLAYS, authOf, changeOf, changes, classesOf, costOf, overlay } from "./overlays.js";
import { BUILT_IN, C4_LEVELS, COLOR_BY, LAYOUTS, SHARES, builtIn, c4Kind, fromSettings, nix, parse as parseView, toSettings } from "./views.js";
import * as live from "./live.js";

const STORE = "procurator.atlas";

const defaults = () => ({
  level: "Apps",
  groupBy: "Project",
  colorBy: "Health",
  layout: "Flow",
  layers: Object.fromEntries(LAYERS.map((l) => [l.id, l.id !== "phys" && l.id !== "telemetry"])),
  labelsAll: false,
  overlays: { traffic: true, health: true },
  labelFields: { rps: true },
  changeAgainst: "Previous",
  dataClasses: [],
  hideDim: false,
  environment: "",
  pins: {},
  collapsed: {},
  query: "",
  // The view last applied: a built-in id, `shared:<name>` or `mine:<id>`.
  view: "topology",
  c4Level: "Container",
  notation: "",
});

const load = () => {
  try {
    return Object.assign(defaults(), JSON.parse(localStorage.getItem(STORE) ?? "{}"));
  } catch {
    return defaults();
  }
};

const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (key === "value") node.value = value;
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
};

const state = {
  settings: load(),
  atlas: null,
  graph: null,
  placed: null,
  scene: null,
  selected: null,
  tab: "Overview",
  hover: null,
  root: null,
  canvas: null,
  autoFit: true,
  colors: null,
  // Per VM unit: CPU share since the previous refresh (the Load overlay).
  cpu: new Map(),
  // Per VM unit: its last CPU time and when; per link: its last bytes.
  lastCpu: new Map(),
  lastBytes: new Map(),
  sampledAt: 0,
  // From `/api/views`: config views and the user's (with views shared to them).
  views: { shared: [], mine: [] },
  menu: false,
  // While the builder is open: {name, share, view, before (settings to restore)}.
  builder: null,
};

const save = () => {
  const { settings } = state;
  localStorage.setItem(STORE, JSON.stringify(settings));
};

// Categorical colours from the message-kind tokens, then the status ones.
const CATEGORICAL = ["--k-register", "--k-heartbeat", "--k-publish", "--k-rpc", "--k-vmm", "--k-status", "--cached", "--ok", "--pend"];
function categorical() {
  const css = getComputedStyle(document.documentElement);
  const colours = CATEGORICAL.map((name) => css.getPropertyValue(name).trim());
  const assigned = new Map();
  return (key) => {
    if (!key || key === "—") return css.getPropertyValue("--idle").trim();
    if (!assigned.has(key)) assigned.set(key, colours[assigned.size % colours.length]);
    return assigned.get(key);
  };
}

function accentOf(colors, pick) {
  const { colorBy } = state.settings;
  return (node) => {
    if (colorBy === "Health") return colors.health[node.status] ?? colors.idle;
    if (colorBy === "Kind") return pick(node.kind);
    if (colorBy === "Project") return pick(node.projects.length === 1 ? node.projects[0] : node.projects.length ? "mixed" : "—");
    if (colorBy === "Machine") return pick(node.machines.length === 1 ? node.machines[0] : node.machines.length ? "several" : "—");
    if (colorBy === "Owner") return pick(node.team);
    if (colorBy === "Load") {
      const memory = node.load?.memory ?? 0;
      return memory === 0 ? colors.idle : memory > 2 ** 31 ? colors.bad : memory > 2 ** 29 ? colors.pend : colors.ok;
    }
    if (colorBy === "Auth") {
      const auth = authOf(node);
      return !auth ? colors.idle : ["none", "password", "public"].includes(auth) ? colors.bad : colors.ok;
    }
    if (colorBy === "Change") {
      const kind = changeOf(node, state.changeKinds ?? new Map());
      return kind === "added" ? colors.ok : kind === "removed" ? colors.bad : kind ? colors.pend : colors.idle;
    }
    if (colorBy === "Cost") {
      const amount = [...costOf(node).values()].reduce((a, b) => a + b, 0);
      const top = state.costTop || 1;
      return amount === 0 ? colors.idle : amount > top * 0.66 ? colors.bad : amount > top * 0.33 ? colors.pend : colors.ok;
    }
    if (colorBy === "Data") {
      const classes = classesOf(node);
      return classes.includes("pii") ? "#d6457f" : classes.includes("payments") ? "#7c4dcc" : classes.length ? colors.cached : colors.idle;
    }
    return colors.idle;
  };
}

// Rates between two refreshes: each VM's CPU share, each link's bit-rate.
function sample() {
  const now = Date.now();
  for (const unit of state.atlas?.nodes ?? []) {
    if (unit.kind !== "vm" || !unit.load || unit.state !== "running") continue;
    const cpus = Number(unit.facts.find((f) => f.key === "cpus")?.value ?? 1) || 1;
    const before = state.lastCpu.get(unit.id);
    if (before && now > before.at && unit.load.cpu_ms >= before.cpuMs) {
      state.cpu.set(unit.id, Math.min(100, ((unit.load.cpu_ms - before.cpuMs) / (now - before.at) / cpus) * 100));
    }
    state.lastCpu.set(unit.id, { cpuMs: unit.load.cpu_ms, at: now });
  }
  state.sampledAt = now;
}

// Each edge's bit-rate from its conntrack bytes since the last refresh.
function bitrates(graph) {
  for (const edge of graph.edges) {
    const bytes = edge.bytesOut + edge.bytesIn;
    const before = state.lastBytes.get(edge.id);
    if (before && before.at !== state.sampledAt) {
      const seconds = (state.sampledAt - before.at) / 1000;
      before.bitrate = seconds > 0 && bytes >= before.bytes ? ((bytes - before.bytes) * 8) / seconds : 0;
      before.bytes = bytes;
      before.at = state.sampledAt;
    } else if (!before) {
      state.lastBytes.set(edge.id, { bytes, at: state.sampledAt, bitrate: 0 });
    }
    edge.bitrate = state.lastBytes.get(edge.id).bitrate;
  }
}

const bits = (b) => (b >= 1e6 ? `${(b / 1e6).toFixed(1)} Mb/s` : b >= 1e3 ? `${(b / 1e3).toFixed(1)} kb/s` : `${Math.round(b)} b/s`);

// The interfaces a link leaves and enters by: each VM's tap.
function interfaces(graph, edge) {
  const tap = (id) => graph.byId.get(id).units.map((u) => u.facts.find((f) => f.key === "tap")?.value).find(Boolean);
  const a = tap(edge.a);
  const b = tap(edge.b);
  return a || b ? `${a ?? "?"} → ${b ?? "?"}` : null;
}

// `br@w1` on one host, `w1 ⇄ w2 via sw-1` between hosts, or `n routes`.
function route(graph, atlas, edge) {
  const a = graph.byId.get(edge.a);
  const b = graph.byId.get(edge.b);
  if (!a.machines.length || !b.machines.length) return null;
  if (a.machines.length === 1 && b.machines.length === 1) {
    const [ma] = a.machines;
    const [mb] = b.machines;
    if (ma === mb) {
      const bridge = a.units.map((u) => u.facts.find((f) => f.key === "bridge")?.value).find(Boolean);
      return `${bridge ?? "bridge"}@${ma}`;
    }
    const wired = (m) => new Set(atlas.links.filter((l) => l.kind === "wire" && l.to === `machine:${m}`).map((l) => l.from));
    const via = [...wired(ma)].find((d) => wired(mb).has(d));
    return `${ma} ⇄ ${mb}${via ? ` via ${via.replace(/^device:/, "")}` : ""}`;
  }
  return `${a.machines.length * b.machines.length} routes`;
}

// The scope filter: only VMs of the chosen environment.
function visibleAtlas() {
  const { atlas, settings } = state;
  if (!settings.environment) return atlas;
  const keep = (node) => node.kind !== "vm" || node.environment === settings.environment;
  const nodes = atlas.nodes.filter(keep);
  const ids = new Set(nodes.map((n) => n.id));
  return { ...atlas, nodes, links: atlas.links.filter((l) => ids.has(l.from) && ids.has(l.to)) };
}

// Platform links carry the calls the log model saw on them (the server
// marks a connected worker's link observed; the calls say what crossed it).
function liven(graph) {
  for (const edge of graph.edges) {
    if (edge.layer !== "control") continue;
    edge.calls = live.callsOn(edge.links);
    edge.callsPerMin = edge.calls.reduce((sum, c) => sum + c.perMinute, 0);
    edge.callFailures = edge.calls.reduce((sum, c) => sum + c.failures, 0);
    if (edge.calls.length) edge.observed = true;
  }
}

// Rebuilds the graph and its layout (data or settings changed).
function recompute() {
  if (!state.atlas || !state.canvas) return;
  const { settings } = state;
  state.graph = build(visibleAtlas(), settings);
  bitrates(state.graph);
  liven(state.graph);
  if (state.selected?.type === "card" && !state.graph.byId.has(state.selected.id)) state.selected = null;
  if (state.selected?.type === "link" && !state.graph.edges.some((e) => e.id === state.selected.id)) state.selected = null;
  state.placed = layout(state.graph, { ...settings, selected: state.selected?.type === "card" ? state.selected.id : null });
  relight();
}

// Recomputes highlights and the query (selection, hover or query changed).
function relight() {
  const { graph, placed, settings, selected } = state;
  if (!graph) return;
  const result = query(graph, settings.query);
  const strongNodes = new Set();
  const strongEdges = new Set();
  if (selected?.type === "card") {
    strongNodes.add(selected.id);
    for (const edge of graph.edges) {
      if (edge.a === selected.id || edge.b === selected.id) {
        strongEdges.add(edge.id);
        strongNodes.add(edge.a);
        strongNodes.add(edge.b);
      }
    }
  } else if (selected?.type === "link") {
    const edge = graph.edges.find((e) => e.id === selected.id);
    if (edge) {
      strongEdges.add(edge.id);
      strongNodes.add(edge.a);
      strongNodes.add(edge.b);
    }
  } else if (selected?.type === "group") {
    const inside = new Set(graph.nodes.filter((n) => n.group === selected.id).map((n) => n.id));
    for (const edge of graph.edges) if (inside.has(edge.a) !== inside.has(edge.b)) strongEdges.add(edge.id);
  }
  const groupCounts = new Map();
  for (const node of graph.nodes) if (node.group) groupCounts.set(node.group, (groupCounts.get(node.group) ?? 0) + 1);
  const colors = state.colors;
  const rate = (r) => `${r >= 10 ? Math.round(r) : Math.round(r * 10) / 10}/s`;
  state.changeKinds = changes(state.atlas, settings.changeAgainst).kinds;
  state.costTop = Math.max(0, ...graph.nodes.map((n) => [...costOf(n).values()].reduce((a, b) => a + b, 0)));
  state.overlay = overlay({ graph, atlas: state.atlas, settings, colors, cpu: state.cpu });
  const fields = settings.labelFields ?? {};
  // Where a call's dot runs: the map node of each card, the platform edge
  // between two nodes.
  const nodeOfUnit = new Map();
  for (const node of graph.nodes) for (const unit of node.units) nodeOfUnit.set(unit.id, node.id);
  const controlEdges = new Map(graph.edges.filter((e) => e.layer === "control").map((e) => [`${e.a}>${e.b}`, e]));
  state.scene = {
    graph,
    placed,
    colors,
    world: bounds(graph, placed),
    // What "fit" shows: with "hide what doesn't match", only the matches.
    fitBox: settings.hideDim && result.active ? bounds(graph, placed, result.nodeLit) : bounds(graph, placed),
    selected,
    hover: state.hover,
    labelsAll: settings.labelsAll,
    groupCounts,
    dimAlpha: settings.hideDim ? 0 : 0.14,
    accentOf: accentOf(colors, categorical()),
    lit: result.nodeLit,
    edgeLit: result.edgeLit,
    groupLit: (name) => !result.active || graph.nodes.some((n) => n.group === name && result.nodeLit(n.id)),
    nodeStrong: (id) => strongNodes.has(id),
    edgeStrong: (edge) => strongEdges.has(edge.id),
    showLabel: (edge, zoomed) => zoomed || settings.labelsAll || strongEdges.has(edge.id) || (result.active && result.edgeLit(edge)) || state.hover === edge.id,
    overlay: state.overlay,
    // Calls in flight per edge: {t along a → b, failed}.
    pulses: () => {
      const out = new Map();
      for (const pulse of live.pulsesNow()) {
        const from = nodeOfUnit.get(pulse.from);
        const to = nodeOfUnit.get(pulse.to);
        let edge = controlEdges.get(`${from}>${to}`);
        let t = pulse.progress;
        if (!edge) {
          edge = controlEdges.get(`${to}>${from}`);
          t = 1 - t;
        }
        if (!edge) continue;
        if (!out.has(edge.id)) out.set(edge.id, []);
        out.get(edge.id).push({ t, failed: pulse.failed });
      }
      return out;
    },
    // A machine's heartbeat: the age of its worker's last state line.
    liveTags: (node) => {
      const machine = node.units.length === 1 && node.units[0].kind === "machine" ? node.units[0] : null;
      const worker = machine && live.worker(machine.id.slice("machine:".length));
      if (!worker || worker.age_s === null) return [];
      const age = Math.round(worker.age_s);
      return [worker.healthy ? { text: `♥ ${age} s`, color: colors.ok } : { text: `stale ${age} s`, color: colors.bad }];
    },
    kindLabel: settings.notation === "c4" ? (node) => c4Kind(node, settings.level) : (node) => node.kind.toUpperCase(),
    labelOf: (edge) => {
      const head = `${[...edge.protocols].join("/")}${edge.ports.size === 1 ? ` :${[...edge.ports][0]}` : edge.ports.size ? ` ${edge.ports.size} ports` : ""}`;
      const parts = edge.undeclared ? ["undeclared", head] : [head];
      if (settings.notation === "c4") parts.unshift("Uses");
      if (edge.layer === "control" && edge.calls?.length) {
        parts.push(`${edge.callsPerMin >= 10 ? Math.round(edge.callsPerMin) : edge.callsPerMin.toFixed(1)} calls/min`);
        if (edge.callFailures) parts.push(`${edge.callFailures} failed`);
      }
      if (fields.rps && edge.requests) parts.push(rate(edge.rps));
      if (fields.bitrate && edge.bitrate) parts.push(bits(edge.bitrate));
      if (fields.p95 && edge.p95) parts.push(`p95 ${edge.p95}`);
      if (fields.errors && edge.requests) parts.push(`5xx ${edge.errorRate.toFixed(1)}%`);
      if (fields.auth && edge.auth.size) parts.push(`auth ${[...edge.auth].join("/")}`);
      else parts.push(...state.overlay.labelExtra(edge));
      if (fields.interfaces) parts.push(interfaces(graph, edge));
      if (fields.route) parts.push(route(graph, state.atlas, edge));
      return parts.filter(Boolean).join(" · ");
    },
  };
  state.canvas.show(state.scene);
  if (state.autoFit) state.canvas.fit(state.scene.fitBox);
  showAnswer(result.answer);
  showInspector();
  drawLogs();
}

function showAnswer(answer) {
  const line = state.root.querySelector(".atlas-answer");
  if (!answer) {
    line.hidden = true;
    return;
  }
  line.hidden = false;
  line.replaceChildren(el("b", {}, answer.title), el("span", {}, answer.text ? ` ${answer.text}` : ""));
}

// `force`: also while the user types in a command field (a map refresh
// would take their focus).
function showInspector(force) {
  const panel = state.root.querySelector(".atlas-inspector");
  if (!force && panel.querySelector(".ai-commands")?.contains(document.activeElement)) return;
  inspect(panel, {
    atlas: state.atlas,
    graph: state.graph,
    selected: state.selected,
    tab: state.tab,
    groupBy: state.settings.groupBy,
    setTab: (tab) => {
      state.tab = tab;
      showInspector();
    },
    select,
    toggleCollapse,
    refresh: () => showInspector(true),
    worker: live.worker,
    logs: (count) => logs.tail(logContext(), count, () => openLogs(true)),
  });
  // A VM journal is read only while some view shows it.
  if (!panel.querySelector(".atlas-logtail")) logs.tailHidden();
}

// What the log views read the selection against.
const logContext = () => ({ graph: state.graph, selected: state.selected, pick: pickVm });

function drawLogs() {
  logs.render(state.root.querySelector(".atlas-drawer"), logContext);
}

function openLogs(open) {
  logs.toggle(open);
  drawLogs();
  renderLogsButton();
}

function renderLogsButton() {
  const button = state.root.querySelector("[data-action='logs']");
  button.classList.toggle("active", logs.isOpen());
  button.setAttribute("aria-pressed", String(logs.isOpen()));
}

function select(target) {
  const same = target && state.selected && target.type === state.selected.type && target.id === state.selected.id;
  if (!same) state.tab = "Overview";
  state.selected = target;
  if (state.settings.layout === "Radial" && target?.type === "card") {
    state.autoFit = true;
    recompute();
  } else {
    relight();
  }
}

function toggleCollapse(group) {
  const key = `${state.settings.groupBy}:${group}`;
  if (state.settings.collapsed[key]) delete state.settings.collapsed[key];
  else state.settings.collapsed[key] = true;
  if (state.selected?.type === "group") state.selected = state.settings.collapsed[key] ? { type: "card", id: `g:${group}` } : null;
  save();
  state.autoFit = true;
  recompute();
  renderControls();
}

function move(ids, dx, dy) {
  const { placed, settings } = state;
  for (const id of ids) {
    const p = placed.pos.get(id);
    p.x += dx;
    p.y += dy;
    settings.pins[`${settings.level}:${id}`] = { x: p.x, y: p.y };
  }
  // Group boxes follow their members.
  state.placed = layout(state.graph, { ...settings, selected: state.selected?.type === "card" ? state.selected.id : null });
  state.autoFit = false;
  relight();
}

function setting(key, value) {
  state.settings[key] = value;
  save();
  state.autoFit = true;
  recompute();
  renderControls();
}

const seg = (key, options) => el("div", { class: "atlas-seg", role: "group" },
  options.map((option) => el("button", {
    class: state.settings[key] === option ? "active" : "",
    "data-setting": `${key}:${option}`,
    onclick: () => setting(key, option),
  }, option)));

function renderOverlays() {
  const bar = state.root.querySelector(".atlas-overlays");
  const { overlays } = state.settings;
  bar.replaceChildren(...OVERLAYS.map((o) => el("button", {
    class: overlays?.[o.id] ? "active" : "",
    "data-overlay": o.id,
    "aria-pressed": overlays?.[o.id] ? "true" : "false",
    onclick: () => {
      const current = state.settings.overlays ?? {};
      setting("overlays", { ...current, [o.id]: !current[o.id] });
      renderOverlays();
    },
  }, o.name)));
}

// Options and missing data of the overlays that are on.
function overlayOptions() {
  const { settings } = state;
  const view = state.overlay;
  if (!view) return [];
  const out = [];
  const on = (id) => Boolean(settings.overlays?.[id]);
  const pick = (edge) => el("button", { class: "ai-link", onclick: () => select({ type: "link", id: edge.id }) },
    `${state.graph.byId.get(edge.a).name} → ${state.graph.byId.get(edge.b).name} · p95 ${edge.p95}`);
  if (on("latency") && view.lists.slowest?.length) out.push(el("h3", {}, "Slowest links"), view.lists.slowest.map(pick));
  if (on("data") && view.lists.classes?.length) {
    out.push(el("h3", {}, "Data classes"), view.lists.classes.map((c) => el("label", { class: "atlas-check" },
      el("input", {
        type: "checkbox",
        checked: !settings.dataClasses.length || settings.dataClasses.includes(c),
        onchange: (e) => {
          const all = view.lists.classes;
          const current = settings.dataClasses.length ? settings.dataClasses : all;
          const next = e.target.checked ? [...new Set([...current, c])] : current.filter((x) => x !== c);
          setting("dataClasses", next.length === all.length ? [] : next);
        },
      }), c)));
  }
  if (on("cost") && view.lists.perTeam?.length) {
    out.push(el("h3", {}, "Cost per team"), view.lists.perTeam.map(([team, total]) => el("div", { class: "atlas-kv" }, el("span", {}, team), el("b", {}, `${total}/mo`))));
  }
  if (on("change")) {
    out.push(el("h3", {}, "Change against"), seg("changeAgainst", CHANGE_AGAINST));
    if (view.lists.removed?.length) out.push(el("div", { class: "atlas-none" }, `removed: ${view.lists.removed.join(", ")}`));
  }
  if (view.missing.length) {
    out.push(el("h3", {}, "Overlay data"), view.missing.map(([name, why]) => el("div", { class: "atlas-missing", "data-missing": name }, el("b", {}, name), ` ${why}`)));
  }
  return out;
}

// Links measured without a declaration.
function drift() {
  const undeclared = (state.graph?.edges ?? []).filter((e) => e.undeclared);
  if (!undeclared.length) return [];
  return [el("h3", {}, `Undeclared links (${undeclared.length})`), undeclared.slice(0, 30).map((edge) => el("button", {
    class: "ai-link",
    onclick: () => select({ type: "link", id: edge.id }),
  }, `${state.graph.byId.get(edge.a).name} → ${state.graph.byId.get(edge.b).name}`))];
}

function renderControls() {
  const { settings, atlas } = state;
  const panel = state.root.querySelector(".atlas-controls");
  if (state.builder) {
    renderBuilder(panel);
    return;
  }
  const present = new Set((atlas?.links ?? []).map((l) => layerOf(l.kind)));
  if (atlas?.nodes.some((n) => n.kind === "machine")) present.add("phys");
  panel.replaceChildren(...[
    el("div", { class: "atlas-viewname", "data-view": settings.view }, el("span", {}, "View"), el("b", {}, viewName())),
    el("h3", {}, "Detail level"), seg("level", LEVELS),
    el("h3", {}, "Group by"), seg("groupBy", GROUP_BY),
    el("h3", {}, "Card colour"), seg("colorBy", COLOR_BY),
    el("h3", {}, "Layout"), seg("layout", LAYOUTS),
    el("h3", {}, "Connection layers"),
    // The apps' traffic, the orchestrator's own, the rest.
    LAYER_GROUPS.map((group) => [
      el("h4", { class: "atlas-layer-group" }, group),
      LAYERS.filter((l) => l.group === group).map((layer) => el("label", { class: "atlas-check" },
        el("input", {
          type: "checkbox",
          checked: settings.layers[layer.id],
          "data-layer": layer.id,
          onchange: (e) => setting("layers", { ...settings.layers, [layer.id]: e.target.checked }),
        }),
        layer.name, present.has(layer.id) ? null : el("span", { class: "atlas-none" }, " no data yet")))]),
    overlayOptions(),
    el("h3", {}, "Link labels"),
    el("label", { class: "atlas-check" }, el("input", { type: "checkbox", checked: settings.labelsAll, "data-label": "all", onchange: (e) => setting("labelsAll", e.target.checked) }), "Label every link"),
    LABEL_FIELDS.map((field) => el("label", { class: "atlas-check" },
      el("input", {
        type: "checkbox",
        checked: Boolean(settings.labelFields?.[field.id]),
        "data-label": field.id,
        onchange: (e) => setting("labelFields", { ...settings.labelFields, [field.id]: e.target.checked }),
      }), field.name)),
    drift(),
    el("h3", {}, "Fading"),
    el("label", { class: "atlas-check" }, el("input", { type: "checkbox", checked: settings.hideDim, onchange: (e) => setting("hideDim", e.target.checked) }), "Hide what doesn't match"),
    el("div", { class: "atlas-actions" },
      el("button", {
        class: "chipbtn",
        "data-action": "relayout",
        onclick: () => {
          settings.pins = {};
          settings.collapsed = {};
          save();
          state.autoFit = true;
          recompute();
        },
      }, "Re-layout")),
    el("h3", {}, "Legend"),
    legend(),
  ].flat(4));
}

function legend() {
  const c = state.colors;
  const dot = (colour) => el("span", { class: "atlas-dot", style: `background:${colour}` });
  return el("div", { class: "atlas-legend" },
    Object.entries(c.health).map(([name, colour]) => el("span", {}, dot(colour), name)),
    el("span", {}, el("span", { class: "atlas-line dotted" }), "undeclared link"),
    el("span", {}, el("span", { class: "atlas-line" }), "declared link"),
    state.settings.overlays?.latency ? [el("span", {}, dot(c.ok), "p95 < 50 ms"), el("span", {}, dot(c.pend), "p95 < 250 ms"), el("span", {}, dot(c.bad), "p95 ≥ 250 ms")] : [],
    state.settings.overlays?.data ? [el("span", {}, dot("#d6457f"), "carries PII"), el("span", {}, dot("#7c4dcc"), "carries payments")] : [],
    state.settings.overlays?.attack ? [el("span", {}, dot(c.bad), "attack path, weak auth hop"), el("span", {}, dot(c.cached), "attack path")] : [],
    state.settings.overlays?.incident ? [el("span", {}, dot(c.pend), "open incident (glow), depends on it (dashed)")] : []);
}

function renderTop() {
  const { atlas, settings } = state;
  const environments = [...new Set((atlas?.live ?? []).map((l) => l.environment))].sort();
  const top = state.root.querySelector(".atlas-env");
  top.replaceChildren(el("select", {
    "aria-label": "Environment",
    onchange: (e) => setting("environment", e.target.value),
  }, el("option", { value: "" }, "All environments"),
  environments.map((env) => el("option", { value: env, selected: env === settings.environment }, env))));
  const live = state.root.querySelector(".atlas-live");
  // A few scopes as pills; past that, one pill listing them all in its title.
  const scopes = atlas?.live ?? [];
  const pill = (l) => el("span", { class: "pill", title: l.path }, `${l.project}/${l.environment} g${l.generation}`);
  const shown = scopes.length > 3
    ? [el("span", { class: "pill", title: scopes.map((l) => `${l.project}/${l.environment} g${l.generation}`).join("\n") }, `${scopes.length} scopes live`)]
    : scopes.map(pill);
  live.replaceChildren(...shown,
    ...(atlas && atlas.convergence < 100 ? [el("span", { class: "pill pending", title: "Workers whose running VMs match what is published" }, `${atlas.convergence} % converged`)] : []));
}

function shell() {
  const root = el("div", { class: "atlas" },
    el("div", { class: "atlas-top" },
      el("span", { class: "atlas-env" }),
      el("input", {
        class: "atlas-query",
        type: "search",
        placeholder: "Query: upstream:web  path:internet>web  status:failed  on:w1  undeclared …",
        value: state.settings.query,
        oninput: (e) => {
          state.settings.query = e.target.value;
          save();
          relight();
        },
      }),
      el("span", { class: "atlas-live" }),
      el("button", {
        class: "chipbtn",
        "data-action": "logs",
        title: "The selection's logs below the map (all sources when nothing is selected)",
        "aria-pressed": "false",
        onclick: () => openLogs(),
      }, "Logs")),
    el("div", { class: "atlas-overlays", role: "group", "aria-label": "Overlays" }),
    el("div", { class: "atlas-answer", hidden: true }),
    el("div", { class: "atlas-body" },
      el("aside", { class: "atlas-controls panel" }),
      el("div", { class: "atlas-center" },
        el("div", { class: "atlas-stage" },
          el("canvas", { class: "atlas-canvas", tabindex: 0, "aria-label": "Cluster map" }),
          el("div", { class: "atlas-tooltip", hidden: true }),
          el("div", { class: "atlas-corner" },
            el("canvas", { class: "atlas-minimap" }),
            el("div", { class: "atlas-zoom" },
              el("button", { class: "chipbtn", title: "Zoom in", onclick: () => zoomBy(1.25) }, "+"),
              el("button", { class: "chipbtn", title: "Zoom out", onclick: () => zoomBy(0.8) }, "−"),
              el("button", { class: "chipbtn", title: "Fit", "data-action": "fit", onclick: () => { state.autoFit = true; state.canvas.fit(state.scene.fitBox); } }, "Fit")))),
        el("section", { class: "atlas-drawer panel", "aria-label": "Logs", hidden: true })),
      el("aside", { class: "atlas-inspector panel" })),
    el("div", { class: "atlas-dock", role: "toolbar", "aria-label": "Views" }));
  return root;
}

// ---------- views ----------

// Changing requests carry this header, which a cross-site form cannot send.
const MUTATE = { "content-type": "application/json", "x-procurator": "1" };
const me = () => window.procuratorMe ?? { login: false, user: null };

function viewName() {
  const { view, c4Level } = state.settings;
  const found = BUILT_IN.find((b) => b.id === view);
  if (found) return found.id === "c4" ? `C4 · ${c4Level}` : found.name;
  if (view === "builder") return "Builder preview";
  if (view?.startsWith("shared:")) return view.slice("shared:".length);
  return state.views.mine.find((v) => `mine:${v.id}` === view)?.name ?? "Custom";
}

async function loadViews() {
  try {
    const response = await fetch("/api/views");
    state.views = response.ok ? await response.json() : { shared: [], mine: [] };
  } catch {
    state.views = { shared: [], mine: [] };
  }
  if (!state.root?.isConnected) return;
  renderDock();
  renderControls();
}

// Redraws after the settings changed under the controls.
function settingsChanged() {
  state.autoFit = true;
  state.root.querySelector(".atlas-query").value = state.settings.query;
  renderOverlays();
  recompute();
  renderControls();
  renderDock();
}

// Applies a view: its settings, its overlays added to those on.
function applyView(view, id) {
  Object.assign(state.settings, toSettings(view, state.settings), { view: id });
  save();
  settingsChanged();
}

function renderDock() {
  const dock = state.root.querySelector(".atlas-dock");
  const { settings } = state;
  const levels = settings.view === "c4"
    ? el("div", { class: "atlas-seg", role: "group", "aria-label": "C4 level" }, C4_LEVELS.map((level) => el("button", {
      class: settings.c4Level === level.name ? "active" : "",
      "data-c4": level.name,
      onclick: () => {
        settings.c4Level = level.name;
        applyView(builtIn("c4", level.name), "c4");
      },
    }, level.name)))
    : null;
  dock.replaceChildren(...[
    el("div", { class: "atlas-seg", role: "group" }, BUILT_IN.map((b) => el("button", {
      class: settings.view === b.id ? "active" : "",
      "data-view": b.id,
      onclick: () => applyView(builtIn(b.id, settings.c4Level), b.id),
    }, b.name))),
    levels,
    el("span", { class: "atlas-dock-gap" }),
    el("button", {
      class: `chipbtn${state.menu ? " active" : ""}`,
      "data-action": "mine",
      "aria-expanded": String(Boolean(state.menu)),
      onclick: () => {
        state.menu = !state.menu;
        renderDock();
      },
    }, "Mine ▾"),
    state.menu ? mineMenu() : null].filter(Boolean));
}

function mineMenu() {
  const { shared, mine } = state.views;
  const { login, user } = me();
  const item = (name, id, view, extra) => el("li", {},
    el("button", {
      class: `atlas-menu-item${state.settings.view === id ? " active" : ""}`,
      "data-view": id,
      onclick: () => {
        state.menu = false;
        applyView(view, id);
      },
    }, name),
    extra);
  const own = () => (mine.length
    ? el("ul", {}, mine.map((v) => item(v.name, `mine:${v.id}`, parseView(v.settings), v.owner === user.id
      ? el("button", { class: "chipbtn", title: `Delete ${v.name}`, "data-delete": v.name, onclick: () => deleteView(v) }, "×")
      : el("span", { class: "ai-hint" }, `${v.owner} · ${v.share}`))))
    : el("p", { class: "ai-hint" }, "No views yet."));
  return el("div", { class: "atlas-menu panel", role: "menu" },
    el("h3", {}, "Shared (platform config)"),
    shared.length
      ? el("ul", {}, shared.map((v) => item(v.name, `shared:${v.name}`, parseView(v.settings))))
      : el("p", { class: "ai-hint" }, "None declared."),
    el("h3", {}, "Mine and shared with me"),
    !login ? el("p", { class: "ai-hint" }, "This console has no login: views can't be saved here.")
      : !user ? el("p", { class: "ai-hint" }, "Log in to save views.")
        : own(),
    user ? saveForm() : null,
    el("div", { class: "atlas-menu-actions" },
      el("button", { class: "chipbtn", "data-action": "builder", onclick: openBuilder }, "Build a view…")));
}

// "Save current": a name and a share scope.
function saveForm() {
  return el("form", {
    class: "atlas-save",
    onsubmit: async (event) => {
      event.preventDefault();
      const form = event.target;
      const error = await postView(form.elements.name.value, form.elements.share.value, fromSettings(state.settings));
      if (error) form.querySelector(".login-error").textContent = error;
      else state.menu = false;
      renderDock();
    },
  },
  el("input", { name: "name", placeholder: "Save current as…", "aria-label": "View name", required: true, maxlength: 80 }),
  el("select", { name: "share", "aria-label": "Share with" }, SHARES.map((s) => el("option", { value: s.id }, s.name))),
  el("button", { class: "chipbtn", type: "submit", "data-action": "save-current" }, "Save"),
  el("span", { class: "login-error" }));
}

// Saves a personal view; returns the server's refusal, or null.
async function postView(name, share, view) {
  const response = await fetch("/api/views", { method: "POST", headers: MUTATE, body: JSON.stringify({ name: name.trim(), share, settings: view }) });
  if (!response.ok) return response.text();
  await loadViews();
  const saved = state.views.mine.find((v) => v.name === name.trim() && v.owner === me().user?.id);
  if (saved) {
    state.settings.view = `mine:${saved.id}`;
    save();
  }
  return null;
}

async function deleteView(view) {
  await fetch(`/api/views/${view.id}`, { method: "DELETE", headers: MUTATE });
  if (state.settings.view === `mine:${view.id}`) state.settings.view = "";
  await loadViews();
}

// ---------- the view builder ----------

function openBuilder() {
  state.menu = false;
  state.builder = { name: "", share: "me", view: fromSettings(state.settings), before: structuredClone(state.settings) };
  previewBuilder();
}

// The map behind the builder shows the view being built.
function previewBuilder() {
  Object.assign(state.settings, toSettings(state.builder.view, state.settings, true), { view: "builder" });
  settingsChanged();
}

function closeBuilder(keep) {
  if (!keep) Object.assign(state.settings, state.builder.before);
  state.builder = null;
  save();
  settingsChanged();
}

function renderBuilder(panel) {
  const b = state.builder;
  const nixText = el("pre", { class: "ai-nix", "data-builder": "nix" }, nix(b.name || "My view", b.view));
  const set = (key, value, redraw) => {
    b.view[key] = value;
    if (redraw) previewBuilder();
    else {
      Object.assign(state.settings, toSettings(b.view, state.settings, true));
      relight();
      nixText.textContent = nix(b.name || "My view", b.view);
    }
  };
  const choose = (key, options) => el("select", { "data-builder": key, onchange: (e) => set(key, e.target.value, true) },
    options.map((o) => el("option", { value: o.id, selected: b.view[key] === o.id }, o.name)));
  const named = (list) => list.map((name) => ({ id: name.toLowerCase(), name }));
  const checks = (key, options) => options.map((o) => el("label", { class: "atlas-check" },
    el("input", {
      type: "checkbox",
      checked: b.view[key].includes(o.id),
      "data-builder": `${key}:${o.id}`,
      onchange: (e) => set(key, options.map((x) => x.id).filter((id) => (id === o.id ? e.target.checked : b.view[key].includes(id))), true),
    }), o.name));
  const user = me().user;
  panel.replaceChildren(...[
    el("div", { class: "atlas-viewname" }, el("span", {}, "Builder"), el("b", {}, b.name || "New view")),
    el("label", { class: "atlas-field" }, "Name", el("input", {
      value: b.name,
      maxlength: 80,
      "data-builder": "name",
      oninput: (e) => {
        b.name = e.target.value;
        nixText.textContent = nix(b.name || "My view", b.view);
      },
    })),
    el("label", { class: "atlas-field" }, "Detail", choose("detail", [
      { id: "project", name: "Projects" }, { id: "app", name: "Apps" }, { id: "vm", name: "VMs" }, { id: "service", name: "Services" }])),
    el("label", { class: "atlas-field" }, "Group by", choose("groupBy", named(GROUP_BY))),
    el("label", { class: "atlas-field" }, "Card colour", choose("cardColour", named(COLOR_BY))),
    el("label", { class: "atlas-field" }, "Layout", choose("layout", named(LAYOUTS))),
    el("label", { class: "atlas-field" }, "Share with", el("select", { "data-builder": "share", onchange: (e) => { b.share = e.target.value; } },
      SHARES.map((s) => el("option", { value: s.id, selected: b.share === s.id }, s.name)))),
    el("label", { class: "atlas-field" }, "Filter", el("input", {
      value: b.view.filter,
      "data-builder": "filter",
      placeholder: "owner:payments",
      oninput: (e) => set("filter", e.target.value, false),
    })),
    el("h3", {}, "Overlays"), checks("overlays", OVERLAYS),
    el("h3", {}, "Link labels"), checks("linkLabels", LABEL_FIELDS),
    el("h3", {}, "Connection layers"), checks("layers", LAYERS),
    el("h3", {}, "As platform config"),
    el("p", { class: "ai-hint" }, "Pasted into the console host's NixOS config, the view is shared with everyone."),
    nixText,
    el("div", { class: "atlas-menu-actions" },
      user ? el("button", {
        class: "chipbtn",
        "data-action": "builder-save",
        onclick: async () => {
          if (!b.name.trim()) {
            panel.querySelector(".login-error").textContent = "Name the view first.";
            return;
          }
          const error = await postView(b.name, b.share, b.view);
          if (error) panel.querySelector(".login-error").textContent = error;
          else closeBuilder(true);
        },
      }, "Save") : el("span", { class: "ai-hint" }, me().login ? "Log in to save." : "No login here: copy the Nix."),
      el("button", { class: "chipbtn", "data-action": "builder-copy", onclick: () => navigator.clipboard?.writeText(nixText.textContent) }, "Copy Nix"),
      el("button", { class: "chipbtn", "data-action": "builder-cancel", onclick: () => closeBuilder(false) }, "Cancel")),
    el("span", { class: "login-error" })].flat());
}

function zoomBy(factor) {
  state.autoFit = false;
  state.canvas.zoomAt(factor, state.canvas.width / 2, state.canvas.height / 2);
}

function hover(id, at) {
  if (state.hover === id) return;
  state.hover = id;
  const tip = state.root.querySelector(".atlas-tooltip");
  if (!id || !state.scene) {
    tip.hidden = true;
  } else {
    const edge = state.graph.edges.find((e) => e.id === id);
    tip.hidden = false;
    tip.textContent = `${state.graph.byId.get(edge.a).name} → ${state.graph.byId.get(edge.b).name} · ${state.scene.labelOf(edge)}${edge.observed ? "" : " · no data yet"}`;
    tip.style.left = `${at.x + 14}px`;
    tip.style.top = `${at.y + 14}px`;
  }
  state.scene.hover = id;
  state.canvas.request();
}

async function fetchAtlas() {
  const response = await fetch("/api/atlas");
  const text = await response.text();
  state.atlas = text ? JSON.parse(text) : null;
  noteConsole();
  sample();
  renderTop();
  recompute();
  renderControls();
}

function mount(view) {
  if (state.root && view.contains(state.root)) return;
  state.colors = palette();
  state.root = shell();
  view.replaceChildren(state.root);
  renderOverlays();
  renderDock();
  loadViews();
  state.canvas = new Canvas(state.root.querySelector(".atlas-canvas"), state.root.querySelector(".atlas-minimap"), () => {
    state.autoFit = false;
  });
  attach(state.canvas, {
    scene: () => state.scene,
    select,
    toggleCollapse,
    moveCard: (id, dx, dy) => move([id], dx, dy),
    moveGroup: (name, dx, dy) => move(state.graph.nodes.filter((n) => n.group === name).map((n) => n.id), dx, dy),
    dragEnd: save,
    hover,
  });
  state.root.addEventListener("keydown", (e) => {
    if (e.key === "Escape") select(null);
  });
  renderControls();
  fetchAtlas().catch((error) => {
    state.root.querySelector(".atlas-inspector").textContent = `Could not load /api/atlas: ${error}`;
  });
  logs.loadBacklog().then(() => {
    if (state.root?.isConnected) drawLogs();
  });
}

// What the log model brings moves on its own: platform link numbers, card
// heartbeats, the log drawer and, once a second, the inspector of what is
// selected.
let ticks = 0;
setInterval(() => {
  if (!state.root?.isConnected || !state.graph) return;
  ticks += 1;
  liven(state.graph);
  state.canvas.request();
  drawLogs();
  // Not while the user works in it (a picker open, a field typed in).
  const panel = state.root.querySelector(".atlas-inspector");
  if (ticks % 2 === 0 && state.selected && !panel.contains(document.activeElement)) showInspector();
}, 500);

window.addEventListener("procurator-logs-toggled", () => {
  if (state.root?.isConnected) renderLogsButton();
});

// The console card names the connection its reads come from, so its
// messages map to it.
function noteConsole() {
  const card = state.atlas?.nodes.find((n) => n.id === "platform:console");
  live.setConsoleAddr(card?.facts.find((f) => f.key === "logged as")?.value ?? null);
}

function delta(data) {
  if (!state.atlas) return;
  applyDelta(state.atlas, JSON.parse(data));
  noteConsole();
  sample();
  if (!state.root?.isConnected) return;
  const keepFit = state.autoFit;
  renderTop();
  recompute();
  renderControls();
  state.autoFit = keepFit;
}

// Read by the puppeteer check: what is drawn and how often.
function stats() {
  return {
    nodes: state.graph?.nodes.length ?? 0,
    edges: state.graph?.edges.length ?? 0,
    frames: state.canvas?.frames ?? 0,
    drawMs: state.canvas?.drawMs ?? 0,
    zoom: state.canvas?.view.z ?? 0,
    selected: state.selected,
    overlay: overlaySummary(),
    settings: state.settings,
    live: live.summary(),
    logs: logs.summary(),
  };
}

// What the active overlays draw, counted (for scripted checks).
function overlaySummary() {
  const view = state.overlay;
  if (!view || !state.graph) return null;
  const { nodes, edges } = state.graph;
  const styles = edges.map((e) => view.edge(e));
  return {
    missing: view.missing.map(([name]) => name),
    tags: nodes.reduce((sum, n) => sum + view.tags(n).length, 0),
    tagTexts: [...new Set(nodes.flatMap((n) => view.tags(n).map((t) => t.text.split(" ")[0])))].slice(0, 20),
    colored: styles.filter((s) => s.color).length,
    based: styles.filter((s) => s.base).length,
    halos: styles.filter((s) => s.halo).length,
    dots: styles.filter((s) => s.dots).length,
    glows: nodes.filter((n) => view.glow(n)).length,
    outlines: nodes.filter((n) => view.outline(n)).length,
    borders: nodes.filter((n) => view.border(n)).length,
    statusDots: view.dot() ? nodes.length : 0,
    groupTags: [...state.placed.boxes.keys()].filter((g) => view.groupTag(g)).length,
    loud: edges.filter((e) => view.loud(e)).length,
    animated: view.animated,
  };
}

// A card's kind line (for scripted checks).
function kind(id) {
  const node = state.graph?.byId.get(id);
  return node ? state.scene.kindLabel(node) : null;
}

// A link's label text (for scripted checks).
function label(id) {
  const edge = state.graph?.edges.find((e) => e.id === id);
  return edge ? state.scene.labelOf(edge) : null;
}

// Screen position of a card's centre, a link's middle or a group header
// (for scripted checks).
function where(target) {
  const { canvas, placed, graph } = state;
  const r = canvas.canvas.getBoundingClientRect();
  const screen = (x, y) => ({ x: r.left + x * canvas.view.z + canvas.view.x, y: r.top + y * canvas.view.z + canvas.view.y });
  if (target.type === "card") {
    const p = placed.pos.get(target.id);
    return p && screen(p.x + 100, p.y + 20);
  }
  if (target.type === "group" || target.type === "collapse") {
    const box = placed.boxes.get(target.id);
    return box && (target.type === "group" ? screen(box.x1 + 60, box.y1 + 20) : screen(box.x2 - 40, box.y1 + 20));
  }
  const edge = graph.edges.find((e) => e.id === target.id);
  if (!edge) return null;
  // A point of the line that no card covers.
  const curve = edgeCurve(edge, graph, placed);
  for (const t of [0.5, 0.4, 0.6, 0.3, 0.7, 0.2, 0.8, 0.1, 0.9]) {
    const p = curvePoint(curve, t);
    const found = hit(state.scene, p, canvas.view.z);
    if (found?.type === "link" && found.id === edge.id) return screen(p.x, p.y);
  }
  return null;
}

// What is under a page point (for scripted checks).
function hitAt(x, y) {
  const r = state.canvas.canvas.getBoundingClientRect();
  return hit(state.scene, state.canvas.toWorld(x - r.left, y - r.top), state.canvas.view.z);
}

// Login changes what the inspector offers.
window.addEventListener("procurator-me", () => {
  if (state.root?.isConnected) showInspector();
  loadViews();
});

// The log model's events, which `app.js` hands over.
const message = (data) => {
  // A mapped call starts a dot: draw from the next frame.
  if (live.message(data)) state.canvas?.request();
};
const log = (data) => live.log(data);
const model = (data) => live.state(data);

window.procuratorAtlas = { mount, delta, message, log, model, stats, where, hitAt, label, kind };
window.dispatchEvent(new Event("procurator-atlas-ready"));
