// Logs in the atlas: the selection's lines in a drawer under the map and,
// shorter, in the inspector. Service lines (control plane, workers) come
// from the log model (`live.js`: the server's backlog, then the stream);
// a VM's own journal is read from its worker (`/api/logs/vm`, polled while
// shown). Nothing selected shows every source.

import * as live from "./live.js";

const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "value") node.value = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
};

// Lines the drawer shows at most (the newest).
const SHOWN = 500;
// How often a shown VM journal is read again.
const POLL_MS = 2500;
// Most VM journals one selection reads.
const JOURNALS = 2;

export const LEVELS = ["all", "info", "warn", "error"];
const RANK = { trace: 0, debug: 1, info: 2, warn: 3, error: 4 };

// A journal priority (0 emerg .. 7 debug) as a level.
const levelOf = (priority) => (priority <= 3 ? "error" : priority === 4 ? "warn" : priority === 7 ? "debug" : "info");

// ---------- what the selection's logs are ----------

// The selection's sources: `origins` whose every line shows (null: all),
// `vms` (VM keys: a worker line about one of them shows too), `journals`
// (VM units whose journal is read), `console` (the console card: its
// sources' health), `notes` (why something has no lines).
// ctx: {graph, selected, pick(node) -> the VM unit acted on}
export function scopeOf(ctx) {
  const { graph, selected } = ctx;
  const scope = { title: "All sources", origins: null, vms: new Set(), journals: [], console: false, notes: [] };
  if (!selected || !graph) return scope;
  let nodes = [];
  if (selected.type === "card") {
    nodes = [graph.byId.get(selected.id)];
  } else if (selected.type === "link") {
    const edge = graph.edges.find((e) => e.id === selected.id);
    if (edge) nodes = [graph.byId.get(edge.a), graph.byId.get(edge.b)];
  } else if (selected.type === "group") {
    nodes = graph.nodes.filter((n) => n.group === selected.id);
  }
  nodes = nodes.filter(Boolean);
  scope.title = selected.type === "group" ? `group ${selected.id}` : nodes.map((n) => n.name).join(" ↔ ");
  scope.origins = new Set();
  const configured = new Map(live.sources().map((s) => [s.endpoint, s]));
  const origin = (endpoint, name) => {
    scope.origins.add(endpoint);
    const source = configured.get(endpoint);
    if (!source) scope.notes.push(`${name}: no log source in the console's [[sources]] (${endpoint})`);
    else if (source.error) scope.notes.push(`${name}: its source ${source.name} fails: ${source.error}`);
  };
  for (const node of nodes) {
    for (const unit of node.units) {
      if (unit.kind === "machine") origin(`worker:${unit.id.slice("machine:".length)}`, unit.name);
      else if (unit.kind === "control_plane") origin("cp", unit.name);
      else if (unit.kind === "console") scope.console = true;
      else if (unit.kind === "vm") scope.vms.add(unit.name);
    }
    // A VM's journal: the one its card acts on; none for a whole group.
    if (selected.type !== "group" && node.units.some((u) => u.kind === "vm")) {
      const vm = ctx.pick(node);
      if (vm && scope.journals.length < JOURNALS) scope.journals.push(vm);
    }
  }
  if (!scope.origins.size && !scope.vms.size && !scope.journals.length && !scope.console) {
    scope.notes.push("This selection has no logs: an Internet, external or device card writes none the console reads.");
  }
  return scope;
}

// ---------- VM journals ----------

const journals = new Map(); // vm unit id -> {entries, next, error, loading}
const wanted = { drawer: new Set(), tab: new Set() };
let journalVersion = 0;

function want(who, units) {
  wanted[who] = new Set(units.map((u) => u.id));
  for (const unit of units) if (!journals.has(unit.id)) poll(unit.id);
}

async function poll(id) {
  let journal = journals.get(id);
  if (!journal) {
    journal = { entries: [], next: null, error: null, loading: false };
    journals.set(id, journal);
  }
  if (journal.loading) return;
  journal.loading = true;
  const query = new URLSearchParams({ target: id });
  if (journal.next !== null) query.set("after", String(journal.next));
  try {
    const response = await fetch(`/api/logs/vm?${query}`);
    if (!response.ok) {
      journal.error = `${response.status}: ${await response.text()}`;
    } else {
      const page = await response.json();
      // A worker that restarted numbers from the start again.
      if (page.dropped && journal.next !== null) journal.entries = [];
      journal.entries.push(...page.entries.map((e) => ({
        at: e.at_us / 1000,
        origin: `${id.slice("vm:".length)}/${e.unit.replace(/\.service$/, "")}`,
        level: levelOf(e.priority),
        text: e.message,
      })));
      if (journal.entries.length > SHOWN) journal.entries.splice(0, journal.entries.length - SHOWN);
      journal.next = page.next;
      journal.error = null;
    }
  } catch (error) {
    journal.error = String(error);
  }
  journal.loading = false;
  journalVersion += 1;
}

setInterval(() => {
  for (const id of new Set([...wanted.drawer, ...wanted.tab])) poll(id);
}, POLL_MS);

// ---------- lines ----------

const serviceLine = (line) => ({
  at: line.at ? Date.parse(line.at) : 0,
  origin: line.origin,
  level: (line.level ?? "info").toLowerCase(),
  text: `${line.change ? `[${line.change}] ` : ""}${line.message ?? ""}${line.vm && !line.message?.includes(line.vm) ? ` (vm ${line.vm})` : ""}`,
  target: line.target,
  call: Boolean(line.call),
});

// The scope's lines, oldest first, filtered: {level, text}.
function linesOf(scope, filter) {
  const out = [];
  if (scope.origins === null) {
    out.push(...live.linesOf(null).map(serviceLine));
  } else {
    const origins = [...scope.origins];
    out.push(...live.linesOf(origins.length ? origins : []).map(serviceLine));
    if (scope.vms.size) {
      const others = live.origins().filter((o) => !scope.origins.has(o));
      out.push(...live.linesOf(others).filter((l) => scope.vms.has(l.vm)).map(serviceLine));
    }
    for (const unit of scope.journals) out.push(...(journals.get(unit.id)?.entries ?? []));
  }
  const floor = RANK[filter.level] ?? 0;
  const text = filter.text?.toLowerCase();
  return out
    .filter((l) => (RANK[l.level] ?? RANK.info) >= floor && (!text || l.text.toLowerCase().includes(text) || l.origin.includes(text)))
    .sort((p, q) => p.at - q.at)
    .slice(-SHOWN);
}

const clock = (ms) => (ms ? new Date(ms).toLocaleTimeString([], { hour12: false }) : "--:--:--");

function lineRow(line) {
  return el("div", { class: `atlas-logline lvl-${line.level}${line.call ? " call" : ""}` },
    el("span", { class: "dim" }, clock(line.at)), " ",
    el("span", { class: "atlas-logorigin" }, line.origin), " ",
    el("span", { class: `atlas-loglevel lvl-${line.level}` }, line.level.toUpperCase().padEnd(5)), " ",
    line.text);
}

// Each source's health (the console card).
function sourcesTable() {
  const sources = live.sources();
  if (!sources.length) return el("p", { class: "ai-hint" }, "The console reads no log sources.");
  return el("table", { class: "atlas-sources" },
    el("tr", {}, el("th", {}, "source"), el("th", {}, "writes as"), el("th", {}, "kind"), el("th", {}, "state"), el("th", {}, "lines"), el("th", {}, "unparsed"), el("th", {}, "last line")),
    sources.map((s) => el("tr", { class: s.connected ? "" : "bad" },
      el("td", {}, s.name), el("td", {}, s.endpoint), el("td", {}, s.kind),
      el("td", {}, s.connected ? "connected" : s.error ?? "not connected"),
      el("td", {}, String(s.lines)), el("td", {}, String(s.unparsed)),
      el("td", {}, s.last_line_age_s === null || s.last_line_age_s === undefined ? "never" : `${Math.round(s.last_line_age_s)} s ago`))));
}

function notesOf(scope) {
  const out = scope.notes.map((n) => el("p", { class: "ai-hint warn" }, n));
  for (const unit of scope.journals) {
    const journal = journals.get(unit.id);
    if (journal?.error) out.push(el("p", { class: "ai-hint warn" }, `${unit.name} journal: ${journal.error}`));
  }
  return out;
}

// ---------- the inspector's tail ----------

// The newest `count` lines of the selection, with a button to the drawer.
export function tail(ctx, count, openDrawer) {
  const scope = scopeOf(ctx);
  want("tab", scope.journals);
  const lines = linesOf(scope, { level: "all", text: "" }).slice(-count);
  return el("div", { class: "atlas-logtail" },
    scope.console ? sourcesTable() : null,
    notesOf(scope),
    lines.length ? el("div", { class: "log atlas-loglines" }, lines.map(lineRow))
      : !scope.console ? el("p", { class: "ai-hint" }, scope.journals.some((u) => journals.get(u.id)?.loading) ? "Reading…" : "No lines yet.") : null,
    el("button", { class: "chipbtn", "data-action": "open-logs", onclick: openDrawer }, "Open logs below the map"));
}

// The tab stops asking for journals when it is not shown.
export const tailHidden = () => want("tab", []);

// ---------- the drawer ----------

const view = { open: false, level: "all", text: "", paused: false };
let drawn = "";

export const isOpen = () => view.open;

// Opens or closes the drawer; `render` draws it.
export function toggle(open) {
  view.open = open ?? !view.open;
  drawn = "";
  if (!view.open) want("drawer", []);
}

// Draws the drawer for the selection when something changed. `ctxOf`
// answers the current {graph, selected, pick}.
export function render(container, ctxOf) {
  container.hidden = !view.open;
  if (!view.open) return;
  if (!container.querySelector(".atlas-drawer-head")) {
    container.replaceChildren(drawerHead(container, ctxOf),
      el("div", { class: "atlas-drawer-notes" }),
      el("div", { class: "log atlas-loglines" }));
  }
  const scope = scopeOf(ctxOf());
  want("drawer", scope.journals);
  const key = `${scope.title}|${view.level}|${view.text}|${live.linesVersion()}|${journalVersion}|${scope.console ? JSON.stringify(live.sources()) : ""}`;
  if (key === drawn || (view.paused && drawn)) return;
  drawn = key;
  const body = container.querySelector(".atlas-loglines");
  const atBottom = body.scrollTop + body.clientHeight >= body.scrollHeight - 8;
  const lines = linesOf(scope, view);
  container.querySelector(".atlas-drawer-title").textContent = `Logs · ${scope.title}`;
  container.querySelector(".atlas-drawer-notes").replaceChildren(...[scope.console ? sourcesTable() : null, notesOf(scope)].flat().filter(Boolean));
  body.replaceChildren(...(lines.length ? lines.map(lineRow) : [el("span", { class: "dim" }, "No lines match.")]));
  if (atBottom) body.scrollTop = body.scrollHeight;
}

// The drawer's header: title, level, text filter, pause, close. Built once
// and kept, so typing in the filter keeps its focus.
function drawerHead(container, ctxOf) {
  const redraw = () => {
    drawn = "";
    render(container, ctxOf);
  };
  return el("div", { class: "atlas-drawer-head" },
    el("b", { class: "atlas-drawer-title" }),
    el("select", {
      "aria-label": "Lowest level",
      "data-logs": "level",
      onchange: (e) => { view.level = e.target.value; redraw(); },
    }, LEVELS.map((l) => el("option", { value: l, selected: l === view.level }, l === "all" ? "all levels" : `${l} and above`))),
    el("input", {
      type: "search",
      placeholder: "Filter text",
      "aria-label": "Filter log text",
      "data-logs": "text",
      value: view.text,
      oninput: (e) => { view.text = e.target.value; redraw(); },
    }),
    el("button", {
      class: "chipbtn",
      "data-logs": "pause",
      onclick: (e) => {
        view.paused = !view.paused;
        e.target.textContent = view.paused ? "Resume" : "Pause";
        redraw();
      },
    }, view.paused ? "Resume" : "Pause"),
    el("button", { class: "chipbtn", "data-logs": "close", onclick: () => { toggle(false); render(container, ctxOf); window.dispatchEvent(new Event("procurator-logs-toggled")); } }, "Close"));
}

// The server's kept lines, once, when the page opens.
export async function loadBacklog() {
  try {
    const response = await fetch("/api/logs");
    if (response.ok) live.backlog(await response.json());
  } catch {
    // The stream still brings live lines.
  }
}

// For scripted checks.
export const summary = () => ({
  open: view.open,
  journals: Object.fromEntries([...journals].map(([id, j]) => [id, { lines: j.entries.length, error: j.error }])),
});
