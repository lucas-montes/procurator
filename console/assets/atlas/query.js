// The query bar: tokens combine, plain words match names. Returns which
// cards and links stay lit, and the answer line.

import { factsOf, tagsOf } from "./graph.js";

const FILTERS = ["owner", "status", "kind", "on", "port", "auth", "project", "data", "change", "tag", "text"];

export function parse(text) {
  return text.trim().split(/\s+/).filter(Boolean).map((token) => {
    const at = token.indexOf(":");
    if (at > 0) return [token.slice(0, at).toLowerCase(), token.slice(at + 1).toLowerCase()];
    const word = token.toLowerCase();
    if (word === "undeclared" || word === "declared") return [word, ""];
    return ["text", word];
  });
}

// What a name in a token stands for: cards named so, or starting with it,
// or holding a unit named so.
function resolve(graph, term) {
  return graph.nodes.filter((n) => {
    const name = n.name.toLowerCase();
    return name === term || name.startsWith(`${term}.`) || name.startsWith(`${term}@`) || name.startsWith(`${term}-`)
      || n.id.toLowerCase() === term || n.units.some((u) => u.name.toLowerCase() === term);
  }).map((n) => n.id);
}

function reach(graph, starts, forward) {
  const next = new Map(graph.nodes.map((n) => [n.id, []]));
  for (const edge of graph.edges) {
    if (forward) next.get(edge.a).push(edge.b);
    else next.get(edge.b).push(edge.a);
  }
  const seen = new Set(starts);
  let frontier = starts.slice();
  while (frontier.length) {
    const after = [];
    for (const id of frontier) {
      for (const other of next.get(id)) {
        if (!seen.has(other)) {
          seen.add(other);
          after.push(other);
        }
      }
    }
    frontier = after;
  }
  return seen;
}

// A fact's values on a node: its own facts and its services' (T22), lists split.
const factOf = (node, key) => node.units.flatMap((u) => [
  ...u.facts.filter((f) => f.key === key).map((f) => f.value),
  ...factsOf(u).filter((f) => f.name === key).flatMap((f) => f.value.split(", ")),
].map((v) => v.toLowerCase()));

function matches(node, key, value) {
  switch (key) {
    case "owner": return node.team.toLowerCase().startsWith(value);
    case "status": return node.status === value;
    case "kind": return node.kind === value || (value === "vm" && node.units.some((u) => u.kind === "vm"));
    case "on": return node.machines.some((m) => m.toLowerCase() === value);
    case "port": return node.units.some((u) => u.services.some((s) => s.ports.some((p) => String(p.number) === value || p.name === value)));
    case "project": return node.projects.some((p) => { const scope = p.toLowerCase(); return scope === value || scope.startsWith(`${value}/`); });
    case "auth": return factOf(node, "auth").includes(value);
    case "data": return factOf(node, "data").includes(value);
    case "tag": return node.units.some((u) => tagsOf(u).includes(value));
    case "change": return value === "any" ? factOf(node, "change").length > 0 : factOf(node, "change").includes(value);
    case "text": return `${node.name} ${node.sub}`.toLowerCase().includes(value);
    default: return true;
  }
}

// Hops whose target declares a weak auth (T22).
const weak = (edge) => [...(edge.auth ?? [])].some((a) => a === "none" || a === "password" || a === "public");

// A card's name, with its scope when another card has the same name.
function labeller(graph) {
  const count = new Map();
  for (const node of graph.nodes) count.set(node.name, (count.get(node.name) ?? 0) + 1);
  return (id) => {
    const node = graph.byId.get(id);
    return count.get(node.name) > 1 && node.projects.length === 1 ? `${node.name} (${node.projects[0]})` : node.name;
  };
}

// Returns {active, focus: Set | null, nodeLit(id), edgeLit(edge), answer: {title, text} | null}.
export function run(graph, text) {
  const tokens = parse(text);
  const label = labeller(graph);
  const names = (set, skip) => [...set].filter((id) => !skip.includes(id)).map(label).join(", ");
  let focus = null;
  let answer = null;
  let linkFilter = null;
  for (const [key, value] of tokens) {
    if (key === "upstream" || key === "downstream" || key === "near") {
      const starts = resolve(graph, value);
      if (!starts.length) {
        answer = { title: `Nothing is named ${value}`, text: "" };
        focus = new Set();
        continue;
      }
      if (key === "near") {
        focus = new Set(starts);
        for (const edge of graph.edges) {
          if (starts.includes(edge.a)) focus.add(edge.b);
          if (starts.includes(edge.b)) focus.add(edge.a);
        }
        answer = { title: `${focus.size - starts.length} components touch ${value}`, text: names(focus, starts) };
      } else if (key === "upstream") {
        focus = reach(graph, starts, false);
        answer = { title: `If ${value} fails, ${focus.size - starts.length} components that depend on it are affected`, text: names(focus, starts) };
      } else {
        focus = reach(graph, starts, true);
        answer = { title: `${value} depends on ${focus.size - starts.length} components`, text: names(focus, starts) };
      }
    } else if (key === "path") {
      const [from, to = ""] = value.split(">");
      const starts = from === "*" ? graph.nodes.map((n) => n.id) : resolve(graph, from);
      const ends = to === "*" ? graph.nodes.map((n) => n.id) : resolve(graph, to);
      const forward = reach(graph, starts, true);
      const back = reach(graph, ends, false);
      focus = new Set([...forward].filter((id) => back.has(id)));
      const weakest = graph.edges.filter((e) => focus.has(e.a) && focus.has(e.b) && weak(e));
      answer = {
        title: `${focus.size} components lie on paths from ${from} to ${to}`,
        text: [...focus].map(label).join(" · ")
          + (weakest.length ? `. Weakest hops: ${weakest.map((e) => `${label(e.a)} → ${label(e.b)}`).join(", ")}` : ""),
      };
    } else if (key === "undeclared" || key === "declared") {
      linkFilter = key === "undeclared" ? (e) => e.undeclared : (e) => e.quiet;
      const found = graph.edges.filter(linkFilter);
      focus = new Set(found.flatMap((e) => [e.a, e.b]));
      answer = key === "undeclared"
        ? { title: `${found.length} links carry traffic with no declaration`, text: found.map((e) => `${label(e.a)} → ${label(e.b)}`).join(", ") }
        : { title: `${found.length} declared links have no traffic seen`, text: found.map((e) => `${label(e.a)} → ${label(e.b)}`).join(", ") };
    }
  }
  const filters = tokens.filter(([key]) => FILTERS.includes(key));
  const pass = (node) => filters.every(([key, value]) => matches(node, key, value));
  const nodeLit = (id) => (!focus || focus.has(id)) && pass(graph.byId.get(id));
  if (!answer && filters.length) {
    const lit = graph.nodes.filter((n) => nodeLit(n.id));
    answer = { title: `${lit.length} of ${graph.nodes.length} components match`, text: lit.map((n) => label(n.id)).join(" · ") };
  }
  const edgeLit = (edge) => nodeLit(edge.a) && nodeLit(edge.b) && (!linkFilter || linkFilter(edge));
  return { active: tokens.length > 0, focus, nodeLit, edgeLit, answer };
}
