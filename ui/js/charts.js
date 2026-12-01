/* Ledger charts: draws every element with a `data-chart` attribute with
 * uPlot (vendored, ui/js/uplot.iife.min.js). The attribute holds JSON:
 *   { "x": [unix seconds...],
 *     "series": [{ "label": "...", "values": [number|null...], "tone": "accent|ok|bad|pend|cached|idle" }],
 *     "markers": [unix seconds...],   // deploys, drawn as vertical lines
 *     "unit": "req/s" }
 * Colours come from the design tokens, so light and dark both work.
 */
(function () {
  "use strict";
  function token(name) {
    return getComputedStyle(document.documentElement).getPropertyValue("--" + name).trim() || "#888";
  }
  function markersPlugin(markers) {
    return {
      hooks: {
        draw: [function (u) {
          var ctx = u.ctx;
          ctx.save();
          ctx.strokeStyle = token("muted");
          ctx.setLineDash([4, 4]);
          ctx.lineWidth = 1;
          markers.forEach(function (at) {
            var x = Math.round(u.valToPos(at, "x", true));
            if (x < u.bbox.left || x > u.bbox.left + u.bbox.width) return;
            ctx.beginPath();
            ctx.moveTo(x, u.bbox.top);
            ctx.lineTo(x, u.bbox.top + u.bbox.height);
            ctx.stroke();
          });
          ctx.restore();
        }],
      },
    };
  }
  function draw(el) {
    var spec;
    try { spec = JSON.parse(el.getAttribute("data-chart")); } catch (e) { return; }
    if (!spec.x || spec.x.length < 2) {
      el.textContent = "Not enough points yet.";
      el.classList.add("chart-empty");
      return;
    }
    var axis = { stroke: token("muted"), grid: { stroke: token("line") }, ticks: { stroke: token("line") } };
    var opts = {
      width: Math.max(el.clientWidth, 240),
      height: Number(el.getAttribute("data-height") || 180),
      plugins: [markersPlugin(spec.markers || [])],
      scales: { x: { time: true } },
      axes: [axis, Object.assign({ label: spec.unit || "" }, axis)],
      series: [{}].concat(spec.series.map(function (s) {
        return { label: s.label, stroke: token(s.tone || "accent"), width: 1.5, spanGaps: true };
      })),
    };
    var data = [spec.x].concat(spec.series.map(function (s) { return s.values; }));
    el.textContent = "";
    var plot = new uPlot(opts, data, el);
    new ResizeObserver(function () {
      plot.setSize({ width: Math.max(el.clientWidth, 240), height: opts.height });
    }).observe(el);
  }
  function drawAll() { document.querySelectorAll("[data-chart]").forEach(draw); }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", drawAll);
  else drawAll();
})();
