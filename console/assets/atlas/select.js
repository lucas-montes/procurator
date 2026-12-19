// Pointer input on the canvas: hit testing for cards, links (a wide hit area
// around the line, or its label) and groups (header or empty space inside),
// and click versus drag: a press that moves under 4 px is a click.

import { CARD_W, GROUP_HEAD, cardHeight } from "./layout.js";
import { curvePoint, edgeCurve } from "./canvas.js";

const DRAG_FROM = 4;
const LINK_HIT_PX = 8;
const COLLAPSE_W = 90;

// What is under a world point: {type: "card"|"link"|"group"|"collapse", id} or null.
export function hit(scene, world, zoom) {
  const { graph, placed } = scene;
  for (let i = graph.nodes.length - 1; i >= 0; i -= 1) {
    const node = graph.nodes[i];
    const p = placed.pos.get(node.id);
    if (world.x >= p.x && world.x <= p.x + CARD_W && world.y >= p.y && world.y <= p.y + cardHeight(node)) {
      return { type: "card", id: node.id };
    }
  }
  const tolerance = LINK_HIT_PX / zoom;
  let best = null;
  for (const edge of graph.edges) {
    if (!scene.edgeLit(edge) && scene.dimAlpha === 0) continue;
    const l = edge.label;
    if (l && world.x >= l.x1 && world.x <= l.x2 && world.y >= l.y1 && world.y <= l.y2) return { type: "link", id: edge.id };
    const curve = edgeCurve(edge, graph, placed);
    if (world.x < Math.min(curve.x0, curve.x3) - tolerance || world.x > Math.max(curve.x0, curve.x3) + tolerance) continue;
    const d = distanceToCurve(curve, world);
    if (d <= tolerance && (!best || d < best.d)) best = { d, id: edge.id };
  }
  if (best) return { type: "link", id: best.id };
  for (const [name, box] of placed.boxes) {
    if (world.x < box.x1 || world.x > box.x2 || world.y < box.y1 || world.y > box.y2) continue;
    if (world.y <= box.y1 + GROUP_HEAD && world.x >= box.x2 - COLLAPSE_W) return { type: "collapse", id: name };
    return { type: "group", id: name, header: world.y <= box.y1 + GROUP_HEAD };
  }
  return null;
}

function distanceToCurve(curve, point) {
  let best = Infinity;
  let prev = curvePoint(curve, 0);
  for (let i = 1; i <= 24; i += 1) {
    const next = curvePoint(curve, i / 24);
    best = Math.min(best, segmentDistance(prev, next, point));
    prev = next;
  }
  return best;
}

function segmentDistance(a, b, p) {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const length = dx * dx + dy * dy;
  const t = length ? Math.max(0, Math.min(1, ((p.x - a.x) * dx + (p.y - a.y) * dy) / length)) : 0;
  return Math.hypot(p.x - (a.x + t * dx), p.y - (a.y + t * dy));
}

// Wires pointer and wheel input. `handlers`:
//   scene(): the current scene;
//   select(target | null), toggleCollapse(group), moveCard(id, dx, dy),
//   moveGroup(name, dx, dy), dragEnd(), hover(edgeId | null, screen point).
export function attach(canvas, handlers) {
  const el = canvas.canvas;
  let press = null;

  const local = (event) => {
    const r = el.getBoundingClientRect();
    return { x: event.clientX - r.left, y: event.clientY - r.top };
  };

  el.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    const at = local(event);
    const target = hit(handlers.scene(), canvas.toWorld(at.x, at.y), canvas.view.z);
    press = { start: at, last: at, target, dragging: false };
    el.setPointerCapture(event.pointerId);
  });

  el.addEventListener("pointermove", (event) => {
    const at = local(event);
    if (!press) {
      const target = hit(handlers.scene(), canvas.toWorld(at.x, at.y), canvas.view.z);
      handlers.hover(target?.type === "link" ? target.id : null, at);
      el.style.cursor = !target ? "grab" : target.type === "group" && !target.header ? "grab" : "pointer";
      return;
    }
    if (!press.dragging && Math.hypot(at.x - press.start.x, at.y - press.start.y) < DRAG_FROM) return;
    press.dragging = true;
    const dx = (at.x - press.last.x) / canvas.view.z;
    const dy = (at.y - press.last.y) / canvas.view.z;
    const { target } = press;
    if (target?.type === "card") handlers.moveCard(target.id, dx, dy);
    else if (target?.type === "group" && target.header) handlers.moveGroup(target.id, dx, dy);
    else canvas.panBy(at.x - press.last.x, at.y - press.last.y);
    el.style.cursor = "grabbing";
    press.last = at;
  });

  const release = (event) => {
    if (!press) return;
    const { dragging, target } = press;
    press = null;
    if (el.hasPointerCapture(event.pointerId)) el.releasePointerCapture(event.pointerId);
    el.style.cursor = "grab";
    if (dragging) {
      handlers.dragEnd();
      return;
    }
    if (target?.type === "collapse") handlers.toggleCollapse(target.id);
    else handlers.select(target ? { type: target.type, id: target.id } : null);
  };
  el.addEventListener("pointerup", release);
  el.addEventListener("pointercancel", release);

  el.addEventListener("dblclick", (event) => {
    const at = local(event);
    const target = hit(handlers.scene(), canvas.toWorld(at.x, at.y), canvas.view.z);
    if (target?.type === "group" && target.header) handlers.toggleCollapse(target.id);
  });

  el.addEventListener("wheel", (event) => {
    event.preventDefault();
    const at = local(event);
    canvas.zoomAt(Math.exp(-event.deltaY * 0.0015), at.x, at.y);
  }, { passive: false });

  el.addEventListener("pointerleave", () => handlers.hover(null, null));

  let miniDown = false;
  const mini = (event) => {
    const r = canvas.minimap.getBoundingClientRect();
    canvas.centerOnMinimap(event.clientX - r.left, event.clientY - r.top);
  };
  canvas.minimap.addEventListener("pointerdown", (event) => {
    miniDown = true;
    canvas.minimap.setPointerCapture(event.pointerId);
    mini(event);
  });
  canvas.minimap.addEventListener("pointermove", (event) => miniDown && mini(event));
  canvas.minimap.addEventListener("pointerup", () => { miniDown = false; });

}
