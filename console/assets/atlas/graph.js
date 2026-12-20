// Aggregation: the server's cards (`/api/atlas` nodes) become map nodes for
// the chosen detail level and grouping, and its links become map edges, one
// per node pair and layer, each keeping the links it stands for.

export const LEVELS = ["Projects", "Apps", "VMs", "Services"];
export const GROUP_BY = ["None", "Project", "Machine", "Network", "Owner", "Zone"];
export const HEALTH_ORDER = ["healthy", "unknown", "degraded", "missing", "failed"];

// Connection layers, as the spec names them. `kinds` are the server's link
// kinds drawn in that layer; a layer with no kinds has no data yet. `group`:
// the heading the toggles sit under (the orchestrator's own traffic apart
// from the apps').
export const LAYERS = [
  { id: "app", name: "App calls", group: "Apps", kinds: ["route", "ingress", "call", "flow"] },
  { id: "data", name: "Database access", group: "Apps", kinds: ["data"] },
  { id: "async", name: "Queues", group: "Apps", kinds: ["async"] },
  { id: "external", name: "External APIs", group: "Apps", kinds: ["external"] },
  { id: "phys", name: "Physical network", group: "Other", kinds: ["hosts", "wire"] },
  { id: "control", name: "Platform control", group: "Platform", kinds: ["control"] },
  { id: "telemetry", name: "Telemetry", group: "Other", kinds: ["telemetry"] },
];
export const LAYER_GROUPS = ["Apps", "Platform", "Other"];
const LAYER_OF = new Map(LAYERS.flatMap((layer) => layer.kinds.map((kind) => [kind, layer.id])));
export const layerOf = (kind) => LAYER_OF.get(kind) ?? "app";

const fact = (unit, key) => unit.facts.find((f) => f.key === key)?.value;
const scopeOf = (unit) => (unit.project ? `${unit.project}/${unit.environment}` : null);

// An app is a package: the VMs of one scope running the same services.
const appOf = (unit) => {
  const names = unit.services.map((s) => s.name).sort();
  return names.length ? names.join("+") : unit.name.split(".")[0];
};

// The display kind of a server card.
const kindOf = (unit) => {
  if (unit.kind === "vm") return "service";
  if (unit.kind === "ingress" || unit.kind === "control_plane" || unit.kind === "console") return "platform";
  if (unit.kind === "external") return unit.id === "external:internet" ? "internet" : "external";
  if (unit.kind === "machine" || unit.kind === "device") return "machine";
  return unit.kind;
};

const worst = (a, b) => (HEALTH_ORDER.indexOf(b) > HEALTH_ORDER.indexOf(a) ? b : a);

// The team owning a scope: a directory team named after the project.
export const teamOf = (atlas, project) => {
  if (!project) return "—";
  const team = atlas.directory.teams.find((t) => t.id === project || t.name === project);
  return team ? team.name : "—";
};

// A unit's effective facts: every service's {name, value, source}.
export const factsOf = (unit) => (unit.services ?? []).flatMap((s) => s.facts ?? []);
export const tagsOf = (unit) => [...new Set((unit.services ?? []).flatMap((s) => s.tags ?? []))];
const factValue = (unit, name) => factsOf(unit).find((f) => f.name === name)?.value;

// The team owning a unit: its owner fact (a directory group), else a team
// named after its project.
export const ownerOf = (atlas, unit) => {
  const owner = factValue(unit, "owner");
  if (!owner) return teamOf(atlas, unit.project);
  const team = atlas.directory.teams.find((t) => t.id === owner || t.name === owner);
  return team ? team.name : owner;
};

// The facts of the service on `unit` that answers `port` (any when none).
const serviceFacts = (unit, port) => {
  const services = unit?.services ?? [];
  const service = services.find((s) => s.ports.some((p) => p.name === port)) ?? services[0];
  return service?.facts ?? [];
};

// Builds the map's nodes and edges.
// settings: {level, groupBy, layers: {id: bool}, collapsed: {key: bool}}
export function build(atlas, settings) {
  const { level, groupBy, layers } = settings;
  const subnet = new Map();
  for (const group of atlas.groups) {
    if (group.kind !== "machine") continue;
    const value = group.facts.find((f) => f.key === "subnet" || f.key === "bridge")?.value;
    subnet.set(group.name, value ?? group.name);
  }

  // Machines show with the physical layer, and with platform control (the
  // workers that connect to the control plane).
  const units = atlas.nodes.filter((u) => u.kind !== "machine" || layers.phys || layers.control);
  const keyOf = (unit) => {
    if (unit.kind !== "vm") return unit.id;
    if (level === "Projects") return `p:${scopeOf(unit)}`;
    if (level === "Apps") return `a:${scopeOf(unit)}:${appOf(unit)}`;
    return unit.id;
  };

  // Machines each aggregate spans, to place spread apps in "several machines".
  const spread = new Map();
  for (const unit of units) {
    if (unit.kind !== "vm") continue;
    const key = keyOf(unit);
    if (!spread.has(key)) spread.set(key, new Set());
    spread.get(key).add(unit.machine);
  }

  const groupOf = (unit) => {
    if (groupBy === "None") return "";
    if (unit.kind === "external") return unit.id === "external:internet" ? "Internet" : "External APIs";
    if (unit.kind === "machine") return groupBy === "Machine" ? unit.name : layers.phys ? "Physical network" : "Platform";
    if (unit.kind === "device") return "Physical network";
    if (groupBy === "Project") return level === "Projects" ? "" : scopeOf(unit) ?? "Platform";
    if (groupBy === "Owner") return ownerOf(atlas, unit);
    if (groupBy === "Zone") return factValue(unit, "zone") ?? (unit.kind === "ingress" ? "DMZ" : unit.kind === "vm" ? "App tier" : "Management");
    const several = unit.kind === "vm" && (spread.get(keyOf(unit))?.size ?? 1) > 1;
    if (groupBy === "Machine") return several ? "several machines" : unit.machine ?? "";
    if (groupBy === "Network") return several ? "several subnets" : subnet.get(unit.machine) ?? unit.machine ?? "";
    return "";
  };

  const byKey = new Map();
  for (const unit of units) {
    const group = groupOf(unit);
    const collapsed = group && settings.collapsed[`${groupBy}:${group}`];
    const key = collapsed ? `g:${group}` : keyOf(unit);
    let node = byKey.get(key);
    if (!node) {
      node = { id: key, units: [], group: collapsed ? "" : group, collapsedGroup: collapsed ? group : null };
      byKey.set(key, node);
    }
    node.units.push(unit);
  }

  const nodes = [...byKey.values()].map((node) => describe(atlas, node, level));
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const nodeOfUnit = new Map();
  for (const node of nodes) for (const unit of node.units) nodeOfUnit.set(unit.id, node.id);

  const links = layers.phys ? atlas.links.concat(hostLinks(atlas)) : atlas.links;
  const unitById = new Map(atlas.nodes.map((u) => [u.id, u]));
  // A link names its target port; the label shows the number.
  const portNumber = (link) => unitById.get(link.to)?.services.flatMap((s) => s.ports).find((p) => p.name === link.port)?.number;
  const edgeMap = new Map();
  for (const link of links) {
    const layer = layerOf(link.kind);
    if (!layers[layer]) continue;
    const a = nodeOfUnit.get(link.from);
    const b = nodeOfUnit.get(link.to);
    if (!a || !b || a === b) continue;
    const key = `${a}>${b}:${layer}`;
    let edge = edgeMap.get(key);
    if (!edge) {
      edge = {
        id: key, a, b, layer, links: [], protocols: new Set(), ports: new Set(),
        auth: new Set(), data: new Set(),
        declared: false, observed: false, requests: 0, rps: 0, errors4: 0, errors5: 0,
        latencyMax: 0, latencySum: 0, buckets: [], rowA: -1, rowB: -1,
        bytesOut: 0, bytesIn: 0, connections: 0, opened: 0, flows: [], bitrate: 0,
      };
      edgeMap.set(key, edge);
    }
    edge.links.push(link);
    edge.protocols.add(link.protocol);
    if (link.port) edge.ports.add(portNumber(link) ?? link.port);
    // What the target declares: its auth, and the data classes it holds.
    if (link.kind === "route" || link.kind === "call") {
      for (const f of serviceFacts(unitById.get(link.to), link.port)) {
        if (f.name === "auth") edge.auth.add(f.value);
        if (f.name === "data") f.value.split(", ").forEach((c) => edge.data.add(c));
      }
    }
    if (link.declared) edge.declared = true;
    // What conntrack counted: a flow is observed traffic too.
    if (link.flow) {
      edge.observed = true;
      edge.bytesOut += link.flow.bytes_out;
      edge.bytesIn += link.flow.bytes_in;
      edge.connections += link.flow.connections;
      edge.opened += link.flow.opened;
      edge.flows.push(link.flow);
    }
    const seen = link.observed;
    if (seen) {
      edge.observed = true;
      edge.requests += seen.requests;
      edge.rps += seen.requests_per_s ?? 0;
      edge.errors4 += seen.client_errors;
      edge.errors5 += seen.server_errors;
      edge.latencyMax = Math.max(edge.latencyMax, seen.latency_ms_max);
      edge.latencySum += seen.latency_ms_avg * seen.requests;
      (seen.latency_buckets ?? []).forEach((count, i) => { edge.buckets[i] = (edge.buckets[i] ?? 0) + count; });
    }
    if (level === "Services") {
      const target = byId.get(b);
      const row = target.rows.findIndex((r) => r.unit === link.to && r.port === link.port);
      if (row >= 0) edge.rowB = row;
    }
  }
  const edges = [...edgeMap.values()];
  for (const edge of edges) {
    edge.errorRate = edge.requests ? (edge.errors5 / edge.requests) * 100 : 0;
    edge.latencyAvg = edge.requests ? edge.latencySum / edge.requests : 0;
    edge.p50 = percentile(edge.buckets, 0.5);
    edge.p95 = percentile(edge.buckets, 0.95);
    edge.p99 = percentile(edge.buckets, 0.99);
    edge.p95ms = percentileMs(edge.buckets, 0.95);
    // Measured without a declaration, or declared with nothing measured.
    edge.undeclared = edge.observed && !edge.declared;
    edge.quiet = edge.declared && !edge.observed;
  }
  return { nodes, edges, byId };
}

// "hosts" links of the physical layer: each machine to what runs on it.
function hostLinks(atlas) {
  const out = [];
  for (const unit of atlas.nodes) {
    if (unit.kind === "machine" || !unit.machine) continue;
    out.push({
      id: `hosts:machine:${unit.machine}>${unit.id}`, from: `machine:${unit.machine}`, to: unit.id,
      kind: "hosts", protocol: "virtio", port: null, host: null, declared: true, observed: null, hops: [],
    });
  }
  return out;
}

function describe(atlas, node, level) {
  const first = node.units[0];
  const vms = node.units.filter((u) => u.kind === "vm");
  const status = node.units.reduce((acc, u) => worst(acc, u.health), "healthy");
  const projects = [...new Set(node.units.map(scopeOf).filter(Boolean))];
  const machines = [...new Set(node.units.map((u) => u.machine).filter(Boolean))];
  const teams = [...new Set(node.units.filter((u) => u.project).map((u) => ownerOf(atlas, u)))];
  const up = vms.filter((u) => u.health === "healthy" || u.health === "degraded").length;
  let kind;
  let name;
  let sub;
  if (node.collapsedGroup) {
    kind = "group";
    name = node.collapsedGroup;
    sub = `${node.units.length} components · collapsed`;
  } else if (first.kind !== "vm") {
    kind = kindOf(first);
    name = first.name;
    sub = first.kind === "machine" ? `${fact(first, "cpus") ?? "?"} CPU · ${first.state}`
      : first.kind === "ingress" ? `ingress · ${first.machine}`
      : first.kind === "external" ? "outside Procurator"
      : first.kind === "device" ? `device · ${first.state}` : first.state;
  } else if (level === "Projects") {
    kind = "project";
    name = scopeOf(first);
    sub = `${vms.length} VMs · ${new Set(vms.map(appOf)).size} apps`;
  } else if (level === "Apps") {
    kind = "service";
    name = appOf(first);
    sub = `${scopeOf(first)} · ${up}/${vms.length} VMs`;
  } else {
    kind = "service";
    name = first.name;
    sub = `${fact(first, "ip") ?? first.state} · ${first.machine ?? "unplaced"}`;
  }
  const rows = level === "Services" && !node.collapsedGroup ? serviceRows(node.units) : [];
  return Object.assign(node, {
    kind, name, sub, status, projects, machines, rows, vms: vms.length,
    team: teams.length === 1 ? teams[0] : teams.length ? "mixed" : "—",
    load: loadOf(vms),
  });
}

// One row per service port (or per service without ports), so links attach
// to the exact port.
function serviceRows(units) {
  const rows = [];
  for (const unit of units) {
    for (const service of unit.services) {
      if (!service.ports.length) rows.push({ unit: unit.id, service: service.name, port: null, number: null, health: service.health_state });
      for (const port of service.ports) {
        rows.push({ unit: unit.id, service: service.name, port: port.name, number: port.number, health: service.health_state });
      }
    }
  }
  return rows;
}

// Memory in use and CPU time, summed; the inspector shows them.
function loadOf(vms) {
  let memory = 0;
  let cpuMs = 0;
  let rx = 0;
  let tx = 0;
  let seen = false;
  for (const vm of vms) {
    if (!vm.load || vm.state !== "running") continue;
    seen = true;
    memory += vm.load.memory_bytes;
    cpuMs += vm.load.cpu_ms;
    rx += vm.load.net_rx_bytes;
    tx += vm.load.net_tx_bytes;
  }
  return seen ? { memory, cpuMs, rx, tx } : null;
}

// Applies one SSE `atlas` delta to the snapshot, in place.
export function applyDelta(atlas, delta) {
  atlas.generated_at = delta.generated_at;
  const replace = (list, changed, removed) => {
    const gone = new Set(removed);
    const fresh = new Map(changed.map((item) => [item.id, item]));
    const out = [];
    for (const item of list) {
      if (gone.has(item.id)) continue;
      if (fresh.has(item.id)) {
        out.push(fresh.get(item.id));
        fresh.delete(item.id);
      } else {
        out.push(item);
      }
    }
    return out.concat([...fresh.values()]);
  };
  atlas.nodes = replace(atlas.nodes, delta.nodes, delta.removed_nodes);
  atlas.links = replace(atlas.links, delta.links, delta.removed_links);
  if (delta.rest) Object.assign(atlas, delta.rest);
}

// Upper bounds of the worker's latency buckets, in ms; one more counts
// anything longer (worker/src/guest/requests.rs LATENCY_BOUNDS_MS).
const LATENCY_BOUNDS_MS = [1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000];

// "≤ bound ms" under which `share` of the counted requests fall; null when
// nothing was counted.
function percentile(buckets, share) {
  const total = buckets.reduce((sum, count) => sum + (count ?? 0), 0);
  if (!total) return null;
  let seen = 0;
  for (let i = 0; i < buckets.length; i++) {
    seen += buckets[i] ?? 0;
    if (seen >= share * total) {
      return i < LATENCY_BOUNDS_MS.length ? `≤ ${LATENCY_BOUNDS_MS[i]} ms` : "> 10000 ms";
    }
  }
  return "> 10000 ms";
}

// The bucket bound, in ms, under which `share` of the counted requests
// fall (10001 past the last bound); null when nothing was counted.
function percentileMs(buckets, share) {
  const total = buckets.reduce((sum, count) => sum + (count ?? 0), 0);
  if (!total) return null;
  let seen = 0;
  for (let i = 0; i < buckets.length; i++) {
    seen += buckets[i] ?? 0;
    if (seen >= share * total) return i < LATENCY_BOUNDS_MS.length ? LATENCY_BOUNDS_MS[i] : 10001;
  }
  return 10001;
}
