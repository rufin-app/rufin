// A playlist page's edit mode, as GTK's: its header edits the playlist's name, picture,
// visibility and linked file; its tracks, in the playlist's order, are picked, moved and removed
// in a draft core holds. Save applies all of it; Cancel lets it go, asking first when it changed
// anything.
import { $, calm, cover, el, icon, notice, openPopup, releaseCovers, run, tr } from "./ui.js";
import { api, browserHeaders, session } from "./connection.js";
import { readFile } from "./metadata.js";
import { loadView, navigate, opened, selection, showTrackMenu, shown } from "./library.js";

// The edit open, or null: the playlist, its header, whether its tracks are edited, the order the
// page read in before, and what Done compares the fields with.
let edit = null;
// A drag of picked rows, and whether the picked rows wait for a place to go.
let drag = null;
let placing = null;
let suppressClick = false;
// A leave whose header and columns still go, which a new edit waits for.
let leaving = null;

// How long entering and leaving move for, as the web's other transitions.
const motion = () => (calm() ? 0 : 220);
const settle = () => new Promise((resolve) => setTimeout(resolve, motion()));

const editingTracks = () => !!edit?.tracks;
const signal = () => AbortSignal.any([session.signal, edit.lifetime.signal]);
const pickedEntries = () => edit.order.filter((_, index) => selection.has(index));
const rowEntry = (node) => JSON.parse(node.dataset.row).id;
const trackRows = () => [...$("content").querySelectorAll("tbody tr[data-index]")];

// Opens the edit of the playlist `row` on its page, opening the page first. The header's fields
// and the tracks' columns come in on the page as it is; a page in another order reads again in
// the playlist's.
async function editPlaylist(row) {
  await leaving;
  if (opened?.route?.PlaylistDetail !== row.id) await navigate(row.page || { route: { PlaylistDetail: row.id } });
  const showcase = $("content").querySelector(":scope > .detail-showcase");
  if (edit || !showcase || opened?.route?.PlaylistDetail !== row.id) return;
  const lifetime = new AbortController();
  const [visibility, pictures, file] = await Promise.all([
    api(`/playlists/public?id=${row.id}`).catch((error) => {
      notice(error.message);
      return { public: null };
    }),
    api(`/playlists/picture?id=${row.id}`),
    api(`/playlists/file?id=${row.id}`),
  ]);
  const tracks = shown.writable === "true";
  edit = {
    id: row.id,
    showcase,
    lifetime,
    tracks,
    reread: tracks && !(shown.sort === "position" && shown.descending !== "true"),
    order: [],
    restore: { sort: opened.options?.sort, descending: opened.options?.descending },
    saved: { name: shown.name || row.name || row.title, public: file.can_link ? null : visibility.public },
    canLink: file.can_link,
    pictures,
    picked: null,
    pickedUrl: null,
    unchosen: false,
    cover: [...showcase.querySelector(".detail-cover .cover").childNodes],
  };
  if (tracks) await api("/playlists/draft", "POST", { id: row.id });
  decorate();
  showFile(file);
  $("edit-done").disabled = false;
  if (tracks) {
    $("playlist-order").hidden = false;
    selection.ranges = [];
    selection.show();
    if (!edit.reread) {
      await readEdit(opened, signal());
      editColumns($("content"));
    }
  }
  // The fields and columns are in place before they show, so they move in.
  void showcase.offsetWidth;
  showcase.classList.add("editing");
  if (tracks) $("main").classList.add("tracks-editing");
  showBar();
  if (edit.reread) await loadView(false, {}, 0);
}

// The header's fields over its name, genres and picture.
function decorate() {
  const head = edit.showcase;
  head.draggable = false;
  const name = el("input", "detail-title detail-name");
  name.value = edit.saved.name;
  name.placeholder = name.ariaLabel = tr("Playlist name");
  name.autocomplete = "off";
  name.addEventListener("input", () => ($("edit-done").disabled = !name.value.trim()));
  name.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      // The header's form would play the playlist.
      event.preventDefault();
      run(done);
    }
    if (event.key === "Escape") run(cancel);
  });
  const heading = head.querySelector(".detail-heading");
  heading.classList.add("naming");
  heading.append(name);

  const artwork = el("div", "detail-cover-edit");
  const add = el("label", "detail-osd");
  const file = el("input");
  file.type = "file";
  file.accept = "image/*";
  file.hidden = true;
  file.addEventListener("change", () => {
    const [chosen] = file.files;
    file.value = "";
    if (!chosen) return;
    edit.picked = chosen;
    edit.unchosen = false;
    showPicture();
  });
  add.append(icon("rufin-document-open-symbolic"), file);
  const osd = (label, iconName, action) => {
    const node = el("button", "detail-osd");
    node.type = "button";
    node.append(icon(iconName));
    node.addEventListener("click", () => run(action));
    return node;
  };
  const remove = osd(tr("Delete image"), "rufin-user-trash-symbolic", () => {
    // Without the image picked here the playlist shows its chosen picture again, so both go.
    edit.picked = null;
    edit.unchosen = !!edit.pictures.chosen;
    showPicture();
  });
  remove.classList.add("detail-picture-remove");
  remove.disabled = !edit.pictures.chosen;
  artwork.append(add, osd(tr("Regenerate"), "rufin-view-refresh-symbolic", regenerate), remove);
  for (const [node, label] of [[add, tr("Add image")], [artwork.children[1], tr("Regenerate")], [remove, tr("Delete image")]])
    node.title = node.ariaLabel = label;
  artwork.hidden = !edit.pictures.writable;
  head.querySelector(".detail-cover").append(artwork);

  // The genres' row shows the linked file, or Public, instead.
  const row = el("div", "detail-meta detail-edit-row");
  if (edit.canLink) {
    const pill = el("button", "detail-genre-chip detail-file");
    pill.type = "button";
    pill.setAttribute("aria-haspopup", "dialog");
    pill.addEventListener("click", () => openPopup($("playlist-file"), pill));
    row.append(pill);
  } else if (edit.saved.public != null) {
    const label = el("label", "detail-genre-chip detail-public", tr("Public"));
    const visible = el("input");
    visible.type = "checkbox";
    visible.setAttribute("role", "switch");
    visible.checked = edit.saved.public;
    label.append(visible);
    row.append(label);
  }
  head.querySelector(".detail-genres").after(row);
}

// The picture the header shows: one added or made here, the one the playlist has without its
// chosen one, or the page's.
function showPicture() {
  const node = edit.showcase.querySelector(".detail-cover .cover");
  if (edit.pickedUrl) URL.revokeObjectURL(edit.pickedUrl);
  edit.pickedUrl = edit.picked ? URL.createObjectURL(edit.picked) : null;
  const automatic = edit.pictures.automatic;
  if (edit.pickedUrl) {
    const image = el("img");
    image.alt = "";
    image.src = edit.pickedUrl;
    node.classList.remove("cover-mosaic");
    node.replaceChildren(image);
  } else if (edit.unchosen && automatic) {
    node.classList.remove("cover-mosaic");
    node.replaceChildren(icon("rufin-symbolic"));
    run(() => cover(node, { picture: automatic.picture }, signal(), automatic.artwork_previews?.[0]));
  } else if (edit.unchosen) node.replaceChildren(icon("rufin-symbolic"));
  else node.replaceChildren(...edit.cover);
  releaseCovers();
  edit.showcase.querySelector(".detail-picture-remove").disabled = !edit.picked && (edit.unchosen || !edit.pictures.chosen);
}

async function regenerate() {
  const response = await fetch(`/api/playlists/picture?id=${edit.id}`, { method: "POST", headers: browserHeaders(), signal: signal() });
  if (response.status === 204) return;
  if (!response.ok) throw new Error((await response.json().catch(() => ({}))).error || tr("Request failed ({status})", { status: response.status }));
  edit.picked = await response.blob();
  edit.unchosen = false;
  showPicture();
}

// The linked file's options, and the pill that opens them.
function showFile(settings) {
  const link = settings.link;
  $("playlist-file-display").textContent = settings.display_path || $("playlist-file-display").dataset.unlinked;
  $("playlist-file-path").value = link?.path || "";
  $("playlist-file-name").value = (link?.path || "").split(/[\\/]/).pop();
  $("playlist-file-refresh").checked = link?.auto_refresh ?? true;
  $("playlist-file-save").value = link?.auto_save == null ? "inherit" : link.auto_save ? "on" : "off";
  $("playlist-file-mode").value = link?.path_mode || "automatic";
  $("playlist-file-error").textContent = link?.error || "";
  for (const node of $("playlist-file").querySelectorAll("[data-linked]")) node.hidden = !link;
  const pill = edit.showcase.querySelector(".detail-file");
  if (pill) pill.replaceChildren(icon("rufin-document-open-symbolic"), el("span", "", $("playlist-file-name").value || $("playlist-file-display").dataset.unlinked), icon("rufin-pan-down-symbolic"));
  run(async () => {
    const sources = await api("/sources");
    $("playlist-file-source").replaceChildren(new Option(tr("Rufin host"), ""), ...sources.sources.filter((source) => ["local", "smb", "webdav"].includes(source.kind)).map((source) => new Option(source.name, source.id)));
    $("playlist-file-source").value = link?.source_id || "";
  });
}

// Saves the name, picture, visibility and file options as Done does; false when the name is
// empty.
async function saveDetails() {
  const head = edit.showcase;
  const name = head.querySelector(".detail-name").value.trim();
  if (!name) return false;
  const visible = head.querySelector(".detail-public input")?.checked ?? null;
  const changedName = name !== edit.saved.name;
  const changedPublic = edit.saved.public != null && edit.saved.public !== visible;
  const picture = edit.picked
    ? { operation: "upload", data: await readFile(edit.picked) }
    : edit.unchosen
      ? { operation: "remove" }
      : undefined;
  if (edit.canLink)
    await api("/playlists/file", "PATCH", {
      id: edit.id,
      name,
      auto_refresh: $("playlist-file-refresh").checked,
      auto_save: $("playlist-file-save").value === "inherit" ? null : $("playlist-file-save").value === "on",
      path_mode: $("playlist-file-mode").value,
    });
  if (picture || (!edit.canLink && (changedName || changedPublic)))
    await api("/playlists", "PATCH", {
      id: edit.id,
      name: !edit.canLink && changedName ? name : null,
      public: changedPublic ? visible : null,
      picture,
    });
  edit.saved = { name, public: edit.saved.public == null ? null : visible };
  if (picture) {
    edit.picked = null;
    edit.unchosen = false;
    edit.pictures = await api(`/playlists/picture?id=${edit.id}`);
  }
  return true;
}

async function done() {
  if (!(await saveDetails())) return;
  if (edit.tracks) await api("/playlists/draft", "PUT", { id: edit.id });
  edit.showcase.querySelector(".detail-title:not(.detail-name)").textContent = edit.saved.name;
  edit.kept = true;
  await leave();
}

// Whether leaving now would let anything go: the header's fields or the tracks' draft.
async function changed() {
  const head = edit.showcase;
  const visible = head.querySelector(".detail-public input")?.checked ?? null;
  if (head.querySelector(".detail-name").value.trim() !== edit.saved.name) return true;
  if (edit.saved.public != null && edit.saved.public !== visible) return true;
  if (edit.picked || edit.unchosen) return true;
  return edit.tracks && (await api(`/playlists/draft?id=${edit.id}`)).changed;
}

// Cancel: leaves at once when nothing changed, else after asking to discard the changes.
async function cancel() {
  if ((await changed()) && !confirm(tr("Discard changes?"))) return;
  await leave();
}

// Leaves the edit: its fields and columns go, and a page that read again in the playlist's
// order reads in the order it had.
async function leave() {
  const ended = edit;
  endEdit();
  if (!ended.reread) return;
  opened.options = { ...opened.options, ...ended.restore };
  await settle();
  await loadView(false, {}, 0);
}

// Ends the edit; its fields and columns move out, then leave the page.
function endEdit() {
  if (!edit) return;
  endDrag(false);
  place(false);
  const ended = edit;
  edit = null;
  ended.lifetime.abort();
  // What Save did not keep goes with the edit.
  if (ended.tracks) void api("/playlists/draft", "DELETE", { id: ended.id }).catch(() => {});
  if ($("playlist-file").matches(":popover-open")) $("playlist-file").hidePopover();
  ended.showcase.classList.remove("editing");
  $("main").classList.remove("tracks-editing", "edit-filtered");
  $("playlist-order").hidden = true;
  selection.ranges = [];
  selection.show();
  leaving = settle().then(() => {
    leaving = null;
    const head = ended.showcase;
    for (const node of head.querySelectorAll(".detail-name, .detail-cover-edit, .detail-edit-row")) node.remove();
    head.querySelector(".detail-heading").classList.remove("naming");
    head.draggable = true;
    // A picture Done saved stays shown until the page reads it.
    if (!ended.kept) {
      head.querySelector(".detail-cover .cover").replaceChildren(...ended.cover);
      if (ended.pickedUrl) URL.revokeObjectURL(ended.pickedUrl);
    }
    for (const cell of $("content").querySelectorAll(".track-list :is(th, td):is(.pick, .handle)")) cell.remove();
    for (const row of trackRows()) row.draggable = true;
  });
}

// The header being edited stays over a page read again, with the facts it reads now.
function keepEdited(lifted) {
  if (!edit) return null;
  edit.showcase.querySelector(".detail-facts").replaceWith(lifted.querySelector(".detail-facts"));
  return edit.showcase;
}

// Reads the entries the page lists while its tracks are edited, in its order and filter, and
// keeps the picked ones picked wherever they went.
async function readEdit(token, readSignal) {
  if (!edit?.tracks) return;
  const kept = new Set(pickedEntries());
  const order = [];
  let total = Infinity;
  while (order.length < total) {
    const query = new URLSearchParams({ page: JSON.stringify(token), offset: order.length, limit: 128, total: "true", sort: "position", descending: "false" });
    const read = await api(`/page?${query}`, "GET", undefined, readSignal);
    const rows = read.entries || [];
    if (read.total != null) total = read.total;
    order.push(...rows.map((row) => row.id));
    if (!rows.length) break;
  }
  edit.order = order;
  selection.ranges = [];
  order.forEach((entry, index) => {
    if (!kept.has(entry)) return;
    const last = selection.ranges.at(-1);
    if (last?.end === index) last.end++;
    else selection.ranges.push({ start: index, end: index + 1 });
  });
  $("main").classList.toggle("edit-filtered", !!opened.options?.filter);
}

// After the page read again: the row moved from the keyboard keeps the focus, and the bar shows.
function shownEdit() {
  if (!edit?.tracks) return;
  if (edit.focus != null) {
    trackRows().find((node) => rowEntry(node) === edit.focus)?.focus({ preventScroll: false });
    edit.focus = null;
  }
  showBar();
}

// A pick circle before every row of `host`'s tables and a drag handle after it.
function editColumns(host) {
  for (const row of host.querySelectorAll(".track-list thead tr")) {
    if (row.querySelector(".pick")) continue;
    const handle = el("th", "handle");
    handle.ariaLabel = tr("Drag to reorder");
    row.prepend(el("th", "pick"));
    row.append(handle);
  }
  for (const row of host.querySelectorAll(".track-list tbody tr[data-index]")) {
    if (row.querySelector(".pick")) continue;
    row.draggable = false;
    const pick = el("td", "pick");
    pick.append(el("span", "pick-circle"));
    pick.firstChild.append(icon("rufin-object-select-symbolic"));
    const handle = el("td", "handle");
    handle.title = tr("Drag to reorder");
    handle.append(icon("rufin-list-drag-handle-symbolic"));
    row.prepend(pick);
    row.append(handle);
  }
}

// A click picks the row or takes it back; Shift picks the rows up to it.
function pickRow(index, event) {
  if (suppressClick) {
    suppressClick = false;
    return;
  }
  if (!placing) selection.select(index, { ctrlKey: true, shiftKey: event.shiftKey });
}

// The keys that move the picked rows (Alt+arrows, Home, End) or remove them (Delete); the
// focused row is picked when none is. True when the key was one of them.
function editKey(event, index, node) {
  const moves = { ArrowUp: "up", ArrowDown: "down", Home: "start", End: "end" };
  if (!(event.altKey && moves[event.key]) && event.key !== "Delete") return false;
  event.preventDefault();
  if (!selection.count()) selection.select(index);
  edit.focus = rowEntry(node);
  run(() => (event.key === "Delete" ? remove() : move(moves[event.key])));
  return true;
}

// The edit's bar, on one line: a pill of Select All, Cancel and Save while nothing is picked,
// which grows as wide as the page once rows are, to show how many with what moves or removes
// them, or where Move to… puts them; their actions fade in once it has grown.
function showBar() {
  const count = edit?.tracks ? selection.count() : 0;
  const total = edit?.tracks ? edit.order.length : 0;
  const main = $("main").getBoundingClientRect();
  const bar = $("edit-bar");
  const picked = !!count;
  const grows = picked && !bar.classList.contains("wide");
  $("edit-picks").hidden = $("edit-clear").hidden = !picked;
  $("edit-picked").hidden = !picked;
  bar.classList.toggle("shown", !!edit);
  bar.classList.toggle("placing", !!placing);
  bar.classList.toggle("wide", picked);
  $("edit-place").setAttribute("aria-pressed", String(!!placing));
  // With every row picked, a move has nowhere to take them.
  for (const button of bar.querySelectorAll("[data-move], #edit-place")) button.disabled = count >= total;
  $("edit-select-all").hidden = !edit?.tracks || count >= total || !!placing;
  bar.style.left = `${main.left + main.width / 2}px`;
  bar.style.bottom = `${innerHeight - main.bottom + 16}px`;
  $("edit-picked").textContent = placing
    ? tr("Click above or below a track to move the {count} picked tracks there.", { count })
    : tr("{count} selected", { count });
  $("edit-clear").querySelector("b").textContent = String(count);
  // Measured without its motion: it gives up room in steps until it fits the page's width on
  // one line, and is as wide as the page while rows are picked, else as its pill.
  const room = main.width - 32;
  const steps = ["icons", "badge", "two-moves"];
  const from = bar.style.width;
  bar.style.transition = "none";
  bar.classList.remove("growing", ...steps);
  bar.style.width = "max-content";
  for (const step of steps) {
    if (bar.offsetWidth <= room) break;
    bar.classList.add(step);
    if (step === "icons" && count && placing) $("edit-picked").textContent = tr("Click where they go");
    if (step === "badge") $("edit-picked").hidden = picked && !placing;
  }
  const to = picked ? room : Math.min(bar.offsetWidth, room);
  bar.style.width = from || `${to}px`;
  void bar.offsetWidth;
  bar.style.transition = "";
  if (grows && from && parseFloat(from) !== to && parseFloat(getComputedStyle(bar).transitionDuration) > 0)
    bar.classList.add("growing");
  bar.style.width = `${to}px`;
}

// Moves the picked rows, or `entries`, `to` a place: before or after an entry, the start, the
// end, or a step up or down. The page reads again as the change commits.
async function move(to, entries = pickedEntries()) {
  if (!entries.length) return;
  await api("/playlists/draft", "PATCH", { id: edit.id, entries, to });
}

async function remove() {
  const entries = pickedEntries();
  if (!entries.length) return;
  selection.ranges = [];
  showBar();
  await api("/playlists/draft", "PATCH", { id: edit.id, entries, remove: true });
}

function selectAll() {
  selection.ranges = edit.order.length ? [{ start: 0, end: edit.order.length }] : [];
  selection.anchor = 0;
  selection.show();
}

// The place for the picked rows at the pointer's height: before the first row whose middle is
// under it, else after the last; the insertion line shows it.
function findPlace(y) {
  const rows = trackRows().filter((node) => !node.classList.contains("carried"));
  const before = rows.find((node) => {
    const box = node.getBoundingClientRect();
    return y < box.top + box.height / 2;
  });
  const line = $("edit-line");
  const at = before || rows.at(-1);
  if (!at) {
    line.hidden = true;
    return null;
  }
  const box = at.getBoundingClientRect();
  line.hidden = false;
  line.style.left = `${box.left}px`;
  line.style.width = `${box.width}px`;
  line.style.top = `${(before ? box.top : box.bottom) - 1}px`;
  return before ? { before: rowEntry(before) } : { after: rowEntry(at) };
}

// Move to…: the line follows the pointer over the tracks, and a press places the picked rows
// there; the bar offers the top and the bottom.
function place(on) {
  placing = on && selection.count() > 0 ? { y: null } : null;
  $("content").classList.toggle("placing", !!placing);
  if (!placing) $("edit-line").hidden = true;
  showBar();
}

// The scroll container the list moves in.
const scroller = () => $("main");

// Dragging any picked row carries all of them; the line shows where they go.
function startDrag(event) {
  const node = drag.node;
  const grabbed = JSON.parse(node.dataset.row);
  const picked = selection.has(drag.index);
  const entries = picked ? pickedEntries() : [grabbed.id];
  const ids = new Set(entries);
  for (const row of trackRows()) row.classList.toggle("carried", ids.has(rowEntry(row)));
  drag.entries = entries;
  const stack = el("div", "edit-stack");
  stack.setAttribute("aria-hidden", "true");
  for (let layer = Math.min(entries.length, 3) - 1; layer > 0; layer--) {
    const card = el("div", "edit-stack-layer");
    card.style.setProperty("--layer", layer);
    stack.append(card);
  }
  const top = el("div", "edit-stack-card");
  const text = el("span", "edit-stack-text");
  text.append(
    el("span", "track-title", grabbed.title),
    el("small", "", entries.length > 1 ? tr("and {count} more", { count: entries.length - 1 }) : grabbed.artist || ""),
  );
  top.append(icon("rufin-list-drag-handle-symbolic"), text);
  stack.append(top);
  if (entries.length > 1) stack.append(el("span", "edit-stack-count", String(entries.length)));
  document.body.append(stack);
  drag.stack = stack;
  drag.started = true;
  $("content").setPointerCapture(event.pointerId);
  const step = () => {
    if (!drag?.started) return;
    const box = scroller().getBoundingClientRect(), edge = 48;
    const speed = drag.y < box.top + edge ? drag.y - box.top - edge : drag.y > box.bottom - edge ? drag.y - box.bottom + edge : 0;
    if (speed) {
      scroller().scrollTop += Math.max(-20, Math.min(20, speed / 2));
      drag.to = findPlace(drag.y);
    }
    drag.frame = requestAnimationFrame(step);
  };
  drag.frame = requestAnimationFrame(step);
}

function endDrag(drop) {
  if (!drag) return;
  const ended = drag;
  drag = null;
  if (!ended.started) return;
  cancelAnimationFrame(ended.frame);
  suppressClick = true;
  ended.stack.remove();
  $("edit-line").hidden = true;
  for (const node of $("content").querySelectorAll(".carried")) node.classList.remove("carried");
  if (drop && ended.to) run(() => move(ended.to, ended.entries));
}

function bindList() {
  const host = $("content");
  host.addEventListener("pointerdown", (event) => {
    if (!edit?.tracks || event.button !== 0) return;
    // A click that ended a drag or a placing is spent by now.
    suppressClick = false;
    if (placing) {
      if (!event.target.closest("tbody tr[data-index]")) return;
      event.preventDefault();
      placing.pointer = event.pointerId;
      placing.to = findPlace(event.clientY);
      return;
    }
    const node = event.target.closest("tbody tr[data-index]");
    const handle = event.target.closest("td.handle");
    if (!node || opened.options?.filter || event.target.closest("button, input")) return;
    // A touch scrolls the list unless it holds the handle.
    if (event.pointerType !== "mouse" && !handle) return;
    if (handle) event.preventDefault();
    drag = { node, index: Number(node.dataset.index), x: event.clientX, top: event.clientY, y: event.clientY, pointer: event.pointerId, started: false };
  });
  host.addEventListener("pointermove", (event) => {
    if (placing) {
      placing.y = event.clientY;
      if (event.pointerType === "mouse" || placing.pointer === event.pointerId) placing.to = findPlace(event.clientY);
      return;
    }
    if (!drag || event.pointerId !== drag.pointer) return;
    drag.y = event.clientY;
    if (!drag.started) {
      if (Math.hypot(event.clientX - drag.x, event.clientY - drag.top) < 6) return;
      startDrag(event);
    }
    drag.stack.style.left = `${event.clientX - 24}px`;
    drag.stack.style.top = `${event.clientY - 24}px`;
    drag.to = findPlace(event.clientY);
  });
  host.addEventListener("pointerleave", (event) => {
    if (placing && event.pointerType === "mouse") $("edit-line").hidden = true;
  });
  host.addEventListener("pointerup", (event) => {
    if (placing?.pointer === event.pointerId) {
      const to = placing.to;
      suppressClick = true;
      place(false);
      if (to) run(() => move(to));
    } else if (drag?.pointer === event.pointerId) endDrag(true);
  });
  host.addEventListener("pointercancel", () => {
    endDrag(false);
    if (placing) placing.pointer = null;
  });
  host.addEventListener("lostpointercapture", () => endDrag(false));
  // The line keeps to the rows under the pointer as the page scrolls.
  scroller().addEventListener("scroll", () => {
    if (placing?.y != null) placing.to = findPlace(placing.y);
  }, { passive: true });
}

function init() {
  bindList();
  new ResizeObserver(showBar).observe($("main"));
  // Escape leaves a drag or Move to… first.
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || (!drag && !placing)) return;
    event.preventDefault();
    endDrag(false);
    place(false);
  });
  $("edit-select-all").addEventListener("click", selectAll);
  // Once the bar has grown, the picks' actions come in.
  for (const end of ["transitionend", "transitioncancel"])
    $("edit-bar").addEventListener(end, (event) => {
      if (event.target === event.currentTarget && event.propertyName === "width") event.currentTarget.classList.remove("growing");
    });
  $("edit-clear").addEventListener("click", () => {
    selection.ranges = [];
    selection.show();
  });
  for (const button of document.querySelectorAll("#edit-bar [data-move]"))
    button.addEventListener("click", () => run(() => move(button.dataset.move)));
  $("edit-place").addEventListener("click", () => place(!placing));
  $("edit-remove").addEventListener("click", () => run(remove));
  $("edit-cancel").addEventListener("click", () => run(cancel));
  $("edit-done").addEventListener("click", () => run(done));
  // More: the picked rows' menu, without Remove from Playlist, which the bar owns.
  $("edit-menu").addEventListener("click", () => {
    const index = selection.ranges[0]?.start;
    if (index == null) return;
    const node = $("content").querySelector(`tbody tr[data-index="${index}"]`);
    run(() => showTrackMenu(opened, index, node && JSON.parse(node.dataset.row), $("edit-menu"), undefined));
  });
  for (const button of document.querySelectorAll("[data-playlist-file]")) {
    button.addEventListener("click", () => run(async () => {
      const action = button.dataset.playlistFile;
      const force = button.dataset.force === "true";
      if ((action === "delete" || force) && !confirm(button.textContent.trim())) return;
      if (!(await saveDetails())) return;
      // A file action works on the saved playlist: the draft is saved first, and editing goes on.
      if (edit.tracks) {
        await api("/playlists/draft", "PUT", { id: edit.id });
        await api("/playlists/draft", "POST", { id: edit.id });
      }
      const input = { id: edit.id, action, force, path: action === "rename" ? $("playlist-file-name").value : $("playlist-file-path").value, source: $("playlist-file-source").value || null };
      try {
        await api("/playlists/file", "POST", input);
      } catch (error) {
        $("playlist-file-error").textContent = error.message;
        const resolution = action === "save" ? tr("Replace file contents") : tr("Reload from file");
        if (!error.conflict || !["save", "reload"].includes(action) || !confirm(`${error.message}\n${resolution}?`)) return;
        await api("/playlists/file", "POST", { ...input, force: true });
      }
      if (edit) showFile(await api(`/playlists/file?id=${edit.id}`));
    }));
  }
}

export { editColumns, editKey, editingTracks, editPlaylist, endEdit, init, keepEdited, pickRow, readEdit, showBar, shownEdit };
