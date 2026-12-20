// Positions: flow (columns by call depth from the Internet inward, groups
// packed per depth rank) or radial (rings by hop distance from the selection,
// or from the Internet). Pins (moves by hand) win over both.

export const CARD_W = 210;
const ROW_H = 22;
const GAP_X = 90;
const GAP_Y = 34;
const PAD = 22;
export const GROUP_HEAD = 40;

export const cardHeight = (node) => (node.rows.length ? 52 + node.rows.length * ROW_H + 4 : 62);
export const rowY = (node, row) => 52 + row * ROW_H + ROW_H / 2;

// Links that set the depth: calls, not platform control or telemetry.
const flowing = (edge) => edge.layer !== "control" && edge.layer !== "telemetry" && edge.layer !== "phys";

// Returns {pos: Map(id -> {x, y}), boxes: Map(group -> {x1, y1, x2, y2})}.
export function layout(graph, settings) {
  const pos = settings.layout === "Radial" ? radial(graph, settings.selected) : flow(graph, settings.groupBy !== "None");
  for (const node of graph.nodes) {
    const pin = settings.pins[`${settings.level}:${node.id}`];
    if (pin) pos.set(node.id, { x: pin.x, y: pin.y });
  }
  return { pos, boxes: settings.layout === "Radial" ? new Map() : boxesOf(graph, pos) };
}

function flow(graph, grouped) {
  const { nodes, edges } = graph;
  const depth = new Map(nodes.map((n) => [n.id, 0]));
  const calls = edges.filter(flowing);
  // Longest path from the sources, bounded so cycles end.
  for (let round = 0; round < nodes.length; round += 1) {
    let moved = false;
    for (const edge of calls) {
      const next = depth.get(edge.a) + 1;
      if (next > depth.get(edge.b) && next <= nodes.length) {
        depth.set(edge.b, next);
        moved = true;
      }
    }
    if (!moved) break;
  }
  // Hosts sit one column before what they run.
  for (const edge of edges) {
    if (edge.layer === "phys") depth.set(edge.a, Math.max(0, Math.min(depth.get(edge.a) || Infinity, depth.get(edge.b) - 1)));
  }
  // The control plane sits one column after what connects to it (workers,
  // the console), unless app calls place it already.
  const called = new Set(calls.flatMap((e) => [e.a, e.b]));
  for (const edge of edges) {
    if (edge.layer === "control" && !called.has(edge.b)) depth.set(edge.b, Math.max(depth.get(edge.b), depth.get(edge.a) + 1));
  }

  const byGroup = new Map();
  for (const node of nodes) {
    const group = grouped ? node.group : "";
    if (!byGroup.has(group)) byGroup.set(group, []);
    byGroup.get(group).push(node);
  }
  // Cards with no links sit with the linked cards of their group, so an app
  // nobody calls doesn't pull its whole group to the first column.
  const linked = new Set(edges.flatMap((e) => [e.a, e.b]));
  const deepest = Math.max(0, ...depth.values());
  for (const members of byGroup.values()) {
    const placed = members.filter((n) => linked.has(n.id)).map((n) => depth.get(n.id));
    const home = placed.length ? Math.min(...placed) : deepest;
    for (const node of members) if (!linked.has(node.id)) depth.set(node.id, home);
  }
  const inner = new Map();
  for (const [group, members] of byGroup) {
    const min = Math.min(...members.map((n) => depth.get(n.id)));
    const columns = new Map();
    for (const node of members) {
      const column = depth.get(node.id) - min;
      if (!columns.has(column)) columns.set(column, []);
      columns.get(column).push(node);
    }
    const local = new Map();
    let width = 0;
    let height = 0;
    [...columns.keys()].sort((a, b) => a - b).forEach((column, index) => {
      let y = 0;
      const list = columns.get(column).sort((a, b) => a.name.localeCompare(b.name));
      // Very tall columns wrap into several, so 1000 VMs stay readable.
      const wrap = Math.max(1, Math.ceil(list.length / 24));
      const perColumn = Math.ceil(list.length / wrap);
      list.forEach((node, i) => {
        const sub = Math.floor(i / perColumn);
        if (i % perColumn === 0) y = 0;
        local.set(node.id, { x: (index * wrap + sub) * (CARD_W + GAP_X), y });
        y += cardHeight(node) + GAP_Y;
        height = Math.max(height, y - GAP_Y);
      });
      width = (index * wrap + wrap - 1) * (CARD_W + GAP_X) + CARD_W;
    });
    inner.set(group, { local, w: width + PAD * 2, h: height + PAD * 2 + (group ? GROUP_HEAD : 0), rank: min });
  }

  const ranks = new Map();
  for (const [group, box] of inner) {
    if (!ranks.has(box.rank)) ranks.set(box.rank, []);
    ranks.get(box.rank).push(group);
  }
  const pos = new Map();
  let x = 0;
  for (const rank of [...ranks.keys()].sort((a, b) => a - b)) {
    const list = ranks.get(rank).sort();
    // Groups of one rank stack, wrapping into more columns when the stack
    // grows much taller than it is wide, so the map keeps a usable shape.
    const area = list.reduce((acc, g) => acc + inner.get(g).w * inner.get(g).h, 0);
    const tallest = Math.max(...list.map((g) => inner.get(g).h));
    const limit = Math.max(tallest, 1400, Math.sqrt(area) * 1.4);
    let y = 0;
    let widest = 0;
    for (const group of list) {
      const box = inner.get(group);
      if (y > 0 && y + box.h > limit) {
        x += widest + 50;
        y = 0;
        widest = 0;
      }
      for (const [id, p] of box.local) {
        pos.set(id, { x: x + PAD + p.x, y: y + PAD + (group ? GROUP_HEAD : 0) + p.y });
      }
      y += box.h + 50;
      widest = Math.max(widest, box.w);
    }
    x += widest + 140;
  }
  return pos;
}

function radial(graph, selected) {
  const { nodes, edges, byId } = graph;
  const center = selected && byId.has(selected) ? selected : byId.has("external:internet") ? "external:internet" : nodes[0]?.id;
  const distance = new Map([[center, 0]]);
  let frontier = [center];
  let ring = 0;
  const neighbours = new Map(nodes.map((n) => [n.id, []]));
  for (const edge of edges) {
    neighbours.get(edge.a).push(edge.b);
    neighbours.get(edge.b).push(edge.a);
  }
  while (frontier.length) {
    ring += 1;
    const next = [];
    for (const id of frontier) {
      for (const other of neighbours.get(id) ?? []) {
        if (!distance.has(other)) {
          distance.set(other, ring);
          next.push(other);
        }
      }
    }
    frontier = next;
  }
  const rings = new Map();
  for (const node of nodes) {
    const r = distance.get(node.id) ?? ring + 1;
    if (!rings.has(r)) rings.set(r, []);
    rings.get(r).push(node);
  }
  const pos = new Map();
  for (const [r, list] of rings) {
    // Rings grow with their population so cards don't overlap.
    const radius = r === 0 ? 0 : Math.max(r * 340, (list.length * (CARD_W + 30)) / (2 * Math.PI));
    list.forEach((node, i) => {
      const angle = (i / list.length) * Math.PI * 2 - Math.PI / 2 + r * 0.4;
      pos.set(node.id, {
        x: radius * Math.cos(angle) - CARD_W / 2,
        y: radius * Math.sin(angle) * 0.72 - cardHeight(node) / 2,
      });
    });
  }
  return pos;
}

function boxesOf(graph, pos) {
  const boxes = new Map();
  for (const node of graph.nodes) {
    if (!node.group) continue;
    const p = pos.get(node.id);
    const box = boxes.get(node.group) ?? { x1: Infinity, y1: Infinity, x2: -Infinity, y2: -Infinity };
    box.x1 = Math.min(box.x1, p.x - PAD);
    box.y1 = Math.min(box.y1, p.y - PAD - GROUP_HEAD);
    box.x2 = Math.max(box.x2, p.x + CARD_W + PAD);
    box.y2 = Math.max(box.y2, p.y + cardHeight(node) + PAD);
    boxes.set(node.group, box);
  }
  return boxes;
}

// The bounding box of what is placed: every card and group, or only the
// cards `keep` accepts.
export function bounds(graph, placed, keep) {
  let x1 = Infinity;
  let y1 = Infinity;
  let x2 = -Infinity;
  let y2 = -Infinity;
  for (const node of graph.nodes) {
    if (keep && !keep(node.id)) continue;
    const p = placed.pos.get(node.id);
    x1 = Math.min(x1, p.x);
    y1 = Math.min(y1, p.y);
    x2 = Math.max(x2, p.x + CARD_W);
    y2 = Math.max(y2, p.y + cardHeight(node));
  }
  for (const box of keep ? [] : placed.boxes.values()) {
    x1 = Math.min(x1, box.x1);
    y1 = Math.min(y1, box.y1);
    x2 = Math.max(x2, box.x2);
    y2 = Math.max(y2, box.y2);
  }
  return Number.isFinite(x1) ? { x1, y1, x2, y2 } : { x1: 0, y1: 0, x2: 800, y2: 600 };
}
