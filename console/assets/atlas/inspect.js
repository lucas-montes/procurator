// The three inspectors (card, link, group), with their commands (commands.js). Every value carries
// where it comes from: `declared`, `directory` or `observed`.

import { factsOf, ownerOf } from "./graph.js";
import { declaration } from "./overlays.js";
import { commands, teamLinks } from "./commands.js";

const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
};

const bytes = (n) => {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
  return `${value < 10 && unit > 0 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
};
const duration = (s) => (s < 60 ? `${s} s` : s < 3600 ? `${Math.floor(s / 60)} min` : s < 86400 ? `${(s / 3600).toFixed(1)} h` : `${(s / 86400).toFixed(1)} d`);
const rate = (r) => `${r >= 10 ? Math.round(r) : Math.round(r * 10) / 10} req/s`;

// One "key value tag" row.
const row = (key, value, source, warn) => el("div", { class: "ai-row" },
  el("span", { class: "ai-key" }, key),
  el("span", { class: `ai-value${warn ? " warn" : ""}` }, value),
  el("span", { class: `ai-tag src-${source.split(" ")[0]}` }, source));
const section = (title, ...rows) => el("section", { class: "ai-section" }, el("h3", {}, title), ...rows);

function tabs(names, current, onPick, body) {
  return [
    el("nav", { class: "ai-tabs" }, names.map((name) =>
      el("button", { class: name === current ? "active" : "", onclick: () => onPick(name) }, name))),
    body,
  ];
}

const ago = (ms) => (ms ? duration(Math.max(0, Math.round((Date.now() - ms) / 1000))) + " ago" : "never");
const millis = (v) => (v === null ? "—" : `${v < 10 ? v.toFixed(1) : Math.round(v)} ms`);
const perMinute = (v) => `${v >= 10 ? Math.round(v) : v.toFixed(1)}/min`;
const short = (id) => id.replace(/^[a-z]+:/, "");

// ctx: {atlas, graph, selected, tab, setTab(name), select(target), toggleCollapse(group), groupBy,
//   worker(id) -> its last state, logs(count) -> the selection's newest lines}
export function render(container, ctx) {
  const { selected, graph } = ctx;
  let content;
  if (!selected) content = empty(ctx);
  else if (selected.type === "card" && graph.byId.has(selected.id)) content = card(ctx, graph.byId.get(selected.id));
  else if (selected.type === "link") content = link(ctx, graph.edges.find((e) => e.id === selected.id));
  else if (selected.type === "group") content = group(ctx, selected.id);
  container.replaceChildren(...[content ?? empty(ctx)].flat(Infinity).filter((c) => c !== null && c !== undefined && c !== false));
}

function empty(ctx) {
  const { atlas } = ctx;
  return [
    el("h2", {}, "Cluster"),
    el("p", { class: "ai-hint" }, "Click a card, a link or a group to inspect it. Drag to move, wheel to zoom."),
    section("Live",
      atlas.live.length ? atlas.live.map((l) => row(`${l.project}/${l.environment}`, `generation ${l.generation} · ${l.revision}`, "declared")) : el("p", { class: "ai-hint" }, "Nothing published yet."),
      row("convergence", `${atlas.convergence} % of workers match what is published`, "observed", atlas.convergence < 100)),
    section("Drift",
      atlas.drift.length ? atlas.drift.map((d) => row(`${d.vm}`, `${d.kind} on ${d.worker}`, "observed", true)) : el("p", { class: "ai-hint" }, "No drift.")),
  ];
}

const CARD_TABS = ["Overview", "Links", "Logs", "Hardware", "Owner"];

function card(ctx, node) {
  const tab = CARD_TABS.includes(ctx.tab) ? ctx.tab : "Overview";
  const body = { Overview: overview, Links: links, Logs: (c) => c.logs(40), Hardware: hardware, Owner: owner }[tab](ctx, node);
  return [
    el("p", { class: "ai-eyebrow" }, node.kind),
    el("h2", {}, node.name),
    el("p", { class: "ai-sub" }, node.sub),
    tabs(CARD_TABS, tab, ctx.setTab, el("div", {}, body)),
    vmPicker(node, ctx.refresh),
    commands(cardTarget(node), ctx.refresh),
  ];
}

function overview(ctx, node) {
  const vms = node.units.filter((u) => u.kind === "vm");
  const first = node.units[0];
  const out = [section("State",
    row("health", node.status, "observed", node.status !== "healthy"),
    vms.length ? row("replicas", `${vms.filter((u) => u.health === "healthy" || u.health === "degraded").length} up of ${vms.length}`, "observed") : null,
    !vms.length ? row("state", first.state, "observed") : null,
    node.load ? row("memory", bytes(node.load.memory), "observed") : null,
    node.load ? row("CPU time", `${Math.round(node.load.cpuMs / 1000)} s`, "observed") : null,
    node.load ? row("network", `${bytes(node.load.rx)} in · ${bytes(node.load.tx)} out`, "observed") : null,
    vms.length === 1 && vms[0].state === "running" && vms[0].load ? row("uptime", duration(vms[0].load.uptime_s), "observed") : null,
    costRow(node.units))];
  out.push(heartbeat(ctx, node));
  if (vms.length) {
    const declared = vms[0].facts.filter((f) => f.source === "declared");
    out.push(section(vms.length === 1 ? "Declared" : `Declared (first of ${vms.length})`,
      declared.map((f) => row(f.key.replace("_", " "), f.value, "declared · VM"))));
    const services = [];
    for (const vm of vms.slice(0, 20)) {
      for (const service of vm.services) {
        services.push(el("div", { class: "ai-service" },
          el("b", {}, service.name), vms.length > 1 ? el("span", { class: "ai-sub" }, ` on ${vm.name}`) : null,
          row("package", service.package.replace(/^\/nix\/store\/[a-z0-9]{32}-/, ""), "declared · service"),
          row("ports", service.ports.map((p) => `${p.name} :${p.number}`).join(", ") || "none", "declared · service"),
          row("reload", service.reload, "declared · service"),
          service.health_endpoint ? row("health check", service.health_endpoint, "declared · service") : null,
          row("health", service.health_state || "not checked", "observed", service.health_state === "failing"),
          (service.facts ?? []).map((f) => row(f.name, f.value, `declared · ${f.source}`, f.name === "auth" && ["none", "password", "public"].includes(f.value))),
          service.tags?.length ? row("tags", service.tags.join(", "), "declared") : null));
      }
    }
    if (vms.length > 20) services.push(el("p", { class: "ai-hint" }, `${vms.length - 20} more VMs; switch to VM level to see each.`));
    out.push(section("Services and ports", services));
  } else if (first.facts.length) {
    out.push(section("Facts", first.facts.map((f) => row(f.key.replace("_", " "), f.value, f.source))));
  }
  return out;
}

// A machine's worker as its last state line saw it (the log model).
function heartbeat(ctx, node) {
  const machine = node.units.find((u) => u.kind === "machine");
  if (!machine) return null;
  const worker = ctx.worker(machine.id.slice("machine:".length));
  if (!worker || worker.age_s === null) {
    return section("Heartbeat", el("p", { class: "ai-hint" }, "No state line from this worker yet: the console reads no log of it, or it has not written one."));
  }
  const host = worker.host ?? {};
  return section("Heartbeat",
    row("last state", `${Math.round(worker.age_s)} s ago`, "observed", !worker.healthy),
    row("status", worker.healthy ? "live" : "stale: no state line within the console's stale_after", "observed", !worker.healthy),
    host.mem_total ? row("host memory", `${bytes(host.mem_total - host.mem_available)} used of ${bytes(host.mem_total)}`, "observed") : null,
    host.cpus ? row("load", `${host.load1.toFixed(2)} on ${host.cpus} CPUs`, "observed") : null,
    row("VMs", `${worker.vms.length} (${worker.vms.filter((v) => v.state === "running").length} running)`, "observed"));
}

// A platform link's calls, per method (the log model's message lines).
function calls(edge) {
  const list = edge.calls ?? [];
  if (!list.length) {
    return section("Calls", el("p", { class: "ai-hint" }, "No call seen since this page opened. A connected worker heartbeats every few seconds: quiet means it is not connected, or the console reads neither end's log."));
  }
  return section(`Calls (${list.length} method${list.length === 1 ? "" : "s"})`,
    list.map((c) => el("div", { class: "ai-service", "data-method": c.method },
      el("b", {}, c.method), el("span", { class: "ai-sub" }, ` ${short(c.from)} → ${short(c.to)} · ${c.kind}`),
      row("calls", `${c.count} · ${perMinute(c.perMinute)}`, "observed"),
      row("last", ago(c.lastAt), "observed"),
      c.p50 !== null ? row("latency", `p50 ${millis(c.p50)} · p95 ${millis(c.p95)}`, "observed") : null,
      row("failed", c.failures
        ? `${c.failures} · last ${c.lastFailure.outcome}${c.lastFailure.reason ? `: ${c.lastFailure.reason}` : ""}, ${ago(c.lastFailure.at)}`
        : "none", "observed", c.failures > 0))),
    el("p", { class: "ai-hint" }, "Counted in this browser since the page opened; the rate is over the last 5 minutes."));
}

function links(ctx, node) {
  const { graph } = ctx;
  const traffic = (edge) => (edge.layer === "control" ? ` · ${perMinute(edge.callsPerMin ?? 0)}` : edge.observed ? ` · ${rate(edge.rps)}` : " · no data yet");
  const item = (edge, other, direction) => el("button", { class: "ai-link", onclick: () => ctx.select({ type: "link", id: edge.id }) },
    `${direction === "in" ? "← " : "→ "}${graph.byId.get(other).name}`,
    el("span", { class: "ai-sub" }, ` ${[...edge.protocols].join("/")}${edge.ports.size ? ` ${[...edge.ports].join(",")}` : ""}${traffic(edge)}`));
  const incoming = graph.edges.filter((e) => e.b === node.id);
  const outgoing = graph.edges.filter((e) => e.a === node.id);
  return [
    section(`Callers (${incoming.length})`, incoming.length ? incoming.map((e) => item(e, e.a, "in")) : el("p", { class: "ai-hint" }, "None")),
    section(`Callees (${outgoing.length})`, outgoing.length ? outgoing.map((e) => item(e, e.b, "out")) : el("p", { class: "ai-hint" }, "None")),
  ];
}

function hardware(ctx, node) {
  const first = node.units[0];
  if (first.kind === "machine" || first.kind === "device") {
    return section(first.kind === "machine" ? "Host" : "Device",
      first.facts.map((f) => row(f.key.replace("_", " "), f.value, f.source)));
  }
  const vms = node.units.filter((u) => u.kind === "vm");
  if (!vms.length) return el("p", { class: "ai-hint" }, "No hardware facts for this card.");
  const network = ["ip", "mac", "tap", "bridge"];
  return vms.slice(0, 10).map((vm) => section(vm.name,
    network.map((key) => {
      const f = vm.facts.find((x) => x.key === key);
      return f ? row(key, f.value, f.source) : row(key, "unknown", "observed");
    }),
    row("host", vm.machine ?? "unplaced", "declared · VM")));
}

function owner(ctx, node) {
  const { atlas } = ctx;
  const units = node.units.filter((u) => u.project);
  if (!units.length) return el("p", { class: "ai-hint" }, "Platform part: owned by the platform team.");
  // One section per owning team: the owner fact, else the project's team.
  const owners = [...new Set(units.map((u) => ownerOf(atlas, u)))];
  return owners.map((owner) => {
    const declared = units.filter((u) => ownerOf(atlas, u) === owner).flatMap(factsOf).find((f) => f.name === "owner");
    const source = declared ? row("owner", declared.value, `declared · ${declared.source}`)
      : row("owner", "none declared: the project's team", "directory");
    const team = atlas.directory.teams.find((t) => t.name === owner);
    const open = units.filter((u) => ownerOf(atlas, u) === owner).flatMap((u) => u.facts.filter((f) => f.key === "incident"));
    const incidents = open.length ? open.map((f) => row("open incident", f.value, "observed", true)) : row("open incident", "none", "observed");
    if (!team) return section(owner, source, row("team", "none in the directory", "directory", true), incidents);
    const name = (id) => atlas.directory.users.find((u) => u.id === id)?.name ?? id;
    return section(owner,
      source,
      row("team", team.name, "directory"),
      row("on call now", team.on_call_now.map(name).join(", ") || "nobody", "directory", !team.on_call_now.length),
      row("members", team.everyone.map(name).join(", "), "directory"),
      team.runbooks.map(([title, url]) => el("div", { class: "ai-row" }, el("span", { class: "ai-key" }, "runbook"),
        el("a", { href: url, target: "_blank", rel: "noreferrer" }, title), el("span", { class: "ai-tag src-directory" }, "directory"))),
      incidents);
  });
}

function link(ctx, edge) {
  if (!edge) return empty(ctx);
  const { graph } = ctx;
  const a = graph.byId.get(edge.a);
  const b = graph.byId.get(edge.b);
  const flows = edge.links.slice(0, 30).map((l) => el("div", { class: "ai-route" },
    el("b", {}, `${l.from.replace(/^[a-z]+:/, "")} → ${l.to.replace(/^[a-z]+:/, "")}`),
    l.host ? el("span", { class: "ai-sub" }, ` host ${l.host}`) : null,
    el("ol", {}, l.hops.map((h) => el("li", {}, `${h.kind} · ${h.name}${h.machine ? ` @ ${h.machine}` : ""}`))),
    l.kind === "route" && l.hops.length < 3 ? el("p", { class: "ai-hint" }, "Hops past the ingress appear once the VM's network identity is reported.") : null));
  if (edge.layer === "control") {
    return [
      el("p", { class: "ai-eyebrow" }, "link · platform control"),
      el("h2", {}, `${a.name} → ${b.name}`),
      row("protocol", `${[...edge.protocols].join(", ")} :${[...edge.ports].join(", ") || "—"}`, "declared"),
      calls(edge),
      section("Connection", flows),
      section("Logs", ctx.logs(8)),
    ];
  }
  return [
    el("p", { class: "ai-eyebrow" }, `link · ${edge.layer}${edge.undeclared ? " · undeclared" : ""}`),
    el("h2", {}, `${a.name} → ${b.name}`),
    section("Flow",
      row("protocol", [...edge.protocols].join(", "), "declared"),
      row("port", [...edge.ports].join(", ") || "—", "declared"),
      edge.observed ? row("requests", `${rate(edge.rps)} · ${edge.requests} total`, "observed") : row("requests", "no data yet", "observed"),
      edge.observed ? row("errors", `${edge.errors4} 4xx · ${edge.errors5} 5xx (${edge.errorRate.toFixed(1)} %)`, "observed", edge.errors5 > 0) : null,
      edge.flows.length ? row("bytes", `${edge.bytesOut} out · ${edge.bytesIn} in`, "observed") : null,
      edge.flows.length ? row("connections", `${edge.connections} open · ${edge.opened} seen`, "observed") : null,
      ...edge.flows.map((f) => row(f.destination, f.verdict, "observed", f.verdict === "undeclared"))),
    section("Latency",
      edge.observed ? row("average", `${Math.round(edge.latencyAvg)} ms`, "observed") : row("average", "no data yet", "observed"),
      edge.observed ? row("max", `${edge.latencyMax} ms`, "observed") : null,
      edge.p50 ? row("p50 / p95 / p99", `${edge.p50} · ${edge.p95} · ${edge.p99}`, "observed") : null,
      edge.p50 ? el("p", { class: "ai-hint" }, "Percentiles are bucket bounds, counted since each VM started.") : null),
    section("Security",
      row("auth", edge.auth?.size ? [...edge.auth].join(", ") : "not declared", "declared",
        [...(edge.auth ?? [])].some((a) => ["none", "password", "public"].includes(a))),
      row("data at the target", edge.data?.size ? [...edge.data].join(", ") : "none declared", "declared")),
    section(`Route (${edge.links.length} flow${edge.links.length === 1 ? "" : "s"})`, flows,
      edge.links.length > 30 ? el("p", { class: "ai-hint" }, `${edge.links.length - 30} more flows.`) : null),
    edge.undeclared ? addDeclaration(ctx, edge) : null,
    section("Logs", ctx.logs(8)),
    commands(linkTarget(ctx, edge), ctx.refresh),
  ];
}

function group(ctx, name) {
  const { graph, atlas, groupBy } = ctx;
  const members = graph.nodes.filter((n) => n.group === name);
  const inside = new Set(members.map((n) => n.id));
  const inbound = graph.edges.filter((e) => !inside.has(e.a) && inside.has(e.b));
  const outbound = graph.edges.filter((e) => inside.has(e.a) && !inside.has(e.b));
  const internal = graph.edges.filter((e) => inside.has(e.a) && inside.has(e.b));
  const sum = (list) => rate(list.reduce((acc, e) => acc + e.rps, 0));
  const worstLatency = Math.max(0, ...inbound.concat(outbound, internal).map((e) => e.latencyMax));
  const health = {};
  for (const n of members) health[n.status] = (health[n.status] ?? 0) + 1;
  const teams = [...new Set(members.map((n) => n.team).filter((t) => t !== "—"))];
  const details = atlas.groups.find((g) => (groupBy === "Machine" && g.kind === "machine" && g.name === name)
    || (groupBy === "Project" && g.kind === "project" && g.name === name));
  const list = (edges, pick) => edges.length ? edges.slice(0, 40).map((e) => el("button", { class: "ai-link", onclick: () => ctx.select({ type: "link", id: e.id }) },
    `${graph.byId.get(e.a).name} → ${graph.byId.get(e.b).name}`)) : el("p", { class: "ai-hint" }, pick);
  return [
    el("p", { class: "ai-eyebrow" }, `group · ${groupBy.toLowerCase()}`),
    el("h2", {}, name),
    section("Summary",
      row("members", `${members.length} cards · ${members.reduce((a, n) => a + n.units.length, 0)} components`, "declared"),
      row("health", Object.entries(health).map(([k, v]) => `${v} ${k}`).join(", "), "observed", Boolean(health.failed || health.missing)),
      row("teams", teams.join(", ") || "—", "directory"),
      costRow(members.flatMap((n) => n.units.filter((u) => u.kind === "vm"))),
      row("data held", [...new Set(members.flatMap((n) => n.units.flatMap((u) => (u.services ?? [])
        .flatMap((s) => (s.facts ?? []).filter((f) => f.name === "data").flatMap((f) => f.value.split(", "))))))].join(", ") || "none declared", "declared")),
    section("Traffic across the boundary",
      row("in", `${inbound.length} links · ${sum(inbound)}`, "observed"),
      row("out", `${outbound.length} links · ${sum(outbound)}`, "observed"),
      row("inside", `${internal.length} links · ${sum(internal)}`, "observed"),
      row("worst latency", worstLatency ? `${worstLatency} ms max` : "no data yet", "observed"),
      row("worst p95", worstP95(inbound.concat(outbound, internal)), "observed")),
    details ? section(details.kind === "machine" ? "Machine host" : "Project", details.facts.map((f) => row(f.key.replace("_", " "), f.value, f.source))) : null,
    section(`Members (${members.length})`, members.slice(0, 60).map((n) => el("button", { class: "ai-link", onclick: () => ctx.select({ type: "card", id: n.id }) }, n.name))),
    section(`Inbound (${inbound.length})`, list(inbound, "None")),
    section(`Outbound (${outbound.length})`, list(outbound, "None")),
    section("Logs", ctx.logs(8)),
    groupBy === "Owner" ? teamLinks(atlas, name) : null,
    el("div", { class: "ai-actions" }, el("button", { class: "chipbtn", onclick: () => ctx.toggleCollapse(name) }, "Collapse")),
    groupTarget(ctx, name) ? commands(groupTarget(ctx, name), ctx.refresh) : null,
  ];
}

// What a card, link or group's commands act on.
const vmUnits = (node) => node.units.filter((u) => u.kind === "vm");
const picked = new Map(); // card id -> the VM picked among its VMs

// The VM a card acts on (and whose journal its logs read): the one picked
// among its VMs, else its first.
export function pickVm(node) {
  const vms = vmUnits(node);
  return vms.find((u) => u.id === picked.get(node.id)) ?? vms[0] ?? null;
}

function cardTarget(node) {
  const machine = node.units.find((u) => u.kind === "machine");
  if (machine) return { kind: "machine", id: machine.id, label: machine.name };
  const vm = pickVm(node);
  return vm ? { kind: "vm", id: vm.id, label: vm.name } : null;
}

// A card holding several VMs acts on one at a time.
function vmPicker(node, refresh) {
  const vms = vmUnits(node);
  if (vms.length < 2) return null;
  return el("label", { class: "ai-pick" }, "Act on ",
    el("select", { "data-pick": node.id, onchange: (e) => { picked.set(node.id, e.target.value); refresh(); } },
      vms.map((u) => el("option", { value: u.id, selected: u.id === cardTarget(node).id }, u.name))));
}

// A link acts on the tap of its VM end (the callee's first), against the other end.
function linkTarget(ctx, edge) {
  const a = ctx.graph.byId.get(edge.a);
  const b = ctx.graph.byId.get(edge.b);
  const vm = vmUnits(b)[0] ?? vmUnits(a)[0];
  if (!vm) return null;
  const other = vmUnits(b)[0] === vm ? a : b;
  return { kind: "link", id: vm.id, label: vm.name, peer: other.units[0]?.id };
}

function groupTarget(ctx, name) {
  const { atlas, groupBy } = ctx;
  if (groupBy === "Machine" && atlas.nodes.some((n) => n.kind === "machine" && n.name === name)) {
    return { kind: "machine", id: `machine:${name}`, label: name };
  }
  if (groupBy === "Project") {
    const scope = atlas.history.find((h) => `${h.project}/${h.environment}` === name);
    if (!scope) return null;
    const generations = scope.generations.filter((g) => !g.current).map((g) => g.number).reverse();
    return { kind: "scope", id: `scope:${name}`, label: name, generations };
  }
  return null;
}

// What the units cost a month: one unit's split, else the sum of the
// priced ones ("—" when none is), per currency.
function costRow(units) {
  if (units.length === 1) {
    const f = units[0].facts.find((x) => x.key === "cost");
    return f ? row("cost", f.value, "computed") : null;
  }
  const totals = new Map();
  let priced = 0;
  for (const unit of units) {
    const f = unit.facts.find((x) => x.key === "cost_monthly");
    if (!f) continue;
    const [amount, currency] = f.value.split(" ");
    totals.set(currency, (totals.get(currency) ?? 0) + Number(amount));
    priced += 1;
  }
  if (!priced) return row("cost", "—", "computed");
  const sum = [...totals].map(([currency, amount]) => `${amount.toFixed(2)} ${currency}`).join(" + ");
  return row("cost", `${sum}/month (${priced} of ${units.length} priced)`, "computed");
}

// The slowest p95 among `edges`, as its bucket bound.
function worstP95(edges) {
  const worst = Math.max(-1, ...edges.map((e) => e.p95ms ?? -1));
  return worst < 0 ? "no data yet" : worst > 10000 ? "> 10000 ms" : `≤ ${worst} ms`;
}

// "Add to declarations": the Nix that makes an undeclared link declared.
function addDeclaration(ctx, edge) {
  const nix = declaration(ctx.graph, ctx.atlas, edge);
  return section("Add to declarations",
    nix ? [el("p", { class: "ai-hint" }, "Add to the caller's service in its deployment file, then publish:"), el("pre", { class: "ai-nix" }, nix)]
      : el("p", { class: "ai-hint" }, "Neither end is a Procurator service; nothing to declare."));
}
