// What the console's log model streams, kept for the atlas: platform calls
// (`message` events: heartbeats, registers, reads, commands, with method,
// outcome and latency) per card pair, recent log lines per origin, and the
// last `state` snapshot (workers' heartbeat age, sources' health). The
// atlas draws the platform links and the log views from here.

// How long a call counts toward the per-minute rate.
const WINDOW_MS = 5 * 60_000;
// Latencies kept per method, for the median and p95.
const LATENCIES = 100;
// Lines kept per origin in the browser (the server's backlog fills it).
const LINES = 1000;
// Recent calls kept for the moving dots.
const PULSES = 200;

const pairs = new Map(); // "a|b" (sorted card ids) -> {a, b, methods: Map}
const lines = new Map(); // origin -> [line], oldest first
const pulses = []; // {a, b, at, failed}
let model = null;
const counts = { messages: 0, logs: 0, states: 0, unmapped: 0 };
let version = 0; // bumped on every line kept

// The card a message endpoint stands for: `cp` the control plane,
// `worker:<id>` the machine, the console's own `client:<addr>` the console.
function cardOf(endpoint, consoleAddr) {
  if (endpoint === "cp") return "platform:control-plane";
  if (endpoint.startsWith("worker:")) return `machine:${endpoint.slice(7)}`;
  if (consoleAddr && endpoint === consoleAddr) return "platform:console";
  return null;
}

// The console card's `logged as` fact names its connection.
let consoleAddr = null;
export function setConsoleAddr(addr) {
  consoleAddr = addr;
}

// A call as a log line of the service that wrote it.
function callLine(m) {
  const latency = typeof m.latency_ms === "number" ? ` · ${m.latency_ms < 10 ? m.latency_ms.toFixed(1) : Math.round(m.latency_ms)} ms` : "";
  return {
    at: m.at,
    origin: m.origin,
    level: m.outcome === "ok" ? "info" : "warn",
    target: m.kind,
    message: `${m.method} ${m.from} → ${m.to} · ${m.outcome}${m.reason ? `: ${m.reason}` : ""}${latency}`,
    vm: m.vm,
    call: true,
  };
}

// A live call: counted on its card pair, a dot on its link, a log line.
export function message(data) {
  const m = JSON.parse(data);
  counts.messages += 1;
  push(callLine(m));
  return record(m, true);
}

// Counts a call on its card pair; `pulse`: a dot runs (live calls only).
function record(m, pulse) {
  const from = cardOf(m.from, consoleAddr);
  const to = cardOf(m.to, consoleAddr);
  if (!from || !to || from === to) {
    counts.unmapped += 1;
    return null;
  }
  const [a, b] = from < to ? [from, to] : [to, from];
  const key = `${a}|${b}`;
  let pair = pairs.get(key);
  if (!pair) {
    pair = { a, b, methods: new Map() };
    pairs.set(key, pair);
  }
  const at = m.at ? Date.parse(m.at) : Date.now();
  let method = pair.methods.get(m.method);
  if (!method) {
    method = { kind: m.kind, from, to, count: 0, failures: 0, lastAt: 0, lastFailure: null, times: [], latencies: [] };
    pair.methods.set(m.method, method);
  }
  const failed = m.outcome !== "ok";
  method.count += 1;
  method.lastAt = Math.max(method.lastAt, at);
  method.times.push(at);
  // Kept calls come after live ones: the window cut needs them in order.
  if (!pulse) method.times.sort((x, y) => x - y);
  if (failed) {
    method.failures += 1;
    method.lastFailure = { at, outcome: m.outcome, reason: m.reason };
  }
  if (typeof m.latency_ms === "number") {
    method.latencies.push(m.latency_ms);
    if (method.latencies.length > LATENCIES) method.latencies.shift();
  }
  if (pulse) {
    pulses.push({ a: from, b: to, at: Date.now(), failed });
    if (pulses.length > PULSES) pulses.shift();
  }
  return { a, b, failed };
}

export function log(data) {
  const line = JSON.parse(data);
  counts.logs += 1;
  push(line);
  return line;
}

function push(line) {
  let list = lines.get(line.origin);
  if (!list) {
    list = [];
    lines.set(line.origin, list);
  }
  list.push(line);
  if (list.length > LINES) list.splice(0, list.length - LINES);
  version += 1;
}

export function state(data) {
  model = JSON.parse(data);
  counts.states += 1;
}

const quantile = (values, q) => {
  if (!values.length) return null;
  const sorted = [...values].sort((x, y) => x - y);
  return sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))];
};

// The calls between two cards, per method, for the link label and
// inspector: count since the page opened, calls per minute over the
// window, last call, p50/p95 latency, failures.
export function calls(a, b) {
  const [x, y] = a < b ? [a, b] : [b, a];
  const pair = pairs.get(`${x}|${y}`);
  if (!pair) return [];
  const now = Date.now();
  return [...pair.methods.entries()].map(([name, m]) => {
    while (m.times.length && m.times[0] < now - WINDOW_MS) m.times.shift();
    const span = Math.min(WINDOW_MS, Math.max(60_000, now - (m.times[0] ?? now)));
    return {
      method: name,
      kind: m.kind,
      from: m.from,
      to: m.to,
      count: m.count,
      perMinute: (m.times.length * 60_000) / span,
      lastAt: m.lastAt,
      p50: quantile(m.latencies, 0.5),
      p95: quantile(m.latencies, 0.95),
      failures: m.failures,
      lastFailure: m.lastFailure,
    };
  }).sort((p, q) => q.count - p.count);
}

// The worker as its last state line saw it (`age_s` since its heartbeat
// state line, healthy, host).
export const worker = (id) => model?.workers?.find((w) => w.id === id) ?? null;

export const sources = () => model?.sources ?? [];

// Lines of the given origins (all when none), oldest first.
export function linesOf(origins) {
  const lists = origins ? origins.map((o) => lines.get(o) ?? []) : [...lines.values()];
  if (lists.length === 1) return lists[0];
  return lists.flat().sort((p, q) => (p.at ?? "").localeCompare(q.at ?? ""));
}

// For scripted checks: what came in, heartbeats per worker, lines per origin.
export function summary() {
  const heartbeats = {};
  for (const pair of pairs.values()) {
    const beat = pair.methods.get("heartbeat");
    if (beat) heartbeats[beat.from] = beat.count;
  }
  return {
    ...counts,
    heartbeats,
    lines: Object.fromEntries([...lines].map(([origin, list]) => [origin, list.length])),
    pairs: [...pairs.keys()],
    workers: (model?.workers ?? []).map((w) => ({ id: w.id, age_s: w.age_s, healthy: w.healthy })),
  };
}

// The calls on a map edge: every method between the card pairs its links
// join, merged (an edge may stand for several pairs when cards aggregate).
export function callsOn(links) {
  const seen = new Set();
  const out = [];
  for (const link of links) {
    const key = link.from < link.to ? `${link.from}|${link.to}` : `${link.to}|${link.from}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(...calls(link.from, link.to));
  }
  return out.sort((p, q) => q.count - p.count);
}

// How long a call's dot takes to cross its link.
export const PULSE_MS = 1200;

// The dots in flight now: {from, to, progress 0..1, failed}.
export function pulsesNow() {
  const now = Date.now();
  while (pulses.length && pulses[0].at < now - PULSE_MS) pulses.shift();
  return pulses.map((p) => ({ from: p.a, to: p.b, progress: (now - p.at) / PULSE_MS, failed: p.failed }));
}

// The server's kept lines (`/api/logs`: log lines and calls), put before
// what the stream already brought; a line both have is kept once. Kept
// calls count on their links, without dots.
export function backlog(list) {
  const key = (line) => `${line.at}|${line.message ?? line.change ?? ""}`;
  const byOrigin = new Map();
  for (const item of list) {
    const line = item.method === undefined ? item : callLine(item);
    if (!byOrigin.has(line.origin)) byOrigin.set(line.origin, []);
    byOrigin.get(line.origin).push([line, item]);
  }
  for (const [origin, older] of byOrigin) {
    const current = lines.get(origin) ?? [];
    const known = new Set(current.map(key));
    const fresh = older.filter(([line]) => !known.has(key(line)));
    for (const [line, item] of fresh) if (line.call) record(item, false);
    const merged = fresh.map(([line]) => line).concat(current)
      .sort((p, q) => (p.at ?? "").localeCompare(q.at ?? ""));
    lines.set(origin, merged.slice(-LINES));
  }
  version += 1;
}

// Bumped on every line kept: views redraw when it moved.
export const linesVersion = () => version;

// The origins that have lines.
export const origins = () => [...lines.keys()];
