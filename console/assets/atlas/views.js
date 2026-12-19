// Views (plan T30): a view sets the base picture (detail, grouping, card
// colour, layers, layout, link labels, filter) and may add overlays.
// Built-in views live here; shared views come from platform config
// (`services.procurator.console.views`, served by `/api/views`); personal
// views are saved in the console's store. A view's form is the config's:
// lower-case values, lists of ids, so the builder's Nix text reproduces it.

import { GROUP_BY, LAYERS, LEVELS } from "./graph.js";
import { LABEL_FIELDS, OVERLAYS } from "./overlays.js";

export const COLOR_BY = ["Health", "Kind", "Project", "Machine", "Owner", "Load", "Auth", "Change", "Cost", "Data"];
export const LAYOUTS = ["Flow", "Radial"];
const DETAILS = ["project", "app", "vm", "service"];
const LEVEL_OF = { project: "Projects", app: "Apps", vm: "VMs", service: "Services" };
// Names the spec's example uses for link label fields.
const LABEL_ALIASES = { rate: "rps", iface: "interfaces" };
export const SHARES = [
  { id: "me", name: "Only me" },
  { id: "team", name: "My team" },
  { id: "everyone", name: "Everyone" },
];

export const C4_LEVELS = [
  { name: "Context", view: { detail: "project", groupBy: "none" } },
  { name: "Container", view: { detail: "app", groupBy: "project" } },
  { name: "Component", view: { detail: "service", groupBy: "project" } },
  { name: "Deployment", view: { detail: "vm", groupBy: "machine" } },
];

const APP_LAYERS = ["app", "data", "async", "external", "control"];

export const BUILT_IN = [
  {
    id: "topology",
    name: "Topology",
    view: { detail: "app", groupBy: "project", cardColour: "health", layout: "flow", layers: APP_LAYERS, linkLabels: ["rps"], overlays: ["traffic", "health"], filter: "" },
  },
  {
    id: "c4",
    name: "C4",
    view: { cardColour: "kind", layout: "flow", layers: APP_LAYERS, linkLabels: [], overlays: [], filter: "", notation: "c4" },
  },
  {
    id: "physical",
    name: "Physical",
    view: { detail: "vm", groupBy: "machine", cardColour: "health", layout: "flow", layers: ["app", "phys"], linkLabels: ["interfaces", "bitrate"], overlays: ["traffic"], filter: "" },
  },
  {
    id: "cyber",
    name: "Cyber range",
    view: { detail: "app", groupBy: "zone", cardColour: "auth", layout: "flow", layers: APP_LAYERS, linkLabels: ["auth"], overlays: ["auth", "attack"], filter: "path:internet>*" },
  },
];

const lower = (text) => String(text).toLowerCase();
const pick = (list, value) => list.find((option) => lower(option) === lower(value ?? ""));
const ids = (list, known) => (Array.isArray(list) ? list : [])
  .map((id) => LABEL_ALIASES[id] ?? id)
  .filter((id) => known.some((k) => k.id === id));

// A built-in view at its C4 level, when it has levels.
export function builtIn(id, level) {
  const found = BUILT_IN.find((b) => b.id === id);
  if (!found) return null;
  if (id !== "c4") return found.view;
  const at = C4_LEVELS.find((l) => l.name === level) ?? C4_LEVELS[1];
  return { ...found.view, ...at.view };
}

// The settings a view changes. `exact`: the view's overlays replace the ones
// on (the builder); otherwise they are added to them (switching views).
export function toSettings(view, settings, exact = false) {
  const patch = {};
  const level = LEVEL_OF[lower(view.detail ?? "")];
  if (level) patch.level = level;
  const groupBy = pick(GROUP_BY, view.groupBy);
  if (groupBy) patch.groupBy = groupBy;
  const colorBy = pick(COLOR_BY, view.cardColour);
  if (colorBy) patch.colorBy = colorBy;
  const layout = pick(LAYOUTS, view.layout);
  if (layout) patch.layout = layout;
  if (Array.isArray(view.layers)) {
    const on = ids(view.layers, LAYERS);
    patch.layers = Object.fromEntries(LAYERS.map((l) => [l.id, on.includes(l.id)]));
  }
  if (Array.isArray(view.linkLabels)) {
    const on = ids(view.linkLabels, LABEL_FIELDS);
    patch.labelFields = Object.fromEntries(on.map((id) => [id, true]));
  }
  const overlays = ids(view.overlays, OVERLAYS);
  patch.overlays = exact
    ? Object.fromEntries(overlays.map((id) => [id, true]))
    : { ...settings.overlays, ...Object.fromEntries(overlays.map((id) => [id, true])) };
  if (typeof view.filter === "string") patch.query = view.filter;
  patch.notation = view.notation === "c4" ? "c4" : "";
  return patch;
}

// The current settings as a view (save current, the builder's start).
export function fromSettings(settings) {
  return {
    detail: DETAILS.find((d) => LEVEL_OF[d] === settings.level) ?? "app",
    groupBy: lower(settings.groupBy),
    cardColour: lower(settings.colorBy),
    layout: lower(settings.layout),
    overlays: OVERLAYS.map((o) => o.id).filter((id) => settings.overlays?.[id]),
    linkLabels: LABEL_FIELDS.map((f) => f.id).filter((id) => settings.labelFields?.[id]),
    layers: LAYERS.map((l) => l.id).filter((id) => settings.layers?.[id]),
    filter: settings.query ?? "",
  };
}

const nixString = (text) => `"${String(text).replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\$\{/g, "\\${")}"`;
const nixList = (list) => `[ ${list.map(nixString).join(" ")} ]`;

// The view as platform config: pasted into the console host's NixOS config,
// it is shared with everyone.
export function nix(name, view) {
  const lines = [
    `detail = ${nixString(view.detail)};`,
    `groupBy = ${nixString(view.groupBy)};`,
    `cardColour = ${nixString(view.cardColour)};`,
    `layout = ${nixString(view.layout)};`,
    `overlays = ${nixList(view.overlays)};`,
    `linkLabels = ${nixList(view.linkLabels)};`,
    `layers = ${nixList(view.layers)};`,
    `filter = ${nixString(view.filter)};`,
  ];
  return `services.procurator.console.views.${nixString(name)} = {\n${lines.map((l) => `  ${l}`).join("\n")}\n};`;
}

// A view's settings JSON (as the server stores it), read safely.
export function parse(text) {
  try {
    const view = JSON.parse(text);
    return view && typeof view === "object" ? view : {};
  } catch {
    return {};
  }
}

// C4 notation for a card's kind line.
export function c4Kind(node, level) {
  if (node.kind === "internet") return "PERSON · USERS";
  if (node.kind === "external") return "EXTERNAL SYSTEM";
  if (node.kind === "machine") return "DEPLOYMENT NODE";
  if (node.kind === "platform") return "CONTAINER · PLATFORM";
  if (node.kind === "project") return "SOFTWARE SYSTEM";
  if (level === "Services") return "COMPONENT";
  if (level === "VMs") return "CONTAINER INSTANCE";
  const tech = [...new Set(node.units.flatMap((u) => (u.services ?? []).flatMap((s) => s.ports.map((p) => p.name))))];
  return tech.length ? `CONTAINER · ${tech.slice(0, 3).join(", ").toUpperCase()}` : "CONTAINER";
}
