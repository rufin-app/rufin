import { openMetadata } from "./metadata.js";
import { openSmartPlaylist } from "./smart-playlists.js";
import { editColumns, editKey, editingTracks, editPlaylist, endEdit, keepEdited, pickRow, readEdit, showBar, shownEdit } from "./playlist-edit.js";
import { initFilters, showFilters } from "./filters.js";
import { initSaved, openSaved } from "./saved.js";
import { tr } from "./ui.js";
import {
  calm,
  closeFullscreen,
  releaseCovers,
  $,
  button,
  el,
  icon,
  setIcon,
  notice,
  openPopup,
  run,
  showFavorite,
  showNotice,
  cover,
  coverGroup,
  bindHoverControls,
  bindGenres,
  slideText,
} from "./ui.js";

import { api, browserHeaders, fragment, session, state } from "./connection.js";

import {
  closeMenus,
  deleteAction,
  folderMenu,
  openDetails,
  playMenu,
  sections,
  openName,
  openPlaylistTransfer,
  videoAction,
  playlistMenu,
  radioMenu,
  showMenu,
  playRadio,
  goToMenu,
  shareAction,
} from "./menus.js";

import { openWelcome, sources, updateSources } from "./sources.js";
import { pinAction, markPins } from "./pins.js";
import { loadRadio } from "./radio.js";
import {
  acceptsPlaylists,
  bindDrag,
  draggedMedia,
  mediaSelection,
  playlistMedia,
  playlistMember,
  queueMedia,
} from "./drag.js";

let viewRequest = null;

// The page shown: its token as the server resolved it.
let opened = null;
// `token` without the read it names, so its page reads anew.
const anew = (token) => ({ ...token, options: { ...token.options, read: undefined } });

// What the page's fragment says of itself: its title, Back page, navigation entry, order and
// actions.
let shown = {};

let searchTimer;

const rowsByNode = new WeakMap();
function mediaRow(node) {
  if (!rowsByNode.has(node)) rowsByNode.set(node, JSON.parse(node.dataset.row));
  return rowsByNode.get(node);
}

const pageSize = 48;

let revealEntry = async () => {};
let libraryTotal = null;
// The row the list shows at its top, which a reread opens at again.
let listPosition = () => 0;

// Pages the list of `token` in windows as it scrolls, from row `at`; `extra` parameters, such
// as a new order, apply to the first window, which reads the page anew and names it as it
// opened.
async function loadLibrary(token, extra, signal, initialPage, at) {
  signal.throwIfAborted();
  token = anew(token);
  const content = $("content"), scroller = $("main"), pages = new Map();
  const before = el("div"), after = el("div");
  before.setAttribute("aria-hidden", "true");
  after.setAttribute("aria-hidden", "true");
  content.prepend(before);
  content.append(after);
  let total = null, pageHeight = 1, lastHeight = null, pending = null;
  libraryTotal = total;
  let header = null, showcase = null, favorites = null, timer, resize;
  signal.addEventListener("abort", () => {
    clearTimeout(timer);
    resize?.disconnect();
    pages.clear();
    content.style.minHeight = "";
  }, { once: true });
  const pageCount = () => Math.ceil(total / pageSize);
  const fullHeight = () => Math.max(0, pageCount() - 1) * pageHeight +
    (lastHeight ?? pageHeight * Math.min(1, (total % pageSize || pageSize) / pageSize));
  // Browsers cap element height. Map long scrollbars to logical positions while
  // keeping the actual rows at their normal size.
  const extent = () => Math.min(fullHeight(), 8_000_000);
  const origin = () => before.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop;
  const scrollPosition = () => Math.max(0, scroller.scrollTop - origin());
  const ratio = () => Math.max(1, (fullHeight() - scroller.clientHeight) /
    Math.max(1, extent() - scroller.clientHeight));
  const logicalPosition = () => scrollPosition() * ratio();
  const targetPage = () => Math.min(Math.max(0, pageCount() - 1), Math.floor(logicalPosition() / pageHeight));
  const layout = () => {
    content.style.minHeight = `${extent() + [header, showcase, favorites].reduce((sum, node) => sum + (node?.getBoundingClientRect().height || 0), 0)}px`;
    const ordered = [...pages.values()].sort((a, b) => a.start - b.start);
    let previous = before;
    for (const page of ordered) {
      if (previous.nextElementSibling !== page.node) previous.after(page.node);
      previous = page.node;
    }
    const height = ordered.reduce((sum, page) => sum + page.node.getBoundingClientRect().height, 0);
    const shift = logicalPosition() - scrollPosition();
    const top = Math.max(0, (ordered[0]?.start || 0) / pageSize * pageHeight - shift);
    before.style.height = `${top}px`;
    after.style.height = `${Math.max(0, extent() - top - height)}px`;
    content.style.setProperty("--index-width", `${Math.max(3, String(total).length)}ch`);
  };
  const loadPage = async (start, existing = null) => {
    const lifetime = new AbortController();
    const abort = () => lifetime.abort();
    signal.addEventListener("abort", abort, { once: true });
    const node = existing || el("section", "library-page");
    node.classList.add("library-page");
    node.setAttribute("hx-sync", "this:replace");
    node.hidden = true;
    after.before(node);
    const remove = () => {
      lifetime.abort();
      signal.removeEventListener("abort", abort);
      if (node.contains(document.activeElement)) content.focus({ preventScroll: true });
      node.remove();
      releaseCovers();
    };
    try {
      const query = new URLSearchParams({
        ...extra,
        page: JSON.stringify(token),
        offset: start,
        limit: pageSize,
        total: String(total === null),
      });
      if (!existing) await fragment(`/api/page?${query}`, node, lifetime.signal);
      signal.throwIfAborted();
      const data = node.matches("[data-page]") ? node : node.querySelector("[data-page]");
      showPage(data.dataset);
      token = opened;
      extra = {};
      if (data.dataset.total !== "") {
        total = Number(data.dataset.total);
        libraryTotal = total;
      }
      const count = Number(data.dataset.count);
      // An artist's favorite tracks are no rows of the page's list.
      const favorite = node.querySelector(".favorite-tracks");
      favorite?.remove();
      const table = node.querySelector(".track-list");
      if (table && !header) {
        content.setAttribute("role", "grid");
        content.setAttribute("aria-label", tr("Tracks"));
        content.setAttribute("aria-multiselectable", "true");
        header = table.cloneNode(false);
        header.classList.add("library-header");
        header.append(table.querySelector("thead").cloneNode(true));
        if (editingTracks()) editColumns(header);
        content.prepend(header);
      }
      if (header) content.setAttribute("aria-rowcount", total + 1);
      // The page's header comes with its first rows and stays above the list, and under it
      // an artist's favorite tracks.
      const lifted = node.querySelector(".detail-showcase");
      if (lifted) {
        showcase?.remove();
        favorites?.remove();
        // A header being edited stays, with the facts read now.
        const edited = keepEdited(lifted);
        if (edited) lifted.remove();
        showcase = edited || lifted;
        favorites = favorite;
        content.prepend(showcase);
        if (!edited) bindCard(showcase);
        if (favorites) {
          showcase.after(favorites);
          bindFavorites(favorites, signal);
        }
        loadCardCovers(content, signal);
      }
      node.hidden = false;
      const page = { start, node, remove, count };
      pages.set(start, page);
      // Changes committed while it read show once its rows do.
      if (data.dataset.missed) showChanged(JSON.parse(data.dataset.missed));
      if (table) bindTracks(node, lifetime.signal);
      else {
        bindCards(node);
        loadCardCovers(node, lifetime.signal);
      }
      return page;
    } catch (error) {
      remove();
      throw error;
    }
  };
  const measure = () => {
    const page = [...pages.values()].find((page) => page.count === pageSize) || pages.values().next().value;
    if (!page) return;
    pageHeight = Math.max(1, page.node.getBoundingClientRect().height);
    if (page.count < pageSize && total > pageSize) {
      const grid = page.node.querySelector(".album-grid");
      const columns = grid ? getComputedStyle(grid).gridTemplateColumns.split(" ").length : 1;
      pageHeight *= Math.ceil(pageSize / columns) / Math.max(1, Math.ceil(page.count / columns));
    }
    const last = pages.get((pageCount() - 1) * pageSize);
    lastHeight = last ? last.node.getBoundingClientRect().height : null;
  };
  const fill = () => {
    if (pending) return pending;
    if (signal.aborted || !total) return Promise.resolve();
    pending = (async () => {
      let target;
      do {
        target = targetPage();
        const first = Math.max(0, target - 1);
        const last = Math.min(pageCount() - 1, target + Math.ceil(scroller.clientHeight / pageHeight));
        for (const [start, page] of pages) {
          if (start / pageSize < first || start / pageSize > last) {
            page.remove();
            pages.delete(start);
          }
        }
        layout();
        for (let index = first; index <= last; index++) {
          if (!pages.has(index * pageSize)) await loadPage(index * pageSize);
          if (signal.aborted) return;
          const end = pages.get((pageCount() - 1) * pageSize);
          if (end) lastHeight = end.node.getBoundingClientRect().height;
          layout();
          if (target !== targetPage()) break;
        }
      } while (target !== targetPage());
    })().finally(() => { pending = null; });
    return pending;
  };
  let start = Math.floor(at / pageSize) * pageSize;
  if (at !== start) { initialPage?.remove(); initialPage = null; }
  // A reread past the end of a list that shrank opens at its end.
  if (!(await loadPage(start, initialPage)).count && total) {
    pages.get(start).remove();
    pages.delete(start);
    at = start = (pageCount() - 1) * pageSize;
    await loadPage(start);
  }
  // What the page showed before stays until these rows replace it.
  const kept = new Set([before, after, header, showcase, favorites, pages.get(start).node]);
  for (const node of [...content.children]) if (!kept.has(node)) node.remove();
  measure();
  layout();
  scroller.scrollTop = at ? origin() + at / pageSize * pageHeight / ratio() : 0;
  listPosition = () => logicalPosition() / pageHeight * pageSize;
  await fill();
  signal.throwIfAborted();
  revealEntry = async (index) => {
    if (index < 0 || index >= total) return;
    const start = Math.floor(index / pageSize) * pageSize;
    scroller.scrollTop = start ? origin() + start / pageSize * pageHeight / ratio() : 0;
    await fill();
    signal.throwIfAborted();
    return content.querySelector(`tr[data-index="${index}"]`);
  };
  scroller.addEventListener("scroll", () => {
    // Reposition the window immediately when the logical scroll range is compressed.
    if (ratio() > 1) layout();
    clearTimeout(timer);
    timer = setTimeout(() => run(fill), 40);
  }, { signal, passive: true });
  let width = scroller.clientWidth, height = scroller.clientHeight;
  resize = new ResizeObserver(() => {
    if (width === scroller.clientWidth && height === scroller.clientHeight) return;
    const atTop = scroller.scrollTop === 0;
    const position = logicalPosition() / pageHeight;
    width = scroller.clientWidth;
    height = scroller.clientHeight;
    measure();
    layout();
    scroller.scrollTop = atTop ? 0 : origin() + position * pageHeight / ratio();
    run(fill);
  });
  resize.observe(scroller);
}

// Shows what a page's fragment says of itself.
function showPage(data) {
  opened = JSON.parse(data.page);
  shown = data;
  if (opened.source) {
    state.source = opened.source;
    state.selectedLibrary = opened.folder ?? null;
  }
  $("title").textContent = data.name || data.title;
  document.title = `${data.name || data.title} – Rufin`;
  showHistory();
  // Home and Radio list nothing to search or sort, as the server leaves them unlisted.
  $("library-toolbar").hidden = opened.route === "Home" || opened.route === "Radio";
  $("play-collection").hidden = data.play !== "true";
  $("new-playlist").hidden = $("import-playlist").hidden = data.playlists !== "true";
  $("new-smart-playlist").hidden = !(opened.route === "SmartPlaylists" || opened.route.PlaylistFolder?.smart);
  if (data.sorts) {
    $("sort-options").replaceChildren(
      ...JSON.parse(data.sorts).map(([name, title]) => {
        const option = el("label", "menu-item"), input = el("input");
        Object.assign(input, { type: "radio", name: "sort", value: name });
        input.setAttribute("form", "library-toolbar");
        option.append(input, el("span", "", title), icon("rufin-object-select-symbolic"));
        return option;
      }),
    );
    showOrder(data.sort, data.descending === "true");
  }
  if (data.filters) showFilters(JSON.parse(data.filters));
  markSection(data.section);
  markPins();
}

function markSection(section) {
  document.querySelectorAll("[data-route]").forEach((node) => {
    if (node.dataset.route === section) node.setAttribute("aria-current", "page");
    else node.removeAttribute("aria-current");
  });
}

// The pages Back and Forward open, as GTK's window keeps them.
const backStack = [], forwardStack = [];

function showHistory() {
  const back = backStack.length > 0 || !!shown.back;
  $("back").setAttribute("aria-disabled", String(!back));
  $("forward").disabled = forwardStack.length === 0;
}

// Opens `target`: a page token or a navigation entry such as "Albums". A page
// opened from history leaves the history as it is.
function navigate(target, record = true) {
  closeFullscreen();
  endEdit();
  if (record && opened) {
    backStack.push(opened);
    if (backStack.length > 50) backStack.shift();
    forwardStack.length = 0;
  }
  opened = typeof target === "string"
    ? { route: target, source: state.source || undefined, folder: state.selectedLibrary || undefined }
    : target;
  shown = {};
  $("search").value = opened.options?.filter || "";
  showOrder(sortName(), false);
  $("navigation").classList.remove("open");
  showHistory();
  return run(() => loadView());
}

// The page opened again in the selected source and music folder, searching what it searched,
// as GTK opens its page again.
function reopen() {
  navigate({ ...opened, source: state.source || undefined, folder: state.selectedLibrary || undefined }, false);
}

// The name of the field the sort menu has picked, none where the list is in its own order.
function sortName() {
  return document.querySelector("#sort-options :checked")?.value ?? "";
}

function showOrder(sort, descending) {
  let title = "";
  for (const input of document.querySelectorAll("#sort-options input")) {
    input.checked = input.value === sort;
    if (input.checked) title = input.nextElementSibling.textContent;
  }
  $("sort-title").textContent = title;
  document.querySelector(`#sort-order input[value="${descending}"]`).checked = true;
  $("sort-order").hidden = sort === "definition";
}

function empty(title, description, action) {
  const node = el("div", "empty");
  node.append(
    icon("rufin-home-symbolic"),
    el("h2", "", title),
    el("p", "", description),
  );
  if (action)
    node.append(
      button(
        tr("Add Source"),
        openWelcome,
        null,
        "primary",
      ),
    );
  $("content").replaceChildren(node);
}

// Loads the page shown; a reread (`at`, the row to show at the top) keeps what it shows
// until the new rows replace it, and Home keeps its scroll and carousel positions.
async function loadView(initial = false, extra = {}, at = null) {
  const offsets = new Map(at === null ? [] : [...$("content").querySelectorAll(".home-section")]
    .map((node) => [node.dataset.block, Number(node.dataset.offset)]));
  for (const name of ["role", "aria-label", "aria-multiselectable", "aria-rowcount"])
    $("content").removeAttribute(name);
  revealEntry = async () => {};
  listPosition = () => at ?? 0;
  libraryTotal = null;
  // While a playlist's tracks are edited, its picks follow their tracks through every read.
  if (!editingTracks()) {
    selection.ranges = [];
    selection.anchor = 0;
  }
  disposeHome();
  closeMenus();
  viewRequest?.abort();
  viewRequest = new AbortController();
  const signal = AbortSignal.any([session.signal, viewRequest.signal]);
  // The shapes of what the page lists stand in for it once the read is slow enough to notice; the page
  // then fades in over them.
  let waited = false;
  let waiting = null;
  if (!initial && at === null) {
    $("content").setAttribute("aria-busy", "true");
    $("content").inert = true;
    releaseCovers();
    waiting = setTimeout(() => {
      waited = true;
      const route = typeof opened.route === "string" ? opened.route : Object.keys(opened.route)[0];
      showPlaceholders(route === "Home" || $("page-loading").dataset.cards.split(" ").includes(route));
    }, 120);
  }
  try {
    if (!initial && at === null) {
      $("content").replaceChildren();
      $("main").scrollTop = 0;
    }
    if (opened.route === "Home") {
      if (!initial)
        await fragment(`/api/page?${new URLSearchParams({ page: JSON.stringify(anew(opened)) })}`, $("content"), signal);
      const home = $("content").querySelector("[data-page]").dataset;
      showPage(home);
      bindHome(signal, offsets);
      if (home.missed) showChanged(JSON.parse(home.missed));
    } else if (opened.route === "Radio") {
      const path = `/api/page?${new URLSearchParams({ page: JSON.stringify(anew(opened)) })}`;
      const radio = await loadRadio(initial ? null : path, signal, at === null);
      showPage(radio);
      if (radio.missed) showChanged(JSON.parse(radio.missed));
    } else {
      // A playlist's tracks are edited in its order.
      if (editingTracks()) {
        extra = { ...extra, sort: "position", descending: "false" };
        await readEdit(anew(opened), signal);
      }
      await loadLibrary(opened, extra, signal, initial ? $("content").querySelector("[data-page]") : null, at ?? 0);
      shownEdit();
    }
  } catch (error) {
    if (!signal.aborted) {
      if (state.source) empty(tr("Could not load this page"), error.message);
      else empty(tr("Your music belongs here"), tr("Add a music source to start listening."), true);
    }
    throw error;
  } finally {
    clearTimeout(waiting);
    if (waited) $("page-loading").hidden = true;
    if (!signal.aborted) {
      $("content").setAttribute("aria-busy", "false");
      $("content").inert = false;
      if (waited && !calm())
        $("content").animate([{ opacity: 0 }, { opacity: 1 }], { duration: 180, easing: "ease-out" });
    }
  }
}

// A page's place while it reads: cards where it lists collections, rows with a cover for the rest.
function showPlaceholders(cards) {
  const shape = (...bars) => {
    const node = el("div", cards ? "placeholder-card" : "placeholder-row");
    node.append(el("i", "placeholder placeholder-cover"), ...bars.map((width) => {
      const bar = el("i", "placeholder placeholder-bar");
      bar.style.width = `${width}%`;
      return bar;
    }));
    return node;
  };
  const widths = [62, 46, 70, 40, 56, 50];
  $("page-loading").dataset.shape = cards ? "cards" : "rows";
  $("page-loading").replaceChildren(...Array.from({ length: cards ? 16 : 12 }, (_, index) =>
    cards ? shape(80, 50) : shape(widths[index % widths.length], widths[(index + 2) % widths.length] * 0.7)));
  $("page-loading").hidden = false;
}

// Shows what a committed change means for the page: the favorites that changed on the rows
// and hearts showing them, and ratings on the cells showing them, then the page read again when
// the change asks.
function showChanged(value) {
  for (const changed of value.states || []) {
    showState(changed.uri, changed.favorite);
    for (const node of document.querySelectorAll("[data-rating-uri]"))
      if (node.dataset.ratingUri === changed.uri) node.textContent = changed.rating_text;
    for (const chip of document.querySelectorAll("[data-rating-chip]"))
      if (chip.dataset.ratingChip === changed.uri) showRating(chip, changed.rating || 0);
  }
  if (value.page_refresh) run(() => refreshPage(value.page_refresh));
}

// Shows a media's favorite on every row that holds it, pins included, and every heart.
function showState(uri, favorite) {
  for (const node of document.querySelectorAll("[data-row]"))
    if (mediaRow(node).uri === uri) mediaRow(node).favorite = favorite;
  for (const node of document.querySelectorAll("[data-favorite-uri]"))
    if (node.dataset.favoriteUri === uri) showFavorite(node, favorite);
}

// Reads the page again as a committed change asks: where it is, or opened again in the
// selected source and music folder.
async function refreshPage(verdict) {
  if (verdict === "reopen") {
    const configured = await api("/sources");
    state.source = configured.selected || state.source;
    updateSources(configured);
    return reopen();
  }
  return loadView(false, {}, listPosition());
}

// Turns a row's favorite over, and shows it on every row and heart that shows its media.
// Every favorite's heart pops as it becomes one, and small hearts fly out of it; it shrinks
// back as it stops being one.
function celebrateFavorite(button, favorite) {
  button.classList.remove("favorite-pop", "favorite-drop");
  void button.offsetWidth;
  button.classList.add(favorite ? "favorite-pop" : "favorite-drop");
  setTimeout(() => button.classList.remove("favorite-pop", "favorite-drop"), 700);
  if (!favorite || calm()) return;
  const box = button.getBoundingClientRect();
  const heart = button.querySelector(".icon").getBoundingClientRect();
  for (let k = 0; k < 7; k++) {
    const spark = el("span", "favorite-burst");
    spark.style.left = `${heart.left + heart.width / 2 - box.left}px`;
    spark.style.top = `${heart.top + heart.height / 2 - box.top}px`;
    spark.style.setProperty("--angle", `${90 + Math.floor((k * 360) / 7)}deg`);
    spark.style.setProperty("--distance", `${[14, 18, 22][k % 3]}px`);
    spark.style.setProperty("--burst", k % 2 ? "color-mix(in srgb, var(--blue) 55%, white)" : "var(--blue)");
    button.append(spark);
    setTimeout(() => spark.remove(), 700);
  }
}
document.addEventListener(
  "click",
  (event) => {
    const button = event.target.closest('[data-action="favorite"], #current-favorite');
    if (button && !button.disabled) celebrateFavorite(button, button.getAttribute("aria-pressed") !== "true");
  },
  true,
);

// A cover's rating: its value, 0 to 10, as five stars.
// Outlines and solid fills, which stay clear on a darkened cover.
const starIcon = (left) =>
  left <= 0 ? "rufin-star-outline-symbolic" : left === 1 ? "rufin-star-half-symbolic" : "rufin-starred-symbolic";
function paintRating(chip, value) {
  chip.querySelectorAll("[data-star]").forEach((star, index) => {
    const left = value - index * 2;
    star.classList.toggle("rated", left > 0);
    setIcon(star.firstElementChild, starIcon(left));
  });
}
function showRating(chip, value) {
  chip.dataset.rating = String(value);
  paintRating(chip, value);
}
// The rating a star stands for under the pointer at `x`: its left half is a half star when its
// source rates in halves.
function starValue(chip, star, x) {
  const box = star.getBoundingClientRect();
  const whole = Number(star.dataset.star) * 2 + 2;
  return chip.dataset.half === "true" && x - box.left < box.width / 2 ? whole - 1 : whole;
}
function bindRatingChip(chip) {
  showRating(chip, Number(chip.dataset.rating));
  chip.addEventListener("pointermove", (event) => {
    const star = event.target.closest("[data-star]");
    if (star) paintRating(chip, starValue(chip, star, event.clientX));
  });
  chip.addEventListener("pointerleave", () => paintRating(chip, Number(chip.dataset.rating)));
}
// Rates the row from a star; the star already shown clears the rating.
async function setRating(chip, star, x, kind, uri) {
  const value = starValue(chip, star, x);
  const rating = Number(chip.dataset.rating) === value ? 0 : value;
  showRating(chip, rating);
  await api("/rating", "POST", { kind, uri, rating: rating || null });
}

async function setFavorite(row, kind = "track") {
  const result = await api("/favorite", "POST", { kind, uri: row.uri, favorite: !row.favorite });
  row.favorite = result.favorite;
  showState(row.uri, result.favorite);
}

// Opens what a row's linked field names: its one page, or a menu of them.
function openLinks(row, field, anchor) {
  const links = row.links?.[field] || [];
  if (links.length === 1) navigate(links[0].page);
  else if (links.length) showMenu(links.map((link) => [link.name, () => navigate(link.page)]), anchor);
  else notice(field === "album" ? tr("Album unavailable") : tr("Artist unavailable"));
}

// The selected rows as ordered [start, end) ranges, and the row Shift selects from; an edited
// playlist's picks, which its bar shows.
const selection = {
  ranges: [],
  anchor: 0,
  has: (index) => selection.ranges.some(({ start, end }) => start <= index && index < end),
  count: () => selection.ranges.reduce((count, { start, end }) => count + end - start, 0),
  // Adds rows [start, end) to the selection, or takes them out of it.
  mark(start, end, add) {
    selection.ranges = selection.ranges.flatMap((range) => range.end <= start || range.start >= end ? [range] : [
      ...(range.start < start ? [{ start: range.start, end: start }] : []),
      ...(range.end > end ? [{ start: end, end: range.end }] : []),
    ]);
    if (add) selection.ranges.push({ start, end });
    selection.ranges.sort((a, b) => a.start - b.start);
  },
  select(index, event = {}) {
    if (event.shiftKey) {
      if (!event.ctrlKey && !event.metaKey) selection.ranges = [];
      selection.mark(Math.min(index, selection.anchor), Math.max(index, selection.anchor) + 1, true);
    } else {
      if (event.ctrlKey || event.metaKey) selection.mark(index, index + 1, !selection.has(index));
      else selection.ranges = [{ start: index, end: index + 1 }];
      selection.anchor = index;
    }
    selection.show();
  },
  show() {
    for (const node of $("content").querySelectorAll("tr[data-index]")) {
      const on = selection.has(Number(node.dataset.index));
      node.classList.toggle("selected", on);
      node.setAttribute("aria-selected", String(on));
    }
    showBar();
  },
};

// Plays `page` from its track `row` at `index`, or the rows selected with it.
function playSelection(page, index, row) {
  return selection.count() > 1
    ? api("/queue", "POST", { page, ranges: selection.ranges, mode: "replace" })
    : api("/queue", "POST", { page, index, anchor_uri: row.uri, anchor_entry: row.id, mode: "replace" });
}

// Takes `media` out of the playlist `id`, named `name`, with Undo in the feedback, as GTK's.
async function removeEntries(id, name, media) {
  const result = await api("/playlists/entries", "DELETE", { id, ...media });
  if (!result.changed) return;
  showNotice({
    ...result.feedback,
    action: { label: tr("Undo"), run: () => api("/playlists/entries/restore", "POST", { id, removed: result.removed }) },
  });
}

// A track row's menu: its own as GTK's, or with several selected (or a `row` not read), the
// menu of the selection. An edited playlist's bar owns removing its tracks.
function showTrackMenu(page, index, row, anchor, event) {
  if (!selection.has(index)) selection.select(index);
  const media = { page, ranges: selection.ranges };
  const play = (mode, shuffled = false) =>
    mode === "replace" && !shuffled && selection.count() < 2 ? playSelection(page, index, row) : queueMedia(media, mode, { shuffled });
  const entry = shown.writable === "true" && !editingTracks() &&
    (() => removeEntries(page.route.PlaylistDetail, shown.name, media));
  if (selection.count() < 2 && row) {
    showMenu(rowMenu(row, "track", media, play, { entry: entry && [tr("Remove from Playlist"), entry] }), anchor, event);
    return;
  }
  const options = JSON.parse(shown.selectionMenu), menu = sections();
  if (options.play) menu.add("playback", playMenu(play));
  if (options.add_to_playlist) menu.add("collection", playlistMenu(media));
  if (entry) menu.add("collection", [tr("Remove from Playlist"), entry, "rufin-list-remove-symbolic"]);
  if (options.edit_metadata) menu.add("details", [tr("Edit metadata"), () => openMetadata(media), "rufin-document-edit-symbolic"]);
  if (options.download) menu.add("downloads", [tr("Download"), () => api("/downloads", "POST", media), "rufin-download-symbolic"]);
  if (options.remove_download) menu.add("downloads", [tr("Remove Downloads"), () => api("/downloads", "DELETE", media), "rufin-user-trash-symbolic"]);
  if (options.delete_permanently) menu.add("downloads", deleteAction(media));
  showMenu(menu.items, anchor, event);
}

// Binds the track rows of `host`: rows of the page shown, or of `own`, the page that lists an
// artist page's favorite tracks, of which `host` holds every row it reaches.
function bindTracks(host, signal, own) {
  const nodes = [...host.querySelectorAll("tbody tr[data-row]")];
  const page = () => own || opened, total = () => own ? nodes.length : libraryTotal;
  // A playlist's edited tracks are picked by a click and dragged within it; its rows stay as
  // the edit starts and ends.
  const editing = () => !own && editingTracks();
  for (const tr of nodes) {
    const index = Number(tr.dataset.index),
      row = mediaRow(tr);
    tr.setAttribute("aria-rowindex", index + 2);
    bindDrag(tr, () => selection.has(index)
      ? { kind: "track", row, page: page(), ranges: selection.ranges }
      : mediaSelection("track", row));
    tr.classList.toggle("selected", selection.has(index));
    tr.setAttribute("aria-selected", String(selection.has(index)));
    tr.addEventListener(
      "click",
      (event) => {
        const button = event.target.closest("[data-action]");
        if (button) {
          event.preventDefault();
          run(() => {
            const action = button.dataset.action;
            if (action === "replace") return playSelection(page(), index, row);
            if (action === "next" || action === "append") return playUris([row.uri], action);
            if (action === "favorite") return setFavorite(row);
            if (action === "menu") return showTrackMenu(page(), index, row, button);
            return openLinks(row, button.dataset.field, button);
          });
        } else if (editing()) pickRow(index, event);
        else if (event.detail < 2) selection.select(index, event);
      },
      { signal },
    );
    tr.addEventListener(
      "dblclick",
      (event) => {
        if (!editing() && !event.target.closest("button")) run(() => playSelection(page(), index, row));
      },
      { signal },
    );
    tr.addEventListener(
      "contextmenu",
      (event) => {
        event.preventDefault();
        run(() => showTrackMenu(page(), index, row, tr, event));
      },
      { signal },
    );
    tr.addEventListener(
      "keydown",
      (event) => {
        if (event.target !== tr || (editing() && editKey(event, index, tr))) return;
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          if (event.key === "Enter") run(() => playSelection(page(), index, row));
          else selection.select(index, editing() ? { ctrlKey: true } : event);
        } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
          event.preventDefault();
          run(async () => {
            const destination = event.key === "Home" ? 0 : event.key === "End" ? total() - 1 : index + (event.key === "ArrowDown" ? 1 : -1);
            let next = $("content").querySelector(
              `tr[data-index="${destination}"]`,
            );
            if (!next && !own) {
              next = await revealEntry(destination);
            }
            if (next) {
              // An edited playlist's picks change only with Shift.
              if (!editing()) selection.select(destination, event);
              else if (event.shiftKey) selection.select(destination, { shiftKey: true, ctrlKey: true });
              next.focus();
            }
          });
        } else if ((event.ctrlKey || event.metaKey) && event.key === "a") {
          event.preventDefault();
          selection.anchor = 0;
          selection.select(total() - 1, { shiftKey: true });
        } else if (event.key === "F10" && event.shiftKey) {
          event.preventDefault();
          run(() => showTrackMenu(page(), index, row, tr));
        }
      },
      { signal },
    );
  }
  if (editing()) editColumns(host);
  markCurrent();
}

// An artist page's favorite tracks: rows of the page their section names, which their heading
// opens. Four of them show and the rest scroll, as on GTK.
function bindFavorites(section, signal) {
  const page = JSON.parse(section.dataset.page);
  section.querySelector("h2 a").addEventListener("click", (event) => {
    event.preventDefault();
    navigate(page);
  });
  const fifth = section.querySelectorAll("tbody tr[data-row]")[4];
  if (fifth) section.lastElementChild.style.maxHeight = `${fifth.offsetTop}px`;
  bindTracks(section, signal, page);
}

function playUris(uris, mode = "replace") {
  return api("/queue", "POST", { uris, mode });
}

// Plays the page whole, as its header Play does.
function playCollection() {
  return api("/queue", "POST", { page: opened, mode: "replace" });
}

function markCurrent() {
  const current = state.playback?.current;
  document
    .querySelectorAll("tr[data-uri]")
    .forEach((row) =>
      row.classList.toggle(
        "current",
        row.dataset.uri === current?.track?.uri,
      ),
    );
  // A card plays while its track plays, or while playback names its collection among the
  // contexts core lists for what plays.
  const playing = ["playing", "resolving", "buffering"].includes(state.playback?.state);
  for (const card of document.querySelectorAll(".album-card[data-row]")) {
    const row = mediaRow(card);
    card.classList.toggle(
      "playing",
      playing &&
        !!current &&
        (row.playing_context
          ? (current.contexts || []).includes(row.playing_context)
          : card.dataset.kind === "track" && row.uri === current.track?.uri),
    );
  }
}

function init() {
  document
    .querySelectorAll("[data-route]")
    .forEach((node) =>
      node.addEventListener("click", (event) => {
        event.preventDefault();
        navigate(node.dataset.route);
      }),
    );
  $("back").addEventListener("click", (event) => {
    event.preventDefault();
    if (backStack.length) {
      forwardStack.push(opened);
      navigate(backStack.pop(), false);
    } else if (shown.back) navigate(JSON.parse(shown.back), false);
  });
  $("forward").addEventListener("click", () => {
    if (!forwardStack.length) return;
    backStack.push(opened);
    navigate(forwardStack.pop(), false);
  });
  // A search and a chosen order read the page with the search and the order the toolbar
  // shows; the order goes with the first window, and the page names it from then on.
  const order = () => {
    clearTimeout(searchTimer);
    opened.options = { ...opened.options, filter: $("search").value };
    const sort = sortName(), descending = document.querySelector("#sort-order :checked").value;
    run(() => loadView(false, sort ? { sort, descending } : {}));
  };
  $("search").addEventListener("input", () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(order, 200);
  });
  // The sort button opens its menu; a field picked there closes it, and the order turns round in it.
  $("sort-button").removeAttribute("popovertarget");
  $("sort-button").addEventListener("click", () => {
    if ($("sort-menu").matches(":popover-open")) $("sort-menu").hidePopover();
    else openPopup($("sort-menu"), $("sort-button"), "end");
  });
  $("sort-menu").addEventListener("toggle", (event) => $("sort-button").setAttribute("aria-expanded", String(event.newState === "open")));
  $("sort-menu").addEventListener("change", () => {
    showOrder(sortName(), document.querySelector("#sort-order :checked").value === "true");
    order();
  });
  // A pointer lands on a field's row, never on its hidden input, which the keyboard moves between.
  $("sort-options").addEventListener("click", (event) => {
    if (!event.target.closest("input")) $("sort-menu").hidePopover();
  });
  // A filter reads the page with the filters the popover and the chips now show.
  initFilters(
    (filters) => {
      opened.options = { ...opened.options, filters };
      order();
    },
    (info) => openSaved({ page: opened, title: $("title").textContent, chips: info.chips }),
  );
  initSaved();
  // A column header sorts the list by its column, or the other way round when it already does.
  document.addEventListener("click", (event) => {
    const header = event.target.closest?.(".track-list th[data-sort]");
    if (!header) return;
    showOrder(header.dataset.sort, header.dataset.descending === "true");
    order();
  });
  $("refresh").addEventListener("click", () =>
    run(async () => {
      $("main-menu").hidePopover();
      if (state.source)
        await api("/sources/refresh", "POST", { id: state.source });
      await loadView();
    }),
  );
  $("play-collection").addEventListener("click", () => run(playCollection));
  $("new-playlist").addEventListener("click", () => run(() => openName()));
  // New Smart Playlist goes into the smart playlist folder the page shows, as on GTK.
  $("new-smart-playlist").addEventListener("click", () =>
    run(() => openSmartPlaylist({ folder: opened.route.PlaylistFolder?.key ?? null })),
  );
}

function bindCards(host) {
  for (const card of host.querySelectorAll("[data-row][data-kind]")) bindCard(card);
}

// GTK's header: Play, then Radio, give up their labels while the buttons do not fit their row;
// where even the circles do not fit, the insets and the gap beside the cover give way together.
function fitActions(actions) {
  const form = actions.closest("form");
  form.style.removeProperty("--inset");
  form.style.removeProperty("--gap");
  const pills = [...actions.querySelectorAll(".detail-pill")];
  for (const pill of pills) pill.classList.remove("detail-pill-icon");
  for (const pill of pills)
    if (actions.scrollWidth > actions.clientWidth) pill.classList.add("detail-pill-icon");
  const overflow = actions.scrollWidth - actions.clientWidth;
  if (overflow <= 0) return;
  const style = getComputedStyle(form);
  const spacing = Math.max(0, 2 * parseFloat(style.getPropertyValue("--inset")) + parseFloat(style.getPropertyValue("--gap")) - overflow) / 3;
  form.style.setProperty("--inset", `${Math.floor(spacing)}px`);
  form.style.setProperty("--gap", `${Math.floor(spacing)}px`);
}

// Playlists dropped on a folder's card go into it; dropped on another playlist's, they go into
// a new folder with it, as on GTK and Android.
function bindPlaylistDrop(card, kind, row) {
  const target = kind === "playlist-folder" ? null : playlistMember(mediaSelection(kind, row));
  if (kind !== "playlist-folder" && !target) return;
  card.addEventListener("dragover", (event) => {
    if (!acceptsPlaylists(event)) return;
    event.preventDefault();
    card.classList.add("pin-drop");
  });
  card.addEventListener("dragleave", () => card.classList.remove("pin-drop"));
  card.addEventListener("drop", (event) => {
    if (!acceptsPlaylists(event)) return;
    event.preventDefault();
    card.classList.remove("pin-drop");
    const payload = draggedMedia();
    run(async () => {
      const dragged = playlistMember(await payload);
      if (!dragged) return;
      if (!target) {
        await api("/playlist-folders/members", "POST", { folder: row.id, members: [dragged] });
        return;
      }
      // A playlist dropped on itself makes no folder.
      if (JSON.stringify(dragged) === JSON.stringify(target)) return;
      const name = prompt(tr("Folder name"), "")?.trim();
      if (name) await api("/playlist-folders", "POST", { name, members: [dragged, target] });
    });
  });
}

// The menu of a row, as GTK's: core's Menu offers its entries, and `media` is what it adds,
// downloads and deletes. `play(mode, shuffled)` plays it; `place` adds what a queue entry
// (`queue`, its removal) or a playlist entry (`entry`, its removal) offers.
function rowMenu(row, kind, media, play, place = {}) {
  const menu = sections(), options = row.menu;
  if (row.header)
    menu.add("widget", {
      header: { ...row.header, cover: cardCover(kind, row), preview: row.artwork_previews?.[0], round: kind === "artist" },
    });
  if (place.queue) menu.add("fixed", [tr("Remove from Queue"), place.queue, "rufin-list-remove-symbolic"]);
  if (options.play) menu.add("playback", playMenu(play));
  if (options.radio) menu.add("playback", radioMenu(options.radio));
  if (options.add_to_playlist) menu.add("collection", playlistMenu(media));
  if (place.entry) menu.add("collection", [...place.entry, "rufin-list-remove-symbolic"]);
  if (options.create_playlist)
    menu.add("collection", [tr("Create a playlist"), () => openName(media, row.title), "rufin-playlists-compact-symbolic"]);
  if (options.favorite)
    menu.add("collection", row.favorite
      ? [tr("Remove from Favorites"), () => setFavorite(row, kind), "rufin-heart-filled-symbolic"]
      : [tr("Add to Favorites"), () => setFavorite(row, kind), "rufin-heart-outline-symbolic"]);
  if (options.edit_metadata && row.header)
    menu.add("details", [tr("Edit metadata"), () => openMetadata({ kind, uri: row.uri }), "rufin-document-edit-symbolic"]);
  if (options.video) menu.add("details", videoAction(row.uri, options.video));
  if (options.go_to) menu.add("details", goToMenu(row));
  if (options.share) menu.add("details", shareAction(options.share));
  for (const entry of playlistActions(row, kind, options)) menu.add("fixed", entry);
  if (options.download) menu.add("downloads", [tr("Download"), () => api("/downloads", "POST", media), "rufin-download-symbolic"]);
  if (options.remove_download)
    menu.add("downloads", [
      kind === "track" ? tr("Remove Download") : tr("Remove Downloads"),
      () => api("/downloads", "DELETE", media),
      "rufin-user-trash-symbolic",
    ]);
  if (options.delete_permanently) menu.add("downloads", deleteAction(media));
  // Details and the pin close the menu, just above the rating.
  if (row.header) menu.add("fixed", [tr("Details"), () => openDetails(row.header.details), "rufin-info-symbolic"]);
  if (options.pin) menu.add("details", pinAction(options.pin));
  if (options.rating && "half_stars" in row)
    menu.add("widget", {
      rating: {
        rating: row.rating,
        half: row.half_stars,
        set: async (rating) => {
          await api("/rating", "POST", { kind, uri: row.uri, rating: rating || null });
          row.rating = rating;
        },
      },
    });
  return menu.items;
}

// A playlist's, smart playlist's or playlist folder's own actions, as core's Menu offers them.
function playlistActions(row, kind, options) {
  const actions = [];
  const name = row.title || row.name;
  const remove = (path) => async () => {
    if (confirm(`${tr("Delete Playlist")}\n${tr('Delete "{name}"?', { name })}`)) await api(path, "DELETE", { id: row.id });
  };
  if (kind === "playlist-folder") {
    if (options.edit)
      actions.push([tr("Rename folder"), async () => {
        const renamed = prompt(tr("Rename folder"), name)?.trim();
        if (renamed) await api("/playlist-folders", "PATCH", { key: row.id, name: renamed });
      }, "rufin-document-edit-symbolic"]);
    if (options.delete)
      actions.push([tr("Delete folder"), () => api("/playlist-folders", "DELETE", { key: row.id }), "rufin-process-stop-symbolic"]);
    return actions;
  }
  if (kind !== "playlist" && kind !== "smart-playlist") return actions;
  const smart = kind === "smart-playlist";
  if (options.export) actions.push([tr("Export playlist"), () => openPlaylistTransfer(row), "rufin-document-send-symbolic"]);
  if (options.edit)
    actions.push([tr("Edit"), () => (smart ? openSmartPlaylist({ key: row.id }) : editPlaylist(row)), "rufin-document-edit-symbolic"]);
  if (options.add_current) {
    const current = state.playback?.current?.track?.uri;
    actions.push([
      tr("Add current"),
      () => playlistMedia(row.id, { uris: [current] }),
      "rufin-list-add-symbolic",
      undefined,
      false,
      !current,
    ]);
  }
  if (options.folder != null) {
    const members = [playlistMember({ kind, row })];
    actions.push(folderMenu(members));
    if (options.folder) {
      const folder = opened?.route?.PlaylistFolder?.key ?? null;
      actions.push([tr("Remove from folder"), () => api("/playlist-folders/members", "DELETE", { folder, members }), "rufin-list-remove-symbolic"]);
    }
  }
  if (options.remove_unavailable)
    actions.push([tr("Remove unavailable tracks"), () => api(`/playlists/remove-unavailable?id=${row.id}`, "POST"), "rufin-user-trash-symbolic"]);
  if (options.delete)
    actions.push([tr("Delete"), remove(smart ? "/smart-playlists" : "/playlists"), "rufin-process-stop-symbolic"]);
  return actions;
}

function bindCard(card) {
  for (const node of card.querySelectorAll(".detail-title, .detail-meta > .detail-facts")) slideText(node);
  // The header's width, not the row's, which the fitting itself changes.
  for (const actions of card.querySelectorAll(".detail-actions")) {
    new ResizeObserver(() => fitActions(actions)).observe(card);
    fitActions(actions);
  }
  {
    const host = card.parentElement;
    bindHoverControls(card);
    for (const chip of card.querySelectorAll("[data-rating-chip]")) bindRatingChip(chip);
    const row = mediaRow(card),
      kind = card.dataset.kind;
    if (!card.classList.contains("pin-row")) {
      bindDrag(card, () => mediaSelection(kind, row));
      bindPlaylistDrop(card, kind, row);
    }
    const open = () => {
      if (row.page) return navigate(row.page);
      host
        .querySelectorAll(".album-card.selected")
        .forEach((node) => node.classList.remove("selected"));
      card.classList.add("selected");
    };
    const play = (mode, shuffled = false) => queueMedia(mediaSelection(kind, row), mode, { shuffled });
    // What adding, downloading or deleting it takes: the page it plays, else its track.
    const media = row.play ? { page: row.play } : { uris: [row.uri] };
    const menu = (anchor, event) => showMenu(rowMenu(row, kind, media, play), anchor, event);
    card.addEventListener("click", (event) => {
      const button = event.target.closest("[data-action]");
      if (!button) return;
      event.preventDefault();
      const action = button.dataset.action;
      run(() => {
        if (action === "open") return open();
        if (action === "genre") return navigate(JSON.parse(button.dataset.page));
        if (action === "step-showcase") return stepShowcase(card, button.dataset.forward === "true");
        if (action === "link") return openLinks(row, button.dataset.field, button);
        if (action === "favorite") return setFavorite(row, kind);
        if (action === "rate")
          return setRating(button.closest("[data-rating-chip]"), button, event.detail ? event.clientX : Infinity, kind, row.uri);
        if (action === "edit") return kind === "playlist" ? editPlaylist(row) : openSmartPlaylist({ key: row.id });
        if (action === "radio") return playRadio(row.menu.radio);
        if (action === "create-playlist") return openName(media, row.title);
        if (action === "download") return api("/downloads", "POST", media);
        if (action === "remove-download") return api("/downloads", "DELETE", media);
        if (action === "menu") return menu(button);
        return play(action);
      });
      if (event.detail && button.closest(".cover-controls")) {
        button.blur();
      }
    });
    if (kind === "track" || card.classList.contains("pin-row")) {
      card.addEventListener("dblclick", (event) => {
        if (event.target.closest(".cover-open, .collection-title, .pin-open") && (row.play || kind === "track"))
          run(() => play("replace"));
      });
      card.addEventListener("keydown", (event) => {
        if (
          kind === "track" &&
          event.key === "Enter" &&
          event.target.closest('[data-action="open"]')
        ) {
          event.preventDefault();
          run(() => play("replace"));
        }
      });
    }
    card.addEventListener("contextmenu", (event) => {
      // An edited header's fields keep their own menu.
      if (event.target.closest("input")) return;
      event.preventDefault();
      run(() => menu(card, event));
    });
    const genres = card.querySelector(".detail-genre-more")?.parentElement;
    if (genres) bindGenres(genres);
  }
}

// Steps Home's showcase; the header core answers slides in from the side it went to.
async function stepShowcase(head, forward) {
  const response = await fetch("/api/home/showcase", {
    method: "POST",
    headers: { ...browserHeaders(), "Content-Type": "application/json", "HX-Request": "true" },
    body: JSON.stringify({ source: state.source, forward }),
  });
  if (!response.ok) throw new Error(tr("Request failed ({status})", { status: response.status }));
  const template = document.createElement("template");
  template.innerHTML = (await response.text()).trim();
  const next = template.content.querySelector(".detail-showcase");
  if (!next) return head.remove();
  next.classList.add(forward ? "slide-next" : "slide-previous");
  head.replaceWith(next);
  bindCard(next);
  loadCardCovers(next.parentElement, session.signal);
}

const requestedCovers = new WeakSet();

// What a card's picture is read by; None for a playlist folder, whose preview is its picture,
// and for a Quick mix without one.
function cardCover(kind, row) {
  if (kind === "playlist") return { playlist: row.id };
  if (kind === "smart-playlist") return { smart_playlist: row.id };
  if (kind === "quick-mix") return row.picture && { picture: row.picture };
  if (kind === "genre" || kind === "mood") return { genre: row.id, source: row.source };
  return row.uri;
}

function loadCardCovers(host, signal) {
  const cards = [...host.querySelectorAll(".album-card:not([hidden]), .detail-showcase:not(.detail-plain)")].filter(
    (card) => !requestedCovers.has(card),
  );
  cards.forEach((card) => requestedCovers.add(card));
  let next = 0;
  const worker = async () => {
    while (next < cards.length && !signal.aborted) {
      const card = cards[next++],
        row = JSON.parse(card.dataset.row),
        kind = card.dataset.kind;
      const query = cardCover(kind, row);
      if (query) await coverGroup(
        card.querySelector(".cover"),
        query,
        row.artwork_count || 1,
        signal,
        row.artwork_previews,
        card.classList.contains("detail-showcase"),
      );
    }
  };
  // The covers of the nodes these cards replaced go once every card has had the chance to
  // take its own.
  run(async () => {
    try {
      await Promise.all([worker(), worker(), worker(), worker()]);
    } finally {
      releaseCovers();
    }
  });
}

let homeObserver;

function bindHome(signal, offsets) {
  const layouts = [];
  bindCards($("content"));
  for (const section of $("content").querySelectorAll(".home-section")) {
    // A Quick mix row opens its entry's page; its Play group plays the entry as its page lists
    // it, now, next or later.
    for (const tile of section.querySelectorAll(".quick-mix-tile")) {
      const open = tile.querySelector(".quick-mix-open");
      open.onclick = (event) => {
        event.preventDefault();
        navigate(JSON.parse(open.dataset.page));
      };
      const payload = JSON.parse(tile.elements.payload.value);
      const play = (mode) => run(async () => {
        if (!(await api("/home/quick-mix", "POST", { ...payload, mode })).played) notice(tr("Nothing to play here"));
      });
      tile.querySelector(".quick-mix-play").onclick = (event) => {
        event.preventDefault();
        play("replace");
      };
      // Its menu is core's Quick mix menu; it plays the entry and acts on the page it opens.
      const row = mediaRow(tile);
      tile.addEventListener("contextmenu", (event) => {
        event.preventDefault();
        showMenu(rowMenu(row, "quick-mix", { page: row.play }, play), tile, event);
      }, { signal });
    }
    const body = section.querySelector(".home-row");
    if (!body) {
      loadCardCovers(section, signal);
      continue;
    }
    // Rows show in as many whole columns of Home's Size as fit before the peek. The arrows on
    // the shelf's edges move it by the whole entries that fit and rest at its ends, where the
    // shelf stops fading; a reread keeps its place.
    const previous = section.querySelector('[data-action="previous-home"]');
    const next = section.querySelector('[data-action="next-home"]');
    const strip = body.firstElementChild;
    const gap = () => parseFloat(getComputedStyle(strip).columnGap) || 0;
    const fit = () => {
      if (!strip.classList.contains("row-columns")) return;
      const style = getComputedStyle(body);
      const column = parseFloat(style.getPropertyValue("--home-column"));
      const peek = parseFloat(style.getPropertyValue("--home-peek"));
      body.style.setProperty("--home-fit", Math.max(1, Math.round((body.clientWidth - peek) / (column + gap()))));
    };
    const ends = () => {
      const start = body.scrollLeft > 0;
      const end = body.scrollLeft + body.clientWidth < body.scrollWidth - 1;
      previous.disabled = !start;
      next.disabled = !end;
      body.dataset.more = [start && "start", end && "end"].filter(Boolean).join(" ");
      section.dataset.offset = body.scrollLeft;
    };
    fit();
    body.scrollLeft = offsets.get(section.dataset.block) || 0;
    body.addEventListener("scroll", ends, { passive: true, signal });
    for (const [button, sign] of [[previous, -1], [next, 1]])
      button.onclick = () => {
        // A page starts a peek after a whole entry, so the one before it shows at that edge.
        const stride = strip.firstElementChild.getBoundingClientRect().width + gap();
        const peek = parseFloat(getComputedStyle(body).getPropertyValue("--home-peek"));
        const count = Math.max(1, Math.floor((body.clientWidth - peek) / stride));
        const first = Math.round((body.scrollLeft + peek) / stride);
        body.scrollTo({ left: Math.max(0, (first + sign * count) * stride - peek), behavior: "smooth" });
      };
    loadCardCovers(section, signal);
    ends();
    layouts.push(() => {
      fit();
      ends();
    });
  }
  homeObserver = new ResizeObserver(() =>
    layouts.forEach((layout) => layout()),
  );
  homeObserver.observe($("content"));
}

function disposeHome() {
  homeObserver?.disconnect();
  homeObserver = null;
}

export {
  bindRatingChip,
  removeEntries,
  selection,
  shown,
  showTrackMenu,
  cardCover,
  init,
  openLinks,
  loadView,
  markCurrent,
  navigate,
  opened,
  playUris,
  rowMenu,
  reopen,
  showChanged,
  setFavorite,
  showPage,
  showRating,
  starValue,
  viewRequest,
  disposeHome,
  bindCards,
};
