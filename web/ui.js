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
    const offer = el("button", "text-button", shown.action.label);
    offer.type = "button";
    offer.addEventListener("click", (event) => {
      event.stopPropagation();
      takeShown();
      run(shown.action.run);
    });
    parts.push(offer);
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

// An open fullscreen player's close and view toggles take the track's seat in the desktop row,
// and a row of their own above the narrow bars, as GTK's host_view_switcher moves them.
function hostViewSwitcher(open, desktop) {
  const host = desktop ? document.querySelector(".player-track") : $("fullscreen-tabs");
  if ($("close-fullscreen").parentElement !== host) host.prepend($("close-fullscreen"), $("fullscreen-views"));
  $("fullscreen-tabs").hidden = !open || desktop;
}

// The fullscreen player, as GTK's: the cover with one view beside it, the cover alone, or the
// view alone, which is all a window under 800px has room for. Its arrangement is the stored
// one every client shares.
const pane = { view: "queue", view_only: false, lyrics_under_shown: false, ...(appLayout.fullscreen_pane || {}) };
let lastView = pane.view || "queue";
// The queue and its history, which move together.
const queuePages = $("queue-pages");
const lyricsUnder = () => appLayout.fullscreen_lyrics_under === true;
const hasLyrics = () => appLayout.fullscreen_lyrics !== false;

function paneLayout(collapsed) {
  return !pane.view ? "cover" : pane.view_only || collapsed ? "view" : "both";
}

function setView(view) {
  if (view) lastView = view;
  else pane.view_only = false;
  pane.view = view;
}

function savePane() {
  applyLayout();
  void import("./connection.js").then(({ api }) =>
    api("/preferences", "POST", { operation: "set", path: "/fullscreen_pane", value: pane }).catch(() => {}),
  );
}

// A toggle shows its view, or hides the one it already shows.
function toggleView(view) {
  if (view === "lyrics" && lyricsUnder()) pane.lyrics_under_shown = !pane.lyrics_under_shown;
  else setView(pane.view === view ? null : view);
  savePane();
}

// Switch pane: both, the cover alone, the view alone.
function switchPane() {
  const collapsed = $("app").clientWidth < 800;
  const layout = paneLayout(collapsed);
  if (layout === "both") setView(null);
  else if (layout === "cover") {
    setView(lastView);
    pane.view_only = true;
  } else if (collapsed) setView(null);
  else pane.view_only = false;
  savePane();
}

// GTK's apply_fullscreen_responsive_layout_for_size: which panes show, where the lyrics are,
// and the cover's size.
function applyFullscreen(width, height) {
  const section = $("fullscreen-player");
  const collapsed = width < 800;
  const single = height - 90 < 320;
  const under = lyricsUnder();
  // The lyrics are the first of the views, or sit under the cover.
  if (!hasLyrics() || (under && single)) {
    if (pane.view === "lyrics") setView(null);
  } else if (under && pane.view === "lyrics") {
    pane.lyrics_under_shown = true;
    setView(null);
  }
  const layout = paneLayout(collapsed);
  const lyricsBelow = under && hasLyrics() && pane.lyrics_under_shown && !single && layout !== "view";
  const host = $(under ? "fullscreen-under" : "fullscreen-lyrics");
  if ($("lyrics-panel").parentElement !== host) host.append($("lyrics-panel"));
  section.dataset.layout = layout;
  section.dataset.view = pane.view || "";
  section.toggleAttribute("data-under", lyricsBelow);
  section.toggleAttribute("data-beside", single);
  for (const toggle of $("fullscreen-views").querySelectorAll("[data-view]")) {
    const view = toggle.dataset.view;
    const shown = view === "lyrics" && under ? lyricsBelow : pane.view === view;
    toggle.setAttribute("aria-pressed", String(shown));
    if (view === "lyrics") toggle.hidden = !hasLyrics() || (under && single);
  }
  setIcon(
    $("fullscreen-pane").firstElementChild,
    layout === "view" ? "rufin-pane-right-focus-symbolic" : layout === "cover" ? "rufin-pane-left-focus-symbolic" : "rufin-view-dual-symbolic",
  );
  // The cover's column is 42% of the window beside a view and all of it alone.
  const stageWidth = layout === "both" ? (width - 24) * 0.42 : width - 16;
  const stageHeight = height - 90 - 48;
  section.toggleAttribute("data-without-album", single && stageHeight < 112);
  section.toggleAttribute("data-without-meta", single && stageHeight < 140);
  const clamp = (value, low, high) => Math.max(low, Math.min(high, Math.floor(value)));
  let size;
  // The cover grows with the window, as far as its height and column let it.
  if (single) size = clamp(Math.min((stageWidth - 48) * 0.4, stageHeight - 32), 48, Infinity);
  else if (lyricsBelow) size = clamp(Math.min(stageWidth - 48, (height - 90) * 0.42 - 150), 96, Infinity);
  else size = clamp(Math.min(height - 90 - 228, stageWidth - 48, height * 0.5), 96, Infinity);
  section.style.setProperty("--cover-size", `${size}px`);
  showEqualizer(pane.view === "equalizer" && layout !== "cover");
  if (pane.view === "related" && layout !== "cover") void import("./related.js").then(({ showRelated }) => showRelated());
}

// The equalizer reads its meters only while its view shows.
let equalizerShown = false;
function showEqualizer(show) {
  if (equalizerShown === show) return;
  equalizerShown = show;
  void import("./equalizer.js").then(({ host, leave }) => (show ? host : leave)($("fullscreen-equalizer")));
}

// The queue, the lyrics and the equalizer move into the fullscreen player while it shows, as
// GTK's do, and the bar shows the views' toggles where the track stood.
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
  $("fullscreen-queue").append(queuePages);
  $("right-panel").classList.remove("open");
  section.hidden = false;
  $("fullscreen-views").hidden = false;
  $("close-fullscreen").hidden = false;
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
for (const type of ["pointermove", "pointerdown", "wheel", "keydown"])
  addEventListener(type, wakeFullscreen, { capture: true, passive: true });

function closeFullscreen() {
  const section = $("fullscreen-player");
  if (section.hidden || section.dataset.closing) return;
  const done = () => {
    delete section.dataset.closing;
    section.hidden = true;
    $("mini-cover").style.visibility = "";
    $("room-chat").before(queuePages);
    $("right-panel").append($("lyrics-panel"));
    showEqualizer(false);
    applyLayout();
  };
  // The bar takes its track back at once; the cover travels to it while the player fades.
  $("fullscreen-views").hidden = true;
  $("close-fullscreen").hidden = true;
  $("app").removeAttribute("data-fullscreen");
  wakeFullscreen();
  const flight = section.dataset.layout === "view" ? null : fly($("fullscreen-cover"), $("mini-cover").getBoundingClientRect(), true);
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
  const width = app.clientWidth - 2 * GAP;
  const mini = innerHeight < MINI_HEIGHT ? "short" : innerWidth < MINI_WIDTH ? "tall" : null;
  const layout = resolveLayout(width);
  const bar = barLayout(app.clientWidth);
  const fullscreen = !mini && !$("fullscreen-player").hidden;
  const narrow = !mini && app.clientWidth < NARROW_BAR;
  // GTK's bottom_player_layout.
  const kind = mini === "short" ? "strip" : mini || (narrow && fullscreen) ? "controls" : narrow ? "compact" : "desktop";
  const transport = Math.max(app.clientWidth - 16, 220);
  const row = controlsRow(transport);
  placeBarButtons(kind, row.up);
  hostViewSwitcher(fullscreen, kind === "desktop");
  if (mini) app.dataset.mini = mini;
  else delete app.dataset.mini;
  $("mini-title").hidden = !mini;
  app.dataset.left = layout.left;
  app.dataset.right = layout.right ? "visible" : "hidden";
  app.dataset.bar = kind;
  app.toggleAttribute("data-narrow", narrow);
  app.dataset.actions = bar.actions;
  app.toggleAttribute("data-sleep-label", kind === "desktop" && bar.sleepLabel);
  // The controls layout's seek bar gives way to the buttons beside it.
  app.toggleAttribute("data-seek-hidden", kind === "controls" && transport < (6 - row.up) * 34 + 132);
  app.style.setProperty("--controls-gap", `${row.gap}px`);
  app.style.setProperty("--left-w", `${layout.leftWidth || Math.min(appLayout.preferred_left_sidebar_width || 230, MAX_LEFT)}px`);
  app.style.setProperty("--right-w", `${layout.rightWidth}px`);
  app.style.setProperty("--progress-width", `${bar.progress}px`);
  app.style.setProperty("--player-height", `${document.querySelector(".player").offsetHeight + GAP}px`);
  if (fullscreen) applyFullscreen(app.clientWidth, app.clientHeight);
  if (layout.left !== "hidden") $("navigation").classList.remove("open");
  if (layout.right) $("right-panel").classList.remove("open");
  const sidebarLabel = tr({ full: "Collapse sidebar", compact: "Expand sidebar", hidden: "Show sidebar" }[layout.left]);
  for (const node of [$("sidebar-toggle")]) {
    node.title = sidebarLabel;
    node.setAttribute("aria-label", sidebarLabel);
  }
  $("menu-sidebar").lastElementChild.textContent = tr(layout.left === "full" ? "Collapse sidebar" : "Expand sidebar");
  const rightShown = layout.right || $("right-panel").classList.contains("open");
  const rightLabel = tr(rightShown ? "Hide sidebar" : "Show sidebar");
  $("toggle-right").title = rightLabel;
  $("toggle-right").setAttribute("aria-label", rightLabel);
  $("toggle-right").setAttribute("aria-expanded", String(rightShown));
  setIcon($("toggle-right").firstElementChild, rightShown ? "rufin-sidebar-collapse-right-symbolic" : "rufin-sidebar-expand-right-symbolic");
}

// The layout settings Preferences just saved.
function setLayoutSettings(layout) {
  Object.assign(appLayout, layout);
  if (layout.fullscreen_pane && $("fullscreen-player").hidden) Object.assign(pane, layout.fullscreen_pane);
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
    const top = $(panel.hasAttribute("data-chat") ? "room-chat" : "queue-pages").getBoundingClientRect().top;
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
  setLayoutSettings,
  openFullscreen,
  closeFullscreen,
  wakeFullscreen,
  switchPane,
  toggleView,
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
