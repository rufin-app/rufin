// The visualizer, as GTK's and Android's: the right sidebar's panel, or behind the lyrics when
// they are combined, and the fullscreen player's. The controlled Rufin draws each frame for the
// canvas's size, with core's drawer, while the canvas shows; the page paints it as Android does.
import { $, appLayout } from "./ui.js";

// Where it shows, as the layout says: read again when a page signs in and learns it.
const shown = { panel: false, fullscreen: false };
let panel = {};
function readLayout() {
  shown.panel = !!appLayout.visualizer_panel;
  shown.fullscreen = !!appLayout.fullscreen_visualizer;
  panel = appLayout.right_panel || {};
}

// The accent in sRGB, whatever color space the page writes it in.
function accent() {
  const probe = document.createElement("span");
  probe.style.color = "var(--accent)";
  document.body.append(probe);
  const color = getComputedStyle(probe).color;
  probe.remove();
  const context = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  context.fillStyle = color;
  context.fillRect(0, 0, 1, 1);
  const [red, green, blue] = context.getImageData(0, 0, 1, 1).data;
  return [red, green, blue].map((value) => (value / 255).toFixed(3)).join(",");
}

function rgba([red, green, blue], alpha) {
  const channel = (value) => Math.round(Math.min(Math.max(value, 0), 1) * 255);
  return `rgba(${channel(red)},${channel(green)},${channel(blue)},${Math.min(Math.max(alpha, 0), 1)})`;
}

function smoothClosed(context, points) {
  const middle = (a, b) => [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
  const start = middle(points[points.length - 1], points[0]);
  context.beginPath();
  context.moveTo(...start);
  points.forEach((point, index) => {
    const end = middle(point, points[(index + 1) % points.length]);
    context.quadraticCurveTo(point[0], point[1], end[0], end[1]);
  });
  context.closePath();
}

// Android's drawVisualizer, on a 2D canvas of `width` by `height` CSS pixels.
function paint(context, frame, width, height, opacity, brightness = 1) {
  const { cell, gap, rows, style } = frame;
  const rowHeight = frame.row_height;
  const rowStride = rowHeight + 2;
  const graphHeight = rows * rowStride - 2;
  const bottom = height;
  const left = width * 0.008;
  const alpha = frame.opacity * opacity;
  const ringCenter = [width / 2, height / 2];
  const ringRadius = Math.min(width, height) * 0.22;
  const extent = Math.min(width, height) * 0.25;
  const color = (mix, alphaScale = 1, brightnessScale = 1) =>
    rgba(
      frame.start_color.map((start, index) => (start + (frame.end_color[index] - start) * mix) * brightness * brightnessScale),
      alpha * alphaScale,
    );
  const gradient = context.createLinearGradient(0, bottom - graphHeight, 0, bottom);
  gradient.addColorStop(0, color(1));
  gradient.addColorStop(1, color(0));
  const angle = (index) => ((index + (frame.mirrored ? 0.5 : 0)) / frame.bars.length) * 2 * Math.PI - Math.PI / 2;
  if (["line", "filled", "ribbon", "halo"].includes(style)) {
    const ribbon = style === "ribbon", halo = style === "halo";
    const points = (inward = false) =>
      frame.bars.map((level, index) => {
        if (halo) {
          const radius = ringRadius + (inward ? -Math.min(level * frame.inward_shadow_scale, frame.inward_shadow_limit) : level * extent);
          return [ringCenter[0] + radius * Math.cos(angle(index)), ringCenter[1] + radius * Math.sin(angle(index))];
        }
        return [left + cell / 2 + index * (cell + gap), ribbon ? height / 2 - (level * graphHeight) / 2 : bottom - level * graphHeight];
      });
    const outline = points();
    if (ribbon || halo) smoothClosed(context, ribbon ? [...outline, ...[...outline].reverse().map(([x, y]) => [x, height - y])] : outline);
    else {
      context.beginPath();
      outline.forEach(([x, y], index) => (index ? context.lineTo(x, y) : context.moveTo(x, y)));
    }
    if (style === "filled") {
      context.lineTo(left + cell / 2 + (frame.bars.length - 1) * (cell + gap), bottom);
      context.lineTo(left + cell / 2, bottom);
      context.closePath();
      context.fillStyle = gradient;
      context.fill();
    } else if (ribbon) {
      context.fillStyle = gradient;
      context.fill();
    } else {
      context.lineWidth = 2;
      context.strokeStyle = gradient;
      context.stroke();
      if (halo && frame.inward_shadow_limit > 0) {
        smoothClosed(context, points(true));
        context.strokeStyle = color(0.5, frame.shadow_opacity, frame.shadow_brightness);
        context.stroke();
      }
    }
  }
  frame.bars.forEach((level, column) => {
    const x = left + column * (cell + gap);
    const barHeight = level * graphHeight;
    const peak = frame.peaks[column];
    if (style === "circular" || style === "halo") {
      const direction = [Math.cos(angle(column)), Math.sin(angle(column))];
      const at = (radius) => [ringCenter[0] + direction[0] * radius, ringCenter[1] + direction[1] * radius];
      const thickness = Math.max((2 * Math.PI * ringRadius) / frame.bars.length - gap, 1);
      const shadowLength = Math.min(level * frame.inward_shadow_scale, frame.inward_shadow_limit);
      const shadowColor = color(level, frame.shadow_opacity, frame.shadow_brightness);
      const line = (from, to, stroke) => {
        context.beginPath();
        context.moveTo(...at(from));
        context.lineTo(...at(to));
        context.lineWidth = thickness;
        context.lineCap = "butt";
        context.strokeStyle = stroke;
        context.stroke();
      };
      if (style === "circular" && shadowLength > 0) line(ringRadius, ringRadius - shadowLength, shadowColor);
      if (style === "circular" && level > 0) line(ringRadius, ringRadius + extent * level, color(level));
      if (peak > 0) {
        const dot = (radius, fill) => {
          context.beginPath();
          context.arc(...at(radius), 1.5, 0, 2 * Math.PI);
          context.fillStyle = fill;
          context.fill();
        };
        dot(ringRadius + extent * peak, color(level));
        const shadowPeak = peak * frame.inward_shadow_scale;
        if (shadowPeak > 0 && shadowPeak <= frame.inward_shadow_limit) dot(ringRadius - shadowPeak, shadowColor);
      }
      return;
    }
    if (style === "segmented") {
      const scaled = level * rows;
      const full = Math.min(Math.max(Math.floor(scaled), 0), rows);
      for (let row = 0; row < full; row++) {
        const mix = full > 1 ? row / (full - 1) : 0;
        context.fillStyle = color(mix, 0.72 + mix * 0.24);
        context.fillRect(x, bottom - rowHeight - row * rowStride, cell, rowHeight);
      }
      const part = scaled - Math.floor(scaled);
      if (full < rows && part >= 0.14) {
        context.fillStyle = color(full / Math.max(rows - 1, 1), part * 0.76);
        context.fillRect(x, bottom - rowHeight - full * rowStride, cell, rowHeight);
      }
    } else if (barHeight > 0) {
      const centered = style === "mirrored" || style === "ribbon";
      const y = centered ? height / 2 - barHeight / 2 : bottom - barHeight;
      context.fillStyle = gradient;
      context.strokeStyle = gradient;
      if (style === "rounded") {
        context.beginPath();
        context.roundRect(x, y, cell, barHeight, Math.min(cell, barHeight) / 2);
        context.fill();
      } else if (style === "outline") {
        context.lineWidth = 1;
        context.strokeRect(x, y, cell, barHeight);
      } else if (style === "solid" || style === "mirrored") context.fillRect(x, y, cell, barHeight);
    }
    if (peak > 0) {
      const centered = style === "mirrored" || style === "ribbon";
      const y = centered ? height / 2 - (peak * graphHeight) / 2 : bottom - peak * graphHeight;
      context.fillStyle = color(1);
      context.fillRect(x, y, cell, 2);
      if (centered) context.fillRect(x, height - y - 2, cell, 2);
    }
  });
}

function draw(canvas, frame) {
  const scale = devicePixelRatio || 1;
  const width = canvas.clientWidth, height = canvas.clientHeight;
  if (canvas.width !== Math.round(width * scale) || canvas.height !== Math.round(height * scale)) {
    canvas.width = Math.round(width * scale);
    canvas.height = Math.round(height * scale);
  }
  const context = canvas.getContext("2d");
  context.setTransform(scale, 0, 0, scale, 0, 0);
  context.clearRect(0, 0, width, height);
  if (!frame?.bars?.length) return;
  const main = frame.main_height, shadow = frame.shadow_height;
  paint(context, frame, width, main, 1);
  if (shadow > 0) {
    context.save();
    context.translate(0, main + shadow);
    context.scale(1, -shadow / main);
    paint(context, frame, width, main, frame.shadow_opacity, frame.shadow_brightness);
    context.restore();
  }
}

// One subscription per canvas while it shows, for its size, and only while signed in.
const followed = new Map();
let connected = null;
function follow(canvas, active) {
  active &&= !!connected && !connected.aborted;
  const width = Math.round(canvas.clientWidth), height = Math.round(canvas.clientHeight);
  const current = followed.get(canvas);
  const wanted = active && width > 0 && height > 0 ? `${width}x${height}` : null;
  if (current?.size === wanted) return;
  current?.events.close();
  followed.delete(canvas);
  draw(canvas, null);
  if (!wanted) return;
  const events = new EventSource(`/api/visualizer/events?${new URLSearchParams({ width, height, accent: accent() })}`);
  let pending = null;
  events.addEventListener("visualizer", (event) => {
    const first = !pending;
    pending = JSON.parse(event.data);
    if (first) requestAnimationFrame(() => {
      draw(canvas, pending);
      pending = null;
    });
  });
  followed.set(canvas, { size: wanted, events });
}

function arrange() {
  const sidebar = $("sidebar-visualizer");
  // Combined, the visualizer shows behind the lyrics; else as a panel of its own, where the
  // right sidebar's order puts it.
  if (panel.combined) $("lyrics-panel").prepend(sidebar);
  else $("visualizer-panel").append(sidebar);
  $("visualizer-panel").hidden = !shown.panel || !!panel.combined;
  const order = panel.order || ["queue", "lyrics", "visualizer"];
  const sections = { queue: "queue-panel", lyrics: "lyrics-panel", visualizer: "visualizer-panel" };
  for (const [index, name] of order.entries()) {
    const section = $(sections[name]);
    if (section) section.style.order = String(index * 2);
  }
  if (panel.visualizer_height > 0) $("visualizer-panel").style.setProperty("--visualizer-height", `${panel.visualizer_height}px`);
  $("fullscreen-visualizer").hidden = !shown.fullscreen;
  refresh();
}

function visible(canvas) {
  return !canvas.closest("[hidden]") && canvas.getClientRects().length > 0 && !document.hidden;
}

function refresh() {
  const sidebar = $("sidebar-visualizer"), fullscreen = $("fullscreen-visualizer");
  follow(sidebar, shown.panel && visible(sidebar));
  follow(fullscreen, shown.fullscreen && visible(fullscreen));
}

// The session the streams belong to: they start with it and close with it.
function watch(signal) {
  connected = signal;
  signal.addEventListener("abort", refresh, { once: true });
  readLayout();
  arrange();
}

function init() {
  readLayout();
  arrange();
  const resized = new ResizeObserver(refresh);
  resized.observe($("sidebar-visualizer"));
  resized.observe($("fullscreen-visualizer"));
  new MutationObserver(refresh).observe($("app"), { attributes: true, subtree: true, attributeFilter: ["hidden", "data-fullscreen", "data-right"] });
  document.addEventListener("visibilitychange", refresh);
  // The switches in Preferences and the fullscreen player's display settings.
  document.addEventListener("change", (event) => {
    const setting = event.target?.dataset?.setting;
    if (setting === "/visualizer_panel_visible") shown.panel = event.target.checked;
    else if (setting === "/fullscreen_visualizer_visible") shown.fullscreen = event.target.checked;
    else if (setting === "/right_panel/combined") panel.combined = event.target.checked;
    else return;
    arrange();
  });
}

export { init, watch };
