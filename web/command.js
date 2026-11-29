// The command center: one panel for search, places, commands and settings, as on GTK. A click
// on the header's field opens it over the field; Ctrl+K opens it a little above the window's
// middle.
import { $, cover, el, icon, run, tr } from "./ui.js";
import { api, state } from "./connection.js";
import { cardCover, navigate, playUris, rowMenu, setFavorite } from "./library.js";
import { mediaSelection, playlistMedia, queueMedia } from "./drag.js";
import { goToMenu, playRadio } from "./menus.js";
import { openPreferences } from "./preferences.js";

const KINDS = [
  ["tracks", "Tracks", "track"],
  ["albums", "Albums", "album"],
  ["artists", "Artists", "artist"],
];
const KIND_NAMES = { track: "Track", album: "Album", artist: "Artist" };
// How many settings a search lists; typing more narrows them.
const SETTINGS_SHOWN = 8;

// What the list shows: everything, the app's commands, or a narrower list such as what can be
// done with one result.
let scope = "all";
let narrowed = null;
// What was typed before the list was narrowed, which Backspace brings back.
let typed = "";
let lyrics = false;
// The rows Enter can run, in the order they are listed, and the selected one.
let rows = [];
let selected = 0;
let found = null;
let recents = [];
let searchTimer = 0;
let request = null;
let covers = null;

const open = () => !$("command-center").hidden;
const query = () => $("command-entry").value.trim();

function show(anchor) {
  if (open()) {
    if (anchor === "middle") close();
    return;
  }
  const panel = $("command-center");
  const field = $("topbar-search").getBoundingClientRect();
  const atField = anchor === "field" && field.width > 0;
  const width = Math.min(620, innerWidth - 24);
  const center = atField ? field.left + field.width / 2 : innerWidth / 2;
  panel.style.width = `${width}px`;
  panel.style.left = `${Math.max(12, Math.min(innerWidth - width - 12, center - width / 2))}px`;
  panel.style.top = atField ? `${Math.max(3, field.top - 4)}px` : `${Math.round(innerHeight * 0.15)}px`;
  panel.dataset.from = atField ? "field" : "middle";
  $("topbar-search").toggleAttribute("data-open", atField);
  scope = "all";
  selected = 0;
  $("command-scrim").hidden = false;
  panel.hidden = false;
  render();
  $("command-entry").focus();
  $("command-entry").select();
  run(async () => {
    recents = (await api("/search/recent")).results;
    if (open()) render();
  });
}

function close() {
  if (!open()) return;
  $("command-center").hidden = true;
  $("command-scrim").hidden = true;
  $("topbar-search").removeAttribute("data-open");
  request?.abort();
  covers?.abort();
  clearTimeout(searchTimer);
  if (scope !== "all") leave();
  showQuery();
}

// The header's field shows the query, or its placeholder.
function showQuery() {
  const text = scope === "all" ? query() : "";
  $("command-query").textContent = text || tr("Search");
  $("command-open").toggleAttribute("data-query", !!text);
}

// Narrows the list to `rows` under `title`; what was typed comes back with Backspace.
function narrow(title, list) {
  if (scope === "all") typed = $("command-entry").value;
  scope = "narrowed";
  narrowed = { title, rows: list };
  $("command-entry").value = "";
  selected = 0;
  render();
}

function leave() {
  scope = "all";
  narrowed = null;
  $("command-entry").value = typed;
  typed = "";
  selected = 0;
}

// A menu's actions as rows: a submenu gives its rows, a plain "Play" under it takes its name
// and one whose name does not say what it belongs to is told with it; the playlists are listed
// here.
function flatten(actions) {
  const list = [];
  for (const action of actions) {
    // Separators, the header and the rating are no rows here, as on GTK.
    if (!Array.isArray(action)) continue;
    const [label, execute, name, children, , disabled] = action;
    if (disabled) continue;
    if (children?.playlistTarget) {
      list.push({ title: label, icon: name, more: () => listPlaylists(children.playlistTarget) });
    } else if (Array.isArray(children)) {
      for (const [child, go, childIcon] of children.filter(Boolean)) {
        const title = child.startsWith(label) ? child : child === tr("Play") ? label : `${label} · ${child}`;
        list.push({ title, icon: childIcon || name, go });
      }
    } else if (execute) {
      list.push({ title: label, icon: name, go: execute });
    }
  }
  return list;
}

function listPlaylists(target) {
  narrow(tr("Add to Playlist"), []);
  run(async () => {
    const parameters = new URLSearchParams({ ...(state.source ? { source: state.source } : {}), q: "", offset: 0, limit: 500 });
    const result = await api(`/playlists/destinations?${parameters}`);
    if (scope !== "narrowed" || narrowed?.title !== tr("Add to Playlist")) return;
    narrowed.rows = result.playlists.map((playlist) => ({
      title: playlist.name,
      icon: "rufin-playlists-compact-symbolic",
      go: () => playlistMedia(playlist.id, target),
    }));
    render();
  });
}

// A row that runs something: its icon or cover and its name.
function row(lead, title, action) {
  const node = el("div", "command-row");
  node.setAttribute("role", "option");
  node.append(lead, title);
  if (action.more) node.append(icon("rufin-go-next-symbolic"));
  const index = rows.length;
  node.addEventListener("click", () => activate(index, false));
  node.addEventListener("pointermove", () => index !== selected && select(index, false));
  rows.push({ node, ...action });
  return node;
}

// An entry without an icon keeps the icons' column.
const lead = (name) => (name ? icon(name) : el("span", "command-blank"));

function named(entries) {
  return entries.map((entry) =>
    row(entry.lead || lead(entry.icon), el("span", "command-title", entry.title), {
      hint: entry.more ? "Open" : "Run",
      go: entry.go,
      more: entry.more,
    }),
  );
}

// The sidebar's places, as it lists them.
function places(needle) {
  return [...document.querySelectorAll("#navigation nav a[data-route]:not([hidden])")]
    .filter((link) => !needle || link.title.toLowerCase().includes(needle))
    .map((link) => ({
      title: link.title,
      lead: link.querySelector(".icon")?.cloneNode(true),
      go: () => link.click(),
    }));
}

// The main menu's entries are the app's commands.
function commands(needle) {
  return [...document.querySelectorAll("#main-menu .menu-item:not([hidden])")]
    .map((item) => ({
      title: item.textContent.trim(),
      lead: item.querySelector(".icon")?.cloneNode(true),
      go: () => item.click(),
    }))
    .filter((command) => command.title && (!needle || command.title.toLowerCase().includes(needle)));
}

// The settings Preferences holds whose names hold every word typed; one opens its page there.
function settings(text) {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  const list = [];
  for (const section of document.querySelectorAll('#preferences-dialog section[id^="pref-"]')) {
    const page = section.id.slice(5);
    const tab = document.querySelector(`#preferences-dialog .pref-tab[data-page="${page}"]`);
    const pageTitle = tab?.textContent.trim() || "";
    for (const node of section.querySelectorAll(".pref-row")) {
      const title = node.querySelector(".pref-label > span")?.textContent.trim();
      if (!title) continue;
      const group = node.closest(".pref-group")?.previousElementSibling;
      const context = [pageTitle, group?.matches("h4") ? group.textContent.trim() : ""].filter(Boolean).join(" · ");
      const searchable = `${title} ${node.querySelector("small")?.textContent || ""} ${context}`.toLowerCase();
      if (!words.every((word) => searchable.includes(word))) continue;
      list.push({
        title,
        context,
        lead: tab?.querySelector(".icon")?.cloneNode(true),
        go: () => {
          openPreferences(page);
          const part = node.closest("[data-tabs]");
          if (part) document.querySelector(`input[name="${part.dataset.tabs}"][value="${part.dataset.tab}"]`)?.click();
          requestAnimationFrame(() => {
            node.scrollIntoView({ block: "center" });
            node.querySelector("input, select, button")?.focus({ preventScroll: true });
          });
        },
      });
      if (list.length === SETTINGS_SHOWN) return list;
    }
  }
  return list;
}

// The page of an album or an artist, in the selected library.
const pageOf = (kind, uri) => ({
  route: { [kind === "album" ? "AlbumDetail" : "ArtistDetail"]: uri },
  source: state.source || undefined,
  folder: state.selectedLibrary || undefined,
});

function picture(kind, uri, preview) {
  const node = el("span", `cover mini${kind === "artist" ? " round" : ""}`);
  node.append(icon("rufin-symbolic"));
  void cover(node, uri, covers.signal, preview).catch(() => {});
  return node;
}

// A result or a remembered one. Enter plays; Shift+Enter and a click open the page of an album
// or an artist.
function mediaRow(kind, item, text) {
  const remember = () =>
    api("/search/recent", "POST", { kind, uri: item.uri, title: item.title, subtitle: item.subtitle || "" }).catch(() => {});
  const node = row(picture(kind, item.cover || item.uri, item.preview), text, {
    hint: "Play",
    opens: kind !== "track",
    actions: item.row && (() => {
      const media = kind === "track" ? { uris: [item.uri] } : mediaSelection(kind, item.row);
      const play = (mode, shuffled = false) =>
        kind === "track" && mode === "replace" && !shuffled ? playUris([item.uri]) : queueMedia(media, mode, { shuffled });
      narrow(item.title, flatten(rowMenu(item.row, kind, media, play)));
    }),
    go: (play) => {
      void remember();
      if (kind === "track") return playUris([item.uri]);
      if (play) return queueMedia({ page: item.page }, "replace");
      return navigate(item.page);
    },
  });
  node.classList.add("command-result");
  return node;
}

function resultRow(kind, found) {
  const text = el("span", "command-title");
  text.append(el("b", "", found.title || found.name));
  if (kind !== "artist" && found.artist) text.append(el("span", "command-sub", found.artist));
  if (found.lyrics) {
    const snippet = el("span", "command-snippet");
    for (const part of found.lyrics) snippet.append(part.highlighted ? el("mark", "", part.text) : part.text);
    text.append(snippet);
  }
  return mediaRow(kind, {
    uri: found.uri,
    cover: cardCover(kind, found),
    preview: found.artwork_previews?.[0],
    title: found.title || found.name,
    subtitle: kind === "artist" ? "" : found.artist,
    page: kind === "track" ? null : found.play || found.page,
    row: found,
  }, text);
}

function recentRow(recent) {
  const text = el("span", "command-title");
  text.append(el("b", "", recent.title));
  text.append(el("span", "command-sub", [tr(KIND_NAMES[recent.kind]), recent.subtitle].filter(Boolean).join(" · ")));
  const node = mediaRow(recent.kind, { ...recent, page: recent.kind === "track" ? null : pageOf(recent.kind, recent.uri) }, text);
  const remove = el("button", "icon-button command-remove");
  remove.type = "button";
  remove.title = tr("Remove");
  remove.setAttribute("aria-label", tr("Remove"));
  remove.append(icon("rufin-window-close-symbolic"));
  remove.addEventListener("click", (event) => {
    event.stopPropagation();
    run(async () => {
      await api(`/search/recent?${new URLSearchParams({ kind: recent.kind, uri: recent.uri })}`, "DELETE");
      recents = recents.filter((other) => other !== recent);
      render();
    });
  });
  node.append(remove);
  return node;
}

// What can be done with the playing track comes first.
function playing() {
  const track = state.playback?.current?.track;
  const menu = track?.menu;
  if (!menu) return [];
  const list = [];
  if (menu.favorite)
    list.push({
      title: track.favorite ? tr("Remove from Favorites") : tr("Add to Favorites"),
      icon: track.favorite ? "rufin-heart-filled-symbolic" : "rufin-heart-outline-symbolic",
      go: () => setFavorite(track),
    });
  if (menu.add_to_playlist)
    list.push({ title: tr("Add to Playlist"), icon: "rufin-playlists-compact-symbolic", more: () => listPlaylists({ uris: [track.uri] }) });
  const destinations = menu.go_to && goToMenu(track);
  if (destinations)
    list.push({ title: tr("Go to"), icon: "rufin-external-link-compact-symbolic", more: () => narrow(tr("Go to"), flatten([destinations])) });
  if (menu.radio) list.push({ title: tr("Track radio"), icon: "rufin-audio-only-symbolic", go: () => playRadio(menu.radio) });
  return list;
}

function render() {
  const text = query();
  const needle = text.toLowerCase();
  covers?.abort();
  covers = new AbortController();
  rows = [];
  const nodes = [];
  const heading = (title, link) => {
    const node = el("div", "command-heading", title);
    if (link) node.append(link);
    nodes.push(node);
  };
  const holds = (entry) => !needle || entry.title.toLowerCase().includes(needle);
  if (scope === "commands") {
    heading(tr("Commands"));
    nodes.push(...named(commands(needle)));
  } else if (scope === "narrowed") {
    heading(narrowed.title);
    nodes.push(...named(narrowed.rows.filter(holds)));
  } else {
    if (text) {
      nodes.push(
        row(icon("rufin-search-symbolic"), el("span", "command-title", tr('Search for "{query}"', { query: text })), {
          hint: "Open",
          go: () => found?.query === text && navigate(found.page),
        }),
      );
      for (const [name, title, kind] of KINDS) {
        const items = found?.query === text && found.lyrics === lyrics ? found[name] : [];
        if (!items.length) continue;
        heading(tr(title));
        for (const item of items) nodes.push(resultRow(kind, item));
      }
    } else {
      nodes.push(...named(playing()));
      if (recents.length) {
        const clear = el("button", "command-link", tr("Clear"));
        clear.type = "button";
        clear.addEventListener("click", () =>
          run(async () => {
            await api("/search/recent", "DELETE");
            recents = [];
            render();
          }),
        );
        heading(tr("Recent searches"), clear);
        for (const recent of recents) nodes.push(recentRow(recent));
      }
    }
    const listed = places(needle);
    if (listed.length) heading(tr("Go to"));
    nodes.push(...named(listed));
    const matching = text ? commands(needle) : [];
    if (matching.length) heading(tr("Commands"));
    nodes.push(...named(matching));
    const preferences = text ? settings(text) : [];
    if (preferences.length) heading(tr("Preferences"));
    for (const setting of preferences) {
      const node = row(setting.lead || lead(), el("span", "command-title", setting.title), { hint: "Run", go: setting.go });
      node.append(el("span", "command-place", setting.context));
      nodes.push(node);
    }
  }
  $("command-list").replaceChildren(...nodes);
  $("command-scope").hidden = scope === "all";
  $("command-scope").textContent = scope === "commands" ? tr("Commands") : narrowed?.title || "";
  $("command-modes").hidden = scope !== "all";
  select(Math.min(selected, Math.max(0, rows.length - 1)), true);
}

function select(index, scroll) {
  selected = index;
  rows.forEach((item, at) => item.node.setAttribute("aria-selected", String(at === index)));
  const item = rows[index];
  if (scroll) item?.node.scrollIntoView({ block: "nearest" });
  const all = scope === "all";
  $("command-enter-hint").textContent = tr(item?.hint || "Open");
  $("command-shift-hint").hidden = !item?.opens;
  $("command-actions-hint").hidden = !item?.actions;
  $("command-back-hint").hidden = all;
  $("command-mode-hint").hidden = !all;
  $("command-commands-hint").hidden = !all;
  $("command-mode-label").textContent = tr(lyrics ? "By Title" : "By Lyrics");
}

function activate(index, play) {
  const item = rows[index];
  if (!item) return;
  if (item.more) return item.more();
  close();
  run(async () => item.go(play));
}

// Reads what the query finds, a moment after the typing rests.
function search() {
  clearTimeout(searchTimer);
  request?.abort();
  const text = query();
  if (scope !== "all" || !text) return;
  searchTimer = setTimeout(() => {
    request = new AbortController();
    const signal = request.signal;
    run(async () => {
      const parameters = new URLSearchParams({ q: text, ...(lyrics ? { mode: "lyrics" } : {}) });
      const result = await api(`/search?${parameters}`, "GET", undefined, signal).catch((error) => {
        if (signal.aborted) return null;
        throw error;
      });
      if (!result || signal.aborted || query() !== text) return;
      found = { ...result, query: text, lyrics };
      if (open()) render();
    });
  }, 200);
}

function setMode(byLyrics) {
  lyrics = byLyrics;
  $("command-by-title").setAttribute("aria-pressed", String(!lyrics));
  $("command-by-lyrics").setAttribute("aria-pressed", String(lyrics));
  render();
  search();
}

function init() {
  $("command-open").addEventListener("click", () => show("field"));
  $("fullscreen-search").addEventListener("click", () => show("middle"));
  $("command-scrim").addEventListener("pointerdown", close);
  $("command-by-title").addEventListener("click", () => setMode(false));
  $("command-by-lyrics").addEventListener("click", () => setMode(true));
  $("command-entry").addEventListener("input", () => {
    const entry = $("command-entry");
    // A leading > lists the app's commands.
    if (scope === "all" && entry.value.startsWith(">")) {
      scope = "commands";
      typed = "";
      entry.value = entry.value.slice(1);
    }
    selected = 0;
    render();
    search();
  });
  $("command-entry").addEventListener("keydown", (event) => {
    if (event.key === "Tab" && event.ctrlKey) {
      if (scope === "all") setMode(!lyrics);
    } else if (event.ctrlKey || event.altKey || event.metaKey) {
      return;
    } else if (event.key === "Escape") {
      close();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const step = event.key === "ArrowDown" ? 1 : -1;
      select(Math.max(0, Math.min(rows.length - 1, selected + step)), true);
    } else if (event.key === "Enter") {
      activate(selected, !event.shiftKey);
    } else if (event.key === "Tab") {
      // Tab lists what can be done with the selected result.
      if (!event.shiftKey) rows[selected]?.actions?.();
    } else if (event.key === "Backspace" && scope !== "all" && !$("command-entry").value) {
      leave();
      render();
      search();
    } else {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
  });
  // Ctrl+K opens it in the middle, as in GTK; under a dialog it takes no keys.
  document.addEventListener("keydown", (event) => {
    if (!event.ctrlKey || event.altKey || event.shiftKey || event.key.toLowerCase() !== "k" || document.querySelector("dialog[open]")) return;
    event.preventDefault();
    show("middle");
  });
  showQuery();
}

export { init };
