// The atlas page: loads `/api/atlas`, applies the SSE `atlas` deltas that
// `app.js` hands over, and draws the map. Settings (level, grouping, pins,
// collapsed groups) live in localStorage.

import { GROUP_BY, LAYERS, LEVELS, applyDelta, build, layerOf } from "./graph.js";
import { bounds, layout } from "./layout.js";
import { Canvas, curvePoint, edgeCurve, palette } from "./canvas.js";
import { attach, hit } from "./select.js";
import { render as inspect } from "./inspect.js";
import { run as query } from "./query.js";

const STORE = "procurator.atlas";
const COLOR_BY = ["Health", "Kind", "Project", "Machine", "Owner", "Load"];
const LAYOUTS = ["Flow", "Radial"];

const defaults = () => ({
  level: "Apps",
  groupBy: "Project",
  colorBy: "Health",
  layout: "Flow",
  layers: Object.fromEntries(LAYERS.map((l) => [l.id, l.id !== "phys" && l.id !== "telemetry"])),
  labelsAll: false,
  hideDim: false,
  environment: "",
  pins: {},
  collapsed: {},
  query: "",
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
    return colors.idle;
  };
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

// Rebuilds the graph and its layout (data or settings changed).
function recompute() {
  if (!state.atlas || !state.canvas) return;
  const { settings } = state;
  state.graph = build(visibleAtlas(), settings);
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
    labelOf: (edge) => {
      const head = `${[...edge.protocols].join("/")}${edge.ports.size === 1 ? ` :${[...edge.ports][0]}` : edge.ports.size ? ` ${edge.ports.size} ports` : ""}`;
      return edge.observed ? `${head} · ${rate(edge.rps)}` : head;
    },
  };
  state.canvas.show(state.scene);
  if (state.autoFit) state.canvas.fit(state.scene.fitBox);
  showAnswer(result.answer);
  showInspector();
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

function showInspector() {
  inspect(state.root.querySelector(".atlas-inspector"), {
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
  });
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

function renderControls() {
  const { settings, atlas } = state;
  const panel = state.root.querySelector(".atlas-controls");
  const present = new Set((atlas?.links ?? []).map((l) => layerOf(l.kind)));
  if (atlas?.nodes.some((n) => n.kind === "machine")) present.add("phys");
  panel.replaceChildren(...[
    el("h3", {}, "Detail level"), seg("level", LEVELS),
    el("h3", {}, "Group by"), seg("groupBy", GROUP_BY),
    el("h3", {}, "Card colour"), seg("colorBy", COLOR_BY),
    el("h3", {}, "Layout"), seg("layout", LAYOUTS),
    el("h3", {}, "Connection layers"),
    LAYERS.map((layer) => el("label", { class: "atlas-check" },
      el("input", {
        type: "checkbox",
        checked: settings.layers[layer.id],
        "data-layer": layer.id,
        onchange: (e) => setting("layers", { ...settings.layers, [layer.id]: e.target.checked }),
      }),
      layer.name, present.has(layer.id) ? null : el("span", { class: "atlas-none" }, " no data yet"))),
    el("h3", {}, "Links and fading"),
    el("label", { class: "atlas-check" }, el("input", { type: "checkbox", checked: settings.labelsAll, onchange: (e) => setting("labelsAll", e.target.checked) }), "Label every link"),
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
  ].flat());
}

function legend() {
  const c = state.colors;
  const dot = (colour) => el("span", { class: "atlas-dot", style: `background:${colour}` });
  return el("div", { class: "atlas-legend" },
    Object.entries(c.health).map(([name, colour]) => el("span", {}, dot(colour), name)),
    el("span", {}, el("span", { class: "atlas-line dotted" }), "undeclared link"),
    el("span", {}, el("span", { class: "atlas-line" }), "declared link"));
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
    ...(atlas && atlas.convergence > 0 ? [el("span", { class: "pill pending" }, `${atlas.convergence} steps to go`)] : []));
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
      el("span", { class: "atlas-live" })),
    el("div", { class: "atlas-answer", hidden: true }),
    el("div", { class: "atlas-body" },
      el("aside", { class: "atlas-controls panel" }),
      el("div", { class: "atlas-stage" },
        el("canvas", { class: "atlas-canvas", tabindex: 0, "aria-label": "Cluster map" }),
        el("div", { class: "atlas-tooltip", hidden: true }),
        el("div", { class: "atlas-corner" },
          el("canvas", { class: "atlas-minimap" }),
          el("div", { class: "atlas-zoom" },
            el("button", { class: "chipbtn", title: "Zoom in", onclick: () => zoomBy(1.25) }, "+"),
            el("button", { class: "chipbtn", title: "Zoom out", onclick: () => zoomBy(0.8) }, "−"),
            el("button", { class: "chipbtn", title: "Fit", "data-action": "fit", onclick: () => { state.autoFit = true; state.canvas.fit(state.scene.fitBox); } }, "Fit")))),
      el("aside", { class: "atlas-inspector panel" })));
  return root;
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
  renderTop();
  renderControls();
  recompute();
}

function mount(view) {
  if (state.root && view.contains(state.root)) return;
  state.colors = palette();
  state.root = shell();
  view.replaceChildren(state.root);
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
}

function delta(data) {
  if (!state.atlas) return;
  applyDelta(state.atlas, JSON.parse(data));
  if (!state.root?.isConnected) return;
  const keepFit = state.autoFit;
  renderTop();
  recompute();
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
  };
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

window.procuratorAtlas = { mount, delta, stats, where, hitAt };
window.dispatchEvent(new Event("procurator-atlas-ready"));
