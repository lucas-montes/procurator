// Overlays (spec "Overlays (stackable)"): each draws on its own channel, so
// any number combine. `overlay()` turns the graph and the active overlays
// into what the canvas asks per card, link and group, plus the lists the
// left panel shows and, per overlay, the data it lacks.

import { factsOf } from "./graph.js";

export const OVERLAYS = [
  { id: "traffic", name: "Traffic" },
  { id: "health", name: "Health" },
  { id: "latency", name: "Latency" },
  { id: "errors", name: "Errors" },
  { id: "data", name: "Data flow" },
  { id: "cost", name: "Cost" },
  { id: "change", name: "Change" },
  { id: "owners", name: "Owners" },
  { id: "auth", name: "Auth" },
  { id: "incident", name: "Incident" },
  { id: "load", name: "Load" },
  { id: "attack", name: "Attack paths" },
];

export const LABEL_FIELDS = [
  { id: "rps", name: "req/s" },
  { id: "bitrate", name: "bit-rate" },
  { id: "p95", name: "p95" },
  { id: "errors", name: "error rate" },
  { id: "auth", name: "auth" },
  { id: "interfaces", name: "interfaces" },
  { id: "route", name: "route" },
];

export const CHANGE_AGAINST = ["Previous", "Oldest kept", "Pending plan"];

// Halo colours per data class: PII pink, payments purple, others blue.
const CLASS_COLOURS = { pii: "#d6457f", payments: "#7c4dcc" };
const WEAK_AUTH = new Set(["none", "password", "public"]);

const unitFacts = (node, key) => node.units.flatMap((u) => u.facts.filter((f) => f.key === key).map((f) => f.value));
const serviceValues = (node, name) => [...new Set(node.units.flatMap(factsOf)
  .filter((f) => f.name === name).flatMap((f) => f.value.split(", ")))];

// A card's monthly cost per currency, from its units' `cost_monthly`.
export function costOf(node) {
  const totals = new Map();
  for (const value of unitFacts(node, "cost_monthly")) {
    const [amount, currency] = value.split(" ");
    totals.set(currency, (totals.get(currency) ?? 0) + Number(amount));
  }
  return totals;
}

const money = (totals) => [...totals].map(([currency, amount]) => `${amount.toFixed(2)} ${currency}`).join(" + ");

// The weakest auth a card's services declare; null when none declares one.
export function authOf(node) {
  const declared = serviceValues(node, "auth");
  if (!declared.length) return null;
  return declared.find((a) => WEAK_AUTH.has(a)) ?? declared[0];
}

export const classesOf = (node) => serviceValues(node, "data");

const reach = (graph, starts, forward) => {
  const next = new Map(graph.nodes.map((n) => [n.id, []]));
  for (const edge of graph.edges) {
    if (forward) next.get(edge.a)?.push(edge.b);
    else next.get(edge.b)?.push(edge.a);
  }
  const seen = new Set(starts);
  const queue = [...starts];
  while (queue.length) {
    for (const other of next.get(queue.pop()) ?? []) {
      if (!seen.has(other)) {
        seen.add(other);
        queue.push(other);
      }
    }
  }
  return seen;
};

// What changed per VM key against the chosen generation (or the pending
// plan), and the VMs that are gone.
export function changes(atlas, against) {
  const kinds = new Map();
  const removed = [];
  const mark = (key, kind) => {
    const before = kinds.get(key);
    if (!before || kind === "removed" || (kind === "added" && before === "changed")) kinds.set(key, kind);
  };
  let compared = 0;
  for (const scope of atlas.history ?? []) {
    let lines = [];
    if (against === "Pending plan") {
      if (!scope.plan || scope.plan === "nothing to do" || scope.plan.startsWith("no plan")) continue;
      compared += 1;
      for (const line of scope.plan.split("\n")) {
        const step = line.match(/^\S+: (\S+)(?: vm)? (\S+)/);
        if (!step) continue;
        const key = step[2].split("/")[0];
        const vmStep = / vm /.test(line);
        mark(key, vmStep && step[1] === "create" ? "added" : vmStep && step[1] === "delete" ? "removed" : "changed");
        if (vmStep && step[1] === "delete") removed.push(key);
      }
      continue;
    }
    const current = scope.generations.find((g) => g.current)?.number;
    const others = scope.generations.map((g) => g.number).filter((n) => n !== current);
    if (!others.length) continue;
    const from = against === "Oldest kept" ? Math.min(...others) : Math.max(...others.filter((n) => n < current), Math.min(...others));
    const diff = (scope.diffs ?? []).find((d) => d.from === from);
    if (!diff) continue;
    compared += 1;
    lines = diff.changes.split("\n").filter(Boolean);
    for (const line of lines) {
      const at = line.indexOf(": ");
      if (at < 0) continue;
      const target = line.slice(0, at);
      const what = line.slice(at + 2);
      const key = target.split(/[ /]/)[0];
      const vmItself = !/[ /]/.test(target);
      if (!key.includes(".")) continue; // the scope's revision
      if (vmItself && what.startsWith("added")) mark(key, "added");
      else if (vmItself && what.startsWith("removed")) {
        mark(key, "removed");
        removed.push(key);
      } else mark(key, "changed");
    }
  }
  return { kinds, removed, compared };
}

// A card's change: added, changed or removed when any of its VMs is.
export function changeOf(node, kinds) {
  const found = node.units.map((u) => kinds.get(u.id.replace(/^vm:/, ""))).filter(Boolean);
  return found.includes("added") ? "added" : found.includes("removed") ? "removed" : found.length ? "changed" : null;
}

const latencyColour = (colors, ms) => (ms < 50 ? colors.ok : ms < 250 ? colors.pend : colors.bad);

export function overlay({ graph, atlas, settings, colors, cpu }) {
  const on = (id) => Boolean(settings.overlays?.[id]);
  const missing = [];
  const lists = {};

  // Traffic: width from req/s (bytes for the physical layer), moving dots.
  const traffic = on("traffic");
  const anyTraffic = graph.edges.some((e) => e.rps > 0 || e.bitrate > 0);
  if (traffic && !anyTraffic) missing.push(["Traffic", "no traffic measured yet"]);

  // Latency: link colour by p95.
  const latency = on("latency");
  if (latency) {
    const slow = graph.edges.filter((e) => e.p95ms !== null).sort((x, y) => y.p95ms - x.p95ms);
    if (!slow.length) missing.push(["Latency", "no request spans yet"]);
    lists.slowest = slow.slice(0, 8);
  }

  // Errors: red link on a dark base, `5xx n%` on the callee.
  const errors = on("errors");
  const inboundErrors = new Map();
  if (errors) {
    if (!graph.edges.some((e) => e.requests > 0)) missing.push(["Errors", "no requests measured yet"]);
    for (const edge of graph.edges) {
      if (!edge.requests) continue;
      const seen = inboundErrors.get(edge.b) ?? { requests: 0, errors: 0 };
      seen.requests += edge.requests;
      seen.errors += edge.errors5;
      inboundErrors.set(edge.b, seen);
    }
  }

  // Data flow: who holds classified data and who can reach it.
  const data = on("data");
  const holders = new Map();
  const reaches = new Map();
  if (data || on("attack")) {
    const wanted = settings.dataClasses ?? [];
    for (const node of graph.nodes) {
      const classes = classesOf(node).filter((c) => !wanted.length || wanted.includes(c));
      if (classes.length) holders.set(node.id, classes);
    }
    for (const [id, classes] of holders) {
      for (const other of reach(graph, [id], false)) {
        if (other === id) continue;
        const set = reaches.get(other) ?? new Set();
        classes.forEach((c) => set.add(c));
        reaches.set(other, set);
      }
    }
    lists.classes = [...new Set(graph.nodes.flatMap(classesOf))].sort();
    if (data && !lists.classes.length) missing.push(["Data flow", "no data classes declared (facts `data`)"]);
  }

  // Cost: card and group totals, per team.
  const cost = on("cost");
  const costs = new Map(graph.nodes.map((n) => [n.id, costOf(n)]));
  if (cost) {
    if (![...costs.values()].some((t) => t.size)) missing.push(["Cost", "no prices in the control plane's [cost]"]);
    const perTeam = new Map();
    for (const node of graph.nodes) {
      if (!node.vms) continue;
      const totals = perTeam.get(node.team) ?? new Map();
      for (const [currency, amount] of costs.get(node.id)) totals.set(currency, (totals.get(currency) ?? 0) + amount);
      perTeam.set(node.team, totals);
    }
    lists.perTeam = [...perTeam].filter(([, totals]) => totals.size).map(([team, totals]) => [team, money(totals)]);
  }

  // Change: against a kept generation or the pending plan.
  const change = on("change");
  const changed = change ? changes(atlas, settings.changeAgainst ?? "Previous") : { kinds: new Map(), removed: [], compared: 0 };
  if (change) {
    if (!changed.compared) missing.push(["Change", settings.changeAgainst === "Pending plan" ? "nothing pending" : "no other generation kept"]);
    lists.removed = changed.removed;
  }

  // Owners: team per card, on-call per group.
  const owners = on("owners");
  const teams = atlas.directory?.teams ?? [];
  if (owners && !teams.length) missing.push(["Owners", "no directory"]);
  const userName = (id) => atlas.directory?.users.find((u) => u.id === id)?.name ?? id;

  // Auth: per card and on link labels.
  const auth = on("auth");
  if (auth && !graph.nodes.some((n) => authOf(n))) missing.push(["Auth", "no auth facts declared"]);

  // Incident: glow on cards with an open incident, outline on what depends
  // on them (their callers, transitively).
  const incident = on("incident");
  const burning = new Set(graph.nodes.filter((n) => unitFacts(n, "incident").length).map((n) => n.id));
  const blast = incident ? reach(graph, [...burning], false) : new Set();
  if (incident && !burning.size) missing.push(["Incident", "no open incidents"]);

  // Load: CPU share since the last refresh.
  const load = on("load");
  const cpuOf = (node) => {
    const shares = node.units.map((u) => cpu.get(u.id)).filter((v) => v !== undefined);
    return shares.length ? shares.reduce((a, b) => a + b, 0) / shares.length : null;
  };
  if (load && !graph.nodes.some((n) => cpuOf(n) !== null)) missing.push(["Load", "no CPU samples yet (two refreshes needed)"]);

  // Attack paths: from the Internet to classified data.
  const attack = on("attack");
  const onPath = new Set();
  const targets = new Set();
  const exposed = new Map();
  if (attack) {
    const internet = graph.nodes.filter((n) => n.units.some((u) => u.id === "external:internet")).map((n) => n.id);
    const fromInternet = reach(graph, internet, true);
    const toData = reach(graph, [...holders.keys()], false);
    for (const edge of graph.edges) {
      if (fromInternet.has(edge.a) && toData.has(edge.b)) onPath.add(edge.id);
      if (internet.includes(edge.a)) exposed.set(edge.b, [...edge.ports]);
    }
    for (const id of holders.keys()) if (fromInternet.has(id)) targets.add(id);
    if (!internet.length) missing.push(["Attack paths", "no Internet links"]);
    else if (!holders.size) missing.push(["Attack paths", "no classified data declared"]);
  }

  const groupMembers = new Map();
  for (const node of graph.nodes) {
    if (!node.group) continue;
    if (!groupMembers.has(node.group)) groupMembers.set(node.group, []);
    groupMembers.get(node.group).push(node);
  }

  return {
    missing,
    lists,
    animated: traffic && anyTraffic,
    // A link's drawing: width, colour, an optional dark base and halo.
    edge(edge) {
      const style = { width: 1.5, color: null, base: null, halo: null, dots: false };
      if (traffic) {
        style.width = 1.5 + Math.min(5, Math.log10(1 + edge.rps + edge.bitrate / 1e5) * 2);
        style.dots = edge.rps > 0 || edge.bitrate > 0;
      }
      if (latency && edge.p95ms !== null) style.color = latencyColour(colors, edge.p95ms);
      if (errors && edge.errors5) {
        style.color = colors.bad;
        style.base = "#000000";
      }
      const classes = [...edge.data].filter((c) => !(settings.dataClasses ?? []).length || settings.dataClasses.includes(c));
      if (data && classes.length) style.halo = { color: CLASS_COLOURS[classes[0]] ?? colors.cached, dash: null };
      if (attack && onPath.has(edge.id)) {
        const weak = [...edge.auth].some((a) => WEAK_AUTH.has(a));
        style.halo = weak ? { color: colors.bad, dash: null } : { color: colors.cached, dash: [8, 6] };
      }
      return style;
    },
    // Tags on a card, each `{ text, color }`.
    tags(node) {
      const out = [];
      if (errors && inboundErrors.has(node.id)) {
        const { requests, errors: failed } = inboundErrors.get(node.id);
        if (failed) out.push({ text: `5xx ${((failed / requests) * 100).toFixed(1)}%`, color: colors.bad });
      }
      if (data) {
        for (const c of holders.get(node.id) ?? []) out.push({ text: `◆ ${c}`, color: CLASS_COLOURS[c] ?? colors.cached });
        const reached = [...(reaches.get(node.id) ?? [])].filter((c) => !(holders.get(node.id) ?? []).includes(c));
        if (reached.length) out.push({ text: `reaches ${reached.join(", ")}`, color: colors.muted });
      }
      if (cost && costs.get(node.id).size) out.push({ text: `${money(costs.get(node.id))}/mo`, color: colors.ink });
      if (change) {
        const kind = changeOf(node, changed.kinds);
        if (kind) out.push({ text: kind, color: kind === "added" ? colors.ok : kind === "removed" ? colors.bad : colors.pend });
      }
      if (owners && node.team !== "—") out.push({ text: node.team, color: colors.muted });
      if (auth) {
        const a = authOf(node);
        if (a) out.push({ text: `auth ${a}`, color: WEAK_AUTH.has(a) ? colors.bad : colors.ok });
      }
      if (load) {
        const share = cpuOf(node);
        if (share !== null) out.push({ text: `cpu ${Math.round(share)}%`, color: share > 80 ? colors.bad : share > 50 ? colors.pend : colors.muted });
      }
      if (attack) {
        if (targets.has(node.id)) out.push({ text: "◎ target", color: colors.bad });
        if (exposed.has(node.id)) out.push({ text: `exposed ${exposed.get(node.id).map((p) => `:${p}`).join(" ") || ""}`.trim(), color: colors.pend });
      }
      return out;
    },
    dot: () => on("health"),
    border: (node) => (on("health") && ["degraded", "missing", "failed"].includes(node.status) ? colors.pend : null),
    glow: (node) => (incident && burning.has(node.id) ? colors.pend : null),
    outline: (node) => (incident && blast.has(node.id) && !burning.has(node.id) ? colors.pend : null),
    // Text after a group header's count.
    groupTag(name) {
      const members = groupMembers.get(name) ?? [];
      const parts = [];
      if (cost) {
        const totals = new Map();
        for (const node of members) for (const [currency, amount] of costs.get(node.id)) totals.set(currency, (totals.get(currency) ?? 0) + amount);
        if (totals.size) parts.push(`${money(totals)}/mo`);
      }
      if (owners) {
        const names = [...new Set(members.map((n) => n.team))];
        const onCall = teams.filter((t) => names.includes(t.name)).flatMap((t) => t.on_call_now.map(userName));
        if (onCall.length) parts.push(`on call ${[...new Set(onCall)].join(", ")}`);
      }
      return parts.join(" · ");
    },
    // Extra label text from overlays (auth on link labels).
    labelExtra: (edge) => (auth && edge.auth.size ? [`auth ${[...edge.auth].join("/")}`] : []),
    // Labels that show whatever the zoom: slow or failing links.
    loud: (edge) => (latency && edge.p95ms !== null && edge.p95ms >= 250) || (errors && edge.errors5 > 0),
  };
}

// The Nix to add to the caller's service so an undeclared link becomes
// declared (`calls`, nix/lib/service.nix).
export function declaration(graph, atlas, edge) {
  const caller = graph.byId.get(edge.a);
  const callee = graph.byId.get(edge.b);
  const target = callee.units.find((u) => u.kind === "vm");
  const unit = caller.units.find((u) => u.kind === "vm");
  if (!target || !unit) return null;
  const ports = edge.flows.map((f) => Number(f.destination.split(":").pop()));
  const lines = [];
  for (const service of target.services) {
    const port = service.ports.find((p) => ports.includes(p.number)) ?? service.ports[0];
    if (!port) continue;
    lines.push(`{ service = "${service.name}.${target.environment}.${target.project}"; port = "${port.name}"; }`);
  }
  if (!lines.length) return null;
  const caller0 = unit.services[0]?.name ?? "<service>";
  return `# ${unit.project}/${unit.environment}, VM ${unit.name}, service ${caller0}:\ncalls = [\n  ${lines.join("\n  ")}\n];`;
}
