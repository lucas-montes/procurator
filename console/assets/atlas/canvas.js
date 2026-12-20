// Drawing on a <canvas>: pan, zoom, fit and a minimap. Only what is on
// screen is drawn, and a frame is drawn only when something asks for one.

import { CARD_W, GROUP_HEAD, cardHeight, rowY } from "./layout.js";

const COMPACT_BELOW = 0.45; // cards shrink to a name and a status dot
const LABELS_FROM = 0.8; // link labels show from this zoom
const MIN_Z = 0.05;
const MAX_Z = 2;

// The colours come from the Ledger tokens (`ui/css/tokens.css`).
export function palette() {
  const css = getComputedStyle(document.documentElement);
  const v = (name) => css.getPropertyValue(name).trim();
  return {
    bg: v("--bg"), panel: v("--panel"), ink: v("--ink"), muted: v("--muted"), line: v("--line"),
    accent: v("--accent"), ok: v("--ok"), pend: v("--pend"), bad: v("--bad"), idle: v("--idle"),
    cached: v("--cached"), font: v("--font-ui"), mono: v("--font-data"),
    health: { healthy: v("--ok"), degraded: v("--pend"), missing: v("--pend"), failed: v("--bad"), unknown: v("--idle") },
  };
}

// Where an edge leaves and enters its cards, and its curve.
export function edgeCurve(edge, graph, placed) {
  const a = graph.byId.get(edge.a);
  const b = graph.byId.get(edge.b);
  const pa = placed.pos.get(edge.a);
  const pb = placed.pos.get(edge.b);
  const ya = pa.y + (edge.rowA >= 0 ? rowY(a, edge.rowA) : cardHeight(a) / 2);
  const yb = pb.y + (edge.rowB >= 0 ? rowY(b, edge.rowB) : cardHeight(b) / 2);
  const forward = pb.x >= pa.x + CARD_W / 2;
  const x0 = forward ? pa.x + CARD_W : pa.x;
  const x3 = forward ? pb.x : pb.x + CARD_W;
  const bend = Math.max(60, Math.abs(x3 - x0) * 0.45) * (forward ? 1 : -1);
  return { x0, y0: ya, x1: x0 + bend, y1: ya, x2: x3 - bend, y2: yb, x3, y3: yb };
}

export const curvePoint = (c, t) => {
  const u = 1 - t;
  return {
    x: u * u * u * c.x0 + 3 * u * u * t * c.x1 + 3 * u * t * t * c.x2 + t * t * t * c.x3,
    y: u * u * u * c.y0 + 3 * u * u * t * c.y1 + 3 * u * t * t * c.y2 + t * t * t * c.y3,
  };
};

export class Canvas {
  constructor(canvas, minimap, onChange) {
    this.canvas = canvas;
    this.ctx = canvas.getContext("2d");
    this.minimap = minimap;
    this.mini = minimap.getContext("2d");
    this.view = { x: 0, y: 0, z: 1 }; // screen = world * z + (x, y)
    this.scene = null;
    this.pending = false;
    this.onChange = onChange;
    this.fitted = null;
    this.textCache = new Map();
    this.frames = 0;
    this.drawMs = 0;
    new ResizeObserver(() => this.resize()).observe(canvas);
  }

  resize() {
    const ratio = window.devicePixelRatio || 1;
    const { width, height } = this.canvas.getBoundingClientRect();
    this.canvas.width = Math.max(1, Math.round(width * ratio));
    this.canvas.height = Math.max(1, Math.round(height * ratio));
    this.width = width;
    this.height = height;
    if (this.fitted) this.fit(this.fitted);
    this.request();
  }

  // Fits the world box on screen; `fitted` stays set until the user moves.
  fit(box) {
    this.fitted = box;
    if (!this.width) return;
    const pad = 60;
    const z = Math.min(this.width / (box.x2 - box.x1 + pad * 2), this.height / (box.y2 - box.y1 + pad * 2), 1.2);
    this.view.z = Math.max(MIN_Z, z);
    this.view.x = this.width / 2 - ((box.x1 + box.x2) / 2) * this.view.z;
    this.view.y = this.height / 2 - ((box.y1 + box.y2) / 2) * this.view.z;
    this.request();
  }

  toWorld(sx, sy) {
    return { x: (sx - this.view.x) / this.view.z, y: (sy - this.view.y) / this.view.z };
  }

  panBy(dx, dy) {
    this.fitted = null;
    this.view.x += dx;
    this.view.y += dy;
    this.request();
    this.onChange();
  }

  zoomAt(factor, sx, sy) {
    this.fitted = null;
    const z = Math.min(MAX_Z, Math.max(MIN_Z, this.view.z * factor));
    const world = this.toWorld(sx, sy);
    this.view.z = z;
    this.view.x = sx - world.x * z;
    this.view.y = sy - world.y * z;
    this.request();
    this.onChange();
  }

  get compact() {
    return this.view.z < COMPACT_BELOW;
  }

  show(scene) {
    this.scene = scene;
    this.request();
  }

  request() {
    if (this.pending) return;
    this.pending = true;
    requestAnimationFrame(() => {
      this.pending = false;
      this.draw();
    });
  }

  // The visible world box.
  visible() {
    const a = this.toWorld(0, 0);
    const b = this.toWorld(this.width, this.height);
    return { x1: a.x, y1: a.y, x2: b.x, y2: b.y };
  }

  draw() {
    const started = performance.now();
    this.paint();
    this.drawMs += performance.now() - started;
  }

  paint() {
    const { ctx, scene } = this;
    if (!scene || !this.width) return;
    this.frames += 1;
    const ratio = window.devicePixelRatio || 1;
    const c = scene.colors;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    // A dimmed item may have left the alpha at 0.
    ctx.globalAlpha = 1;
    ctx.setLineDash([]);
    ctx.fillStyle = c.bg;
    ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
    const { x, y, z } = this.view;
    ctx.setTransform(ratio * z, 0, 0, ratio * z, ratio * x, ratio * y);
    const seen = this.visible();
    const onScreen = (x1, y1, x2, y2) => x2 >= seen.x1 && x1 <= seen.x2 && y2 >= seen.y1 && y1 <= seen.y2;

    for (const [name, box] of scene.placed.boxes) {
      if (onScreen(box.x1, box.y1, box.x2, box.y2)) this.drawGroup(name, box, scene);
    }
    const labels = [];
    // One dot per platform call in flight, per edge.
    const pulses = scene.pulses ? scene.pulses() : new Map();
    // Declared links first; measured-only (undeclared) ones on top.
    const ordered = scene.graph.edges.filter((e) => !e.undeclared).concat(scene.graph.edges.filter((e) => e.undeclared));
    for (const edge of ordered) {
      edge.label = null;
      const curve = edgeCurve(edge, scene.graph, scene.placed);
      const x1 = Math.min(curve.x0, curve.x3);
      const x2 = Math.max(curve.x0, curve.x3);
      const y1 = Math.min(curve.y0, curve.y3);
      const y2 = Math.max(curve.y0, curve.y3);
      if (!onScreen(x1, y1, x2, y2)) continue;
      this.drawEdge(edge, curve, scene, pulses.get(edge.id));
      if (scene.showLabel(edge, z >= LABELS_FROM) || scene.overlay.loud(edge)) labels.push([edge, curve]);
    }
    for (const node of scene.graph.nodes) {
      const p = scene.placed.pos.get(node.id);
      if (onScreen(p.x, p.y, p.x + CARD_W, p.y + cardHeight(node))) this.drawCard(node, p, scene);
    }
    if (!this.compact || scene.labelsAll) for (const [edge, curve] of labels) this.drawLabel(edge, curve, scene);
    else for (const [edge, curve] of labels) if (scene.overlay.loud(edge)) this.drawLabel(edge, curve, scene);
    this.drawMinimap();
    // Moving traffic dots and calls in flight need the next frame.
    if (scene.overlay.animated || pulses.size) this.request();
  }

  drawGroup(name, box, scene) {
    const { ctx } = this;
    const c = scene.colors;
    const selected = scene.selected?.type === "group" && scene.selected.id === name;
    ctx.globalAlpha = scene.groupLit(name) ? 1 : 0.35;
    ctx.fillStyle = c.panel;
    ctx.globalAlpha *= 0.35;
    roundRect(ctx, box.x1, box.y1, box.x2 - box.x1, box.y2 - box.y1, 10);
    ctx.fill();
    ctx.globalAlpha = scene.groupLit(name) ? 1 : 0.35;
    ctx.strokeStyle = selected ? c.accent : c.line;
    ctx.lineWidth = selected ? 2 / this.view.z : 1 / this.view.z;
    ctx.setLineDash([6, 4]);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.fillStyle = selected ? c.accent : c.muted;
    ctx.font = `600 ${this.compact ? 13 / this.view.z * 0.6 : 13}px ${c.font}`;
    ctx.textBaseline = "middle";
    ctx.fillText(name, box.x1 + 14, box.y1 + GROUP_HEAD / 2);
    if (!this.compact) {
      const after = box.x1 + 22 + ctx.measureText(name).width;
      ctx.font = `12px ${c.mono}`;
      ctx.fillStyle = c.muted;
      const count = `${scene.groupCounts.get(name) ?? 0}`;
      ctx.fillText(count, after, box.y1 + GROUP_HEAD / 2);
      const tag = scene.overlay.groupTag(name);
      if (tag) {
        ctx.fillStyle = c.ink;
        ctx.fillText(this.fitText(tag, box.x2 - after - 130, ctx.font), after + ctx.measureText(count).width + 12, box.y1 + GROUP_HEAD / 2);
        ctx.fillStyle = c.muted;
      }
      // The collapse button, at the header's right end.
      ctx.textAlign = "right";
      ctx.fillText("collapse ⊟", box.x2 - 14, box.y1 + GROUP_HEAD / 2);
      ctx.textAlign = "left";
    }
    ctx.globalAlpha = 1;
  }

  drawEdge(edge, curve, scene, pulses) {
    const { ctx } = this;
    const c = scene.colors;
    const lit = scene.edgeLit(edge);
    const strong = scene.edgeStrong(edge);
    const hover = scene.hover === edge.id;
    ctx.globalAlpha = lit ? 1 : scene.dimAlpha;
    if (ctx.globalAlpha === 0) return;
    const style = scene.overlay.edge(edge);
    const width = style.width;
    ctx.beginPath();
    ctx.moveTo(curve.x0, curve.y0);
    ctx.bezierCurveTo(curve.x1, curve.y1, curve.x2, curve.y2, curve.x3, curve.y3);
    // Halo: data flow or attack paths.
    if (style.halo) {
      ctx.strokeStyle = style.halo.color;
      ctx.globalAlpha *= 0.45;
      ctx.lineWidth = width + 7;
      if (style.halo.dash) ctx.setLineDash(style.halo.dash);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.globalAlpha = lit ? 1 : scene.dimAlpha;
    }
    if (hover || strong) {
      ctx.strokeStyle = c.accent;
      ctx.globalAlpha *= 0.25;
      ctx.lineWidth = width + 8;
      ctx.stroke();
      ctx.globalAlpha = lit ? 1 : scene.dimAlpha;
    }
    // Errors: a dark base under the red line.
    if (style.base) {
      ctx.strokeStyle = style.base;
      ctx.lineWidth = width + 3;
      ctx.stroke();
    }
    ctx.strokeStyle = strong || hover ? c.accent : style.color ?? (edge.layer === "phys" ? c.cached : c.muted);
    ctx.lineWidth = Math.max(width, 1 / this.view.z);
    if (edge.undeclared) ctx.setLineDash([2, 5]);
    ctx.stroke();
    ctx.setLineDash([]);
    // Traffic: three dots moving towards the target.
    if (style.dots) {
      const phase = (performance.now() / 2400) % 1;
      ctx.fillStyle = ctx.strokeStyle;
      for (let k = 0; k < 3; k++) {
        const p = curvePoint(curve, (phase + k / 3) % 1);
        ctx.beginPath();
        ctx.arc(p.x, p.y, Math.max(2.5, width * 0.9), 0, Math.PI * 2);
        ctx.fill();
      }
    }
    // Calls in flight: one dot each, from caller to callee; red when failed.
    for (const pulse of pulses ?? []) {
      const p = curvePoint(curve, Math.min(1, Math.max(0, pulse.t)));
      ctx.fillStyle = pulse.failed ? c.bad : c.ok;
      ctx.beginPath();
      ctx.arc(p.x, p.y, 4.5, 0, Math.PI * 2);
      ctx.fill();
    }
    // Arrow head at the target.
    const end = curvePoint(curve, 1);
    const before = curvePoint(curve, 0.96);
    const angle = Math.atan2(end.y - before.y, end.x - before.x);
    ctx.beginPath();
    ctx.moveTo(end.x, end.y);
    ctx.lineTo(end.x - 9 * Math.cos(angle - 0.4), end.y - 9 * Math.sin(angle - 0.4));
    ctx.lineTo(end.x - 9 * Math.cos(angle + 0.4), end.y - 9 * Math.sin(angle + 0.4));
    ctx.closePath();
    ctx.fillStyle = ctx.strokeStyle;
    ctx.fill();
    ctx.globalAlpha = 1;
  }

  drawLabel(edge, curve, scene) {
    const { ctx } = this;
    const c = scene.colors;
    const text = scene.labelOf(edge);
    if (!text) return;
    const mid = curvePoint(curve, 0.5);
    ctx.font = `11px ${c.mono}`;
    const w = ctx.measureText(text).width + 10;
    ctx.globalAlpha = scene.edgeLit(edge) ? 1 : scene.dimAlpha;
    if (ctx.globalAlpha === 0) return;
    ctx.fillStyle = c.panel;
    roundRect(ctx, mid.x - w / 2, mid.y - 9, w, 18, 4);
    ctx.fill();
    ctx.strokeStyle = scene.edgeStrong(edge) ? c.accent : c.line;
    ctx.lineWidth = 1;
    ctx.stroke();
    ctx.fillStyle = edge.errors5 ? c.bad : c.ink;
    ctx.textBaseline = "middle";
    ctx.textAlign = "center";
    ctx.fillText(text, mid.x, mid.y);
    ctx.textAlign = "left";
    ctx.globalAlpha = 1;
    // The label is a hit area too.
    edge.label = { x1: mid.x - w / 2, y1: mid.y - 9, x2: mid.x + w / 2, y2: mid.y + 9 };
  }

  drawCard(node, p, scene) {
    const { ctx } = this;
    const c = scene.colors;
    const h = cardHeight(node);
    const lit = scene.lit(node.id);
    const selected = scene.selected?.type === "card" && scene.selected.id === node.id;
    const strong = scene.nodeStrong(node.id);
    ctx.globalAlpha = lit ? 1 : scene.dimAlpha;
    if (ctx.globalAlpha === 0) return;
    const accent = scene.accentOf(node);
    if (this.compact) {
      ctx.fillStyle = c.panel;
      roundRect(ctx, p.x, p.y, CARD_W, h, 8);
      ctx.fill();
      ctx.strokeStyle = selected || strong ? c.accent : accent;
      ctx.lineWidth = (selected ? 3 : 1.5) / this.view.z;
      ctx.stroke();
      ctx.fillStyle = accent;
      ctx.beginPath();
      ctx.arc(p.x + 22, p.y + Math.min(h, 62) / 2, 12, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = c.ink;
      ctx.font = `600 26px ${c.font}`;
      ctx.textBaseline = "middle";
      ctx.fillText(this.fitText(node.name, CARD_W - 50, ctx.font), p.x + 42, p.y + Math.min(h, 62) / 2);
      ctx.globalAlpha = 1;
      return;
    }
    const glow = scene.overlay.glow(node);
    if (selected || strong || glow) {
      ctx.fillStyle = selected || strong ? c.accent : glow;
      ctx.globalAlpha *= glow && !(selected || strong) ? 0.45 : 0.25;
      roundRect(ctx, p.x - 6, p.y - 6, CARD_W + 12, h + 12, 12);
      ctx.fill();
      ctx.globalAlpha = lit ? 1 : scene.dimAlpha;
    }
    // Incident blast radius: a dashed outline.
    const outline = scene.overlay.outline(node);
    if (outline) {
      ctx.strokeStyle = outline;
      ctx.lineWidth = 2;
      ctx.setLineDash([6, 4]);
      roundRect(ctx, p.x - 6, p.y - 6, CARD_W + 12, h + 12, 12);
      ctx.stroke();
      ctx.setLineDash([]);
    }
    ctx.fillStyle = c.panel;
    roundRect(ctx, p.x, p.y, CARD_W, h, 8);
    ctx.fill();
    const border = scene.overlay.border(node);
    ctx.strokeStyle = selected ? c.accent : border ?? c.line;
    ctx.lineWidth = selected || border ? 2 : 1;
    ctx.stroke();
    // The colour strip: one choice of "card colour".
    ctx.fillStyle = accent;
    roundRect(ctx, p.x, p.y, 5, h, 3);
    ctx.fill();
    if (scene.overlay.dot(node)) {
      ctx.fillStyle = c.health[node.status] ?? c.idle;
      ctx.beginPath();
      ctx.arc(p.x + CARD_W - 16, p.y + 18, 5, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.textBaseline = "middle";
    ctx.fillStyle = c.muted;
    ctx.font = `600 10.5px ${c.mono}`;
    ctx.fillText(this.fitText(scene.kindLabel ? scene.kindLabel(node) : node.kind.toUpperCase(), CARD_W - 40, ctx.font), p.x + 16, p.y + 16);
    ctx.fillStyle = c.ink;
    ctx.font = `600 14px ${c.font}`;
    ctx.fillText(this.fitText(node.name, CARD_W - 40, ctx.font), p.x + 16, p.y + 33);
    ctx.fillStyle = c.muted;
    ctx.font = `11.5px ${c.font}`;
    ctx.fillText(this.fitText(node.sub, CARD_W - 28, ctx.font), p.x + 16, p.y + 50);
    node.rows.forEach((row, i) => {
      const ry = p.y + rowY(node, i);
      ctx.fillStyle = c.bg;
      roundRect(ctx, p.x + 10, ry - 9, CARD_W - 20, 18, 4);
      ctx.fill();
      ctx.fillStyle = row.health === "failing" ? c.bad : row.health === "retrying" ? c.pend : c.ink;
      ctx.font = `11px ${c.mono}`;
      const port = row.number === null ? "" : `:${row.number}`;
      ctx.fillText(this.fitText(`${row.service} ${row.port ?? ""}`, CARD_W - 80, ctx.font), p.x + 16, ry);
      ctx.fillStyle = c.muted;
      ctx.textAlign = "right";
      ctx.fillText(port, p.x + CARD_W - 16, ry);
      ctx.textAlign = "left";
    });
    this.drawTags([...(scene.liveTags ? scene.liveTags(node) : []), ...scene.overlay.tags(node)], p, scene);
    ctx.globalAlpha = 1;
  }

  // Overlay tags as pills on the card's top edge, right to left.
  drawTags(tags, p, scene) {
    if (!tags.length) return;
    const { ctx } = this;
    const c = scene.colors;
    ctx.font = `600 10.5px ${c.mono}`;
    ctx.textBaseline = "middle";
    let right = p.x + CARD_W - 6;
    for (const tag of tags) {
      const text = this.fitText(tag.text, 150, ctx.font);
      const w = ctx.measureText(text).width + 10;
      if (right - w < p.x + 4) break;
      ctx.fillStyle = c.bg;
      roundRect(ctx, right - w, p.y - 9, w, 17, 4);
      ctx.fill();
      ctx.strokeStyle = tag.color;
      ctx.lineWidth = 1;
      ctx.stroke();
      ctx.fillStyle = tag.color;
      ctx.fillText(text, right - w + 5, p.y);
      right -= w + 4;
    }
  }

  // Cuts text to a width, with an ellipsis; cached per text and width.
  fitText(text, width, font) {
    const key = `${font}|${width}|${text}`;
    const hit = this.textCache.get(key);
    if (hit !== undefined) return hit;
    const { ctx } = this;
    let out = text;
    if (ctx.measureText(text).width > width) {
      let lo = 0;
      let hi = text.length;
      while (lo < hi) {
        const mid = Math.ceil((lo + hi) / 2);
        if (ctx.measureText(`${text.slice(0, mid)}…`).width <= width) lo = mid;
        else hi = mid - 1;
      }
      out = `${text.slice(0, lo)}…`;
    }
    if (this.textCache.size > 5000) this.textCache.clear();
    this.textCache.set(key, out);
    return out;
  }

  drawMinimap() {
    const { mini, minimap, scene } = this;
    const ratio = window.devicePixelRatio || 1;
    const w = minimap.clientWidth;
    const h = minimap.clientHeight;
    if (minimap.width !== Math.round(w * ratio)) {
      minimap.width = Math.round(w * ratio);
      minimap.height = Math.round(h * ratio);
    }
    const box = scene.world;
    const scale = Math.min(w / (box.x2 - box.x1), h / (box.y2 - box.y1));
    const ox = (w - (box.x2 - box.x1) * scale) / 2 - box.x1 * scale;
    const oy = (h - (box.y2 - box.y1) * scale) / 2 - box.y1 * scale;
    this.miniTransform = { scale, ox, oy };
    const c = scene.colors;
    mini.setTransform(ratio, 0, 0, ratio, 0, 0);
    mini.fillStyle = c.panel;
    mini.fillRect(0, 0, w, h);
    for (const node of scene.graph.nodes) {
      const p = scene.placed.pos.get(node.id);
      mini.fillStyle = scene.lit(node.id) ? scene.accentOf(node) : c.line;
      mini.fillRect(p.x * scale + ox, p.y * scale + oy, Math.max(1.5, CARD_W * scale), Math.max(1.5, cardHeight(node) * scale));
    }
    const seen = this.visible();
    mini.strokeStyle = c.accent;
    mini.lineWidth = 1.5;
    mini.strokeRect(seen.x1 * scale + ox, seen.y1 * scale + oy, (seen.x2 - seen.x1) * scale, (seen.y2 - seen.y1) * scale);
  }

  // Centres the view on a minimap point.
  centerOnMinimap(mx, my) {
    if (!this.miniTransform) return;
    const { scale, ox, oy } = this.miniTransform;
    const wx = (mx - ox) / scale;
    const wy = (my - oy) / scale;
    this.fitted = null;
    this.view.x = this.width / 2 - wx * this.view.z;
    this.view.y = this.height / 2 - wy * this.view.z;
    this.request();
    this.onChange();
  }
}

function roundRect(ctx, x, y, w, h, r) {
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arcTo(x + w, y, x + w, y + h, r);
  ctx.arcTo(x + w, y + h, x, y + h, r);
  ctx.arcTo(x, y + h, x, y, r);
  ctx.arcTo(x, y, x + w, y, r);
  ctx.closePath();
}
