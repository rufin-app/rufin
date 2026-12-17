import { messages } from "/translations.js";

export function tr(message, values = {}) {
  let text = messages[message] || message;
  for (const [name, value] of Object.entries(values))
    text = text.replaceAll(`{${name}}`, () => String(value));
  return text;
}

const $ = (id) => document.getElementById(id);

const el = (tag, className = "", text = "") => {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
};

// An icon from /icons by its file name, as GTK names it.
const icon = (name) => {
  const node = el("span", "icon");
  setIcon(node, name);
  node.ariaHidden = "true";
  return node;
};

function setIcon(node, name) {
  if (node.dataset.icon === name) return;
  node.dataset.icon = name;
  node.style.setProperty("--icon", `url("/icons/${name}.svg")`);
}

function showFavorite(node, favorite) {
  if (node.getAttribute("aria-pressed") !== String(favorite)) {
    node.setAttribute("aria-pressed", String(favorite));
  }
  setIcon(node.firstElementChild, favorite ? "rufin-heart-filled-symbolic" : "rufin-heart-outline-symbolic");
}

const button = (label, action, name, className = "icon-button") => {
  const node = el("button", className, name ? "" : label);
  node.type = "button";
  node.title = label;
  node.setAttribute("aria-label", label);
  if (name) node.append(icon(name));
  node.addEventListener("click", () => run(action));
  return node;
};

const time = (millis) => {
  const seconds = Math.max(0, Math.floor((millis || 0) / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
};

// The window's one toast, as GTK's. A notice is {title, subtitle, preview_uris, action, open,
// progress}: an operation's card when it has preview_uris (its tracks' artwork), work in
// progress when it has progress (a fraction, or null while unknown). `action` offers one thing
// to do about it ({label, run}); clicking the toast dismisses it and runs `open`.
// A message or card replaces the one shown and goes after 3 s, 5 s with an action or as a card;
// work in progress and standing offers stay under their key, the newest on top, and show again
// once no message covers them; one clicked away stays away until its owner clears it.
let transient = null;
let transientTimer;
const sticky = [];
// Keys whose toast was clicked away: it stays away until its owner clears it.
const dismissed = new Set();
let rendered;
let renderedCovers;
let toastParent;

function showNotice(shown) {
  transient = shown;
  clearTimeout(transientTimer);
  transientTimer = setTimeout(() => {
    if (transient !== shown) return;
    transient = null;
    renderToast();
  }, shown.action || shown.preview_uris ? 5000 : 3000);
  renderToast();
}

function notice(title, { action = null } = {}) {
  showNotice({ title, action });
}

function setSticky(key, shown) {
  if (dismissed.has(key)) return;
  dropSticky(key);
  sticky.push([key, shown]);
  renderToast();
}

function clearSticky(key) {
  dismissed.delete(key);
  dropSticky(key);
  renderToast();
}

function dropSticky(key) {
  const index = sticky.findIndex(([shown]) => shown === key);
  if (index >= 0) sticky.splice(index, 1);
}

// Takes the notice shown out of the toast, which shows the next one.
function takeShown() {
  let shown = transient;
  if (!shown && sticky.length) {
    const [key, top] = sticky.pop();
    dismissed.add(key);
    shown = top;
  }
  transient = null;
  renderToast();
  return shown;
}

// A modal dialog draws over the page, so the toast shows inside the topmost one, in the same
// place.
function placeToast() {
  const toast = $("toast");
  toastParent ??= toast.parentElement;
  const dialogs = document.querySelectorAll("dialog:modal");
  const parent = dialogs[dialogs.length - 1] || toastParent;
  if (toast.parentElement !== parent) parent.append(toast);
}

function renderToast() {
  const toast = $("toast");
  const shown = transient || sticky.at(-1)?.[1] || null;
  placeToast();
  if (shown === rendered) return;
  rendered = shown;
  renderedCovers?.abort();
  toast.hidden = !shown;
  if (!shown) return toast.replaceChildren();
  const parts = [];
  if (shown.preview_uris) {
    renderedCovers = new AbortController();
    const uris = shown.preview_uris;
    const artwork = el("span", "cover toast-cover");
    artwork.append(icon("rufin-symbolic"));
    if (uris.length > 1) {
      artwork.classList.add("cover-mosaic");
      artwork.replaceChildren(...Array.from({ length: 4 }, (_, index) => {
        const tile = el("span", "cover-quadrant");
        tile.append(icon("rufin-symbolic"));
        run(() => cover(tile, uris[index % uris.length], renderedCovers.signal));
        return tile;
      }));
    } else if (uris.length) run(() => cover(artwork, uris[0], renderedCovers.signal));
    parts.push(artwork);
  }
  const text = el("span", "toast-text");
  text.append(el("span", "toast-title", shown.title));
  if (shown.subtitle) text.append(el("small", "toast-subtitle", shown.subtitle));
  parts.push(text);
  if (shown.action) {
    const offer = el("button", shown.offer ? "primary pill" : "text-button", shown.action.label);
    offer.type = "button";
    offer.addEventListener("click", (event) => {
      event.stopPropagation();
      takeShown();
      run(shown.action.run);
    });
    parts.push(offer);
  }
  // An offer goes away by its close button too.
  if (shown.offer) {
    const close = button(tr("Close"), () => takeShown(), "rufin-window-close-symbolic", "icon-button circular");
    close.addEventListener("click", (event) => event.stopPropagation());
    parts.push(close);
  }
  if (shown.progress !== undefined) {
    const bar = el("progress", "toast-progress");
    if (shown.progress !== null) bar.value = shown.progress;
    parts.push(bar);
  }
  toast.classList.toggle("opens", !!shown.open);
  toast.replaceChildren(...parts);
}

async function run(action) {
  try {
    return await action();
  } catch (error) {
    if (error.name !== "AbortError") notice(error.message);
  }
}

function noticeError(message) {
  if (message) notice(message);
}

// A popup opens above its anchor where it fits, else on the roomier side, and grows away from the
// anchor within the window, scrolling once it fills that room, as GTK's popovers do.
function openPopup(popup, anchor, align = "start") {
  popup.style.maxHeight = "";
  popup.showPopover();
  const rect = anchor.getBoundingClientRect();
  const left = align === "end" ? rect.right - popup.offsetWidth : align === "center" ? rect.left + rect.width / 2 - popup.offsetWidth / 2 : rect.left;
  popup.style.left = `${Math.max(8, Math.min(left, innerWidth - popup.offsetWidth - 8))}px`;
  const above = rect.top - 16, below = innerHeight - rect.bottom - 16;
  const up = popup.offsetHeight <= above || (popup.offsetHeight > below && above > below);
  popup.style.top = up ? "auto" : `${rect.bottom + 8}px`;
  popup.style.bottom = up ? `${innerHeight - rect.top + 8}px` : "auto";
  popup.style.maxHeight = `${Math.max(up ? above : below, 0)}px`;
  popup.style.overflowY = "auto";
}

function initDialogs() {
  $("toast").addEventListener("click", () => {
    const open = takeShown()?.open;
    if (open) run(open);
  });
  // The toast moves with the topmost dialog as dialogs open and close.
  document.addEventListener("close", placeToast, true);
  document.addEventListener("toggle", placeToast, true);
  document.querySelectorAll("[data-close]").forEach((node) =>
    node.addEventListener("click", () => {
      const target = $(node.dataset.close);
      if (target.matches("[popover]")) target.hidePopover();
      else target.close();
    }),
  );
  for (const dialog of document.querySelectorAll("dialog:not(#login-dialog)")) {
    dialog.addEventListener("click", (event) => {
      if (event.target !== dialog) return;
      const rect = dialog.getBoundingClientRect();
      if (
        event.clientX < rect.left ||
        event.clientX > rect.right ||
        event.clientY < rect.top ||
        event.clientY > rect.bottom
      )
        dialog.close();
    });
  }
}

const initialAppearance = document.documentElement.dataset.appearance
  ? JSON.parse(document.documentElement.dataset.appearance)
  : { theme: "System", accent: "System", colors: {} };
let savedAppearance = initialAppearance;

// The theme's colors replace the last theme's. A theme names its color scheme; System follows
// the platform's, and its colors pick the scheme's own.
const systemDark = matchMedia("(prefers-color-scheme: dark)");
function applyColors(colors) {
  if (!Object.keys(colors).length) return;
  savedAppearance.colors = colors;
  const root = document.documentElement;
  root.dataset.theme = colors["color-scheme"] ?? (systemDark.matches ? "dark" : "light");
  root.removeAttribute("style");
  for (const [name, value] of Object.entries(colors)) root.style.setProperty(name, value);
  // The bar's accent is lifted or deepened for the style.
  if (document.getElementById("fullscreen-player")?.hidden === false) toneBar();
}

// Motion stays calm while Reduce motion is on or the system asks for it, as GTK's does.
const systemCalm = matchMedia("(prefers-reduced-motion: reduce)");
let reduceMotion = initialAppearance.reduce_motion === true;
function applyMotion(reduce) {
  reduceMotion = reduce;
  document.documentElement.classList.toggle("reduce-motion", reduce || systemCalm.matches);
}
systemCalm.addEventListener("change", () => applyMotion(reduceMotion));
applyMotion(reduceMotion);
const calm = () => document.documentElement.classList.contains("reduce-motion");

// Grids mark favorites' covers, show ratings under the pointer and fit covers as the settings say.
function applyGrids(favoriteBadges, starRatings, fitCovers) {
  document.documentElement.classList.toggle("grid-favorite-badges", favoriteBadges);
  document.documentElement.classList.toggle("grid-star-ratings", starRatings);
  document.documentElement.classList.toggle("fit-covers", fitCovers);
}

function applyAppearance(appearance) {
  savedAppearance = appearance;
  if (appearance.grids) applyGrids(appearance.grids.favorite_badges, appearance.grids.star_ratings, appearance.grids.fit_covers === true);
  applyMotion(appearance.reduce_motion === true);
  applyColors(appearance.colors || {});
  // A page that signed in after it loaded learns its layout here.
  if (appearance.layout) setLayoutSettings(appearance.layout);
}

function initAppearance() {
  applyAppearance(savedAppearance);
  systemDark.addEventListener("change", () => applyColors(savedAppearance.colors || {}));
}

const covers = new Map();

// A cover's frame takes the shape of its picture when covers show whole: the styles read it as
// --shape, on a card's cover and its controls together, on any other cover alone.
function shapeCover(image) {
  if (!image.naturalHeight || image.closest(".cover-quadrant")) return;
  (image.closest(".cover-wrap") ?? image.closest(".cover, .pin-cover"))
    ?.style.setProperty("--shape", image.naturalWidth / image.naturalHeight);
}
document.addEventListener("load", (event) => {
  if (event.target instanceof HTMLImageElement) shapeCover(event.target);
}, true);
document.querySelectorAll(":is(.cover, .pin-cover) > img").forEach(shapeCover);

async function cover(node, uri, signal, preview = null) {
  const query = typeof uri === "string" ? { uri } : uri;
  const identity = JSON.stringify(query);
  let fullReady = node.dataset.coverIdentity === identity && node.dataset.coverFull === "true";
  covers.get(node)?.dispose();
  let request, pixels = 0;
  const entry = { url: null, identity, pixels: 0, dispose };
  // A page read again shows the same covers on new nodes: each takes the picture the node it
  // replaced loaded, rather than showing it again from the preview.
  const replaced = !fullReady && [...covers].find(([other, shown]) => !other.isConnected && shown.url && shown.identity === identity)?.[1];
  if (replaced) {
    [entry.url, entry.pixels, pixels, fullReady] = [replaced.url, replaced.pixels, replaced.pixels, true];
    replaced.url = null;
    replaced.dispose();
    const image = el("img");
    image.alt = "";
    image.src = entry.url;
    node.replaceChildren(image);
  } else if (!fullReady && preview && node.querySelector("img")?.getAttribute("src") !== preview) {
    const image = el("img");
    image.alt = "";
    image.src = preview;
    node.replaceChildren(image);
  } else if (!fullReady && !preview && node.dataset.coverIdentity && node.dataset.coverIdentity !== identity) {
    node.replaceChildren(icon("rufin-symbolic"));
  }
  node.dataset.coverIdentity = identity;
  node.dataset.coverFull = String(fullReady);
  const resize = new ResizeObserver(() => {
    const size = physicalSize();
    if (!query.original && size > pixels) run(() => load(size));
  });
  function physicalSize() {
    const bounds = node.getBoundingClientRect();
    return Math.max(1, Math.ceil(Math.max(bounds.width, bounds.height) * devicePixelRatio));
  }
  // An aborted page stops loading its covers but keeps their pictures, which the page read
  // again in its place takes over; releaseCovers lets go of the ones nothing took.
  function stop() {
    request?.abort();
    resize.disconnect();
  }
  function dispose() {
    stop();
    signal.removeEventListener("abort", stop);
    if (entry.url) URL.revokeObjectURL(entry.url);
    if (covers.get(node) === entry) covers.delete(node);
  }
  async function load(size) {
    pixels = entry.pixels = size;
    request?.abort();
    request = new AbortController();
    const requestSignal = AbortSignal.any([signal, request.signal]);
    try {
      const response = await fetch(`/api/artwork?${new URLSearchParams({ ...query, size })}`, { signal: requestSignal });
      if (!response.ok) return fullReady || !!preview;
      const image = el("img");
      const url = URL.createObjectURL(await response.blob());
      image.alt = "";
      image.src = url;
      try { await image.decode(); }
      catch { URL.revokeObjectURL(url); return fullReady || !!preview; }
      if (requestSignal.aborted || !node.isConnected) {
        URL.revokeObjectURL(url);
        return false;
      }
      if (entry.url) URL.revokeObjectURL(entry.url);
      entry.url = url;
      fullReady = true;
      node.dataset.coverFull = "true";
      node.replaceChildren(image);
      shapeCover(image);
      return true;
    } catch (error) {
      if (requestSignal.aborted) throw error;
      return fullReady || !!preview;
    }
  }
  covers.set(node, entry);
  signal.addEventListener("abort", stop, { once: true });
  resize.observe(node);
  if (replaced && (query.original || physicalSize() <= pixels)) return true;
  return load(physicalSize());
}

function releaseCovers() {
  for (const [node, entry] of covers)
    if (!node.isConnected) entry.dispose();
}

// A single cover plays when `animated` and it is an animated image; a mosaic's quadrants stay still.
async function coverGroup(node, query, count, signal, previews = [], animated = false) {
  node.classList.toggle("cover-mosaic", count > 1);
  if (count <= 1) {
    const single = typeof query === "string" ? { uri: query } : query;
    return cover(node, animated ? { ...single, animated: true } : query, signal, previews[0]);
  }
  let tiles = [...node.children].filter((tile) => tile.classList.contains("cover-quadrant"));
  if (tiles.length !== 4) {
    node.replaceChildren();
    tiles = Array.from({ length: 4 }, () => {
      const tile = el("span", "cover-quadrant");
      tile.append(icon("rufin-symbolic"));
      node.append(tile);
      return tile;
    });
  }
  await Promise.all(tiles.map((tile, index) =>
    cover(tile, { ...query, part: index % count }, signal, previews[index % count])));
}

// GTK's shell sizes (crates/ui/src/shell/shell/layout.rs, player/bottom.rs and player/mod.rs).
const RAIL = 72, GAP = 8, MIN_MAIN = 450, MIN_LEFT = 210, MAX_LEFT = 400, MIN_RIGHT = 250,
  MAX_RIGHT = 500, NARROW_BAR = 708, TRANSPORT = 308, MINI_WIDTH = 360, MINI_HEIGHT = 240;
const appLayout = (() => {
  try { return JSON.parse($("app").dataset.layout); } catch { return {}; }
})();
// Width over height of the video whose picture shows, as GTK's cover takes its shape; null while
// none shows.
let videoRatio = null;
function setVideoRatio(ratio) {
  const next = ratio > 0 && Number.isFinite(ratio) ? ratio : null;
  if (next === videoRatio) return;
  videoRatio = next;
  applyLayout();
}

// The sidebar and queue toggles of this browser, over the profile GTK's settings choose.
let toggled = {};
try { toggled = JSON.parse(localStorage.getItem("rufin-layout")) || {}; } catch {}
const saveToggled = () => { try { localStorage.setItem("rufin-layout", JSON.stringify(toggled)); } catch {} };

// GTK's resolve_layout: the profile's sidebars, narrowed until the page keeps 450px.
function resolveLayout(width) {
  width = Math.max(width, MIN_MAIN);
  const narrow = appLayout.narrow_enabled && width < (appLayout.narrow_threshold ?? 1300);
  const profile = {
    ...((narrow ? appLayout.narrow_profile : appLayout.default_profile) || { left_sidebar: "Full", right_sidebar: "Visible" }),
    ...toggled,
  };
  const preferredLeft = Math.min(MAX_LEFT, Math.max(MIN_LEFT, appLayout.preferred_left_sidebar_width || 230));
  const preferredRight = appLayout.preferred_right_sidebar_width || 300;
  let left = profile.left_sidebar;
  let leftWidth = left === "Full" ? preferredLeft : left === "Compact" ? RAIL : 0;
  let right = profile.right_sidebar === "Visible";
  let rightWidth = 0;
  const fitRight = (mode, size) => {
    const available = width - size - (mode === "Hidden" ? 0 : GAP) - MIN_MAIN - GAP;
    return available >= MIN_RIGHT ? Math.min(available, Math.min(MAX_RIGHT, Math.max(MIN_RIGHT, preferredRight))) : null;
  };
  if (right) {
    const fitted = fitRight(left, leftWidth);
    const compact = left === "Full" ? fitRight("Compact", RAIL) : null;
    if (fitted != null) rightWidth = fitted;
    else if (compact != null) [left, leftWidth, rightWidth] = ["Compact", RAIL, compact];
    else right = false;
  }
  if (!right && left === "Full") {
    const available = width - MIN_MAIN - GAP;
    if (available >= MIN_LEFT) leftWidth = Math.min(preferredLeft, available);
    else [left, leftWidth] = ["Compact", RAIL];
  }
  if (left === "Compact" && width - leftWidth - GAP < MIN_MAIN) [left, leftWidth, right] = ["Hidden", 0, false];
  return { left: left.toLowerCase(), leftWidth, right, rightWidth };
}

// What the desktop row shows at this width: the actions beside the volume and the seek bar's width.
function barLayout(width) {
  const side = (width - 16 - TRANSPORT) / 2;
  const action = (count) => 192 + 34 * count;
  return {
    actions: side >= action(2) ? "queue" : side >= action(1) ? "favorite" : "volume",
    // A running sleep timer shows its time left where the pill fits beside every action.
    sleepLabel: side >= action(2) + 64,
    progress: Math.max(140, Math.min(140 + ((width - NARROW_BAR) * 95) / 300, width - 16 - 2 * action(0) - 72)),
  };
}

// GTK's controls_row: how many extras join the controls layout's five on its button row, a pair
// at a time, and the gap there, narrower where the row is tight.
function controlsRow(width) {
  const gap = (extras) => Math.min(8, (width - 36 * (4 + extras) - 44) / (4 + extras));
  const up = [6, 4, 2].find((extras) => gap(extras) >= 0) ?? 0;
  return { up, gap: Math.max(0, gap(up)) };
}

// Volume, favorite and the extras sit where each layout keeps them, as GTK's
// place_bottom_player_seek_buttons moves them: in the desktop row's actions, beside previous and
// next in the compact layout, volume in shuffle's place on the strip, and in the controls layout
// the first `up` on the button row and the rest at the ends of the seek bar's row.
let placed = "";
function placeBarButtons(bar, up) {
  if (placed === `${bar}:${up}`) return;
  placed = `${bar}:${up}`;
  const row = document.querySelector(".transport-buttons");
  const seekRow = document.querySelector(".seek-row");
  const volumeBox = document.querySelector(".volume");
  const extras = ["auto-dj", "mix-buttons", "sleep-timer-button", "playback-settings-button", "mute", "current-favorite"].map($);
  const [dj, mix, sleep, settings, volume, favorite] = extras;
  row.prepend(dj);
  row.append(mix);
  document.querySelector(".player-actions").prepend(sleep, settings);
  volumeBox.prepend(favorite);
  volumeBox.insertBefore(volume, $("volume"));
  if (bar === "compact") {
    row.prepend(volume);
    row.append(favorite);
  } else if (bar === "strip") row.prepend(volume);
  else if (bar === "controls") {
    const raised = (button) => extras.indexOf(button) < up;
    const start = [sleep, volume, dj], end = [mix, favorite, settings];
    row.prepend(...start.filter(raised));
    row.append(...end.filter(raised));
    seekRow.prepend(...start.filter((button) => !raised(button)));
    seekRow.append(...end.filter((button) => !raised(button)));
  }
}

// The fullscreen player, as GTK's: the page's header and bar stay, and the stage between them
// holds the cover block, the lyrics and the queue panel, which Lyrics and Queue open and close.
// Which are open is the stored arrangement every client shares. The bar's narrow form shows one
// of them at a time, under the strip.
const pane = { lyrics: true, queue: true, ...(appLayout.fullscreen_pane || {}) };
// The queue pane at the stage's end, 8 px from the window's edge and 16 px from the rest.
const queueWidth = (width) => Math.min(400, width - 400);
// The rest holds the cover block and the lyrics side by side from this width, with this padding
// at each side and this gap between them; under it the cover gives way to the strip.
const BESIDE = 700, SIDE = 48, BETWEEN = 40;
const queuePanel = $("queue-panel");
const hasLyrics = () => appLayout.fullscreen_lyrics !== false;
const lyricsUnder = () => appLayout.fullscreen_lyrics_under === true;
// The pane opened last, which a window narrowed into the narrow form keeps; Queue when unknown.
let openedLast = null;

function arrangement(width) {
  const narrow = width < NARROW_BAR;
  const lyrics = hasLyrics() && pane.lyrics;
  // Under the cover, the lyrics stay in the cover block, which is placed as with Lyrics off.
  const under = lyrics && lyricsUnder();
  const beside = lyrics && !under;
  const rest = width - (pane.queue && !narrow ? queueWidth(width) + 16 : 0);
  const shape = narrow ? (beside || pane.queue ? "strip" : "cover") : !beside ? "cover" : rest >= BESIDE ? "beside" : "strip";
  return { narrow, lyrics, under, queue: pane.queue, rest, shape };
}

function storePane() {
  void import("./connection.js").then(({ api }) =>
    api("/preferences", "POST", { operation: "set", path: "/fullscreen_pane", value: { lyrics: pane.lyrics, queue: pane.queue } }).catch(() => {}),
  );
}

// Opening or closing a pane slides the cover block between its places while the pane fades in
// or out where it stands, together; a resize snaps.
const PANE_MOTION = { duration: 250, easing: "ease-out" };
function savePane() {
  const section = $("fullscreen-player"), block = $("fullscreen-block");
  const panes = [$("fullscreen-lyrics"), $("fullscreen-queue"), $("fullscreen-strip")];
  const before = block.offsetWidth && block.getBoundingClientRect();
  const was = panes.map((node) => node.offsetWidth && node.getBoundingClientRect());
  applyLayout();
  storePane();
  if (calm() || section.hidden) return;
  const after = block.offsetWidth && block.getBoundingClientRect();
  if (before && after && (before.left !== after.left || before.top !== after.top))
    block.animate([{ transform: `translate(${before.left - after.left}px, ${before.top - after.top}px)` }, { transform: "none" }], PANE_MOTION);
  for (const [index, node] of panes.entries()) {
    const rect = was[index];
    if (!rect && node.offsetWidth) node.animate([{ opacity: 0 }, { opacity: 1 }], PANE_MOTION);
    else if (rect && !node.offsetWidth) {
      // A closing pane stays where it stood while it fades.
      Object.assign(node.style, { left: `${rect.left}px`, top: `${rect.top}px`, width: `${rect.width}px`, height: `${rect.height}px` });
      node.toggleAttribute("data-leaving", true);
      node.animate([{ opacity: 1 }, { opacity: 0 }], PANE_MOTION).finished.finally(() => {
        node.removeAttribute("data-leaving");
        for (const property of ["left", "top", "width", "height"]) node.style.removeProperty(property);
      });
    }
  }
}

// A toggle opens its pane or closes it; in the narrow form opening one closes the other.
function togglePane(name) {
  pane[name] = !pane[name];
  if (pane[name]) {
    openedLast = name;
    if ($("app").clientWidth < NARROW_BAR) pane[name === "lyrics" ? "queue" : "lyrics"] = false;
  }
  savePane();
}

// With Dynamic background on, the bar's accent is the colour the background is toned from: the
// cover's, mixed toward the text (toward black on the light style) until it reads at 3:1 on the
// toned background, with Play's icon black or white, whichever reads on it.
const probe = Object.assign(document.createElement("canvas"), { width: 16, height: 16 });
const paint = probe.getContext("2d", { willReadFrequently: true });
const rgb = (color) => {
  paint.clearRect(0, 0, 1, 1);
  paint.fillStyle = color;
  paint.fillRect(0, 0, 1, 1);
  return [...paint.getImageData(0, 0, 1, 1).data.slice(0, 3)];
};
const luminance = (color) => {
  const [r, g, b] = color.map((value) => (value /= 255) <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a, b) => {
  const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (high + 0.05) / (low + 0.05);
};
const mix = (a, b, share) => a.map((value, index) => Math.round(value + (b[index] - value) * share));
function toneBar() {
  const app = $("app"), section = $("fullscreen-player");
  const image = $("fullscreen-backdrop").querySelector("img");
  let cover = null;
  if (section.dataset.background && image?.complete && image.naturalWidth)
    try {
      paint.clearRect(0, 0, 16, 16);
      paint.drawImage(image, 0, 0, 16, 16);
      const data = paint.getImageData(0, 0, 16, 16).data;
      cover = [0, 1, 2].map((channel) => {
        let sum = 0;
        for (let index = channel; index < data.length; index += 4) sum += data[index];
        return Math.round(sum / 256);
      });
    } catch {
      cover = null;
    }
  app.toggleAttribute("data-bar-accent", !!cover);
  if (!cover) return;
  const light = document.documentElement.dataset.theme === "light";
  const toned = mix(rgb(getComputedStyle(section).backgroundColor), cover, light ? 0.45 : 0.22);
  const toward = light ? [0, 0, 0] : rgb(getComputedStyle(document.body).color);
  let accent = cover;
  for (let step = 1; step <= 20 && contrast(accent, toned) < 3; step++) accent = mix(cover, toward, step / 20);
  app.style.setProperty("--bar-accent", `rgb(${accent.join(" ")})`);
  app.style.setProperty("--bar-accent-fg", contrast(accent, [0, 0, 0]) >= contrast(accent, [255, 255, 255]) ? "black" : "white");
}

// Where the cover block, the strip, the lyrics and the queue sit at this width, and the cover's
// size: the height the names leave, up to the block's width. A window narrowed into the narrow
// form with both open keeps the one opened last.
function applyFullscreen(width) {
  const section = $("fullscreen-player");
  let at = arrangement(width);
  if (at.narrow && at.lyrics && at.queue) {
    pane[openedLast === "lyrics" ? "queue" : "lyrics"] = false;
    storePane();
    at = arrangement(width);
  }
  const host = $(at.under ? "fullscreen-under" : "fullscreen-lyrics");
  if ($("lyrics-panel").parentElement !== host) host.append($("lyrics-panel"));
  section.dataset.form = at.narrow ? "narrow" : "bar";
  section.dataset.shape = at.shape;
  section.toggleAttribute("data-lyrics", at.lyrics && !at.under);
  section.toggleAttribute("data-under", at.under && at.shape === "cover");
  section.toggleAttribute("data-queue", at.queue);
  // Close and Lyrics take the bar's now-playing seat, or the narrow form's row above the bar.
  const seat = at.narrow ? $("fullscreen-row") : document.querySelector(".player-track");
  if ($("close-fullscreen").parentElement !== seat) seat.prepend($("close-fullscreen"), $("fullscreen-lyrics-toggle"));
  $("fullscreen-lyrics-toggle").hidden = !hasLyrics();
  $("fullscreen-lyrics-toggle").setAttribute("aria-pressed", String(at.lyrics));
  $("fullscreen-queue-toggle").setAttribute("aria-pressed", String(at.queue));
  // A video wider than tall widens the block to its shape at the cover's height, up to three
  // fifths of the room beside the lyrics or all of it alone, as GTK's block_width.
  const wide = videoRatio > 1 ? videoRatio : null;
  const room = at.rest - 2 * SIDE - BETWEEN;
  let block = Math.round(Math.max(240, Math.min(440, 0.42 * room)));
  if (wide) block = Math.round(Math.max(block, Math.min(block * wide, at.shape === "beside" ? room * 0.6 : at.rest - 2 * SIDE)));
  section.style.setProperty("--queue-width", `${queueWidth(width)}px`);
  section.style.setProperty("--block-width", `${block}px`);
  section.style.setProperty("--lyrics-width", `${Math.min(720, at.rest - 2 * SIDE - BETWEEN - block)}px`);
  const height = $("fullscreen-stage").clientHeight;
  const names = section.querySelector(".fullscreen-details").offsetHeight;
  // The lyrics under the names keep today's height for them.
  const under = Math.round(Math.max(132, height * 0.3));
  const below = at.under && at.shape === "cover" ? under + 18 : 0;
  const widest = at.narrow ? Math.min(440, width - 72) : block;
  section.style.setProperty("--under-height", `${under}px`);
  const cover = Math.max(96, Math.floor(Math.min(widest, height - names - below - 56)));
  // A video keeps its shape: as tall as the cover, as long as its width fits the block.
  const tall = wide ? Math.min(cover, Math.floor(widest / wide)) : cover;
  section.style.setProperty("--cover-size", `${cover}px`);
  section.style.setProperty("--cover-width", `${wide ? Math.round(tall * wide) : cover}px`);
  section.style.setProperty("--cover-height", `${tall}px`);
  toneBar();
}

// The queue panel and the lyrics move into the fullscreen player while it shows, as GTK's do.
// How long the cover travels between the bar and the player, and its easing, as on GTK.
const COVER_FLIGHT = { duration: 380, easing: "cubic-bezier(0.3, 0, 0.15, 1)" };
// Moves `node` from where `from` stood to its own place, or the other way round.
function fly(node, from, back = false) {
  const to = node.getBoundingClientRect();
  if (calm() || !from.width || !to.width) return null;
  const moved = `translate(${from.left - to.left}px, ${from.top - to.top}px) scale(${from.width / to.width}, ${from.height / to.height})`;
  const frames = [{ transform: moved, transformOrigin: "0 0" }, { transform: "none", transformOrigin: "0 0" }];
  return node.animate(back ? frames.reverse() : frames, COVER_FLIGHT);
}

function openFullscreen() {
  const section = $("fullscreen-player");
  if (!section.hidden) return;
  // Only the cover moves: it leaves the bar and grows into the stage while the rest fades in.
  const bar = $("mini-cover").getBoundingClientRect();
  $("fullscreen-queue").append(queuePanel);
  $("right-panel").classList.remove("open");
  section.hidden = false;
  $("app").toggleAttribute("data-fullscreen", true);
  applyLayout();
  if (!calm()) section.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 240, easing: "ease-out" });
  fly($("fullscreen-cover"), bar);
  wakeFullscreen();
}

// GTK's wake_fullscreen_player: the header and the bar fade once the pointer and the keys have
// rested for the chosen time, and any movement, press, scroll or key brings them back.
let idleTimer = 0;
function wakeFullscreen() {
  clearTimeout(idleTimer);
  const app = $("app"), seconds = Number($("fullscreen-player").dataset.autoHide);
  app.removeAttribute("data-fullscreen-idle");
  if (!seconds || !app.hasAttribute("data-fullscreen") || app.dataset.mini) return;
  idleTimer = setTimeout(() => app.toggleAttribute("data-fullscreen-idle", true), seconds * 1000);
}
// While they are faded, the first press or tap only wakes them: it never reaches the control
// under it, nor does the click that follows.
addEventListener("pointerdown", (event) => {
  if (!$("app").hasAttribute("data-fullscreen-idle")) return;
  event.preventDefault();
  event.stopPropagation();
  const swallow = new AbortController();
  addEventListener("click", (click) => {
    click.preventDefault();
    click.stopPropagation();
    swallow.abort();
  }, { capture: true, signal: swallow.signal });
  setTimeout(() => swallow.abort(), 1000);
  wakeFullscreen();
}, { capture: true });
for (const type of ["pointermove", "pointerdown", "wheel", "keydown"])
  addEventListener(type, wakeFullscreen, { capture: true, passive: true });

function closeFullscreen() {
  const section = $("fullscreen-player");
  if (section.hidden || section.dataset.closing) return;
  const done = () => {
    delete section.dataset.closing;
    section.hidden = true;
    $("mini-cover").style.visibility = "";
    $("queue-lyrics-divider").before(queuePanel);
    $("right-panel").append($("lyrics-panel"));
    applyLayout();
  };
  // The header's slots and the bar's seat return at once; the cover travels to the bar while
  // the player fades.
  $("fullscreen-row").prepend($("close-fullscreen"), $("fullscreen-lyrics-toggle"));
  $("app").removeAttribute("data-fullscreen");
  wakeFullscreen();
  const flight = fly($("fullscreen-cover"), $("mini-cover").getBoundingClientRect(), true);
  if (!flight) return done();
  section.dataset.closing = "true";
  $("mini-cover").style.visibility = "hidden";
  section.animate([{ opacity: 1 }, { opacity: 0 }], { duration: COVER_FLIGHT.duration, easing: "ease-out" });
  flight.finished.then(done, done);
}

function applyLayout() {
  const app = $("app");
  // Rows mark their videos while Show video is on.
  document.documentElement.classList.toggle("no-video", appLayout.show_video === false);
  // The bar's cover widens to a wide video's shape, up to the widest GTK's does.
  if (videoRatio > 1) $("mini-cover").style.setProperty("--cover-ratio", String(Math.min(videoRatio, appLayout.bar_video_widest || 16 / 9)));
  else $("mini-cover").style.removeProperty("--cover-ratio");
  const width = app.clientWidth - 2 * GAP;
  const mini = innerHeight < MINI_HEIGHT ? "short" : innerWidth < MINI_WIDTH ? "tall" : null;
  const layout = resolveLayout(width);
  const bar = barLayout(app.clientWidth);
  const fullscreen = !mini && !$("fullscreen-player").hidden;
  const narrow = !mini && app.clientWidth < NARROW_BAR;
  // GTK's bottom_player_layout: the fullscreen player's narrow form takes the controls layout.
  const kind = mini === "short" ? "strip" : mini || (narrow && fullscreen) ? "controls" : narrow ? "compact" : "desktop";
  const transport = Math.max(app.clientWidth - 16, 220);
  const row = controlsRow(transport);
  placeBarButtons(kind, row.up);
  if (mini) app.dataset.mini = mini;
  else delete app.dataset.mini;
  $("mini-title").hidden = !mini;
  app.dataset.left = layout.left;
  app.dataset.right = layout.right ? "visible" : "hidden";
  app.dataset.bar = kind;
  app.toggleAttribute("data-narrow", narrow);
  // In the fullscreen player a tight end folds the volume slider away, as the narrow bars do,
  // so Favorite and Queue stay.
  const folded = fullscreen && kind === "desktop" && bar.actions !== "queue";
  app.dataset.actions = folded ? "queue" : bar.actions;
  app.toggleAttribute("data-volume-folded", folded);
  app.toggleAttribute("data-sleep-label", kind === "desktop" && bar.sleepLabel);
  // The controls layout's seek bar gives way to the buttons beside it.
  app.toggleAttribute("data-seek-hidden", kind === "controls" && transport < (6 - row.up) * 34 + 132);
  app.style.setProperty("--controls-gap", `${row.gap}px`);
  app.style.setProperty("--left-w", `${layout.leftWidth || Math.min(appLayout.preferred_left_sidebar_width || 230, MAX_LEFT)}px`);
  app.style.setProperty("--right-w", `${layout.rightWidth}px`);
  app.style.setProperty("--progress-width", `${bar.progress}px`);
  app.style.setProperty("--player-height", `${document.querySelector(".player").offsetHeight + GAP}px`);
  if (fullscreen) applyFullscreen(app.clientWidth);
  if (layout.left !== "hidden") $("navigation").classList.remove("open");
  if (layout.right) $("right-panel").classList.remove("open");
  const sidebarLabel = tr({ full: "Collapse sidebar", compact: "Expand sidebar", hidden: "Show sidebar" }[layout.left]);
  for (const node of [$("sidebar-toggle")]) {
    node.title = sidebarLabel;
    node.setAttribute("aria-label", sidebarLabel);
  }
  $("menu-sidebar").lastElementChild.textContent = tr(layout.left === "full" ? "Collapse sidebar" : "Expand sidebar");
  const rightShown = layout.right || $("right-panel").classList.contains("open");
  // In the fullscreen player the bar's sidebar button is Queue, which opens the queue pane.
  const queueButton = fullscreen && kind === "desktop";
  const rightLabel = tr(queueButton ? "Queue" : rightShown ? "Hide sidebar" : "Show sidebar");
  const toggle = $("toggle-right");
  toggle.title = rightLabel;
  toggle.setAttribute("aria-label", rightLabel);
  if (queueButton) {
    toggle.removeAttribute("aria-expanded");
    toggle.setAttribute("aria-pressed", String(pane.queue));
  } else {
    toggle.removeAttribute("aria-pressed");
    toggle.setAttribute("aria-expanded", String(rightShown));
  }
  setIcon(toggle.firstElementChild, queueButton ? "rufin-queue-symbolic" : rightShown ? "rufin-sidebar-collapse-right-symbolic" : "rufin-sidebar-expand-right-symbolic");
}

// The layout settings Preferences just saved.
function setLayoutSettings(layout) {
  Object.assign(appLayout, layout);
  if (layout.fullscreen_pane) Object.assign(pane, layout.fullscreen_pane);
  applyLayout();
}

function toggleLeft() {
  if ($("app").dataset.left === "hidden") $("navigation").classList.toggle("open");
  else {
    toggled.left_sidebar = $("app").dataset.left === "full" ? "Compact" : "Full";
    saveToggled();
  }
  applyLayout();
}

function toggleRight() {
  // In the fullscreen player it is Queue.
  if (!$("fullscreen-player").hidden && !$("app").dataset.mini) return togglePane("queue");
  const panel = $("right-panel");
  if ($("app").dataset.right === "visible") toggled.right_sidebar = "Hidden";
  else if (toggled.right_sidebar === "Hidden") delete toggled.right_sidebar;
  else panel.classList.toggle("open");
  saveToggled();
  applyLayout();
  if ($("app").dataset.right === "hidden" && toggled.right_sidebar !== "Hidden" && !panel.classList.contains("open"))
    panel.classList.add("open");
  applyLayout();
}

function initLayout() {
  const divider = $("queue-lyrics-divider");
  const panel = $("right-panel");
  const resize = (percent) => {
    percent = Math.max(10, Math.min(90, percent));
    panel.style.setProperty("--queue-share", percent);
    panel.style.setProperty("--lyrics-share", 100 - percent);
    divider.setAttribute("aria-valuenow", Math.round(percent));
  };
  divider.addEventListener("pointerdown", (event) => {
    if (event.button === 0) {
      event.preventDefault();
      divider.blur();
      divider.setPointerCapture(event.pointerId);
    }
  });
  divider.addEventListener("pointermove", (event) => {
    if (!divider.hasPointerCapture(event.pointerId)) return;
    const top = queuePanel.getBoundingClientRect().top;
    const height =
      panel.getBoundingClientRect().bottom - top - divider.offsetHeight;
    resize(((event.clientY - top) / height) * 100);
  });
  divider.addEventListener("keydown", (event) => {
    const step = { ArrowUp: -5, ArrowDown: 5, Home: -100, End: 100 }[event.key];
    if (step == null) return;
    event.preventDefault();
    resize(Number(divider.getAttribute("aria-valuenow")) + step);
  });

  for (const [id, toggle] of [["sidebar-toggle", toggleLeft], ["menu-sidebar", toggleLeft], ["toggle-right", toggleRight]])
    $(id).addEventListener("click", (event) => {
      event.preventDefault();
      $("main-menu").hidePopover?.();
      toggle();
    });
  $("close-right").addEventListener("click", (event) => {
    event.preventDefault();
    if ($("app").dataset.right === "visible") toggleRight();
    else panel.classList.remove("open");
    applyLayout();
  });
  document.addEventListener("pointerdown", (event) => {
    if (event.target.closest("dialog, [popover]")) return;
    if (panel.classList.contains("open") && !event.target.closest("#right-panel, #toggle-right")) {
      panel.classList.remove("open");
      applyLayout();
    }
    if ($("navigation").classList.contains("open") && !event.target.closest("#navigation, #sidebar-toggle"))
      $("navigation").classList.remove("open");
  });
  $("toggle-fullscreen").addEventListener("click", () => {
    $("main-menu").hidePopover();
    if (document.fullscreenElement) document.exitFullscreen();
    else document.documentElement.requestFullscreen?.();
  });
  $("open-about").addEventListener("click", () => {
    $("main-menu").hidePopover();
    $("about-dialog").showModal();
  });
  for (const [anchor, popup] of [["main-menu-button", "main-menu"], ["sleep-timer-button", "sleep-timer"], ["playback-settings-button", "playback-settings"], ["playback-bit-perfect-tip-button", "playback-bit-perfect-tip"]]) {
    $(anchor).removeAttribute("popovertarget");
    $(anchor).addEventListener("click", () => {
      if ($(popup).matches(":popover-open")) $(popup).hidePopover();
      else openPopup($(popup), $(anchor), anchor === "main-menu-button" ? "end" : "center");
    });
  }
  // A tip opens over its button, wherever its row is.
  for (const button of document.querySelectorAll("[data-tip]")) {
    button.removeAttribute("popovertarget");
    button.addEventListener("click", () => {
      const tip = $(button.dataset.tip);
      if (tip.matches(":popover-open")) tip.hidePopover();
      else openPopup(tip, button, "center");
    });
  }
  new ResizeObserver(applyLayout).observe($("app"));
  addEventListener("resize", applyLayout);
  applyLayout();
}

function init() {
  document.addEventListener("pointerdown", (event) => {
    for (const row of document.querySelectorAll(".controls-visible")) {
      if (!row.contains(event.target)) row.classList.remove("controls-visible");
    }
  });
  initDialogs();
  initAppearance();
  initLayout();
}

// GTK's text slide: text wider than its room slides to its end and back once, pausing two
// seconds at each end, at 1.1 line heights a second, with its cut edges faded; a pointer over
// it slides it again. Reduced motion keeps the ellipsis.
const SLIDE_PAUSE = 2000;
const slides = new WeakMap();

function slideFade(node) {
  const overflow = node.scrollWidth - node.clientWidth;
  node.style.setProperty("--fade-start", node.scrollLeft > 1 ? "24px" : "0px");
  node.style.setProperty("--fade-end", overflow > 1 && node.scrollLeft < overflow - 1 ? "24px" : "0px");
}

function startSlide(node, state) {
  cancelAnimationFrame(state.frame);
  state.frame = requestAnimationFrame((start) => {
    node.scrollLeft = 0;
    slideFade(node);
    const overflow = node.scrollWidth - node.clientWidth;
    if (overflow <= 1 || !node.isConnected || calm()) return;
    const speed = (parseFloat(getComputedStyle(node).fontSize) * 1.2 * 1.1) / 1000;
    const travel = overflow / speed;
    const step = (now) => {
      const elapsed = now - start;
      if (elapsed >= 2 * (SLIDE_PAUSE + travel) || !node.isConnected) {
        node.scrollLeft = 0;
        slideFade(node);
        state.completed = true;
        return;
      }
      node.scrollLeft =
        elapsed < SLIDE_PAUSE ? 0
        : elapsed < SLIDE_PAUSE + travel ? (elapsed - SLIDE_PAUSE) * speed
        : elapsed < 2 * SLIDE_PAUSE + travel ? overflow
        : overflow - (elapsed - 2 * SLIDE_PAUSE - travel) * speed;
      slideFade(node);
      state.frame = requestAnimationFrame(step);
    };
    state.frame = requestAnimationFrame(step);
  });
}

// Slides `node`'s text once from the start, as GTK does for new text; a new size starts a slide
// that has not finished again.
function slideText(node) {
  let state = slides.get(node);
  if (!state) {
    state = { frame: 0, completed: false };
    slides.set(node, state);
    node.classList.add("text-slide");
    node.addEventListener("pointerenter", () => {
      if (state.completed) {
        state.completed = false;
        startSlide(node, state);
      }
    });
    new ResizeObserver(() => (state.completed ? slideFade(node) : startSlide(node, state))).observe(node);
  }
  state.completed = false;
  startSlide(node, state);
}

// The genres follow the facts on one line. Those that do not fit go under +n (› when none
// fits), which opens them onto further lines; ‹ closes them again.
function fitGenres(row) {
  const more = row.querySelector(".detail-genre-more");
  if (!more) return;
  const chips = [...row.querySelectorAll(".detail-genre-chip:not(.detail-genre-more)")];
  for (const chip of chips) chip.hidden = false;
  more.hidden = true;
  row.classList.remove("open");
  // The facts keep their width while the genres are counted, then give way to +n.
  row.classList.add("fitting");
  const fits = () => row.scrollWidth <= row.clientWidth;
  if (fits()) {
    delete row.dataset.open;
  } else if (row.dataset.open) {
    more.hidden = false;
    more.replaceChildren(icon("rufin-go-previous-symbolic"));
    row.classList.add("open");
  } else {
    more.hidden = false;
    let shown = chips.length;
    while (shown > 0 && !fits()) {
      chips[--shown].hidden = true;
      more.textContent = `+${chips.length - shown}`;
    }
    if (!shown) more.replaceChildren(icon("rufin-go-next-symbolic"));
  }
  row.classList.remove("fitting");
}

function bindGenres(row) {
  const more = row.querySelector(".detail-genre-more");
  if (!more) return;
  more.addEventListener("click", () => {
    if (row.dataset.open) delete row.dataset.open;
    else row.dataset.open = "true";
    fitGenres(row);
  });
  new ResizeObserver(() => fitGenres(row)).observe(row);
}

function bindHoverControls(row) {
  if (!row.querySelector(".cover-controls, .pin-controls")) return;
  let revealTouch = false;
  let pointerType = "mouse";
  row.addEventListener("pointerenter", (event) => {
    if (event.pointerType === "mouse") {
      pointerType = "mouse";
      row.classList.add("controls-visible");
    }
  });
  row.addEventListener("pointerleave", (event) => {
    if (event.pointerType === "mouse") row.classList.remove("controls-visible");
  });
  row.addEventListener("pointerdown", (event) => {
    pointerType = event.pointerType;
    if (event.pointerType === "mouse") return;
    revealTouch = !row.classList.contains("controls-visible");
    row.classList.add("controls-visible");
  });
  row.addEventListener("pointercancel", () => {
    revealTouch = false;
    row.classList.remove("controls-visible");
  });
  row.addEventListener(
    "click",
    (event) => {
      if (revealTouch) {
        revealTouch = false;
        event.preventDefault();
        event.stopImmediatePropagation();
        return;
      }
      if (
        event.detail &&
        event.target.closest(".cover-controls button, .pin-controls button")
      ) {
        event.target.closest("button").blur();
        if (pointerType !== "mouse") row.classList.remove("controls-visible");
      }
    },
    true,
  );
  row.addEventListener("focusin", (event) => {
    if (event.target.matches(":focus-visible"))
      row.classList.add("controls-visible");
  });
  row.addEventListener("focusout", (event) => {
    if (
      !row.contains(event.relatedTarget) &&
      (pointerType !== "mouse" || !row.matches(":hover"))
    )
      row.classList.remove("controls-visible");
  });
}

export {
  $,
  appLayout,
  setVideoRatio,
  setLayoutSettings,
  openFullscreen,
  closeFullscreen,
  wakeFullscreen,
  toneBar,
  togglePane,
  slideText,
  bindGenres,
  button,
  el,
  icon,
  notice,
  noticeError,
  showNotice,
  setSticky,
  clearSticky,
  openPopup,
  run,
  setIcon,
  showFavorite,
  time,
  applyAppearance,
  applyGrids,
  applyMotion,
  calm,
  initialAppearance,
  applyColors,
  cover,
  coverGroup,
  covers,
  releaseCovers,
  bindHoverControls,
  init,
};
