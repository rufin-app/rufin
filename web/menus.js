import { tr } from "./ui.js";
import { api, state } from "./connection.js";

import { bindRatingChip, loadView, navigate, showRating, starValue } from "./library.js";

import { $, button, cover, el, icon, run, notice, setIcon } from "./ui.js";
import { sourceIcon } from "./sources.js";
import { openMetadata } from "./metadata.js";

// Plays the radio a row's menu offers.
function playRadio(seed, mode = "replace") {
  return api("/queue/radio", "POST", { ...seed, mode });
}

let menuAnchor = null;

let submenuAnchor = null;

let submenuRequest = null;

// The header's cover, read while the menu is open.
let menuCovers = new AbortController();

function closeMenus() {
  menuAnchor
    ?.closest(".album-card, .pin-row")
    ?.classList.remove("menu-open", "controls-visible");
  submenuRequest?.abort();
  menuCovers.abort();
  for (const id of ["context-submenu", "track-menu"])
    if ($(id).matches(":popover-open")) $(id).hidePopover();
}

// A menu's entries: actions as [label, execute, icon, children, destructive, disabled], null between
// sections, and the header and rating rows. A row with both `execute` and `children` runs
// `execute`, and its arrow opens the submenu, as GTK's Play and radio rows do.
function menuItems(menu, actions) {
  menu.replaceChildren();
  for (const entry of actions) {
    if (!entry) {
      menu.append(el("hr"));
      continue;
    }
    if (entry.header) {
      menu.append(menuHeader(entry.header));
      continue;
    }
    if (entry.rating) {
      menu.append(ratingRow(entry.rating));
      continue;
    }
    const [label, execute, name, children, destructive, disabled] = entry;
    const item = button(
      label,
      async () => {
        if (children && !execute) {
          await openSubmenu(children, item, true);
          return;
        }
        closeMenus();
        await execute();
      },
      name,
      destructive ? "menu-item destructive" : "menu-item",
    );
    if (name) item.append(document.createTextNode(label));
    item.setAttribute("role", "menuitem");
    item.disabled = !!disabled;
    if (children) {
      item.setAttribute("aria-haspopup", "menu");
      const more = icon("rufin-go-next-symbolic");
      item.append(more);
      if (execute)
        more.addEventListener("click", (event) => {
          event.stopPropagation();
          run(() => openSubmenu(children, item, true));
        });
      item.addEventListener("pointerenter", (event) => {
        if (event.pointerType === "mouse") run(() => openSubmenu(children, item, false));
      });
      item.addEventListener("keydown", (event) => {
        if (event.key === "ArrowRight") {
          event.preventDefault();
          run(() => openSubmenu(children, item, true));
        }
      });
    } else if (menu === $("track-menu"))
      item.addEventListener("pointerenter", () => {
        if ($("context-submenu").matches(":popover-open"))
          $("context-submenu").hidePopover();
      });
    menu.append(item);
  }
}

// Entries in the sections GTK's menus keep: a separator wherever the section changes.
function sections() {
  const items = [];
  let last = null;
  return {
    items,
    add(section, entry) {
      if (!entry) return;
      if (last !== null && last !== section) items.push(null);
      items.push(entry);
      last = section;
    },
  };
}

// The header a track, album or artist menu starts with: its cover, title and subtitle.
function menuHeader({ title, subtitle, cover: picture, preview, round }) {
  const node = el("div", "menu-header");
  const art = el("span", `cover mini${round ? " round" : ""}`);
  art.append(icon("rufin-symbolic"));
  void cover(art, picture, menuCovers.signal, preview).catch(() => {});
  const text = el("span", "menu-header-text");
  text.append(el("strong", "", title));
  if (subtitle) text.append(el("span", "", subtitle));
  node.append(art, text);
  return node;
}

// The rating stars a menu ends with; a star sets the rating, the shown one clears it.
function ratingRow({ rating, half, set }) {
  const row = el("div", "menu-rating");
  row.dataset.rating = String(rating || 0);
  row.dataset.half = String(!!half);
  row.setAttribute("role", "group");
  row.setAttribute("aria-label", tr("Rating"));
  for (let star = 0; star < 5; star += 1) {
    const node = el("button");
    node.type = "button";
    node.dataset.star = String(star);
    node.setAttribute("aria-label", `${star + 1}/5`);
    node.append(icon("rufin-star-outline-symbolic"));
    node.addEventListener("click", (event) => {
      const value = starValue(row, node, event.detail ? event.clientX : Infinity);
      const next = Number(row.dataset.rating) === value ? 0 : value;
      showRating(row, next);
      run(() => set(next));
    });
    row.append(node);
  }
  bindRatingChip(row);
  return row;
}

// The Play submenu: Play, Play Next and Play Later, then each shuffled; its row plays.
function playMenu(play) {
  const placements = [
    ["replace", "rufin-media-playback-start-symbolic"],
    ["next", "rufin-mail-forward-symbolic"],
    ["append", "rufin-go-last-symbolic"],
  ];
  const labels = [
    [tr("Play"), tr("Play Next"), tr("Play Later")],
    [tr("Play (shuffled)"), tr("Play Next (shuffled)"), tr("Play Later (shuffled)")],
  ];
  const children = [];
  for (const [shuffled, names] of [[false, labels[0]], [true, labels[1]]]) {
    if (shuffled) children.push(null);
    placements.forEach(([mode, name], index) =>
      children.push([names[index], () => play(mode, shuffled), name]),
    );
  }
  return [tr("Play"), () => play("replace", false), "rufin-media-playback-start-symbolic", children];
}

function showMenu(actions, anchor, event) {
  closeMenus();
  menuAnchor = anchor;
  anchor.closest(".album-card, .pin-row")?.classList.add("menu-open");
  submenuAnchor = null;
  menuCovers = new AbortController();
  const menu = $("track-menu");
  menuItems(menu, actions);
  menu.showPopover();
  const rect = anchor.getBoundingClientRect();
  menu.style.left = `${Math.max(8, Math.min(event?.clientX || rect.right, innerWidth - menu.offsetWidth - 8))}px`;
  menu.style.top = `${Math.max(8, Math.min(event?.clientY || rect.bottom, innerHeight - menu.offsetHeight - 8))}px`;
  menu.querySelector("button")?.focus();
}

async function openSubmenu(children, anchor, focus) {
  const menu = $("context-submenu");
  if (submenuAnchor === anchor && menu.matches(":popover-open")) {
    if (focus) menu.querySelector("input,button")?.focus();
    return;
  }
  submenuAnchor = anchor;
  submenuRequest?.abort();
  submenuRequest = new AbortController();
  if (children.playlistTarget)
    renderPlaylistSubmenu(menu, children.playlistTarget, submenuRequest.signal);
  else if (children.folderMembers)
    renderFolderSubmenu(menu, children.folderMembers, submenuRequest.signal);
  else menuItems(menu, children);
  menu.showPopover();
  positionSubmenu(menu, anchor);
  if (focus) menu.querySelector("input,button")?.focus();
}

function positionSubmenu(menu, anchor) {
  const rect = anchor.getBoundingClientRect();
  menu.style.left = `${Math.max(8, rect.right + menu.offsetWidth + 4 <= innerWidth ? rect.right + 4 : rect.left - menu.offsetWidth - 4)}px`;
  menu.style.top = `${Math.max(8, Math.min(rect.top, innerHeight - menu.offsetHeight - 8))}px`;
}

function radioMenu(seed) {
  const title = {
    track: tr("Track radio"),
    album: tr("Album radio"),
    artist: tr("Artist radio"),
    album_artist: tr("Artist radio"),
    genre: tr("Genre radio"),
    playlist: tr("Playlist radio"),
  }[seed.kind];
  return [
    title,
    () => playRadio(seed, "replace"),
    "rufin-audio-only-symbolic",
    [
      [tr("Play"), () => playRadio(seed, "replace"), "rufin-media-playback-start-symbolic"],
      [tr("Play Next"), () => playRadio(seed, "next"), "rufin-mail-forward-symbolic"],
      [tr("Play Later"), () => playRadio(seed, "append"), "rufin-go-last-symbolic"],
    ],
  ];
}

function playlistMenu(target) {
  return [
    tr("Add to Playlist"),
    null,
    "rufin-playlists-compact-symbolic",
    { playlistTarget: target },
  ];
}

// Go to on a row: the artists, album and server page core lists for it.
function goToMenu(row) {
  const items = (row.go_to || []).map((target) => {
    if (target.url) return [target.title, () => open(target.url, "_blank", "noopener"), "rufin-external-link-compact-symbolic"];
    if (target.name) return [tr("Go to {artist}", { artist: target.name }), () => navigate(target.page), "rufin-artists-symbolic"];
    return [tr("Go to Album"), () => navigate(target.page), "rufin-albums-symbolic"];
  });
  return items.length ? [tr("Go to"), null, "rufin-external-link-compact-symbolic", items] : null;
}

// Share on a row: copies the link core makes for it, as GTK does; a link the server makes asks
// first in the share dialog. Where the browser gives no clipboard, as over plain http, the link
// shows to copy by hand.
let sharing = null;

// Delete permanently, in the danger accent, once the browser confirms it.
function deleteAction(media) {
  return [
    tr("Delete permanently"),
    async () => {
      const text = `${tr("Delete Permanently?")}\n${tr("The files are deleted where they are stored. This cannot be undone.")}`;
      if (confirm(text)) await api("/delete", "POST", media);
    },
    "rufin-user-trash-symbolic",
    undefined,
    true,
  ];
}

function shareAction(share) {
  return [tr("Share"), () => {
    if (!share.dialog) return copyShareLink(share.target, {});
    sharing = share.target;
    $("share-form").reset();
    $("share-downloadable-row").hidden = !share.dialog.downloadable;
    $("share-dialog").showModal();
  }, "rufin-share-symbolic"];
}

async function copyShareLink(target, options) {
  const { url } = await api("/share", "POST", { target, options });
  try {
    await navigator.clipboard.writeText(url);
    notice(tr("Link copied"));
  } catch {
    prompt(tr("Share"), url);
  }
}

function renderPlaylistSubmenu(menu, target, signal) {
  menu.replaceChildren();
  const search = el("input");
  search.type = "search";
  search.placeholder = tr("Search...");
  search.setAttribute("aria-label", tr("Search playlists"));
  const scroll = el("div", "playlist-menu-scroll"),
    window = el("div");
  scroll.append(window);
  menu.append(search, scroll);
  menu.append(
    button(
      tr("New Playlist"),
      () => {
        closeMenus();
        return openName(null, target);
      },
      "rufin-list-add-symbolic",
      "menu-item",
    ),
  );
  menu.lastChild.append(document.createTextNode(tr("New Playlist")));
  // The playlists whose names hold the search, read from the library a window at a time as
  // the list scrolls.
  let shown = 0,
    count = 0,
    reading = null,
    generation = 0,
    timer;
  const read = async (reset) => {
    if (reset) generation += 1;
    else if (reading || shown >= count) return;
    const current = generation;
    const offset = reset ? 0 : shown;
    const params = new URLSearchParams({
      ...(state.source ? { source: state.source } : {}),
      q: search.value,
      offset,
      limit: 100,
    });
    reading = api(`/playlists/destinations?${params}`, "GET", undefined, signal);
    const result = await reading.finally(() => {
      if (current === generation) reading = null;
    });
    if (signal.aborted || current !== generation) return;
    const focused = document.activeElement?.dataset.playlistId;
    if (reset) window.replaceChildren();
    count = result.count;
    shown = offset + result.playlists.length;
    for (const row of result.playlists) {
      const item = button(
        row.name,
        async () => {
          await api("/playlists/entries", "POST", {
            id: row.id,
            ...target,
          });
          closeMenus();
        },
        null,
        "menu-item",
      );
      item.dataset.playlistId = String(row.id);
      item.setAttribute("role", "menuitem");
      window.append(item);
      if (focused === String(row.id)) item.focus({ preventScroll: true });
    }
    if (submenuAnchor) positionSubmenu(menu, submenuAnchor);
  };
  search.addEventListener("input", () => {
    clearTimeout(timer);
    timer = setTimeout(() => run(() => read(true)), 150);
  });
  scroll.addEventListener("scroll", () => {
    if (scroll.scrollTop + scroll.clientHeight >= scroll.scrollHeight - 48) run(() => read(false));
  });
  run(() => read(true));
}

// Add to folder: the folders `members` can go into whose names hold the search, and New folder.
function renderFolderSubmenu(menu, members, signal) {
  menu.replaceChildren();
  const search = el("input");
  search.type = "search";
  search.placeholder = tr("Search...");
  search.setAttribute("aria-label", tr("Search"));
  const list = el("div", "playlist-menu-scroll");
  const create = button(
    tr("New folder"),
    async () => {
      closeMenus();
      const name = prompt(tr("Folder name"), "")?.trim();
      if (name) await api("/playlist-folders", "POST", { name, members });
    },
    "rufin-list-add-symbolic",
    "menu-item",
  );
  create.append(document.createTextNode(tr("New folder")));
  menu.append(search, list, create);
  const read = async () => {
    const { folders } = await api("/playlist-folders/choices", "POST", { q: search.value, members }, signal);
    if (signal.aborted) return;
    list.replaceChildren(
      ...folders.map((folder) => {
        const item = button(
          folder.name,
          async () => {
            closeMenus();
            await api("/playlist-folders/members", "POST", { folder: folder.key, members });
          },
          null,
          "menu-item",
        );
        item.setAttribute("role", "menuitem");
        return item;
      }),
    );
    if (submenuAnchor) positionSubmenu(menu, submenuAnchor);
  };
  search.addEventListener("input", () => run(read));
  run(read);
}

function folderMenu(members) {
  return [tr("Add to folder"), null, "rufin-folders-symbolic", { folderMembers: members }];
}

let detailsCovers = new AbortController();

// Details: the tags and files of a track, album or artist, as GTK's Details dialog shows them.
// A linked value opens the Details of what it names.
async function openDetails(item) {
  const dialog = $("details-dialog");
  const details = await api("/details", "POST", item);
  $("details-title").textContent = details.heading;
  $("details-name").textContent = details.title;
  $("details-subtitle").textContent = details.subtitle;
  $("details-subtitle").hidden = !details.subtitle;
  const art = $("details-cover");
  art.replaceChildren(icon("rufin-symbolic"));
  art.classList.toggle("round", !!item.Artist);
  detailsCovers.abort();
  detailsCovers = new AbortController();
  const uri = item.Track || item.Album || item.Artist.media_uri;
  void cover(art, uri, detailsCovers.signal, details.artwork).catch(() => {});
  $("details-edit").hidden = !details.can_edit;
  $("details-edit").onclick = () => {
    dialog.close();
    const [kind, uri] = item.Track ? ["track", item.Track] : item.Album ? ["album", item.Album] : ["artist", item.Artist.media_uri];
    openMetadata({ kind, uri });
  };
  $("details-summary").hidden = !details.audio_summary.length;
  $("details-summary").replaceChildren(
    ...details.audio_summary.map((field) => {
      const metric = el("div", "details-metric");
      metric.append(el("span", "", field.value), el("small", "", field.label));
      return metric;
    }),
  );
  $("details-sections").replaceChildren(
    ...details.sections.map((section) => {
      const group = el("section", "details-section");
      group.append(el("h3", "", section.title));
      const fields = el("div", "pref-group");
      for (const field of section.fields) {
        const row = el("div", "details-field");
        const value = el("span", "details-value");
        if (field.links.length)
          for (const part of field.links) {
            if (!part.target) value.append(part.text);
            else {
              const link = el("button", "metadata-link", part.text);
              link.type = "button";
              link.addEventListener("click", () => run(() => openDetails(part.target)));
              value.append(link);
            }
          }
        else value.textContent = field.value;
        const text = el("span", "details-text");
        text.append(el("small", "", field.label), value);
        row.append(text);
        if (field.copy) {
          // The copy icon turns into a check for a moment, as on GTK.
          const copy = button(tr("Copy"), async () => {
            await navigator.clipboard.writeText(field.value);
            setIcon(copy.firstElementChild, "rufin-object-select-symbolic");
            setTimeout(() => setIcon(copy.firstElementChild, "rufin-edit-copy-symbolic"), 1500);
          }, "rufin-edit-copy-symbolic");
          row.append(copy);
        }
        if (field.musicbrainz_url) {
          const site = button(tr("Open on MusicBrainz"), () => open(field.musicbrainz_url, "_blank", "noopener"));
          site.replaceChildren(Object.assign(el("img"), { src: "/site-icons/musicbrainz", alt: "" }));
          row.append(site);
        }
        fields.append(row);
      }
      group.append(fields);
      return group;
    }),
  );
  if (!dialog.open) dialog.showModal();
  dialog.querySelector(".details-body").scrollTop = 0;
}

let editingPlaylist = null;
let transferPlaylist = null;

async function openPlaylistTransfer(playlist = null) {
  transferPlaylist = playlist;
  $("playlist-transfer-title").textContent = playlist ? tr("Export Playlist") : tr("Import Playlist");
  $("playlist-transfer-path").value = playlist ? `${playlist.name}.m3u8` : "";
  for (const name of ["link", "mode", "format"]) $("playlist-transfer-" + name + "-row").hidden = !playlist;
  $("playlist-transfer-link").checked = false;
  // A smart playlist exports what it lists; only a playlist links to its file.
  if (playlist)
    $("playlist-transfer-link-row").hidden =
      playlist.kind === "smart-playlist" || !(await api(`/playlists/file?id=${playlist.id}`)).can_link;
  const sources = await api("/sources");
  $("playlist-transfer-source").replaceChildren(new Option(tr("Rufin host"), ""), ...sources.sources.filter(source => ["local", "smb", "webdav"].includes(source.kind)).map(source => new Option(source.name, source.id)));
  $("playlist-transfer-source").value = state.source || "";
  $("playlist-transfer-dialog").showModal();
}

let newPlaylistUris = { uris: [] };
let playlistSource = null;
let playlistPublic = null;

// Edits `playlist`, or makes a new one of `uris` (or a {page}), its name starting as `name`.
async function openName(playlist = null, uris = [], name = "") {
  editingPlaylist = playlist;
  $("name-dialog").classList.toggle("playlist-edit", !!playlist);
  $("playlist-apply").textContent = playlist ? tr("Apply") : tr("Save");
  newPlaylistUris = Array.isArray(uris) ? { uris } : uris;
  $("name-title").textContent = playlist
    ? tr("Edit Playlist")
    : tr("New Playlist");
  $("playlist-name").value = playlist?.name || name;
  $("playlist-owner").hidden = !!playlist;
  $("playlist-file-options").hidden = !playlist;
  $("playlist-public-row").hidden = true;
  $("playlist-public").checked = false;
  playlistPublic = null;
  if (playlist) {
    try {
      const visibility = await api(`/playlists/public?id=${playlist.id}`);
      playlistPublic = visibility.public;
      $("playlist-public-row").hidden = playlistPublic == null;
      $("playlist-public").checked = playlistPublic === true;
    } catch (error) {
      notice(error.message);
    }
  }
  if (playlist) await loadPlaylistFile();
  if (!playlist) {
    const configured = await api("/sources");
    // A playlist made for a source that cannot own one is a Rufin playlist, with no choice.
    playlistSource =
      configured.sources.find(
        (source) => source.id === state.source && source.owns_playlists,
      ) || null;
    $("playlist-owner").hidden = !playlistSource;
    $("playlist-owner").setAttribute(
      "aria-pressed",
      String(!!playlistSource),
    );
    if (playlistSource) showPlaylistOwner();
  }
  $("name-dialog").showModal();
  $("playlist-name").focus();
}

async function loadPlaylistFile() {
  const settings = await api(`/playlists/file?id=${editingPlaylist.id}`);
  const link = settings.link;
  $("playlist-file-options").hidden = !settings.can_link;
  $("playlist-file-path").value = link?.path || "";
  $("playlist-file-name").value = (link?.path || "").split(/[\\/]/).pop();
  $("playlist-file-refresh").checked = link?.auto_refresh ?? true;
  $("playlist-file-save").value = link?.auto_save == null ? "inherit" : link.auto_save ? "on" : "off";
  $("playlist-file-mode").value = link?.path_mode || "automatic";
  $("playlist-file-error").textContent = link?.error || "";
  const sources = await api("/sources");
  $("playlist-file-source").replaceChildren(new Option(tr("Rufin host"), ""), ...sources.sources.filter(source => ["local", "smb", "webdav"].includes(source.kind)).map(source => new Option(source.name, source.id)));
  $("playlist-file-source").value = link?.source_id || "";
  for (const button of document.querySelectorAll("[data-playlist-file]")) button.disabled = button.dataset.playlistFile !== "link" && !link;
}

function showPlaylistOwner() {
  const owner = $("playlist-owner");
  const current = owner.getAttribute("aria-pressed") === "true";
  $("playlist-public-row").hidden = !(current && playlistSource?.supports_playlist_public);
  const image = current
    ? sourceIcon(playlistSource.kind)
    : el("img", "source-icon");
  if (!current) image.src = "/icons/rufin.svg";
  owner.replaceChildren(image);
  owner.title = current
    ? tr(
        "This is owned by {source} and synced to it.",
        { source: playlistSource.name },
      )
    : tr(
        "This is owned by Rufin. It can include entries from all configured sources but it is not synced to remotes.",
      );
  owner.setAttribute("aria-label", owner.title);
}

function playlistEditInput() {
  return { id: editingPlaylist.id, name: $("playlist-name").value.trim(), auto_refresh: $("playlist-file-refresh").checked, auto_save: $("playlist-file-save").value === "inherit" ? null : $("playlist-file-save").value === "on", path_mode: $("playlist-file-mode").value };
}

function init() {
  $("share-form").addEventListener("submit", (event) => {
    event.preventDefault();
    $("share-dialog").close();
    run(() => copyShareLink(sharing, {
      expiry: $("share-expiry").value,
      description: $("share-description").value,
      downloadable: !$("share-downloadable-row").hidden && $("share-downloadable").checked,
    }));
  });
  $("import-playlist").addEventListener("click", () => run(() => openPlaylistTransfer()));
  $("playlist-transfer-form").addEventListener("submit", event => {
    event.preventDefault();
    run(async () => {
      const source = $("playlist-transfer-source").value || null;
      const path = $("playlist-transfer-path").value.trim();
      if (transferPlaylist) {
        const extension = $("playlist-transfer-format").value;
        const exported = transferPlaylist.kind === "smart-playlist" ? { smart: transferPlaylist.id } : { id: transferPlaylist.id };
        await api("/playlists/export", "POST", { ...exported, source, path: path.replace(/\.(m3u8?|pls|xspf)$/i, "") + "." + extension, path_mode: $("playlist-transfer-mode").value, linked: $("playlist-transfer-link").checked });
      } else {
        await api("/playlists/import", "POST", { source, paths: path.split("\n").map(path => path.trim()).filter(Boolean) });
      }
      $("playlist-transfer-dialog").close();
      await loadView();
    });
  });
  for (const button of document.querySelectorAll("[data-playlist-file]")) {
    button.addEventListener("click", () => run(async () => {
      const action = button.dataset.playlistFile;
      const force = button.dataset.force === "true";
      if ((action === "delete" || force) && !confirm(button.textContent.trim())) return;
      const edit = playlistEditInput();
      if (!edit.name) return;
      await api("/playlists/file", "PATCH", edit);
      const input = { id: editingPlaylist.id, action, force, path: action === "rename" ? $("playlist-file-name").value : $("playlist-file-path").value, source: $("playlist-file-source").value || null };
      try { await api("/playlists/file", "POST", input); }
      catch (error) {
        $("playlist-file-error").textContent = error.message;
        const resolution = action === "save" ? tr("Replace file contents") : tr("Reload from file");
        if (!error.conflict || !["save", "reload"].includes(action) || !confirm(`${error.message}\n${resolution}?`)) return;
        await api("/playlists/file", "POST", { ...input, force: true });
      }
      await loadPlaylistFile();
    }));
  }
  $("track-menu").setAttribute("popover", "manual");
  $("playlist-owner").addEventListener("click", () => {
    const owner = $("playlist-owner");
    owner.setAttribute(
      "aria-pressed",
      String(owner.getAttribute("aria-pressed") !== "true"),
    );
    showPlaylistOwner();
  });
  for (const id of ["track-menu", "context-submenu"]) {
    $(id).addEventListener("keydown", (event) => {
      if (event.key === "ArrowLeft" && id === "context-submenu") {
        event.preventDefault();
        $(id).hidePopover();
        submenuAnchor?.focus();
        return;
      }
      if (!["ArrowDown", "ArrowUp"].includes(event.key)) return;
      event.preventDefault();
      const items = [...$(id).querySelectorAll("button:not(:disabled)")],
        index = items.indexOf(document.activeElement);
      items[
        (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) %
          items.length
      ]?.focus();
    });
  }
  document.addEventListener("pointerdown", (event) => {
    if (
      $("track-menu").matches(":popover-open") &&
      !event.target.closest("#track-menu,#context-submenu")
    )
      closeMenus();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && $("track-menu").matches(":popover-open")) {
      event.preventDefault();
      closeMenus();
      menuAnchor?.focus();
    }
  });
  $("name-form").addEventListener("submit", (event) => {
    event.preventDefault();
    run(async () => {
      const name = $("playlist-name").value.trim();
      if (!name) return;
      const remoteEdit = editingPlaylist && $("playlist-file-options").hidden;
      const changedName = editingPlaylist && name !== editingPlaylist.name;
      const changedPublic = playlistPublic != null && playlistPublic !== $("playlist-public").checked;
      if (remoteEdit && !changedName && !changedPublic) {
        $("name-dialog").close();
        return;
      }
      const result = await api(
        editingPlaylist && !remoteEdit ? "/playlists/file" : "/playlists",
        editingPlaylist ? "PATCH" : "POST",
        editingPlaylist
          ? remoteEdit
            ? { id: editingPlaylist.id, name: changedName ? name : null, public: changedPublic ? $("playlist-public").checked : null }
            : playlistEditInput()
          : {
              name,
              ...newPlaylistUris,
              source:
                $("playlist-owner").getAttribute("aria-pressed") === "true"
                  ? playlistSource.id
                  : null,
              public: $("playlist-public-row").hidden ? null : $("playlist-public").checked,
            },
      );
      $("name-dialog").close();
      if (result.settings_error) notice(result.settings_error);
    });
  });
}

export {
  deleteAction,
  folderMenu,
  openDetails,
  playMenu,
  sections,
  openPlaylistTransfer,
  goToMenu,
  shareAction,
  closeMenus,
  openName,
  playRadio,
  playlistMenu,
  radioMenu,
  showMenu,
  init,
};
